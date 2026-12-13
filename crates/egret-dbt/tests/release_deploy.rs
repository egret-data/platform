//! P4.1 releases, deployments, promotion policy and the Home inbox against a real database, the
//! real Cedar PDP and the real `WsContext`: every state of the deployment machine and every error
//! code. (The run that checks out a pinned release is in `p3_jobs_e2e.rs`.)

mod common;
use axum::http::StatusCode;
use common::{engine, set_author, Fixture, User};
use egret_audit::AuditEvent;
use serde_json::{json, Value};
use uuid::Uuid;

struct Ctx {
    fx: Fixture,
    admin: User,
    project: Uuid,
}

async fn project_in(fx: &Fixture, admin: &User, name: &str) -> Uuid {
    let eng = engine(fx, fx.ws.0, "trino", Some("ranger"), 1).await;
    let body = json!({
        "name": name,
        "repo_url": "https://git.example.test:1/acme/shop.git",
        "engine_database_id": eng,
        "dev_catalog": "dbt_dev",
    });
    let (s, p) = fx
        .send_json("POST", "/projects", Some(admin), true, &body.to_string())
        .await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    p["id"].as_str().unwrap().parse().unwrap()
}

async fn setup() -> Ctx {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let admin = fx.member("ws_admin").await;
    let project = project_in(&fx, &admin, "Shop").await;
    Ctx { fx, admin, project }
}

fn sha(c: char) -> String {
    c.to_string().repeat(40)
}

impl Ctx {
    fn p(&self, rest: &str) -> String {
        format!("/projects/{}{rest}", self.project)
    }

    async fn call(&self, m: &str, rest: &str, who: &User, body: Value) -> (StatusCode, Value) {
        self.fx
            .send_json(m, &self.p(rest), Some(who), true, &body.to_string())
            .await
    }

    async fn env(&self, name: &str, kind: &str) -> Value {
        let (s, e) = self
            .call(
                "POST",
                "/environments",
                &self.admin,
                json!({"name": name, "deployment_type": kind,
                       "target_catalog": "analytics", "target_schema": name}),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "{e}");
        e
    }

