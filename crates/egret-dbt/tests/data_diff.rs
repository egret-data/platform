//! `GET .../change-requests/{n}/data-diff`: the stored counts, cut down per caller (a mask gives
//! null, a row filter leaves row counts only), 404 across workspaces, the `dbt:cr:read` gate.

mod common;
use axum::http::StatusCode;
use common::{engine, Fixture, User};
use egret_dbt::data_diff::{compute, Dialect, Input, Stored};
use egret_dbt::{EngineSql, Selected};
use egret_dbt_api::review::DbtDataDiffPolicy;
use serde_json::{json, Value};
use std::time::{Duration, Instant};
use uuid::Uuid;

/// Answers from the text of the statement, in either dialect: the CI schema (`ci_x`) has one
/// more column and two more rows than the baseline.
struct Fake;

#[async_trait::async_trait]
impl EngineSql for Fake {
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
        sql: &str,
        _: usize,
    ) -> Result<Selected, String> {
        let rows = |v: Vec<Vec<Value>>| Selected {
            columns: vec![],
            rows: v,
            truncated: false,
        };
        if sql.contains("information_schema.columns") {
            let cols: &[(&str, &str)] = if sql.contains("table_schema = 'ci_x'") {
                &[("id", "bigint"), ("amount", "double"), ("note", "varchar")]
            } else {
                &[("id", "bigint"), ("amount", "double")]
            };
            return Ok(rows(
                cols.iter().map(|(a, b)| vec![json!(a), json!(b)]).collect(),
            ));
        }
        let one = |v: &[i64]| rows(vec![v.iter().map(|x| json!(x)).collect()]);
        if sql.contains("HAVING") {
            return Ok(one(&[0]));
        }
        if sql.contains("FULL OUTER JOIN") {
            // added, removed, changed, unchanged, amount
            return Ok(one(&[2, 0, 1, 9, 1]));
        }
        if sql.contains("ci_x") {
            return Ok(one(&[12]));
        }
        Ok(one(&[10]))
    }
}

struct Ctx {
    fx: Fixture,
    pid: String,
    #[allow(dead_code)]
    repo: String,
}

