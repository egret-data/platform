//! Plan and data preview of a change request: the stored plan, the flag, the checks in order
//! (CI passed on this head, model built, mask/row-filter refusal) and the row limits.

mod common;
use axum::http::StatusCode;
use common::{engine, Fixture, User};
use egret_dbt::{EngineSql, Selected};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

#[derive(Default)]
struct Rows {
    seen: Mutex<Vec<String>>,
    /// The dialect this fake executor reports, as the StarRocks one does.
    starrocks: std::sync::atomic::AtomicBool,
}

#[async_trait::async_trait]
impl EngineSql for Rows {
    async fn dialect(&self, _: Uuid, _: Uuid) -> Result<egret_dbt::data_diff::Dialect, String> {
        Ok(
            if self.starrocks.load(std::sync::atomic::Ordering::SeqCst) {
                egret_dbt::data_diff::Dialect::StarRocks
            } else {
                egret_dbt::data_diff::Dialect::Trino
            },
        )
    }
    async fn drop_schema(&self, _: Uuid, _: Uuid, _: &str, _: &str, _: &str) -> Result<(), String> {
        Ok(())
    }
    async fn select(
        &self,
        _: Uuid,
        _: Uuid,
        c: &str,
        s: &str,
        who: &str,
        sql: &str,
        max_rows: usize,
    ) -> Result<Selected, String> {
        self.seen
            .lock()
            .unwrap()
            .push(format!("{c}.{s} as {who}: {sql}"));
        let n = 150.min(max_rows + 1);
        Ok(Selected {
            columns: vec![("id".into(), "integer".into())],
            rows: (0..n.min(max_rows)).map(|i| vec![json!(i)]).collect(),
            truncated: n > max_rows,
        })
    }
}

/// All tests of this binary share one database (`egret_test_db`), and a preview reads EVERY rule
/// in it: a tag rule "could mask anything", so while one exists no preview in the binary is
/// allowed. `preview_is_off_by_default_and_refused_in_order_when_on` inserts such a rule for the
/// length of one request; run in parallel, it made `preview_needs_the_callers_own_read_on_the_
/// published_name` and the exempt-caller mask test see 403 `preview_forbidden` (reproduced 2 of 20
/// runs at --test-threads=8). Tests hold this fence shared; the one that plants a tag rule holds
/// it exclusively, so nobody previews while the rule exists.
static RULES_FENCE: tokio::sync::RwLock<()> = tokio::sync::RwLock::const_new(());