    async fn get_env(&self, env: &str) -> Value {
        let (s, e) = self
            .call(
                "GET",
                &format!("/environments/{env}"),
                &self.admin,
                json!({}),
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{e}");
        e
    }

    async fn release(&self, c: char) -> String {
        let (s, r) = self
            .call("POST", "/releases", &self.admin, json!({"sha": sha(c)}))
            .await;
        assert_eq!(s, StatusCode::CREATED, "{r}");
        r["id"].as_str().unwrap().to_string()
    }

    async fn deploy(&self, env: &str, rel: &str, kind: &str, who: &User) -> (StatusCode, Value) {
        self.call(
            "POST",
            &format!("/environments/{env}/deployments"),
            who,
            json!({"release_id": rel, "kind": kind, "note": "go"}),
        )
        .await
    }

    async fn dep(&self, id: &str) -> Value {
        let (s, d) = self
            .call("GET", &format!("/deployments/{id}"), &self.admin, json!({}))
            .await;
        assert_eq!(s, StatusCode::OK, "{d}");
        d
    }

    async fn act(&self, id: &str, what: &str, who: &User) -> (StatusCode, Value) {
        let body = if what == "reject" {
            json!({"reason": "not now"})
        } else {
            json!({})
        };
        self.call("POST", &format!("/deployments/{id}/{what}"), who, body)
            .await
    }

    async fn policy(&self, env: &str, p: Value) -> (StatusCode, Value) {
        self.call(
            "PATCH",
            &format!("/environments/{env}/promotion-policy"),
            &self.admin,
            p,
        )
        .await
    }

    /// Sets a policy column set that the API refuses to (`allow_self_approval`).
    async fn sql_policy(&self, env: &str, key: &str, value: Value) {
        sqlx::query(
            "UPDATE dbt.environments SET promotion_policy = \
             jsonb_set(promotion_policy, ARRAY[$2], $3::jsonb) WHERE id = $1::uuid",
        )
        .bind(env)
        .bind(key)
        .bind(value)
        .execute(&self.fx.db.pool)
        .await
        .unwrap();
    }
}

fn id(v: &Value) -> String {
    v["id"].as_str().unwrap().to_string()
}

fn pol(mode: &str, approvals: i32) -> Value {
    json!({"mode": mode, "source_env": null, "required_approvals": approvals,
           "allow_self_approval": false, "wait_minutes": 0, "freeze_windows": []})
}

async fn actions(fx: &Fixture) -> Vec<String> {
    fx.drain_audit()
        .await
        .into_iter()
        .filter_map(|e| match e {
            AuditEvent::Mutation { action, .. } => Some(action),
            _ => None,
        })
        .collect()
}

// ── releases ────────────────────────────────────────────────────────────────

#[tokio::test]
async fn release_create_get_list_and_errors() {
    let c = setup().await;
    let author = "Author@Example.Test";
    set_author(&sha('1'), author);
    let (s, r) = c
        .call("POST", "/releases", &c.admin, json!({"sha": sha('1')}))
        .await;
    assert_eq!(s, StatusCode::CREATED, "{r}");
    assert_eq!(r["number"], 1);
    assert_eq!(r["label"], "r1");
    assert_eq!(r["sha"], sha('1'));
    assert_eq!(r["source"], "manual");
    assert_eq!(r["change_requests"], json!([7]));
    assert_eq!(r["running_in"], json!([]));
    assert!(r["manifest_artifact_id"].is_null());
    assert!(r["image_digest"].is_null());
    assert_eq!(r["created_by"], json!(c.admin.id));
    assert!(!r["dbt_version"].as_str().unwrap().is_empty());
    // The commit's author is kept (lower case) for the self-approval rule, not returned.
    let stored: Option<String> =
        sqlx::query_scalar("SELECT commit_author FROM dbt.releases WHERE id = $1::uuid")
            .bind(id(&r))
            .fetch_one(&c.fx.db.pool)
            .await
            .unwrap();
    assert_eq!(stored.as_deref(), Some("author@example.test"));
    assert!(actions(&c.fx)
        .await
        .contains(&"dbt_release:create".to_string()));

    // The same commit again; an upper-case spelling is the same commit.
    let (s, b) = c
        .call("POST", "/releases", &c.admin, json!({"sha": sha('1')}))
        .await;
    assert_eq!(
        (s, b["code"].as_str()),
        (StatusCode::CONFLICT, Some("release_exists"))
    );
    let (s, b) = c
        .call(
            "POST",
            "/releases",
            &c.admin,
            json!({"sha": sha('1').to_uppercase()}),
        )
        .await;
    assert_eq!(
        (s, b["code"].as_str()),
        (StatusCode::CONFLICT, Some("release_exists"))
    );

    // Not on the default branch / not in the repository / unreadable / not a sha.
    let (s, b) = c
        .call("POST", "/releases", &c.admin, json!({"sha": sha('e')}))
        .await;
    assert_eq!(
        (s, b["code"].as_str()),
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            Some("commit_not_on_default_branch")
        )
    );
    let (s, b) = c
        .call("POST", "/releases", &c.admin, json!({"sha": sha('f')}))
        .await;
    assert_eq!(
        (s, b["code"].as_str()),
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            Some("commit_not_on_default_branch")
        )
    );
    let (s, _) = c
        .call("POST", "/releases", &c.admin, json!({"sha": sha('d')}))
        .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    for bad in ["abc", "zz".repeat(20).as_str(), &"a".repeat(41)] {
        let (s, _) = c
            .call("POST", "/releases", &c.admin, json!({"sha": bad}))
            .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{bad}");
    }
    let (s, _) = c
        .call("POST", "/releases", &c.admin, json!({"nope": 1}))
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    // Numbers count up; the list is newest first and pages by cursor.
    let r2 = c.release('b').await;
    let r3 = c.release('c').await;
    let (s, p1) = c
        .call("GET", "/releases?limit=2", &c.admin, json!({}))
        .await;
    assert_eq!(s, StatusCode::OK, "{p1}");
    let ids: Vec<&str> = p1["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, [r3.as_str(), r2.as_str()]);
    let cur = p1["next_cursor"].as_str().unwrap();
    let (_, p2) = c
        .call(
            "GET",
            &format!("/releases?limit=2&cursor={cur}"),
            &c.admin,
            json!({}),
        )
        .await;
    assert_eq!(p2["items"].as_array().unwrap().len(), 1);
    assert_eq!(p2["items"][0]["number"], 1);
    assert!(p2["next_cursor"].is_null());
    let (s, _) = c
        .call("GET", "/releases?cursor=zzz", &c.admin, json!({}))
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    // Detail carries the changelog.
    let (s, d) = c
        .call("GET", &format!("/releases/{r3}"), &c.admin, json!({}))
        .await;
    assert_eq!(s, StatusCode::OK, "{d}");
    let log = d["changelog"].as_array().unwrap();
    assert_eq!(log.len(), 2);
    assert_eq!(log[0]["subject"], "fix: thing (#7)");
    assert_eq!(log[0]["change_request"], 7);
    assert_eq!(log[1]["change_request"], 12);
    let (s, _) = c
        .call(
            "GET",
            &format!("/releases/{}", Uuid::new_v4()),
            &c.admin,
            json!({}),
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn releases_do_not_cross_projects_or_workspaces() {
    let c = setup().await;
    let rel = c.release('a').await;
    let other = project_in(&c.fx, &c.admin, "Other").await;
    // Project 1's release is not readable through project 2 …
    let (s, _) =
        c.fx.send_json(
            "GET",
            &format!("/projects/{other}/releases/{rel}"),
            Some(&c.admin),
            true,
            "{}",
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    // … and cannot be deployed to project 2's environment.
    let (s, e) =
        c.fx.send_json(
            "POST",
            &format!("/projects/{other}/environments"),
            Some(&c.admin),
            true,
            &json!({"name": "dev", "deployment_type": "staging",
                    "target_catalog": "a", "target_schema": "dev"})
            .to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{e}");
    let (s, _) =
        c.fx.send_json(
            "POST",
            &format!("/projects/{other}/environments/{}/deployments", id(&e)),
            Some(&c.admin),
            true,
            &json!({"release_id": rel, "kind": "promote"}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    // A deployment of project 1 is not readable through project 2 either.
    let env = c.env("staging", "staging").await;
    let (_, d) = c.deploy(&id(&env), &rel, "promote", &c.admin).await;
    let (s, _) =
        c.fx.send_json(
            "GET",
            &format!("/projects/{other}/deployments/{}", id(&d)),
            Some(&c.admin),
            true,
            "{}",
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn releases_and_deployments_need_their_permissions() {
    let c = setup().await;
    let rel = c.release('a').await;
    let env = c.env("staging", "staging").await;
    let viewer = c.fx.member("ws_viewer").await;
    let (s, _) = c
        .call("POST", "/releases", &viewer, json!({"sha": sha('b')}))
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) = c.deploy(&id(&env), &rel, "promote", &viewer).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) = c
        .call(
            "PATCH",
            &format!("/environments/{}/promotion-policy", id(&env)),
            &viewer,
            pol("manual", 0),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn a_refusal_says_which_permission_is_missing() {
    let c = setup().await;
    let rel = c.release('a').await;
    let env = c.env("staging", "staging").await;
    let viewer = c.fx.member("dbt_release_reader").await;
    // Without even dbt:read, that is what the message asks for.
    let nobody = c.fx.member("ws_viewer").await;
    let (s, b) =
        c.fx.send_json("GET", "/inbox", Some(&nobody), true, "{}")
            .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    assert!(b["error"].as_str().unwrap().contains("dbt:read"), "{b}");
    let refused = |s: StatusCode, b: &Value, perm: &str| {
        assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
        let msg = b["error"].as_str().unwrap();
        assert!(msg.starts_with("You need ") && msg.contains(perm), "{b}");
        assert_ne!(msg, "forbidden");
        assert!(b.get("code").is_none() || b["code"].is_null(), "{b}");
    };
    let (s, b) = c
        .call("POST", "/releases", &viewer, json!({"sha": sha('b')}))
        .await;
    refused(s, &b, "dbt:release:create");
    let (s, b) = c.deploy(&id(&env), &rel, "promote", &viewer).await;
    refused(s, &b, "dbt:deploy");
    let (s, b) = c
        .call(
            "PATCH",
            &format!("/environments/{}/promotion-policy", id(&env)),
            &viewer,
            pol("manual", 0),
        )
        .await;
    refused(s, &b, "dbt:policy:manage");
    let dep = "00000000-0000-0000-0000-000000000001";
    for action in ["approve", "reject"] {
        let (s, b) = c.act(dep, action, &viewer).await;
        refused(s, &b, "dbt:deploy");
    }
    // Cancelling someone else's deployment: the rule is spelled out.
    let requester = c.fx.member("dbt_deployer").await;
    let other = c.fx.member("dbt_deployer").await;
    let (_, d) = c.deploy(&id(&env), &rel, "promote", &requester).await;
    let (s, b) = c.act(&id(&d), "cancel", &other).await;
    refused(s, &b, "dbt:policy:manage");
    assert!(b["error"].as_str().unwrap().contains("requested"), "{b}");
}

// ── promotion policy ────────────────────────────────────────────────────────

#[tokio::test]
async fn new_environments_start_with_the_default_policy() {
    let c = setup().await;
    let prod = c.env("prod", "production").await;
    assert_eq!(prod["promotion_policy"]["mode"], "manual");
    assert_eq!(prod["promotion_policy"]["required_approvals"], 1);
    assert_eq!(prod["promotion_policy"]["allow_self_approval"], false);
    assert!(prod["release_id"].is_null());
    // `production` by name, even for a staging-typed environment.
    let named = c.env("production", "staging").await;
    assert_eq!(named["promotion_policy"]["mode"], "manual");
    assert_eq!(named["promotion_policy"]["required_approvals"], 1);
    let dev = c.env("qa", "staging").await;
    assert_eq!(dev["promotion_policy"]["mode"], "auto");
    assert_eq!(dev["promotion_policy"]["required_approvals"], 0);
    assert!(dev["promotion_policy"]["source_env"].is_null());
}

#[tokio::test]
async fn a_new_staging_environment_follows_dev() {
    let c = setup().await;
    // No dev yet: auto has no source and does nothing.
    let lonely = c.env("staging", "staging").await;
    assert_eq!(lonely["promotion_policy"]["mode"], "auto");
    assert!(lonely["promotion_policy"]["source_env"].is_null());
    let (s, _) = c
        .call(
            "DELETE",
            &format!("/environments/{}", id(&lonely)),
            &c.admin,
            json!({}),
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let dev = c.env("dev", "staging").await;
    assert!(dev["promotion_policy"]["source_env"].is_null());
    let staging = c.env("staging", "staging").await;
    assert_eq!(staging["promotion_policy"]["mode"], "auto");
    assert_eq!(staging["promotion_policy"]["source_env"], json!(id(&dev)));
    // Production stays manual with no source; other names have no default source.
    let prod = c.env("prod", "production").await;
    assert!(prod["promotion_policy"]["source_env"].is_null());
    let qa = c.env("qa", "staging").await;
    assert!(qa["promotion_policy"]["source_env"].is_null());
    // Another project's dev is never picked.
    let other = project_in(&c.fx, &c.admin, "Other").await;
    let (s, e) =
        c.fx.send_json(
            "POST",
            &format!("/projects/{other}/environments"),
            Some(&c.admin),
            true,
            &json!({"name": "staging", "deployment_type": "staging",
                    "target_catalog": "analytics", "target_schema": "s"})
            .to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{e}");
    assert!(e["promotion_policy"]["source_env"].is_null());
    // And it works: a release deployed to dev flows into staging.
    let r1 = c.release('a').await;
    let (s, d) = c.deploy(&id(&dev), &r1, "promote", &c.admin).await;
    assert_eq!(s, StatusCode::CREATED, "{d}");
    assert_eq!(c.get_env(&id(&staging)).await["release_id"], json!(r1));
}

#[tokio::test]
async fn the_migration_backfills_existing_environments() {
    let c = setup().await;
    // Environments as they were before 0265: the column default, set by hand.
    let mk = |name: &'static str, kind: &'static str, project: Uuid| {
        let pool = c.fx.db.pool.clone();
        async move {
            sqlx::query_scalar::<_, Uuid>(
                "INSERT INTO dbt.environments (project_id, name, deployment_type, git_ref, \
                 target_catalog, target_schema, dbt_version, run_as_principal) \
                 VALUES ($1, $2, $3, '', 'c', 's', '1.9', 'svc') RETURNING id",
            )
            .bind(project)
            .bind(name)
            .bind(kind)
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };
    let other = project_in(&c.fx, &c.admin, "Legacy").await;
    let dev = mk("dev", "staging", c.project).await;
    let staging = mk("staging", "staging", c.project).await;
    let prod = mk("prod", "production", c.project).await;
    let long = mk("production", "staging", c.project).await;
    let typed = mk("live", "production", other).await;
    let qa = mk("qa", "staging", c.project).await;
    let lonely = mk("staging", "staging", other).await;
    sqlx::query(
        "UPDATE dbt.environments SET promotion_policy = \
         '{\"mode\":\"manual\",\"source_env\":null,\"required_approvals\":0,\
         \"allow_self_approval\":false,\"wait_minutes\":0,\"freeze_windows\":[]}'::jsonb \
         WHERE project_id IN ($1, $2)",
    )
    .bind(c.project)
    .bind(other)
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    // Run the backfill statements of the migration file itself. They touch every environment of
    // the database, so they run in a transaction that is rolled back: other tests never see it.
    let file = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../migrations/0265_dbt_release_deploy.sql"
    ))
    .unwrap();
    let from = file.find("-- Existing environments").unwrap();
    let to = file.find("-- The release a run executed").unwrap();
    let mut tx = c.fx.db.pool.begin().await.unwrap();
    // The backfill updates every environment row of the database while the other tests of this
    // binary insert and update their own, in another row order: that deadlocks (40P01). Taking
    // the table lock first queues the writers behind this transaction instead.
    sqlx::query("LOCK TABLE dbt.environments IN SHARE ROW EXCLUSIVE MODE")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(file[from..to].to_string()))
        .execute(&mut *tx)
        .await
        .unwrap();
    let mut seen = std::collections::HashMap::new();
    for e in [dev, staging, prod, long, typed, qa, lonely] {
        let v: Value =
            sqlx::query_scalar("SELECT promotion_policy FROM dbt.environments WHERE id = $1")
                .bind(e)
                .fetch_one(&mut *tx)
                .await
                .unwrap();
        seen.insert(e, v);
    }
    tx.rollback().await.unwrap();
    let get = |id: Uuid| {
        let v = seen[&id].clone();
        async move { v }
    };
    for e in [prod, long, typed] {
        let p = get(e).await;
        assert_eq!(
            (p["mode"].as_str(), p["required_approvals"].as_i64()),
            (Some("manual"), Some(1)),
            "{p}"
        );
        assert!(p["source_env"].is_null());
        assert_eq!(p["allow_self_approval"], false);
    }
    for e in [dev, qa, lonely] {
        let p = get(e).await;
        assert_eq!(
            (p["mode"].as_str(), p["required_approvals"].as_i64()),
            (Some("auto"), Some(0)),
            "{p}"
        );
        assert!(p["source_env"].is_null(), "{p}");
    }
    let p = get(staging).await;
    assert_eq!(
        (p["mode"].as_str(), p["required_approvals"].as_i64()),
        (Some("auto"), Some(0))
    );
    assert_eq!(p["source_env"], json!(dev.to_string()));
}

#[tokio::test]
async fn policy_update_validates_persists_and_audits() {
    let c = setup().await;
    let env = id(&c.env("staging", "staging").await);
    let other = id(&c.env("qa", "staging").await);
    actions(&c.fx).await;
    let mut bad: Vec<Value> = Vec::new();
    let mut p = pol("manual", 0);
    p["allow_self_approval"] = json!(true);
    bad.push(p);
    bad.push(pol("manual", 4));
    bad.push(pol("manual", -1));
    let mut p = pol("manual", 0);
    p["wait_minutes"] = json!(-5);
    bad.push(p);
    for (cron, dur, tz) in [
        ("not a cron", 60, "UTC"),
        ("0 17 * * 5", 0, "UTC"),
        ("0 17 * * 5", 60, "Nowhere/Land"),
    ] {
        let mut p = pol("manual", 0);
        p["freeze_windows"] = json!([{"cron": cron, "duration_minutes": dur, "tz": tz}]);
        bad.push(p);
    }
    let mut p = pol("auto", 0);
    p["source_env"] = json!(env);
    bad.push(p); // itself
    let mut p = pol("auto", 0);
    p["source_env"] = json!(Uuid::new_v4());
    bad.push(p); // not of this project
    for p in bad {
        let (s, b) = c.policy(&env, p.clone()).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{p} -> {b}");
    }
    assert!(actions(&c.fx).await.is_empty());

    let mut ok = pol("auto", 2);
    ok["source_env"] = json!(other);
    ok["wait_minutes"] = json!(15);
    ok["freeze_windows"] =
        json!([{"cron": "0 17 * * 5", "duration_minutes": 3600, "tz": "Asia/Ho_Chi_Minh"}]);
    let (s, e) = c.policy(&env, ok.clone()).await;
    assert_eq!(s, StatusCode::OK, "{e}");
    assert_eq!(e["promotion_policy"], ok);
    assert_eq!(c.get_env(&env).await["promotion_policy"], ok);
    assert_eq!(actions(&c.fx).await, ["dbt_environment:policy_update"]);
    let (s, _) = c
        .policy(&Uuid::new_v4().to_string(), pol("manual", 0))
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

// ── deployments ─────────────────────────────────────────────────────────────

#[tokio::test]
async fn manual_promotion_waits_for_an_approval_from_someone_else() {
    let c = setup().await;
    let prod = id(&c.env("prod", "production").await);
    let (r1, r2) = (c.release('a').await, c.release('b').await);
    let approver = c.fx.member("ws_admin").await;
    actions(&c.fx).await;

    let (s, d) = c.deploy(&prod, &r1, "promote", &c.admin).await;
    assert_eq!(s, StatusCode::CREATED, "{d}");
    assert_eq!(d["status"], "pending_approval");
    assert_eq!(d["kind"], "promote");
    assert_eq!(d["required_approvals"], 1);
    assert_eq!(d["note"], "go");
    assert!(d["from_release_id"].is_null());
    assert_eq!(d["timeline"]["requested_by"], json!(c.admin.id));
    let dep = id(&d);
    assert!(c.get_env(&prod).await["release_id"].is_null());

    // One open deployment per environment.
    let (s, b) = c.deploy(&prod, &r2, "promote", &approver).await;
    assert_eq!(
        (s, b["code"].as_str()),
        (StatusCode::CONFLICT, Some("deploy_in_progress"))
    );

    // The requester cannot approve their own.
    let (s, b) = c.act(&dep, "approve", &c.admin).await;
    assert_eq!(
        (s, b["code"].as_str()),
        (StatusCode::FORBIDDEN, Some("self_approval"))
    );
    assert_eq!(c.dep(&dep).await["status"], "pending_approval");

    // Someone else can; the release goes live.
    let (s, d) = c.act(&dep, "approve", &approver).await;
    assert_eq!(s, StatusCode::OK, "{d}");
    assert_eq!(d["status"], "active");
    assert!(d["timeline"]["started_at"].is_string() && d["timeline"]["finished_at"].is_string());
    assert_eq!(d["timeline"]["approvals"][0]["user"], json!(approver.id));
    assert_eq!(d["timeline"]["approvals"][0]["decision"], "approve");
    assert_eq!(c.get_env(&prod).await["release_id"], json!(r1));
    let (_, rel) = c
        .call("GET", &format!("/releases/{r1}"), &c.admin, json!({}))
        .await;
    assert_eq!(rel["running_in"][0]["name"], "prod");
    // Done: approving again is a conflict.
    let (s, _) = c.act(&dep, "approve", &approver).await;
    assert_eq!(s, StatusCode::CONFLICT);

    // The next release supersedes the first; the same release again is refused.
    let (s, d2) = c.deploy(&prod, &r2, "promote", &c.admin).await;
    assert_eq!(s, StatusCode::CREATED, "{d2}");
    assert_eq!(d2["from_release_id"], json!(r1));
    c.act(&id(&d2), "approve", &approver).await;
    assert_eq!(c.dep(&dep).await["status"], "superseded");
    assert_eq!(c.dep(&id(&d2)).await["status"], "active");
    assert_eq!(c.get_env(&prod).await["release_id"], json!(r2));
    let (s, _) = c.deploy(&prod, &r2, "promote", &c.admin).await;
    assert_eq!(s, StatusCode::CONFLICT);

    let got = actions(&c.fx).await;
    for a in [
        "dbt_deployment:request",
        "dbt_deployment:approve",
        "dbt_deployment:activate",
    ] {
        assert!(got.contains(&a.to_string()), "{a} in {got:?}");
    }
}

#[tokio::test]
async fn the_author_of_the_commit_cannot_approve_it_either() {
    let c = setup().await;
    let prod = id(&c.env("prod", "production").await);
    let author = c.fx.member("ws_admin").await;
    let other = c.fx.member("ws_admin").await;
    set_author(&sha('2'), &author.email.to_uppercase());
    let r1 = c.release('2').await;
    let (_, d) = c.deploy(&prod, &r1, "promote", &c.admin).await;
    let (s, b) = c.act(&id(&d), "approve", &author).await;
    assert_eq!(
        (s, b["code"].as_str()),
        (StatusCode::FORBIDDEN, Some("self_approval"))
    );
    let (s, d) = c.act(&id(&d), "approve", &other).await;
    assert_eq!((s, d["status"].as_str()), (StatusCode::OK, Some("active")));
}

#[tokio::test]
async fn self_approval_works_only_when_the_policy_allows_it() {
    let c = setup().await;
    let prod = id(&c.env("prod", "production").await);
    let r1 = c.release('a').await;
    // The API cannot switch it on …
    let mut p = pol("manual", 1);
    p["allow_self_approval"] = json!(true);
    assert_eq!(c.policy(&prod, p).await.0, StatusCode::BAD_REQUEST);
    // … a database-level setting is honoured.
    c.sql_policy(&prod, "allow_self_approval", json!(true))
        .await;
    let (_, d) = c.deploy(&prod, &r1, "promote", &c.admin).await;
    let (s, d) = c.act(&id(&d), "approve", &c.admin).await;
    assert_eq!((s, d["status"].as_str()), (StatusCode::OK, Some("active")));
}

#[tokio::test]
async fn several_approvals_are_all_needed_and_each_person_counts_once() {
    let c = setup().await;
    let prod = id(&c.env("prod", "production").await);
    assert_eq!(c.policy(&prod, pol("manual", 2)).await.0, StatusCode::OK);
    let (b, d3) = (c.fx.member("ws_admin").await, c.fx.member("ws_admin").await);
    let r1 = c.release('a').await;
    let (_, d) = c.deploy(&prod, &r1, "promote", &c.admin).await;
    let dep = id(&d);
    assert_eq!(d["required_approvals"], 2);
    let (s, d) = c.act(&dep, "approve", &b).await;
    assert_eq!(
        (s, d["status"].as_str()),
        (StatusCode::OK, Some("pending_approval"))
    );
    let (s, _) = c.act(&dep, "approve", &b).await;
    assert_eq!(s, StatusCode::CONFLICT);
    assert_eq!(c.dep(&dep).await["status"], "pending_approval");
    let (s, d) = c.act(&dep, "approve", &d3).await;
    assert_eq!((s, d["status"].as_str()), (StatusCode::OK, Some("active")));
    assert_eq!(d["timeline"]["approvals"].as_array().unwrap().len(), 2);
    // A later policy change does not move the bar of a deployment already requested.
}

#[tokio::test]
async fn reject_and_cancel() {
    let c = setup().await;
    let prod = id(&c.env("prod", "production").await);
    let (r1, r2) = (c.release('a').await, c.release('b').await);
    let other = c.fx.member("ws_admin").await;
    actions(&c.fx).await;

    let (_, d) = c.deploy(&prod, &r1, "promote", &c.admin).await;
    let dep = id(&d);
    let (s, d) = c.act(&dep, "reject", &other).await;
    assert_eq!(
        (s, d["status"].as_str()),
        (StatusCode::OK, Some("rejected"))
    );
    assert_eq!(d["timeline"]["approvals"][0]["decision"], "reject");
    assert_eq!(d["timeline"]["approvals"][0]["reason"], "not now");
    assert!(d["timeline"]["finished_at"].is_string());
    assert!(c.get_env(&prod).await["release_id"].is_null());
    for what in ["approve", "reject", "cancel"] {
        let (s, _) = c.act(&dep, what, &c.admin).await;
        assert_eq!(s, StatusCode::CONFLICT, "{what} after reject");
    }
    // An empty reason is refused.
    let (_, d) = c.deploy(&prod, &r1, "promote", &c.admin).await;
    let (s, _) = c
        .call(
            "POST",
            &format!("/deployments/{}/reject", id(&d)),
            &other,
            json!({"reason": "  "}),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    // The requester cancels, and the environment is free again.
    let dep = id(&d);
    let (s, d) = c.act(&dep, "cancel", &c.admin).await;
    assert_eq!(
        (s, d["status"].as_str()),
        (StatusCode::OK, Some("cancelled"))
    );
    let (s, d) = c.deploy(&prod, &r2, "promote", &c.admin).await;
    assert_eq!(s, StatusCode::CREATED, "{d}");
    let (s, _) = c.act(&Uuid::new_v4().to_string(), "cancel", &c.admin).await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    let got = actions(&c.fx).await;
    for a in ["dbt_deployment:reject", "dbt_deployment:cancel"] {
        assert!(got.contains(&a.to_string()), "{a} in {got:?}");
    }
}

#[tokio::test]
async fn only_someone_who_could_approve_may_reject() {
    let c = setup().await;
    let prod = id(&c.env("prod", "production").await);
    let author = c.fx.member("dbt_deployer").await;
    let other = c.fx.member("dbt_deployer").await;
    let no_deploy = c.fx.member("dbt_policy_manager").await;
    set_author(&sha('3'), &author.email);
    let r1 = c.release('3').await;
    let requester = c.fx.member("dbt_deployer").await;
    let (s, d) = c.deploy(&prod, &r1, "promote", &requester).await;
    assert_eq!(s, StatusCode::CREATED, "{d}");
    let dep = id(&d);
    // The requester and the author of the commits are refused, the deployment stays open.
    for who in [&requester, &author] {
        let (s, b) = c.act(&dep, "reject", who).await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("self_approval"))
        );
    }
    // Without `dbt:deploy` there is no rejecting, whatever else the caller manages.
    let (s, _) = c.act(&dep, "reject", &no_deploy).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    assert_eq!(c.dep(&dep).await["status"], "pending_approval");
    let (s, d) = c.act(&dep, "reject", &other).await;
    assert_eq!(
        (s, d["status"].as_str()),
        (StatusCode::OK, Some("rejected"))
    );
}

#[tokio::test]
async fn only_the_requester_or_a_policy_manager_may_cancel() {
    let c = setup().await;
    let prod = id(&c.env("prod", "production").await);
    let r1 = c.release('a').await;
    let requester = c.fx.member("dbt_deployer").await;
    let other_deployer = c.fx.member("dbt_deployer").await;
    let manager = c.fx.member("dbt_policy_manager").await;
    let viewer = c.fx.member("ws_viewer").await;
    let mut dep = String::new();
    for round in 0..3 {
        let (s, d) = c.deploy(&prod, &r1, "promote", &requester).await;
        assert_eq!(s, StatusCode::CREATED, "round {round}: {d}");
        dep = id(&d);
        if round == 0 {
            // Another deployer who does not manage the policy, and a viewer: refused.
            for who in [&other_deployer, &viewer] {
                let (s, _) = c.act(&dep, "cancel", who).await;
                assert_eq!(s, StatusCode::FORBIDDEN);
            }
            assert_eq!(c.dep(&dep).await["status"], "pending_approval");
            // The requester may.
            let (s, d) = c.act(&dep, "cancel", &requester).await;
            assert_eq!(
                (s, d["status"].as_str()),
                (StatusCode::OK, Some("cancelled"))
            );
        } else if round == 1 {
            // A policy manager may, without holding `dbt:deploy`.
            let (s, d) = c.act(&dep, "cancel", &manager).await;
            assert_eq!(
                (s, d["status"].as_str()),
                (StatusCode::OK, Some("cancelled")),
                "{d}"
            );
        }
    }
    // A workspace admin (who holds both) is a policy manager too.
    let (s, d) = c.act(&dep, "cancel", &c.admin).await;
    assert_eq!(
        (s, d["status"].as_str()),
        (StatusCode::OK, Some("cancelled"))
    );
}

#[tokio::test]
async fn freeze_window_blocks_promotion_but_not_rollback() {
    let c = setup().await;
    let env = id(&c.env("staging", "staging").await);
    let (r1, r2, r3) = (
        c.release('a').await,
        c.release('b').await,
        c.release('c').await,
    );
    for r in [&r1, &r2] {
        let (s, d) = c.deploy(&env, r, "promote", &c.admin).await;
        assert_eq!(
            (s, d["status"].as_str()),
            (StatusCode::CREATED, Some("active")),
            "{d}"
        );
    }
    // A window that is always open.
    let mut p = pol("manual", 0);
    p["freeze_windows"] = json!([{"cron": "* * * * *", "duration_minutes": 120, "tz": "UTC"}]);
    assert_eq!(c.policy(&env, p).await.0, StatusCode::OK);
    let (s, b) = c.deploy(&env, &r3, "promote", &c.admin).await;
    assert_eq!(
        (s, b["code"].as_str()),
        (StatusCode::LOCKED, Some("freeze_window"))
    );

    // Rollback goes through, with no approval, and the environment runs r1 again.
    let (s, d) = c.deploy(&env, &r1, "rollback", &c.admin).await;
    assert_eq!(s, StatusCode::CREATED, "{d}");
    assert_eq!(d["kind"], "rollback");
    assert_eq!(d["status"], "active");
    assert_eq!(d["required_approvals"], 0);
    assert_eq!(d["from_release_id"], json!(r2));
    assert_eq!(c.get_env(&env).await["release_id"], json!(r1));
    assert!(actions(&c.fx)
        .await
        .contains(&"dbt_deployment:rollback".to_string()));
}

#[tokio::test]
async fn a_window_that_is_not_open_does_not_block() {
    let c = setup().await;
    let env = id(&c.env("staging", "staging").await);
    let r1 = c.release('a').await;
    // Opens once a year on 31 Dec for one minute: not now unless the test runs then.
    let mut p = pol("manual", 0);
    p["freeze_windows"] = json!([{"cron": "59 23 31 12 *", "duration_minutes": 1, "tz": "UTC"}]);
    assert_eq!(c.policy(&env, p).await.0, StatusCode::OK);
    let now = chrono::Utc::now();
    if now.format("%m-%d %H:%M").to_string() != "12-31 23:59" {
        let (s, d) = c.deploy(&env, &r1, "promote", &c.admin).await;
        assert_eq!(s, StatusCode::CREATED, "{d}");
    }
}

#[tokio::test]
async fn rollback_only_to_a_release_the_environment_ran() {
    let c = setup().await;
    let env = id(&c.env("staging", "staging").await);
    let other = id(&c.env("qa", "staging").await);
    let (r1, r2, r3) = (
        c.release('a').await,
        c.release('b').await,
        c.release('c').await,
    );
    c.deploy(&env, &r1, "promote", &c.admin).await;
    c.deploy(&env, &r2, "promote", &c.admin).await;
    // Never ran here.
    let (s, _) = c.deploy(&env, &r3, "rollback", &c.admin).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    // Ran in another environment only.
    c.deploy(&other, &r3, "promote", &c.admin).await;
    let (s, _) = c.deploy(&env, &r3, "rollback", &c.admin).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    // Already the current one.
    let (s, _) = c.deploy(&env, &r2, "rollback", &c.admin).await;
    assert_eq!(s, StatusCode::CONFLICT);
    // Unknown release / environment.
    let (s, _) = c
        .deploy(&env, &Uuid::new_v4().to_string(), "rollback", &c.admin)
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _) = c
        .deploy(&Uuid::new_v4().to_string(), &r1, "promote", &c.admin)
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    // r1 is fine, and it supersedes r2.
    let (s, d) = c.deploy(&env, &r1, "rollback", &c.admin).await;
    assert_eq!(
        (s, d["status"].as_str()),
        (StatusCode::CREATED, Some("active")),
        "{d}"
    );
}

#[tokio::test]
async fn a_rollback_does_not_wait_for_approvals_or_the_wait() {
    let c = setup().await;
    let prod = id(&c.env("prod", "production").await);
    let approver = c.fx.member("ws_admin").await;
    let (r1, r2) = (c.release('a').await, c.release('b').await);
    for r in [&r1, &r2] {
        let (_, d) = c.deploy(&prod, r, "promote", &c.admin).await;
        c.act(&id(&d), "approve", &approver).await;
    }
    let mut p = pol("manual", 1);
    p["wait_minutes"] = json!(30);
    assert_eq!(c.policy(&prod, p).await.0, StatusCode::OK);
    let (s, d) = c.deploy(&prod, &r1, "rollback", &c.admin).await;
    assert_eq!(
        (s, d["status"].as_str()),
        (StatusCode::CREATED, Some("active")),
        "{d}"
    );
}

#[tokio::test]
async fn wait_minutes_delays_activation_until_due() {
    let c = setup().await;
    let env = id(&c.env("staging", "staging").await);
    let r1 = c.release('a').await;
    let mut p = pol("manual", 0);
    p["wait_minutes"] = json!(10);
    assert_eq!(c.policy(&env, p).await.0, StatusCode::OK);
    let (s, d) = c.deploy(&env, &r1, "promote", &c.admin).await;
    assert_eq!(
        (s, d["status"].as_str()),
        (StatusCode::CREATED, Some("approved")),
        "{d}"
    );
    let dep = id(&d);
    assert_eq!(c.dep(&dep).await["status"], "approved");
    assert!(c.get_env(&env).await["release_id"].is_null());
    // It still holds the environment.
    let r2 = c.release('b').await;
    let (s, b) = c.deploy(&env, &r2, "promote", &c.admin).await;
    assert_eq!(
        (s, b["code"].as_str()),
        (StatusCode::CONFLICT, Some("deploy_in_progress"))
    );
    // Time passes: the next read activates it.
    sqlx::query(
        "UPDATE dbt.deployments SET activate_at = now() - interval '1 minute' WHERE id = $1::uuid",
    )
    .bind(&dep)
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    actions(&c.fx).await;
    let reader = c.fx.member("ws_admin").await;
    let (s, d) = c
        .call("GET", &format!("/deployments/{dep}"), &reader, json!({}))
        .await;
    assert_eq!(s, StatusCode::OK, "{d}");
    assert_eq!(d["status"], "active");
    assert_eq!(c.get_env(&env).await["release_id"], json!(r1));
    // The activation was nobody's request: the audit line names the system, not the reader.
    let activations: Vec<_> = c
        .fx
        .drain_audit()
        .await
        .into_iter()
        .filter(|e| {
            matches!(e, AuditEvent::Mutation { action, .. } if action == "dbt_deployment:activate")
        })
        .collect();
    assert_eq!(activations.len(), 1, "{activations:?}");
    match &activations[0] {
        AuditEvent::Mutation { actor, .. } => assert!(actor.is_none(), "{actor:?}"),
        _ => unreachable!(),
    }
}

#[tokio::test]
async fn the_history_is_pruned_without_a_launcher_through_the_maintenance_loop() {
    let c = setup().await;
    let env = id(&c.env("staging", "staging").await);
    for (name, days) in [("old", 400), ("fresh", 1)] {
        sqlx::query(
            "INSERT INTO dbt.run_models (run_id, unique_id, project_id, environment_id, name, \
             resource_type, status, finished_at) \
             VALUES (gen_random_uuid(), $4, $1, $2::uuid, $4, 'model', 'success', \
             now() - make_interval(days => $3))",
        )
        .bind(c.project)
        .bind(&env)
        .bind(days)
        .bind(format!("model.shop.{name}"))
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    }
    // The default executor is none: the loop must still prune what is past its retention.
    let (runner, _audit) = c.fx.runner_without_launcher();
    runner.spawn_maintenance(std::time::Duration::from_millis(50));
    let mut left: Vec<String> = vec![];
    for _ in 0..100 {
        left = sqlx::query_scalar("SELECT name FROM dbt.run_models WHERE project_id = $1")
            .bind(c.project)
            .fetch_all(&c.fx.db.pool)
            .await
            .unwrap();
        if left == ["model.shop.fresh"] {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(
        left,
        ["model.shop.fresh"],
        "the 400-day-old row is pruned, the new one stays"
    );
}

#[tokio::test]
async fn a_wait_elapses_without_a_launcher_through_the_maintenance_loop() {
    let c = setup().await;
    let env = id(&c.env("staging", "staging").await);
    let r1 = c.release('a').await;
    let mut p = pol("manual", 0);
    p["wait_minutes"] = json!(10);
    assert_eq!(c.policy(&env, p).await.0, StatusCode::OK);
    let (_, d) = c.deploy(&env, &r1, "promote", &c.admin).await;
    let dep = id(&d);
    sqlx::query(
        "UPDATE dbt.deployments SET activate_at = now() - interval '1 minute' WHERE id = $1::uuid",
    )
    .bind(&dep)
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    // Nobody reads it: only the loop of a runner with no launcher can settle it.
    let (runner, mut audit) = c.fx.runner_without_launcher();
    runner.spawn_maintenance(std::time::Duration::from_millis(50));
    let mut status = String::new();
    for _ in 0..100 {
        status = sqlx::query_scalar("SELECT status FROM dbt.deployments WHERE id = $1::uuid")
            .bind(&dep)
            .fetch_one(&c.fx.db.pool)
            .await
            .unwrap();
        if status == "active" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(status, "active");
    match audit.recv().await {
        Some(AuditEvent::Mutation { action, actor, .. }) => {
            assert_eq!(action, "dbt_deployment:activate");
            assert!(actor.is_none());
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn the_wait_starts_when_the_last_approval_lands() {
    let c = setup().await;
    let prod = id(&c.env("prod", "production").await);
    let mut p = pol("manual", 1);
    p["wait_minutes"] = json!(10);
    c.policy(&prod, p).await;
    let approver = c.fx.member("ws_admin").await;
    let r1 = c.release('a').await;
    let (_, d) = c.deploy(&prod, &r1, "promote", &c.admin).await;
    let (s, d) = c.act(&id(&d), "approve", &approver).await;
    assert_eq!(
        (s, d["status"].as_str()),
        (StatusCode::OK, Some("approved")),
        "{d}"
    );
    // Approved but not yet running: it can still be cancelled, and says when it activates.
    assert_eq!(d["viewer_can"]["cancel"], true);
    assert!(d["activates_at"].is_string(), "{d}");
    // The maintenance entry point settles it too.
    // Only this test's deployment: the table is shared with every test running beside it.
    sqlx::query(
        "UPDATE dbt.deployments SET activate_at = now() - interval '1 second' \
         WHERE id = $1::uuid",
    )
    .bind(id(&d))
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    let repo = egret_dbt::ReleaseRepo::new(c.fx.db.clone());
    let done = repo.settle_due(Some(c.fx.ws.0), None).await.unwrap();
    assert!(done
        .iter()
        .any(|(_, n)| n.action == "dbt_deployment:activate"));
    assert_eq!(c.get_env(&prod).await["release_id"], json!(r1));
}

// ── auto promotion ──────────────────────────────────────────────────────────

#[tokio::test]
async fn auto_policy_follows_its_source_environment_down_the_chain() {
    let c = setup().await;
    let dev = id(&c.env("dev", "staging").await);
    let qa = id(&c.env("qa", "staging").await);
    let uat = id(&c.env("uat", "staging").await);
    for (env, src) in [(&qa, &dev), (&uat, &qa)] {
        let mut p = pol("auto", 0);
        p["source_env"] = json!(src);
        assert_eq!(c.policy(env, p).await.0, StatusCode::OK);
    }
    let (r1, r2) = (c.release('a').await, c.release('b').await);
    actions(&c.fx).await;
    let (s, d) = c.deploy(&dev, &r1, "promote", &c.admin).await;
    assert_eq!(
        (s, d["status"].as_str()),
        (StatusCode::CREATED, Some("active")),
        "{d}"
    );
    for env in [&qa, &uat] {
        assert_eq!(c.get_env(env).await["release_id"], json!(r1), "{env}");
    }
    // The automatic ones have no requester and say where they came from.
    let (_, page) = c
        .call(
            "GET",
            &format!("/deployments?environment={uat}"),
            &c.admin,
            json!({}),
        )
        .await;
    let auto = c.dep(page["items"][0]["id"].as_str().unwrap()).await;
    assert!(auto["timeline"]["requested_by"].is_null(), "{auto}");
    assert_eq!(auto["note"], "auto-promote");
    assert_eq!(auto["status"], "active");
    // A new release moves the whole chain, and the old deployments are superseded.
    c.deploy(&dev, &r2, "promote", &c.admin).await;
    for env in [&qa, &uat] {
        assert_eq!(c.get_env(env).await["release_id"], json!(r2));
    }
    let (_, sup) = c
        .call(
            "GET",
            &format!("/deployments?environment={qa}&status=superseded"),
            &c.admin,
            json!({}),
        )
        .await;
    assert_eq!(sup["items"].as_array().unwrap().len(), 1);
    assert!(actions(&c.fx).await.len() >= 6);
}

#[tokio::test]
async fn setting_an_auto_policy_catches_up_with_the_source() {
    let c = setup().await;
    let dev = id(&c.env("dev", "staging").await);
    let qa = id(&c.env("qa", "staging").await);
    let r1 = c.release('a').await;
    c.deploy(&dev, &r1, "promote", &c.admin).await;
    assert!(c.get_env(&qa).await["release_id"].is_null());
    let mut p = pol("auto", 0);
    p["source_env"] = json!(dev);
    c.policy(&qa, p).await;
    assert_eq!(c.get_env(&qa).await["release_id"], json!(r1));
}

#[tokio::test]
async fn an_auto_promotion_into_a_guarded_environment_waits_for_approval() {
    let c = setup().await;
    let dev = id(&c.env("dev", "staging").await);
    let qa = id(&c.env("qa", "staging").await);
    let mut p = pol("auto", 1);
    p["source_env"] = json!(dev);
    c.policy(&qa, p).await;
    let r1 = c.release('a').await;
    c.deploy(&dev, &r1, "promote", &c.admin).await;
    let (_, page) = c
        .call(
            "GET",
            &format!("/deployments?environment={qa}"),
            &c.admin,
            json!({}),
        )
        .await;
    assert_eq!(page["items"][0]["status"], "pending_approval");
    assert!(c.get_env(&qa).await["release_id"].is_null());
    // The requester is nobody, so even the admin who deployed to dev may approve it.
    let (s, d) = c
        .act(
            page["items"][0]["id"].as_str().unwrap(),
            "approve",
            &c.admin,
        )
        .await;
    assert_eq!(
        (s, d["status"].as_str()),
        (StatusCode::OK, Some("active")),
        "{d}"
    );
}

#[tokio::test]
async fn an_auto_promotion_that_cannot_start_is_skipped_not_failed() {
    let c = setup().await;
    let dev = id(&c.env("dev", "staging").await);
    let qa = id(&c.env("qa", "staging").await);
    let mut p = pol("auto", 0);
    p["source_env"] = json!(dev);
    p["freeze_windows"] = json!([{"cron": "* * * * *", "duration_minutes": 60, "tz": "UTC"}]);
    c.policy(&qa, p).await;
    let r1 = c.release('a').await;
    let (s, d) = c.deploy(&dev, &r1, "promote", &c.admin).await;
    assert_eq!(
        (s, d["status"].as_str()),
        (StatusCode::CREATED, Some("active")),
        "{d}"
    );
    assert!(c.get_env(&qa).await["release_id"].is_null());
    let (_, page) = c
        .call(
            "GET",
            &format!("/deployments?environment={qa}"),
            &c.admin,
            json!({}),
        )
        .await;
    assert_eq!(page["items"], json!([]));
}

// ── lists and the inbox ─────────────────────────────────────────────────────

#[tokio::test]
async fn deployment_list_filters_and_pages() {
    let c = setup().await;
    let env = id(&c.env("staging", "staging").await);
    let other = id(&c.env("qa", "staging").await);
    let rels = [
        c.release('a').await,
        c.release('b').await,
        c.release('c').await,
    ];
    for r in &rels {
        c.deploy(&env, r, "promote", &c.admin).await;
    }
    c.deploy(&other, &rels[0], "promote", &c.admin).await;
    let (_, all) = c.call("GET", "/deployments", &c.admin, json!({})).await;
    assert_eq!(all["items"].as_array().unwrap().len(), 4);
    let (_, one) = c
        .call(
            "GET",
            &format!("/deployments?environment={env}"),
            &c.admin,
            json!({}),
        )
        .await;
    assert_eq!(one["items"].as_array().unwrap().len(), 3);
    assert_eq!(
        one["items"][0]["release_id"],
        json!(rels[2]),
        "newest first"
    );
    let (_, st) = c
        .call(
            "GET",
            &format!("/deployments?environment={env}&status=active&status=superseded"),
            &c.admin,
            json!({}),
        )
        .await;
    assert_eq!(st["items"].as_array().unwrap().len(), 3);
    let (_, st) = c
        .call("GET", "/deployments?status=active", &c.admin, json!({}))
        .await;
    assert_eq!(st["items"].as_array().unwrap().len(), 2);
    // Paging.
    let mut seen = Vec::new();
    let mut cursor = String::new();
    loop {
        let (s, page) = c
            .call(
                "GET",
                &format!("/deployments?limit=3{cursor}"),
                &c.admin,
                json!({}),
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{page}");
        seen.extend(page["items"].as_array().unwrap().iter().map(id));
        match page["next_cursor"].as_str() {
            Some(n) => cursor = format!("&cursor={n}"),
            None => break,
        }
    }
    assert_eq!(seen.len(), 4);
    seen.sort();
    seen.dedup();
    assert_eq!(seen.len(), 4);
    for q in ["status=nope", "environment=x", "limit=x", "cursor=1_x"] {
        let (s, _) = c
            .call("GET", &format!("/deployments?{q}"), &c.admin, json!({}))
            .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{q}");
    }
}

/// The routes of the frontend's `dbt/*` area that an inbox link may point at (`PipelinesRoutes.tsx`).
const FRONTEND_DBT_ROUTES: &[&str] = &[
    "deploy/:projectId/deployments/:depId",
    "runs/:projectId/:runId",
    "changes/:projectId/:n",
    "projects/:projectId",
];

/// `href` must be `/pipelines/{slug}/<path>` with `<path>` matching exactly one frontend route.
/// When `PipelinesRoutes.tsx` already declares the deploy routes, the table above must be in it too, so
/// the test proves the href against the real route file once the UI is on this branch.
fn assert_frontend_route(href: &str, slug: &str) {
    let rest = href
        .strip_prefix(&format!("/pipelines/{slug}/"))
        .unwrap_or_else(|| panic!("{href} is not under /pipelines/{slug}/"));
    let segs: Vec<&str> = rest.split('/').collect();
    let matches = |route: &str| {
        let r: Vec<&str> = route.split('/').collect();
        r.len() == segs.len()
            && r.iter()
                .zip(&segs)
                .all(|(a, b)| a.starts_with(':') || a == b)
    };
    let hits: Vec<_> = FRONTEND_DBT_ROUTES.iter().filter(|r| matches(r)).collect();
    assert_eq!(hits.len(), 1, "{href} matches {hits:?}");
    let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../frontend/src/routes/pipelines/PipelinesRoutes.tsx");
    if let Ok(src) = std::fs::read_to_string(file) {
        if src.contains("deploy/:projectId") {
            assert!(
                src.contains(&format!("path=\"{}\"", hits[0])),
                "PipelinesRoutes.tsx has no route {}",
                hits[0]
            );
        }
    }
}

#[tokio::test]
async fn inbox_lists_what_needs_the_caller() {
    let c = setup().await;
    let prod = id(&c.env("prod", "production").await);
    let approver = c.fx.member("ws_admin").await;
    let r1 = c.release('a').await;
    let (_, d) = c.deploy(&prod, &r1, "promote", &c.admin).await;
    let items = |v: &Value| v["items"].as_array().unwrap().clone();
    let get = |u: &User| {
        let fx = &c.fx;
        let u = u.token.clone();
        async move {
            let who = User {
                token: u,
                id: Uuid::nil(),
                email: String::new(),
            };
            fx.send_json("GET", "/inbox", Some(&who), true, "{}").await
        }
    };
    // The approver sees it; the requester does not (they cannot approve it).
    let (s, mine) = get(&approver).await;
    assert_eq!(s, StatusCode::OK, "{mine}");
    let list = items(&mine);
    assert_eq!(list.len(), 1, "{mine}");
    assert_eq!(list[0]["kind"], "deployment_approval");
    assert_eq!(list[0]["status"], "pending_approval");
    assert_eq!(list[0]["waiting_on"], "0/1 approvals");
    let href = list[0]["href"].as_str().unwrap();
    assert_eq!(
        href,
        format!(
            "/pipelines/{}/deploy/{}/deployments/{}",
            c.fx.slug,
            c.project,
            id(&d)
        )
    );
    assert_frontend_route(href, &c.fx.slug);
    let (_, theirs) = get(&c.admin).await;
    assert!(items(&theirs).is_empty(), "{theirs}");
    // A viewer without the deploy right is not asked to approve.
    let viewer = c.fx.member("ws_viewer").await;
    let (s, v) = get(&viewer).await;
    assert!(
        s == StatusCode::FORBIDDEN || items(&v).is_empty(),
        "{s} {v}"
    );
    // Decided: gone.
    c.act(&id(&d), "approve", &approver).await;
    let (_, after) = get(&approver).await;
    assert!(items(&after).is_empty(), "{after}");

    // Failed runs of the last 7 days, of jobs the caller made.
    let env = id(&c.env("staging", "staging").await);
    let (s, job) = c
        .call(
            "POST",
            "/jobs",
            &c.admin,
            json!({"name": "nightly", "environment_id": env, "steps": ["build"]}),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{job}");
    for (status, age) in [
        ("error", "1 hour"),
        ("timed_out", "2 days"),
        ("error", "9 days"),
        ("success", "1 hour"),
    ] {
        sqlx::query(
            "INSERT INTO dbt.job_runs (project_id, job_id, environment_id, status, finished_at, triggered_kind) \
             VALUES ($1, $2::uuid, $3::uuid, $4, now() - $5::text::interval, 'api')",
        )
        .bind(c.project)
        .bind(id(&job))
        .bind(&env)
        .bind(status)
        .bind(age)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    }
    let (_, mine) = get(&c.admin).await;
    let runs: Vec<Value> = items(&mine)
        .into_iter()
        .filter(|i| i["kind"] == "failed_run")
        .collect();
    assert_eq!(runs.len(), 2, "{mine}");
    assert!(runs
        .iter()
        .all(|r| r["title"].as_str().unwrap().contains("nightly")));
    for r in &runs {
        let href = r["href"].as_str().unwrap();
        assert!(
            href.starts_with(&format!("/pipelines/{}/runs/{}/", c.fx.slug, c.project)),
            "{href}"
        );
        assert_frontend_route(href, &c.fx.slug);
    }
    let (_, other) = get(&approver).await;
    assert!(
        items(&other).iter().all(|i| i["kind"] != "failed_run"),
        "{other}"
    );
    assert!(items(&mine).iter().all(|i| i["kind"] != "change_request"));
}

impl Ctx {
    /// A deployment as `who` sees it; the list row must agree with the detail.
    async fn view(&self, who: &User, dep: String) -> Value {
        let (s, d) = self
            .call("GET", &format!("/deployments/{dep}"), who, json!({}))
            .await;
        assert_eq!(s, StatusCode::OK, "{d}");
        let (s, l) = self.call("GET", "/deployments", who, json!({})).await;
        assert_eq!(s, StatusCode::OK, "{l}");
        let row = l["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["id"] == json!(dep))
            .unwrap()
            .clone();
        assert_eq!(row["viewer_can"], d["viewer_can"]);
        assert_eq!(row["requested_by"], d["requested_by"]);
        assert_eq!(row["activates_at"], d["activates_at"]);
        d
    }
}

// ── review fixes (QA e2e on #1048) ──────────────────────────────────────────

/// A `wait_minutes` environment with one release waiting (`approved`) to activate.
async fn waiting_deployment(c: &Ctx, env: &str, rel: &str, who: &User) -> String {
    let mut p = pol("manual", 0);
    p["wait_minutes"] = json!(30);
    assert_eq!(c.policy(env, p).await.0, StatusCode::OK);
    let (s, d) = c.deploy(env, rel, "promote", who).await;
    assert_eq!(
        (s, d["status"].as_str()),
        (StatusCode::CREATED, Some("approved")),
        "{d}"
    );
    id(&d)
}

#[tokio::test]
async fn an_approved_deployment_waiting_for_its_delay_can_be_cancelled() {
    let c = setup().await;
    let env = id(&c.env("staging", "staging").await);
    let (r1, r2) = (c.release('a').await, c.release('b').await);
    let requester = c.fx.member("dbt_deployer").await;
    let other = c.fx.member("dbt_deployer").await;
    let dep = waiting_deployment(&c, &env, &r1, &requester).await;
    // Not just anyone: the same rule as for `pending_approval`.
    let (s, _) = c.act(&dep, "cancel", &other).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    assert_eq!(c.dep(&dep).await["status"], "approved");
    let (s, d) = c.act(&dep, "cancel", &requester).await;
    assert_eq!(
        (s, d["status"].as_str()),
        (StatusCode::OK, Some("cancelled")),
        "{d}"
    );
    // It never activates, and the environment is free again.
    assert!(c.get_env(&env).await["release_id"].is_null());
    let (s, d) = c.deploy(&env, &r2, "promote", &requester).await;
    assert_eq!(s, StatusCode::CREATED, "{d}");
    // A deployment that is already live cannot be cancelled.
    let (s, _) = c.act(&dep, "cancel", &requester).await;
    assert_eq!(s, StatusCode::CONFLICT);
}

#[tokio::test]
async fn a_rollback_cancels_the_deployment_waiting_in_the_environment() {
    let c = setup().await;
    let prod = id(&c.env("prod", "production").await);
    let approver = c.fx.member("ws_admin").await;
    let (r1, r2, r3) = (
        c.release('a').await,
        c.release('b').await,
        c.release('c').await,
    );
    for r in [&r1, &r2] {
        let (_, d) = c.deploy(&prod, r, "promote", &c.admin).await;
        c.act(&id(&d), "approve", &approver).await;
    }
    // Pending approval: the rollback takes its place.
    let (_, pending) = c.deploy(&prod, &r3, "promote", &c.admin).await;
    let pending = id(&pending);
    actions(&c.fx).await;
    let (s, d) = c.deploy(&prod, &r1, "rollback", &approver).await;
    assert_eq!(
        (s, d["status"].as_str()),
        (StatusCode::CREATED, Some("active")),
        "{d}"
    );
    assert_eq!(c.get_env(&prod).await["release_id"], json!(r1));
    let old = c.dep(&pending).await;
    assert_eq!(old["status"], "cancelled");
    assert_eq!(
        old["timeline"]["cancelled"]["reason"],
        "Cancelled by rollback to r1"
    );
    assert_eq!(
        old["timeline"]["cancelled"]["actor"]["id"],
        json!(approver.id)
    );
    assert!(actions(&c.fx)
        .await
        .contains(&"dbt_deployment:cancel".to_string()));

    // Approved and waiting for its delay: the same.
    let mut p = pol("manual", 0);
    p["wait_minutes"] = json!(30);
    assert_eq!(c.policy(&prod, p).await.0, StatusCode::OK);
    let (_, waiting) = c.deploy(&prod, &r3, "promote", &c.admin).await;
    assert_eq!(waiting["status"], "approved");
    let (s, d) = c.deploy(&prod, &r2, "rollback", &c.admin).await;
    assert_eq!(s, StatusCode::CREATED, "{d}");
    assert_eq!(c.dep(&id(&waiting)).await["status"], "cancelled");
    assert_eq!(c.get_env(&prod).await["release_id"], json!(r2));
}

#[tokio::test]
async fn a_rollback_is_refused_only_while_something_is_deploying() {
    let c = setup().await;
    let prod = id(&c.env("prod", "production").await);
    let approver = c.fx.member("ws_admin").await;
    let (r1, r2, r3) = (
        c.release('a').await,
        c.release('b').await,
        c.release('c').await,
    );
    for r in [&r1, &r2] {
        let (_, d) = c.deploy(&prod, r, "promote", &c.admin).await;
        c.act(&id(&d), "approve", &approver).await;
    }
    let (_, d) = c.deploy(&prod, &r3, "promote", &c.admin).await;
    // Activation is synchronous, so `deploying` is only ever seen by setting it by hand.
    sqlx::query("UPDATE dbt.deployments SET status = 'deploying' WHERE id = $1::uuid")
        .bind(id(&d))
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    let (s, b) = c.deploy(&prod, &r1, "rollback", &c.admin).await;
    assert_eq!(
        (s, b["code"].as_str()),
        (StatusCode::CONFLICT, Some("deploy_in_progress"))
    );
    assert_eq!(c.dep(&id(&d)).await["status"], "deploying");
    // A deployment that is already running is not cancellable either.
    let (s, _) = c.act(&id(&d), "cancel", &c.admin).await;
    assert_eq!(s, StatusCode::CONFLICT);
}

#[tokio::test]
async fn a_promotion_behind_a_waiting_deployment_says_when_it_activates() {
    let c = setup().await;
    let env = id(&c.env("staging", "staging").await);
    let (r1, r2) = (c.release('a').await, c.release('b').await);
    let dep = waiting_deployment(&c, &env, &r1, &c.admin).await;
    let (s, b) = c.deploy(&env, &r2, "promote", &c.admin).await;
    assert_eq!(
        (s, b["code"].as_str()),
        (StatusCode::CONFLICT, Some("deploy_in_progress"))
    );
    let at = c.dep(&dep).await["activates_at"]
        .as_str()
        .unwrap()
        .to_string();
    let msg = b["error"].as_str().unwrap();
    assert!(msg.contains("activate"), "{msg}");
    assert!(msg.contains("cancel"), "{msg}");
    // The moment in the message is the one the deployment reports.
    let at = chrono::DateTime::parse_from_rfc3339(&at).unwrap();
    assert!(
        msg.contains(&at.format("%Y-%m-%d %H:%M UTC").to_string()),
        "{msg} / {at}"
    );
    // A deployment waiting for approval keeps the plain message.
    let prod = id(&c.env("prod", "production").await);
    c.deploy(&prod, &r1, "promote", &c.admin).await;
    let (_, b) = c.deploy(&prod, &r2, "promote", &c.admin).await;
    assert!(!b["error"].as_str().unwrap().contains("activate"), "{b}");
}

#[tokio::test]
async fn deployments_report_who_requested_them_when_they_activate_and_what_the_viewer_can_do() {
    let c = setup().await;
    let prod = id(&c.env("prod", "production").await);
    let staging = id(&c.env("staging", "staging").await);
    let r1 = c.release('a').await;
    let requester = c.fx.member("dbt_deployer").await;
    let approver = c.fx.member("dbt_deployer").await;
    let viewer = c.fx.member("dbt_release_reader").await;
    let manager = c.fx.member("dbt_policy_manager").await;
    let (_, d) = c.deploy(&prod, &r1, "promote", &requester).await;
    let dep = id(&d);
    let d = c.view(&requester, dep.clone()).await;
    assert_eq!(d["requested_by"]["id"], json!(requester.id));
    assert_eq!(d["requested_by"]["display_name"], "U");
    assert!(d["activates_at"].is_null());
    // The requester may cancel but not approve or reject; another deployer may decide.
    assert_eq!(
        d["viewer_can"],
        json!({"approve": false, "reject": false, "cancel": true})
    );
    let d = c.view(&approver, dep.clone()).await;
    assert_eq!(
        d["viewer_can"],
        json!({"approve": true, "reject": true, "cancel": false})
    );
    // A viewer can do nothing; a policy manager without `dbt:deploy` can only cancel.
    let d = c.view(&viewer, dep.clone()).await;
    assert_eq!(
        d["viewer_can"],
        json!({"approve": false, "reject": false, "cancel": false})
    );
    let d = c.view(&manager, dep.clone()).await;
    assert_eq!(
        d["viewer_can"],
        json!({"approve": false, "reject": false, "cancel": true})
    );
    // Someone who already approved cannot approve again.
    let two = c.fx.member("dbt_deployer").await;
    let mut p = pol("manual", 2);
    p["wait_minutes"] = json!(0);
    let (s, _) = c.policy(&staging, p).await;
    assert_eq!(s, StatusCode::OK);
    let (_, d2) = c.deploy(&staging, &r1, "promote", &requester).await;
    c.act(&id(&d2), "approve", &two).await;
    let d2 = c.view(&two, id(&d2)).await;
    assert_eq!(d2["viewer_can"]["approve"], false);
    assert_eq!(d2["timeline"]["approvals"][0]["display_name"], "U");

    // Approved and waiting: `activates_at` is the last approval plus the wait.
    let r2 = c.release('b').await;
    let env = id(&c.env("qa", "staging").await);
    let waiting = waiting_deployment(&c, &env, &r2, &requester).await;
    let w = c.view(&requester, waiting).await;
    let at = chrono::DateTime::parse_from_rfc3339(w["activates_at"].as_str().unwrap()).unwrap();
    let want = chrono::Utc::now() + chrono::Duration::minutes(30);
    assert!(
        (at.with_timezone(&chrono::Utc) - want).num_seconds().abs() < 120,
        "{at}"
    );
    assert_eq!(w["viewer_can"]["cancel"], true);
    assert_eq!(w["viewer_can"]["approve"], false);
    // Once settled the field is gone again and nothing can be done.
    let done = c.dep(&dep).await;
    assert!(done["activates_at"].is_null());
    let (_, ok) = c.act(&dep, "approve", &approver).await;
    assert_eq!(ok["status"], "active");
    let ok = c.view(&requester, dep).await;
    assert!(ok["activates_at"].is_null());
    assert_eq!(
        ok["viewer_can"],
        json!({"approve": false, "reject": false, "cancel": false})
    );
}

#[tokio::test]
async fn the_timeline_records_superseded_cancelled_and_rejected_with_actor_and_reason() {
    let c = setup().await;
    let prod = id(&c.env("prod", "production").await);
    let (r1, r2) = (c.release('a').await, c.release('b').await);
    let approver = c.fx.member("dbt_deployer").await;
    let requester = c.fx.member("dbt_deployer").await;
    // Rejected, with who and why.
    let (_, d) = c.deploy(&prod, &r1, "promote", &requester).await;
    let (s, d) = c.act(&id(&d), "reject", &approver).await;
    assert_eq!(s, StatusCode::OK, "{d}");
    assert_eq!(d["timeline"]["rejected"]["reason"], "not now");
    assert_eq!(d["timeline"]["rejected"]["actor"]["id"], json!(approver.id));
    assert_eq!(d["timeline"]["rejected"]["actor"]["display_name"], "U");
    assert!(d["timeline"]["rejected"]["at"].is_string());
    assert!(d["timeline"]["cancelled"].is_null() && d["timeline"]["superseded_at"].is_null());
    // Cancelled, with who (no reason typed).
    let (_, d) = c.deploy(&prod, &r1, "promote", &requester).await;
    let (_, d) = c.act(&id(&d), "cancel", &requester).await;
    assert_eq!(
        d["timeline"]["cancelled"]["actor"]["id"],
        json!(requester.id)
    );
    assert!(d["timeline"]["cancelled"]["reason"].is_null());
    assert!(d["timeline"]["cancelled"]["at"].is_string());
    assert!(d["timeline"]["rejected"].is_null());
    // Superseded: when the next release took over.
    let (_, first) = c.deploy(&prod, &r1, "promote", &requester).await;
    c.act(&id(&first), "approve", &approver).await;
    assert!(c.dep(&id(&first)).await["timeline"]["superseded_at"].is_null());
    let (_, second) = c.deploy(&prod, &r2, "promote", &requester).await;
    c.act(&id(&second), "approve", &approver).await;
    let first = c.dep(&id(&first)).await;
    assert_eq!(first["status"], "superseded");
    assert!(first["timeline"]["superseded_at"].is_string(), "{first}");
}

#[tokio::test]
async fn approving_your_own_commit_says_so() {
    let c = setup().await;
    let prod = id(&c.env("prod", "production").await);
    let author = c.fx.member("ws_admin").await;
    set_author(&sha('4'), &author.email);
    let r1 = c.release('4').await;
    let (_, d) = c.deploy(&prod, &r1, "promote", &c.admin).await;
    let (s, b) = c.act(&id(&d), "approve", &author).await;
    assert_eq!(
        (s, b["code"].as_str()),
        (StatusCode::FORBIDDEN, Some("self_approval"))
    );
    assert_eq!(
        b["error"],
        "You authored a commit in this release, so you cannot approve it"
    );
    // The requester keeps the generic message.
    let (_, b) = c.act(&id(&d), "approve", &c.admin).await;
    assert_eq!(b["code"], "self_approval");
    assert_ne!(
        b["error"],
        "You authored a commit in this release, so you cannot approve it"
    );
    // viewer_can follows the same rule for the author.
    let (_, seen) = c
        .call(
            "GET",
            &format!("/deployments/{}", id(&d)),
            &author,
            json!({}),
        )
        .await;
    assert_eq!(seen["viewer_can"]["approve"], false);
}

#[tokio::test]
async fn a_sha_that_is_not_on_the_default_branch_is_one_error_with_the_branch_in_it() {
    let c = setup().await;
    for ch in ['e', 'f'] {
        let (s, b) = c
            .call("POST", "/releases", &c.admin, json!({"sha": sha(ch)}))
            .await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{b}");
        assert_eq!(b["code"], "commit_not_on_default_branch");
        assert_eq!(
            b["error"],
            format!(
                "Commit {} is not on the default branch main",
                ch.to_string().repeat(7)
            )
        );
    }
}

#[tokio::test]
async fn rejecting_without_a_reason_is_a_plain_validation_error() {
    let c = setup().await;
    let prod = id(&c.env("prod", "production").await);
    let r1 = c.release('a').await;
    let other = c.fx.member("ws_admin").await;
    let (_, d) = c.deploy(&prod, &r1, "promote", &c.admin).await;
    let path = format!("/deployments/{}/reject", id(&d));
    for body in [
        json!({}),
        json!({"reason": ""}),
        json!({"reason": "   "}),
        json!({"reason": null}),
    ] {
        let (s, b) = c.call("POST", &path, &other, body.clone()).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{body}: {b}");
        assert_eq!(b["code"], "validation", "{body}: {b}");
        assert_eq!(b["error"], "A reason is required to reject", "{body}");
    }
    // Not even a malformed body shows serde's text.
    let (s, b) =
        c.fx.send_json("POST", &c.p(&path), Some(&other), true, "{not json")
            .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(!b["error"].as_str().unwrap().contains("expected"), "{b}");
    assert_eq!(c.dep(&id(&d)).await["status"], "pending_approval");
}