async fn setup() -> Ctx {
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
    Ctx { fx, pid, repo }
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
    let c = setup().await;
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

// ── The stored diff ─────────────────────────────────────────────────────────────────────

async fn catalog_name(c: &Ctx, cat: Uuid) -> String {
    sqlx::query_scalar("SELECT name FROM registry.catalogs WHERE id = $1")
        .bind(cat)
        .fetch_one(&c.fx.db.pool)
        .await
        .unwrap()
}

async fn check_row(c: &Ctx, run: Uuid, status: &str) {
    sqlx::query("INSERT INTO dbt.ci_checks (run_id, name, status) VALUES ($1,'data-diff',$2)")
        .bind(run)
        .bind(status)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
}

/// Runs the real `compute` against `Fake` in `dialect` and keeps the result as the CI run would.
async fn store(c: &Ctx, run: Uuid, head: &str, catalog: &str, dialect: Dialect) {
    let manifest = |schema: &str| {
        json!({"nodes": {"model.shop.orders": {"name": "orders", "schema": schema,
            "config": {"materialized": "table", "unique_key": "id"}}}})
    };
    let policy = DbtDataDiffPolicy::default();
    let built = vec!["model.shop.orders".to_string()];
    let (h, b) = (manifest("ci_x"), manifest("ci_base"));
    let out = compute(
        &Fake,
        &Input {
            dialect,
            workspace: c.fx.ws.0,
            database: Uuid::nil(),
            catalog,
            ci_schema: "ci_x",
            run_as: "svc-ci",
            policy: &policy,
            head: &h,
            base: &b,
            built: &built,
        },
        Instant::now() + Duration::from_secs(30),
    )
    .await;
    let (compared, changed, skipped) = egret_dbt::data_diff::counts(&out.models);
    let diff = serde_json::from_value(json!({
        "ci_run_id": run, "head_sha": head, "status": "passed", "baseline": null,
        "compared": compared, "changed": changed, "skipped": skipped,
        "models": serde_json::to_value(&out.models).unwrap(),
    }))
    .unwrap();
    let stored = Stored {
        diff,
        targets: out.targets,
    };
    sqlx::query(
        "INSERT INTO dbt.ci_artifacts (run_id, name, content) VALUES ($1,'data_diff.json',$2)",
    )
    .bind(run)
    .bind(serde_json::to_vec(&stored).unwrap())
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
}

async fn ready(dialect: Dialect) -> (Ctx, User, Uuid, Uuid, String, Uuid, String) {
    let (c, admin, pid, cr, head) = seeded().await;
    let cat: Uuid = sqlx::query_scalar(
        "SELECT c.id FROM registry.catalogs c JOIN dbt.environments e ON e.target_catalog = c.name \
          WHERE e.project_id = $1",
    )
    .bind(pid)
    .fetch_one(&c.fx.db.pool)
    .await
    .unwrap();
    let run = add_run(&c, pid, cr, &head, "passed").await;
    check_row(&c, run, "passed").await;
    let name = catalog_name(&c, cat).await;
    store(&c, run, &head, &name, dialect).await;
    (c, admin, pid, cr, head, cat, name)
}

fn url(pid: Uuid) -> String {
    format!("/projects/{pid}/change-requests/1/data-diff")
}

async fn username(c: &Ctx, who: &User) -> String {
    sqlx::query_scalar("SELECT username::text FROM users WHERE id = $1")
        .bind(who.id)
        .fetch_one(&c.fx.db.pool)
        .await
        .unwrap()
}

async fn rule(c: &Ctx, cat: Uuid, kind: &str, column: Option<&str>, exempt: &[String]) {
    let id: Uuid = if kind == "mask" {
        sqlx::query_scalar(
            "INSERT INTO perm.rules (name, kind, mask_type, selector_kind, catalog_id, schema_name, table_name, column_name) \
             VALUES ($1, 'mask', 'MASK_NULL', 'path', $2, 'ci_base', 'orders', $3) RETURNING id",
        )
        .bind(format!("m{}", Uuid::new_v4().simple()))
        .bind(cat)
        .bind(column)
        .fetch_one(&c.fx.db.pool)
        .await
        .unwrap()
    } else {
        sqlx::query_scalar(
            "INSERT INTO perm.rules (name, kind, filter_expr, selector_kind, catalog_id, schema_name, table_name) \
             VALUES ($1, 'row_filter', 'amount > 0', 'path', $2, 'ci_base', 'orders') RETURNING id",
        )
        .bind(format!("f{}", Uuid::new_v4().simple()))
        .bind(cat)
        .fetch_one(&c.fx.db.pool)
        .await
        .unwrap()
    };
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
}

fn model(b: &Value) -> &Value {
    &b["models"][0]
}

fn column<'a>(m: &'a Value, name: &str) -> &'a Value {
    m["columns"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == name)
        .unwrap_or_else(|| panic!("no column {name} in {m}"))
}

#[tokio::test]
async fn the_counts_come_back_as_stored_when_nothing_is_masked() {
    for d in [Dialect::Trino, Dialect::StarRocks] {
        let (c, admin, pid, _cr, head, _cat, _n) = ready(d).await;
        let (s, b) =
            c.fx.send_json("GET", &url(pid), Some(&admin), false, "")
                .await;
        assert_eq!(s, StatusCode::OK, "{d:?} {b}");
        assert_eq!(b["head_sha"], json!(head));
        assert_eq!(
            (b["compared"].as_i64(), b["changed"].as_i64()),
            (Some(1), Some(1))
        );
        let m = model(&b);
        assert_eq!(
            (&m["rows"]["before"], &m["rows"]["after"]),
            (&json!(10), &json!(12))
        );
        assert_eq!(m["keys"]["added"], 2);
        assert_eq!(column(m, "amount")["changed_rows"], 1);
        assert_eq!(column(m, "amount")["masked"], false);
    }
}

#[tokio::test]
async fn a_masked_column_is_null_on_trino_and_starrocks_and_an_exempt_caller_sees_it() {
    for d in [Dialect::Trino, Dialect::StarRocks] {
        let (c, admin, pid, _cr, _head, cat, _n) = ready(d).await;
        rule(&c, cat, "mask", Some("amount"), &[]).await;
        let (s, b) =
            c.fx.send_json("GET", &url(pid), Some(&admin), false, "")
                .await;
        assert_eq!(s, StatusCode::OK, "{d:?} {b}");
        let amount = column(model(&b), "amount");
        assert_eq!(amount["masked"], true, "{d:?} {b}");
        assert!(amount["changed_rows"].is_null() && amount["changed_pct"].is_null());
        // The rest of the model is still there.
        assert_eq!(model(&b)["rows"]["after"], 12);
        assert_eq!(model(&b)["keys"]["changed"], 1);

        let (c, admin, pid, _cr, _head, cat, _n) = ready(d).await;
        rule(
            &c,
            cat,
            "mask",
            Some("amount"),
            &[username(&c, &admin).await],
        )
        .await;
        let (_, b) =
            c.fx.send_json("GET", &url(pid), Some(&admin), false, "")
                .await;
        assert_eq!(column(model(&b), "amount")["changed_rows"], 1, "{d:?} {b}");
        assert_eq!(column(model(&b), "amount")["masked"], false);
    }
}