#[allow(dead_code)]
enum Fence {
    Shared(tokio::sync::RwLockReadGuard<'static, ()>),
    Exclusive(tokio::sync::RwLockWriteGuard<'static, ()>),
}

struct Ctx {
    fx: Fixture,
    pid: String,
    #[allow(dead_code)]
    repo: String,
    _fence: Fence,
}

async fn setup(exclusive: bool) -> Ctx {
    let fence = if exclusive {
        Fence::Exclusive(RULES_FENCE.write().await)
    } else {
        Fence::Shared(RULES_FENCE.read().await)
    };
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let admin = fx.member("ws_admin").await;
    let name = Uuid::new_v4().simple().to_string();
    let repo = format!("acme/{name}");
    let eng = engine(&fx, fx.ws.0, "trino", Some("ranger"), 1).await;
    let (s, p) = fx
        .send_json(
            "POST",
            "/projects",
            Some(&admin),
            true,
            &json!({"name": "P", "repo_url": format!("https://git.example.test/{repo}.git"),
                "engine_database_id": eng, "dev_catalog": "dbt_dev"})
            .to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    let pid = p["id"].as_str().unwrap().to_string();
    let tok = fx
        .secrets
        .create_typed(
            Some(fx.ws.0),
            "gh",
            None,
            "kubernetes.io/basic-auth",
            &[("username", "bot"), ("password", "good-token")]
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .into(),
        )
        .await
        .unwrap();
    let (s, b) = fx
        .send_json(
            "PUT",
            &format!("/projects/{pid}/git-host"),
            Some(&admin),
            true,
            &json!({"kind": "github", "token_secret_id": tok}).to_string(),
        )
        .await;
    assert!(s.is_success(), "{s} {b}");
    Ctx {
        fx,
        pid,
        repo,
        _fence: fence,
    }
}

impl Ctx {
    async fn open(&self, who: &User, branch: &str) -> (StatusCode, Value) {
        self.fx
            .send_json(
                "POST",
                &format!("/projects/{}/change-requests", self.pid),
                Some(who),
                true,
                &json!({"branch": branch, "title": format!("t {branch}")}).to_string(),
            )
            .await
    }
    #[allow(dead_code)]
    async fn n(&self, sql: &str) -> i64 {
        sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_string()))
            .bind(Uuid::parse_str(&self.pid).unwrap())
            .fetch_one(&self.fx.db.pool)
            .await
            .unwrap()
    }
}

impl Ctx {
    async fn env(&self, admin: &User) -> String {
        let (s, e) = self
            .fx
            .send_json(
                "POST",
                &format!("/projects/{}/environments", self.pid),
                Some(admin),
                true,
                &json!({"name": "ci", "deployment_type": "staging",
                        "target_catalog": "analytics", "target_schema": "ci_base"})
                .to_string(),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "{e}");
        e["id"].as_str().unwrap().to_string()
    }
    async fn configure(&self, admin: &User) {
        let env = self.env(admin).await;
        let (s, b) = self
            .fx
            .send_json(
                "PUT",
                &format!("/projects/{}/ci-settings", self.pid),
                Some(admin),
                true,
                &json!({"environment_id": env, "defer_environment_id": null,
                        "no_baseline": "skip", "vars": {}, "max_concurrent": 2, "stale_days": 14})
                .to_string(),
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{b}");
    }
    #[allow(dead_code)]
    fn runs(&self, n: i64) -> String {
        format!("/projects/{}/change-requests/{n}/ci-runs", self.pid)
    }
}

/// A catalog for the project's environment (the preview looks it up by name) and a Read grant on
/// `<schema>` for `who` (none when `who` is `None`). Returns the catalog id.
async fn catalog_for(c: &Ctx, pid: Uuid) -> Uuid {
    let tag = Uuid::new_v4().simple().to_string();
    let pool = &c.fx.db.pool;
    let sc: Uuid = sqlx::query_scalar(
        "INSERT INTO storage.storage_connections (name, region, bucket, access_key) \
         VALUES ($1,'us-east-1','b','AKIATEST') RETURNING id",
    )
    .bind(format!("pv-sc-{tag}"))
    .fetch_one(pool)
    .await
    .unwrap();
    let wh: Uuid = sqlx::query_scalar(
        "INSERT INTO catalog.warehouses (name, workspace_id, storage_conn_id) \
         VALUES ($1,$2,$3) RETURNING id",
    )
    .bind(format!("pv_wh_{tag}"))
    .bind(c.fx.ws.0)
    .bind(sc)
    .fetch_one(pool)
    .await
    .unwrap();
    let name = format!("pv_{}", &tag[..12]);
    let cat: Uuid = sqlx::query_scalar(
        "INSERT INTO registry.catalogs (name, kind, config, warehouse_id) \
         VALUES ($1,'iceberg', jsonb_build_object('metastore', \
                 jsonb_build_object('type','egret','warehouse_id',$2::uuid::text)), $2) \
         RETURNING id",
    )
    .bind(&name)
    .bind(wh)
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query("UPDATE dbt.environments SET target_catalog = $2 WHERE project_id = $1")
        .bind(pid)
        .bind(&name)
        .execute(pool)
        .await
        .unwrap();
    cat
}

/// Read on `schema` (None: the whole catalog) for the user, as an explicit grant.
async fn grant_read(c: &Ctx, catalog: Uuid, schema: Option<&str>, who: &User) {
    use egret_perm::model::{
        Action, Effect, Grant, GrantOrigin, Principal, PrincipalKind, PrincipalSet, Scope,
    };
    // Test users are minted without an engine username.
    let username: String = sqlx::query_scalar(
        "UPDATE users SET username = COALESCE(username, 'u' || substr(replace(id::text,'-',''),1,12)) \
          WHERE id = $1 RETURNING username::text",
    )
    .bind(who.id)
    .fetch_one(&c.fx.db.pool)
    .await
    .unwrap();
    let mut tx = c.fx.db.pool.begin().await.unwrap();
    egret_perm::store::create_grant_in_tx(
        &mut tx,
        &Grant {
            id: Uuid::nil(),
            effect: Effect::Allow,
            actions: vec![Action::Read],
            scope: Scope {
                catalog_id: catalog,
                schema: schema.map(Into::into),
                table: None,
                column: None,
            },
            principals: PrincipalSet {
                include: vec![Principal {
                    kind: PrincipalKind::User,
                    r#ref: username,
                }],
                exclude: Vec::new(),
            },
            origin: GrantOrigin::Explicit,
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

async fn seeded() -> (Ctx, User, Uuid, Uuid, String) {
    seeded_with(false).await
}

/// `exclusive`: no other test of this binary runs while this one holds the context (see
/// `RULES_FENCE`), for a test that writes a rule that applies to every table.
async fn seeded_with(exclusive: bool) -> (Ctx, User, Uuid, Uuid, String) {
    let c = setup(exclusive).await;
    let admin = c.fx.member("ws_admin").await;
    let (s, _) = c.open(&admin, "feat-prev").await;
    assert_eq!(s, StatusCode::CREATED);
    c.configure(&admin).await;
    let pid = Uuid::parse_str(&c.pid).unwrap();
    sqlx::query("DELETE FROM dbt.ci_runs WHERE project_id = $1")
        .bind(pid)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE dbt.environments SET run_as_principal = 'svc-ci' WHERE project_id = $1")
        .bind(pid)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    let (cr, head): (Uuid, String) =
        sqlx::query_as("SELECT id, head_sha FROM dbt.change_requests WHERE project_id = $1")
            .bind(pid)
            .fetch_one(&c.fx.db.pool)
            .await
            .unwrap();
    let cat = catalog_for(&c, pid).await;
    grant_read(&c, cat, Some("ci_base"), &admin).await;
    (c, admin, pid, cr, head)
}

async fn add_run(c: &Ctx, pid: Uuid, cr: Uuid, head: &str, status: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO dbt.ci_runs (project_id, cr_id, head_sha, trigger, status, environment_id, schema_name) \
         SELECT $1, $2, $3, 'push', $4, s.environment_id, 'ci_x' FROM dbt.ci_settings s WHERE s.project_id = $1 \
         RETURNING id",
    )
    .bind(pid)
    .bind(cr)
    .bind(head)
    .bind(status)
    .fetch_one(&c.fx.db.pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn the_plan_is_the_one_the_impact_check_stored() {
    let (c, admin, pid, cr, head) = seeded().await;
    let url = format!("/projects/{pid}/change-requests/1/plan");
    let (s, b) = c.fx.send_json("GET", &url, Some(&admin), false, "").await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{b}");
    assert_eq!(b["code"], "plan_not_ready", "{b}");
    let run = add_run(&c, pid, cr, &head, "passed").await;
    let plan = json!({"head_sha": head, "baseline": null,
        "summary": {"added":1,"modified":0,"removed":0,"rebuild_total":1,"downstream_total":0,
                    "breaking":0,"unknown_breaking":0,"exposures_affected":0},
        "models": [], "downstream": [], "exposures": [], "sources_changed": [], "cost_estimate": null});
    sqlx::query("INSERT INTO dbt.ci_artifacts (run_id, name, content) VALUES ($1,'plan.json',$2)")
        .bind(run)
        .bind(plan.to_string().into_bytes())
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    let (s, b) = c.fx.send_json("GET", &url, Some(&admin), false, "").await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["head_sha"], json!(head));
    assert_eq!(b["summary"]["added"], 1);
}

#[tokio::test]
async fn preview_is_off_by_default_and_refused_in_order_when_on() {
    let (c, admin, pid, cr, head) = seeded_with(true).await;
    let url = format!("/projects/{pid}/change-requests/1/preview");
    let body = json!({"model": "orders", "limit": 5}).to_string();
    // Flag off: the route does not exist for the caller.
    let (s, b) =
        c.fx.send_json("POST", &url, Some(&admin), true, &body)
            .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{b}");

    let rows = Arc::new(Rows::default());
    let c = Ctx {
        fx: c.fx.with_preview(rows.clone()),
        ..c
    };
    // No passed run yet.
    let (s, b) =
        c.fx.send_json("POST", &url, Some(&admin), true, &body)
            .await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "ci_not_ready");

    let run = add_run(&c, pid, cr, &head, "passed").await;
    sqlx::query("UPDATE dbt.change_requests SET schema_name = 'ci_x', schema_state = 'active' WHERE id = $1")
        .bind(cr)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    // Passed, but the model was not built.
    let (s, b) =
        c.fx.send_json("POST", &url, Some(&admin), true, &body)
            .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{b}");
    assert_eq!(b["code"], "model_not_built");

    let rr = json!({"results": [{"unique_id": "model.shop.orders", "status": "success"}]});
    sqlx::query(
        "INSERT INTO dbt.ci_artifacts (run_id, name, content) VALUES ($1,'run_results.json',$2)",
    )
    .bind(run)
    .bind(rr.to_string().into_bytes())
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    // A name that is not an identifier never reaches the engine.
    let (s, _) =
        c.fx.send_json(
            "POST",
            &url,
            Some(&admin),
            true,
            &json!({"model": "orders\" ; drop"}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    // A limit outside 1..=100 is a plain 400 (the shared invalid-input error, which carries no `code`), and never reaches the engine.
    for bad in [0, 101, 5000] {
        let (s, b) =
            c.fx.send_json(
                "POST",
                &url,
                Some(&admin),
                true,
                &json!({"model": "orders", "limit": bad}).to_string(),
            )
            .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "limit {bad}: {b}");
        assert_eq!(
            b["error"], "invalid input: limit must be between 1 and 100",
            "limit {bad}: {b}"
        );
    }
    assert!(rows.seen.lock().unwrap().is_empty());

    let (s, b) =
        c.fx.send_json("POST", &url, Some(&admin), true, &body)
            .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["rows"].as_array().unwrap().len(), 5);
    assert_eq!(b["truncated"], true);
    assert_eq!(b["ci_run_id"], json!(run));
    assert_eq!(b["schema"], "ci_x");
    {
        let seen = rows.seen.lock().unwrap();
        assert_eq!(seen.len(), 1, "{seen:?}");
        assert!(
            seen[0].contains("as svc-ci") && seen[0].contains("\"orders\" LIMIT 6"),
            "{seen:?}"
        );
    }

    // A newer commit on the branch makes the passed run stale.
    sqlx::query("UPDATE dbt.change_requests SET head_sha = $2 WHERE id = $1")
        .bind(cr)
        .bind("a".repeat(40))
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    let (s, b) =
        c.fx.send_json("POST", &url, Some(&admin), true, &body)
            .await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    sqlx::query("UPDATE dbt.change_requests SET head_sha = $2 WHERE id = $1")
        .bind(cr)
        .bind(&head)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();

    // A tag rule could mask anything: refused, nothing read.
    let key = format!("t{}", Uuid::new_v4().simple());
    sqlx::query("INSERT INTO tags (key, name) VALUES ($1, 'x')")
        .bind(&key)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    let rule = format!("r{}", Uuid::new_v4().simple());
    sqlx::query(
        "INSERT INTO perm.rules (name, kind, mask_type, selector_kind, tag_key) \
         VALUES ($1, 'mask', 'MASK_NULL', 'tag', $2)",
    )
    .bind(&rule)
    .bind(&key)
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    let (s, b) =
        c.fx.send_json("POST", &url, Some(&admin), true, &body)
            .await;
    sqlx::query("DELETE FROM perm.rules WHERE name = $1")
        .bind(&rule)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    assert_eq!(b["code"], "preview_forbidden");
    assert_eq!(
        rows.seen.lock().unwrap().len(),
        1,
        "a refused preview reads nothing"
    );
    let _: Value = b;
}

/// F1: the rows are read as the run-as account, so the caller must hold Read on what the model
/// publishes to (`<target_schema>.<model>`, or the schema for a model never published).
#[tokio::test]
async fn preview_needs_the_callers_own_read_on_the_published_name() {
    let (c, admin, pid, cr, head) = seeded().await;
    let rows = Arc::new(Rows::default());
    let c = Ctx {
        fx: c.fx.with_preview(rows.clone()),
        ..c
    };
    let run = add_run(&c, pid, cr, &head, "passed").await;
    sqlx::query("UPDATE dbt.change_requests SET schema_name = 'ci_x', schema_state = 'active' WHERE id = $1")
        .bind(cr)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    let rr = json!({"results": [{"unique_id": "model.shop.orders", "status": "success"}]});
    sqlx::query(
        "INSERT INTO dbt.ci_artifacts (run_id, name, content) VALUES ($1,'run_results.json',$2)",
    )
    .bind(run)
    .bind(rr.to_string().into_bytes())
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    let url = format!("/projects/{pid}/change-requests/1/preview");
    let body = json!({"model": "orders", "limit": 5}).to_string();

    // Holds dbt:ci:preview (ws_admin) but nothing on the data.
    let other = c.fx.member("ws_admin").await;
    let (s, b) =
        c.fx.send_json("POST", &url, Some(&other), true, &body)
            .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    assert_eq!(b["code"], "preview_forbidden");
    assert!(b.get("rows").is_none(), "no data in a refusal: {b}");
    assert!(rows.seen.lock().unwrap().is_empty(), "nothing was read");
    let denied =
        c.fx.drain_audit()
            .await
            .into_iter()
            .any(|e| format!("{e:?}").contains("dbt_cr:preview_denied"));
    assert!(denied, "the refusal is audited as dbt_cr:preview_denied");

    // Read on another schema of the catalog does not help.
    let cat: Uuid = sqlx::query_scalar(
        "SELECT c.id FROM registry.catalogs c JOIN dbt.environments e ON e.target_catalog = c.name \
          WHERE e.project_id = $1",
    )
    .bind(pid)
    .fetch_one(&c.fx.db.pool)
    .await
    .unwrap();
    grant_read(&c, cat, Some("elsewhere"), &other).await;
    let (s, _) =
        c.fx.send_json("POST", &url, Some(&other), true, &body)
            .await;
    assert_eq!(s, StatusCode::FORBIDDEN);

    // Read on the target schema: allowed, and the rows come back.
    grant_read(&c, cat, Some("ci_base"), &other).await;
    let (s, b) =
        c.fx.send_json("POST", &url, Some(&other), true, &body)
            .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["rows"].as_array().unwrap().len(), 5);
    assert_eq!(rows.seen.lock().unwrap().len(), 1);
    let _ = admin;
}

struct Failing;

#[async_trait::async_trait]
impl EngineSql for Failing {
    async fn drop_schema(&self, _: Uuid, _: Uuid, _: &str, _: &str, _: &str) -> Result<(), String> {
        Ok(())
    }
    async fn select(
        &self,
        _: Uuid,
        _: Uuid,
        _: &str,
        _: &str,
        _: &str,
        _: &str,
        _: usize,
    ) -> Result<Selected, String> {
        Err("Access Denied: secret detail".into())
    }
}

/// An engine failure is its own 409 (`preview_failed`), not `ci_not_ready`, and the engine's text
/// is not echoed.
#[tokio::test]
async fn an_engine_failure_is_preview_failed_without_the_engines_text() {
    let (c, admin, pid, cr, head) = seeded().await;
    let c = Ctx {
        fx: c.fx.with_preview(Arc::new(Failing)),
        ..c
    };
    let run = add_run(&c, pid, cr, &head, "passed").await;
    sqlx::query("UPDATE dbt.change_requests SET schema_name = 'ci_x', schema_state = 'active' WHERE id = $1")
        .bind(cr)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    let rr = json!({"results": [{"unique_id": "model.shop.orders", "status": "success"}]});
    sqlx::query(
        "INSERT INTO dbt.ci_artifacts (run_id, name, content) VALUES ($1,'run_results.json',$2)",
    )
    .bind(run)
    .bind(rr.to_string().into_bytes())
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    let (s, b) =
        c.fx.send_json(
            "POST",
            &format!("/projects/{pid}/change-requests/1/preview"),
            Some(&admin),
            true,
            &json!({"model": "orders"}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "preview_failed");
    assert!(!b.to_string().contains("secret detail"), "{b}");
}

#[tokio::test]
async fn a_run_with_no_environment_is_ci_not_ready_not_a_server_error() {
    let (c, admin, pid, cr, head) = seeded().await;
    let c = Ctx {
        fx: c.fx.with_preview(Arc::new(Failing)),
        ..c
    };
    let run = add_run(&c, pid, cr, &head, "passed").await;
    sqlx::query("UPDATE dbt.ci_runs SET environment_id = NULL WHERE id = $1")
        .bind(run)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE dbt.change_requests SET schema_name = 'ci_x', schema_state = 'active' WHERE id = $1")
        .bind(cr)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    let rr = json!({"results": [{"unique_id": "model.shop.orders", "status": "success"}]});
    sqlx::query(
        "INSERT INTO dbt.ci_artifacts (run_id, name, content) VALUES ($1,'run_results.json',$2)",
    )
    .bind(run)
    .bind(rr.to_string().into_bytes())
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    let (s, b) =
        c.fx.send_json(
            "POST",
            &format!("/projects/{pid}/change-requests/1/preview"),
            Some(&admin),
            true,
            &json!({"model": "orders"}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "ci_not_ready");
}

// ── F1-bis: column-level policy ─────────────────────────────────────────────────────────

/// A passed run that built `orders` (one column, `id`), a member with Read on the target schema,
/// the catalog id and the preview URL.
async fn column_ready() -> (Ctx, Arc<Rows>, User, Uuid, String) {
    let (c, _admin, pid, cr, head) = seeded().await;
    let rows = Arc::new(Rows::default());
    let c = Ctx {
        fx: c.fx.with_preview(rows.clone()),
        ..c
    };
    let run = add_run(&c, pid, cr, &head, "passed").await;
    sqlx::query("UPDATE dbt.change_requests SET schema_name = 'ci_x', schema_state = 'active' WHERE id = $1")
        .bind(cr)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    let rr = json!({"results": [{"unique_id": "model.shop.orders", "status": "success"}]});
    sqlx::query(
        "INSERT INTO dbt.ci_artifacts (run_id, name, content) VALUES ($1,'run_results.json',$2)",
    )
    .bind(run)
    .bind(rr.to_string().into_bytes())
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    let cat: Uuid = sqlx::query_scalar(
        "SELECT c.id FROM registry.catalogs c JOIN dbt.environments e ON e.target_catalog = c.name \
          WHERE e.project_id = $1",
    )
    .bind(pid)
    .fetch_one(&c.fx.db.pool)
    .await
    .unwrap();
    let who = c.fx.member("ws_admin").await;
    grant_read(&c, cat, Some("ci_base"), &who).await;
    let url = format!("/projects/{pid}/change-requests/1/preview");
    (c, rows, who, cat, url)
}

async fn username(c: &Ctx, who: &User) -> String {
    sqlx::query_scalar("SELECT username::text FROM users WHERE id = $1")
        .bind(who.id)
        .fetch_one(&c.fx.db.pool)
        .await
        .unwrap()
}

/// A mask on `ci_base.orders.id` of the catalog, with the given exempt users.
async fn mask_on_id(c: &Ctx, cat: Uuid, exempt: &[String]) -> Uuid {
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO perm.rules (name, kind, mask_type, selector_kind, catalog_id, schema_name, table_name, column_name) \
         VALUES ($1, 'mask', 'MASK_NULL', 'path', $2, 'ci_base', 'orders', 'id') RETURNING id",
    )
    .bind(format!("m{}", Uuid::new_v4().simple()))
    .bind(cat)
    .fetch_one(&c.fx.db.pool)
    .await
    .unwrap();
    for u in exempt {
        sqlx::query(
            "INSERT INTO perm.rule_exemptions (rule_id, kind, ref, mode) VALUES ($1,'user',$2,'include')",
        )
        .bind(id)
        .bind(u)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    }
    id
}

async fn preview_status(c: &Ctx, who: &User, url: &str) -> (StatusCode, Value) {
    c.fx.send_json(
        "POST",
        url,
        Some(who),
        true,
        &json!({"model": "orders", "limit": 5}).to_string(),
    )
    .await
}

#[tokio::test]
async fn a_column_with_no_policy_previews() {
    let (c, _rows, who, _cat, url) = column_ready().await;
    let (s, b) = preview_status(&c, &who, &url).await;
    assert_eq!(s, StatusCode::OK, "{b}");
}

#[tokio::test]
async fn a_column_the_caller_may_not_read_refuses_the_preview_and_is_audited() {
    use egret_perm::model::{
        Action, Effect, Grant, GrantOrigin, Principal, PrincipalKind, PrincipalSet, Scope,
    };
    let (c, rows, who, cat, url) = column_ready().await;
    let mut tx = c.fx.db.pool.begin().await.unwrap();
    egret_perm::store::create_grant_in_tx(
        &mut tx,
        &Grant {
            id: Uuid::nil(),
            effect: Effect::Deny,
            actions: vec![Action::Read],
            scope: Scope {
                catalog_id: cat,
                schema: Some("ci_base".into()),
                table: Some("orders".into()),
                column: Some("id".into()),
            },
            principals: PrincipalSet {
                include: vec![Principal {
                    kind: PrincipalKind::User,
                    r#ref: username(&c, &who).await,
                }],
                exclude: Vec::new(),
            },
            origin: GrantOrigin::Explicit,
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let (s, b) = preview_status(&c, &who, &url).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    assert_eq!(b["code"], "preview_forbidden");
    assert!(b.get("rows").is_none() && b.get("columns").is_none(), "{b}");
    let _ = rows;
    let denied =
        c.fx.drain_audit()
            .await
            .into_iter()
            .any(|e| format!("{e:?}").contains("dbt_cr:preview_denied"));
    assert!(denied, "the refusal is audited");
}

#[tokio::test]
async fn a_path_mask_on_a_column_returns_it_as_null_unless_the_caller_is_exempt() {
    let (c, _rows, who, cat, url) = column_ready().await;
    let rule = mask_on_id(&c, cat, &[]).await;
    let (s, b) = preview_status(&c, &who, &url).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let i = b["columns"]
        .as_array()
        .unwrap()
        .iter()
        .position(|col| col["name"] == "id")
        .expect("id column");
    assert_eq!(b["columns"][i]["masked"], true);
    assert!(b["rows"].as_array().unwrap().iter().all(|r| r[i].is_null()));
    assert!(b["columns"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|col| col["name"] != "id")
        .all(|col| col["masked"] == false));
    sqlx::query("INSERT INTO perm.rule_exemptions (rule_id, kind, ref, mode) VALUES ($1,'user',$2,'include')")
        .bind(rule)
        .bind(username(&c, &who).await)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    let (s, b) = preview_status(&c, &who, &url).await;
    assert_eq!(
        s,
        StatusCode::OK,
        "an exempt caller sees the raw column: {b}"
    );
    assert!(b["columns"]
        .as_array()
        .unwrap()
        .iter()
        .all(|col| col["masked"] == false));
}

#[tokio::test]
async fn a_starrocks_project_reaches_the_executor_it_is_given() {
    // StarRocks has an executor now; the engine check no longer refuses it up front (the Trino
    // executor still refuses it itself, see ci_cleanup.rs).
    let (c, rows, who, _cat, url) = column_ready().await;
    sqlx::query(
        "UPDATE query.databases SET engine = 'starrocks' \
          WHERE id = (SELECT engine_database_id FROM dbt.projects WHERE id = $1)",
    )
    .bind(Uuid::parse_str(&c.pid).unwrap())
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    rows.starrocks
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let (s, b) = preview_status(&c, &who, &url).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let seen = rows.seen.lock().unwrap();
    assert_eq!(seen.len(), 1, "the executor was not called once: {seen:?}");
    // The statement the executor receives is spelled for StarRocks: backticks, never Trino's
    // double quotes.
    assert!(seen[0].contains("`orders` LIMIT 6"), "{seen:?}");
    assert!(!seen[0].contains("\"orders\""), "{seen:?}");
}