#[tokio::test]
async fn a_masked_key_hides_the_key_counts() {
    let (c, admin, pid, _cr, _head, cat, _n) = ready(Dialect::Trino).await;
    rule(&c, cat, "mask", Some("id"), &[]).await;
    let (s, b) =
        c.fx.send_json("GET", &url(pid), Some(&admin), false, "")
            .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert!(model(&b)["keys"].is_null(), "{b}");
    assert_eq!(model(&b)["rows"]["after"], 12);
}

#[tokio::test]
async fn a_row_filter_leaves_row_counts_only() {
    for d in [Dialect::Trino, Dialect::StarRocks] {
        let (c, admin, pid, _cr, _head, cat, _n) = ready(d).await;
        rule(&c, cat, "row_filter", None, &[]).await;
        let (s, b) =
            c.fx.send_json("GET", &url(pid), Some(&admin), false, "")
                .await;
        assert_eq!(s, StatusCode::OK, "{d:?} {b}");
        let m = model(&b);
        assert_eq!(
            (&m["rows"]["before"], &m["rows"]["after"]),
            (&json!(10), &json!(12))
        );
        assert!(m["keys"].is_null(), "{b}");
        assert!(m["columns"]
            .as_array()
            .unwrap()
            .iter()
            .all(|c| c["masked"] == true && c["changed_rows"].is_null()));
        assert!(
            m["warnings"]
                .as_array()
                .unwrap()
                .contains(&json!("filtered")),
            "{b}"
        );
        assert_eq!(m["columns_added"], json!(["note"]));
    }
}

#[tokio::test]
async fn a_caller_with_no_read_on_the_table_gets_no_counts() {
    let (c, _admin, pid, _cr, _head, _cat, _n) = ready(Dialect::Trino).await;
    // Same permission to read the change request, but no grant on the published table.
    let other = c.fx.member("ws_admin").await;
    let (s, b) =
        c.fx.send_json("GET", &url(pid), Some(&other), false, "")
            .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let m = model(&b);
    assert!(
        m["rows"]["before"].is_null() && m["rows"]["after"].is_null(),
        "{b}"
    );
    assert!(m["keys"].is_null());
}

#[tokio::test]
async fn it_needs_dbt_cr_read_and_a_workspace_of_its_own() {
    let (c, admin, pid, _cr, _head, _cat, _n) = ready(Dialect::Trino).await;
    // Only `dbt:cr:read` is enough to ask; the role without it is refused.
    let reader = c.fx.member(&common::only_role("dbt:cr:read")).await;
    let (s, b) =
        c.fx.send_json("GET", &url(pid), Some(&reader), false, "")
            .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let blind = c.fx.member(&common::noread_role("dbt:cr:read")).await;
    let (s, b) =
        c.fx.send_json("GET", &url(pid), Some(&blind), false, "")
            .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    assert!(b.get("models").is_none(), "{b}");

    // Another workspace never learns the project, the change request or the run exist.
    let other = Fixture::new().await;
    other.set_feature(true).await;
    let intruder = other.member("ws_admin").await;
    let (s, b) = other
        .send_json("GET", &url(pid), Some(&intruder), false, "")
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{b}");
    let run: Uuid = sqlx::query_scalar("SELECT id FROM dbt.ci_runs WHERE project_id = $1")
        .bind(pid)
        .fetch_one(&c.fx.db.pool)
        .await
        .unwrap();
    let (s, b) = other
        .send_json(
            "GET",
            &format!("{}?run={run}", url(pid)),
            Some(&intruder),
            false,
            "",
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{b}");
    let _ = admin;
}

#[tokio::test]
async fn no_check_is_404_a_running_one_is_409_and_a_foreign_run_is_404() {
    let (c, admin, pid, cr, head) = seeded().await;
    let (s, b) =
        c.fx.send_json("GET", &url(pid), Some(&admin), false, "")
            .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{b}");
    assert_eq!(b["code"], "data_diff_not_found", "{b}");

    let run = add_run(&c, pid, cr, &head, "running").await;
    check_row(&c, run, "running").await;
    let (s, b) =
        c.fx.send_json("GET", &url(pid), Some(&admin), false, "")
            .await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "data_diff_running", "{b}");

    // Off: the check is skipped and there is no artifact: 200, no models, the status says why.
    sqlx::query("UPDATE dbt.ci_checks SET status = 'skipped' WHERE run_id = $1")
        .bind(run)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    let (s, b) =
        c.fx.send_json("GET", &url(pid), Some(&admin), false, "")
            .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["status"], "skipped");
    assert!(b["models"].as_array().unwrap().is_empty());

    // A run id that is not this change request's.
    let (c2, _a2, pid2, cr2, head2) = seeded().await;
    let foreign = add_run(&c2, pid2, cr2, &head2, "passed").await;
    check_row(&c2, foreign, "passed").await;
    let (s, b) =
        c.fx.send_json(
            "GET",
            &format!("{}?run={foreign}", url(pid)),
            Some(&admin),
            false,
            "",
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{b}");
    let (s, _) =
        c.fx.send_json(
            "GET",
            &format!("{}?run=nope", url(pid)),
            Some(&admin),
            false,
            "",
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn the_plan_carries_the_summary_once_the_check_has_run() {
    let (c, admin, pid, _cr, head, _cat, _n) = ready(Dialect::Trino).await;
    let run: Uuid = sqlx::query_scalar("SELECT id FROM dbt.ci_runs WHERE project_id = $1")
        .bind(pid)
        .fetch_one(&c.fx.db.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE dbt.ci_checks SET counts = $2 WHERE run_id = $1 AND name = 'data-diff'")
        .bind(run)
        .bind(json!({"compared": 1, "changed": 1, "skipped": 0}))
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    let plan = json!({"head_sha": head, "baseline": null,
        "summary": {"added":0,"modified":1,"removed":0,"rebuild_total":1,"downstream_total":0,
                    "breaking":0,"unknown_breaking":0,"exposures_affected":0},
        "models": [], "downstream": [], "exposures": [], "sources_changed": [], "cost_estimate": null});
    sqlx::query("INSERT INTO dbt.ci_artifacts (run_id, name, content) VALUES ($1,'plan.json',$2)")
        .bind(run)
        .bind(plan.to_string().into_bytes())
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    let (s, b) =
        c.fx.send_json(
            "GET",
            &format!("/projects/{pid}/change-requests/1/plan"),
            Some(&admin),
            false,
            "",
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["data_diff_summary"]["ci_run_id"], json!(run), "{b}");
    assert_eq!(b["data_diff_summary"]["changed"], 1);
    assert_eq!(b["data_diff_summary"]["status"], "passed");
}

/// The `data-diff` line in the Checks tab says what the Data diff tab says for the same caller.
#[tokio::test]
async fn the_check_line_matches_the_detail_the_caller_sees() {
    let (c, admin, pid, _cr, _head, cat, _n) = ready(Dialect::Trino).await;
    // CI wrote the line from the raw result.
    sqlx::query("UPDATE dbt.ci_checks SET summary = '1 compared, 0 changed, 0 skipped' WHERE name = 'data-diff'")
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    rule(&c, cat, "mask", Some("id"), &[]).await;
    rule(&c, cat, "mask", Some("amount"), &[]).await;
    let other = c.fx.member("ws_admin").await;
    for who in [&admin, &other] {
        let (s, d) = c.fx.send_json("GET", &url(pid), Some(who), false, "").await;
        assert_eq!(s, StatusCode::OK, "{d}");
        let want = format!(
            "{} compared, {} changed, {} skipped",
            d["compared"], d["changed"], d["skipped"]
        );
        let (s, runs) =
            c.fx.send_json(
                "GET",
                &format!("/projects/{pid}/change-requests/1/ci-runs"),
                Some(who),
                false,
                "",
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{runs}");
        let line = runs["items"][0]["checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|k| k["name"] == "data-diff")
            .unwrap()["summary"]
            .clone();
        assert_eq!(line, json!(want), "{runs}");
    }
}
