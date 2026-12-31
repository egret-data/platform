//! P4.2 write-audit-publish (WAP) switch and the adoption confirmation: who may turn it on, what
//! the environment reports, and the 409 `wap_adoption_required` on the first deployment.

mod common;
use axum::http::StatusCode;
use common::{engine, Fixture, User};
use egret_audit::AuditEvent;
use serde_json::{json, Value};
use uuid::Uuid;

struct Ctx {
    fx: Fixture,
    admin: User,
    project: Uuid,
}

async fn setup() -> Ctx {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let admin = fx.member("ws_admin").await;
    let eng = engine(&fx, fx.ws.0, "trino", Some("ranger"), 1).await;
    let body = json!({
        "name": "Shop",
        "repo_url": "https://git.example.test:1/acme/shop.git",
        "engine_database_id": eng,
        "dev_catalog": "dbt_dev",
    });
    let (s, p) = fx
        .send_json("POST", "/projects", Some(&admin), true, &body.to_string())
        .await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    let project: Uuid = p["id"].as_str().unwrap().parse().unwrap();
    // The engine reports the environments' catalog as attached, by that name.
    let cat: Uuid = sqlx::query_scalar(
        "INSERT INTO registry.catalogs (name, kind, config) VALUES ('analytics', 'iceberg', '{}'::jsonb) \
         ON CONFLICT (name) DO UPDATE SET name = EXCLUDED.name RETURNING id",
    )
    .fetch_one(&fx.db.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO registry.engine_catalog_attachments (engine_id, catalog_id) \
         SELECT d.engine_id, $2 FROM dbt.projects p JOIN query.databases d \
           ON d.id = p.engine_database_id WHERE p.id = $1 ON CONFLICT DO NOTHING",
    )
    .bind(project)
    .bind(cat)
    .execute(&fx.db.pool)
    .await
    .unwrap();
    Ctx { fx, admin, project }
}

impl Ctx {
    async fn call(&self, m: &str, rest: &str, who: &User, body: Value) -> (StatusCode, Value) {
        self.fx
            .send_json(
                m,
                &format!("/projects/{}{rest}", self.project),
                Some(who),
                true,
                &body.to_string(),
            )
            .await
    }

    async fn env(&self, name: &str) -> String {
        let (s, e) = self
            .call(
                "POST",
                "/environments",
                &self.admin,
                json!({"name": name, "deployment_type": "staging",
                       "target_catalog": "analytics", "target_schema": name}),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "{e}");
        e["id"].as_str().unwrap().to_string()
    }

    async fn release(&self, c: char) -> String {
        let (s, r) = self
            .call(
                "POST",
                "/releases",
                &self.admin,
                json!({"sha": c.to_string().repeat(40)}),
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "{r}");
        r["id"].as_str().unwrap().to_string()
    }

    async fn wap(&self, env: &str, who: &User, enabled: bool) -> (StatusCode, Value) {
        self.call(
            "PUT",
            &format!("/environments/{env}/wap"),
            who,
            json!({"enabled": enabled}),
        )
        .await
    }

    async fn deploy(&self, env: &str, rel: &str, extra: Value) -> (StatusCode, Value) {
        let mut body = json!({"release_id": rel, "kind": "promote"});
        for (k, v) in extra.as_object().unwrap() {
            body[k] = v.clone();
        }
        self.call(
            "POST",
            &format!("/environments/{env}/deployments"),
            &self.admin,
            body,
        )
        .await
    }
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

#[tokio::test]
async fn wap_is_off_until_a_policy_manager_turns_it_on_and_it_is_audited() {
    let c = setup().await;
    let env = c.env("staging").await;
    let (_, e) = c
        .call("GET", &format!("/environments/{env}"), &c.admin, json!({}))
        .await;
    assert_eq!(e["wap"], json!({"enabled": false, "adopted": false}));

    let viewer = c.fx.member("ws_viewer").await;
    let (s, _) = c.wap(&env, &viewer, true).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    actions(&c.fx).await;

    let (s, e) = c.wap(&env, &c.admin, true).await;
    assert_eq!(s, StatusCode::OK, "{e}");
    assert_eq!(e["wap"], json!({"enabled": true, "adopted": false}));
    assert_eq!(actions(&c.fx).await, ["dbt_environment:wap"]);

    // Idempotent: the same value again changes nothing and writes no audit row.
    let (s, e) = c.wap(&env, &c.admin, true).await;
    assert_eq!(s, StatusCode::OK, "{e}");
    assert!(actions(&c.fx).await.is_empty());

    let (s, _) = c.wap(&Uuid::new_v4().to_string(), &c.admin, true).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn the_first_wap_deployment_needs_confirm_adopt() {
    let c = setup().await;
    let env = c.env("staging").await;
    let rel = c.release('a').await;

    // WAP off: no confirmation is asked for.
    let (s, d) = c.deploy(&env, &rel, json!({})).await;
    assert_eq!(s, StatusCode::CREATED, "{d}");

    let env = c.env("qa").await;
    let (s, _) = c.wap(&env, &c.admin, true).await;
    assert_eq!(s, StatusCode::OK);
    for extra in [json!({}), json!({"confirm_adopt": false})] {
        let (s, b) = c.deploy(&env, &rel, extra).await;
        assert_eq!(s, StatusCode::CONFLICT, "{b}");
        assert_eq!(b["code"], "wap_adoption_required");
    }
    // Nothing was written by the refusals.
    let (_, page) = c
        .call(
            "GET",
            &format!("/deployments?environment={env}"),
            &c.admin,
            json!({}),
        )
        .await;
    assert_eq!(page["items"].as_array().unwrap().len(), 0, "{page}");
    let (s, d) = c.deploy(&env, &rel, json!({"confirm_adopt": true})).await;
    assert_eq!(s, StatusCode::CREATED, "{d}");
}

#[tokio::test]
async fn recording_an_adoption_marks_the_environment_and_keeps_one_ref_row() {
    let c = setup().await;
    let env = c.env("staging").await;
    let rel = c.release('a').await;
    let (env_id, rel_id): (Uuid, Uuid) = (env.parse().unwrap(), rel.parse().unwrap());
    // Safe publish on, then the first deployment whose worker runs adoption.
    let (s, _) = c.wap(&env, &c.admin, true).await;
    assert_eq!(s, StatusCode::OK);
    let (code, d) = c.deploy(&env, &rel, json!({"confirm_adopt": true})).await;
    assert_eq!(code, StatusCode::CREATED, "{d}");
    let dep: Uuid = d["id"].as_str().unwrap().parse().unwrap();
    assert_eq!(d["status"], "deploying", "{d}");
    assert_eq!(d["phase"], "granting", "{d}");
    sqlx::query("UPDATE dbt.deployments SET wap = wap || '{\"claim\":\"c1\"}' WHERE id = $1")
        .bind(dep)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    let pool = c.fx.db.pool.clone();
    let marker = egret_dbt::AdoptionMarker {
        tables: vec![egret_dbt::AdoptionTable {
            name: "orders".into(),
            schema: "staging__r1".into(),
        }],
    };
    egret_dbt::save_adoption_marker(&pool, dep, "c1", env_id, &marker)
        .await
        .unwrap();
    let marked: Value =
        sqlx::query_scalar("SELECT wap->'adopting' FROM dbt.environments WHERE id = $1")
            .bind(env_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        marked,
        json!({"tables": [{"name": "orders", "schema": "staging__r1"}]})
    );
    let refused_marker =
        egret_dbt::save_adoption_marker(&pool, dep, "another", env_id, &marker).await;
    assert!(refused_marker.is_err(), "the marker needs the claim");
    let counts = std::collections::BTreeMap::from([("staging__r1".to_string(), 1usize)]);
    let a = egret_dbt::WapAdopted {
        schemas: vec!["staging__r1".into()],
        renamed: vec![egret_dbt::AdoptionTable {
            name: "orders".into(),
            schema: "staging__r1".into(),
        }],
        resumed: vec![],
        views: 1,
        views_by_schema: counts,
    };
    let first = json!({"staging.orders": "staging__r1"});
    egret_dbt::record_adoption(&pool, dep, "c1", env_id, rel_id, &a, &first)
        .await
        .unwrap();
    let three = json!({"staging.orders": "staging__r1", "staging.customers": "staging__r1"});
    egret_dbt::record_adoption(
        &pool,
        dep,
        "c1",
        env_id,
        rel_id,
        &egret_dbt::WapAdopted {
            schemas: a.schemas.clone(),
            renamed: a.renamed.clone(),
            resumed: a.resumed.clone(),
            views: 3,
            views_by_schema: std::collections::BTreeMap::from([(
                "staging__r1".to_string(),
                3usize,
            )]),
        },
        &three,
    )
    .await
    .unwrap();
    let (n, views): (i64, i32) = sqlx::query_as(
        "SELECT count(*), max(published_view_count) FROM dbt.release_schema_refs WHERE environment_id = $1",
    )
    .bind(env_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((n, views), (1, 3));
    let (_, e) = c
        .call("GET", &format!("/environments/{env}"), &c.admin, json!({}))
        .await;
    assert_eq!(e["wap"], json!({"enabled": true, "adopted": true}));
    let seeded: Value =
        sqlx::query_scalar("SELECT wap->'views' FROM dbt.environments WHERE id = $1")
            .bind(env_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        seeded, three,
        "the views map is seeded with the adoption record"
    );
    let marker_after: Option<Value> =
        sqlx::query_scalar("SELECT wap->'adopting' FROM dbt.environments WHERE id = $1")
            .bind(env_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(
        marker_after.is_none(),
        "the marker was not removed: {marker_after:?}"
    );
    // A worker whose claim is gone writes neither the environment nor the ledger.
    let refused =
        egret_dbt::record_adoption(&pool, dep, "another", env_id, rel_id, &a, &json!({})).await;
    assert!(refused.is_err(), "the claim guard must refuse");
    let after: Value =
        sqlx::query_scalar("SELECT wap->'views' FROM dbt.environments WHERE id = $1")
            .bind(env_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(after, three, "nothing was written without the claim");
    sqlx::query("UPDATE dbt.deployments SET status = 'failed', phase = NULL WHERE id = $1")
        .bind(dep)
        .execute(&pool)
        .await
        .unwrap();
    // Adopted: a new deployment no longer asks for the confirmation.
    let (s, d) = c.deploy(&env, &rel, json!({})).await;
    assert_eq!(s, StatusCode::CREATED, "{d}");
}

#[tokio::test]
async fn switching_wap_off_and_on_keeps_the_adoption_marker() {
    let c = setup().await;
    let env = c.env("staging").await;
    let rel = c.release('a').await;
    let env_id: Uuid = env.parse().unwrap();
    let (s, _) = c.wap(&env, &c.admin, true).await;
    assert_eq!(s, StatusCode::OK);
    let (code, d) = c.deploy(&env, &rel, json!({"confirm_adopt": true})).await;
    assert_eq!(code, StatusCode::CREATED, "{d}");
    let dep: Uuid = d["id"].as_str().unwrap().parse().unwrap();
    sqlx::query("UPDATE dbt.deployments SET wap = wap || '{\"claim\":\"c1\"}' WHERE id = $1")
        .bind(dep)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    let marker = egret_dbt::AdoptionMarker {
        tables: vec![
            egret_dbt::AdoptionTable {
                name: "orders".into(),
                schema: "staging__r1".into(),
            },
            egret_dbt::AdoptionTable {
                name: "customers".into(),
                schema: "staging__r1".into(),
            },
        ],
    };
    egret_dbt::save_adoption_marker(&c.fx.db.pool, dep, "c1", env_id, &marker)
        .await
        .unwrap();
    for enabled in [false, true] {
        let (s, e) = c.wap(&env, &c.admin, enabled).await;
        assert_eq!(s, StatusCode::OK, "{e}");
        let marked: Value =
            sqlx::query_scalar("SELECT wap->'adopting' FROM dbt.environments WHERE id = $1")
                .bind(env_id)
                .fetch_one(&c.fx.db.pool)
                .await
                .unwrap();
        assert_eq!(
            serde_json::from_value::<egret_dbt::AdoptionMarker>(marked).unwrap(),
            marker,
            "switching enabled={enabled} dropped the marker"
        );
    }
}

// ---- garbage collection by reference ----------------------------------------------------------

use std::sync::Mutex;

#[derive(Default)]
struct Engine {
    dropped: Mutex<Vec<String>>,
    fail: Mutex<Vec<String>>,
    /// Base tables per schema (`base_tables_in`).
    base: Mutex<std::collections::BTreeMap<String, Vec<String>>>,
    /// Every relation (tables and views) per schema (`tables_in`).
    relations: Mutex<std::collections::BTreeMap<String, Vec<String>>>,
}

#[async_trait::async_trait]
impl egret_dbt::WapSql for Engine {
    async fn execute(&self, _: &egret_dbt::WapTarget, _: &str) -> Result<(), String> {
        Ok(())
    }
    async fn query(
        &self,
        _: &egret_dbt::WapTarget,
        _: &str,
        _: usize,
    ) -> Result<egret_dbt::Selected, String> {
        Ok(egret_dbt::Selected {
            columns: vec![],
            rows: vec![],
            truncated: false,
        })
    }
    async fn tables_in(&self, _: &egret_dbt::WapTarget, s: &str) -> Result<Vec<String>, String> {
        Ok(self
            .relations
            .lock()
            .unwrap()
            .get(s)
            .cloned()
            .unwrap_or_default())
    }
    async fn base_tables_in(
        &self,
        _: &egret_dbt::WapTarget,
        s: &str,
    ) -> Result<Vec<String>, String> {
        Ok(self
            .base
            .lock()
            .unwrap()
            .get(s)
            .cloned()
            .unwrap_or_default())
    }
    async fn drop_wap_schema(&self, _: &egret_dbt::WapTarget, s: &str) -> Result<(), String> {
        if self.fail.lock().unwrap().iter().any(|f| f == s) {
            return Err("engine down".into());
        }
        self.dropped.lock().unwrap().push(s.to_string());
        Ok(())
    }
}

#[derive(Default)]
struct Guard(Mutex<Vec<String>>);

#[async_trait::async_trait]
impl egret_dbt::CiSchemaGuard for Guard {
    async fn protect(&self, _: &egret_dbt::CiSchemaRequest) -> Result<(), String> {
        Ok(())
    }
    async fn release(&self, r: &egret_dbt::CiSchemaRequest) -> Result<bool, String> {
        self.0.lock().unwrap().push(r.schema.clone());
        Ok(true)
    }
}

struct Gc {
    c: Ctx,
    env: String,
    rels: Vec<String>,
}

/// An environment that ran releases r1..r4 in order (each deployment `active`, the older ones
/// `superseded`), with one reference row per release schema `mart__r<n>`.
async fn gc_world() -> Gc {
    let c = setup().await;
    let env = c.env("staging").await;
    let mut rels = Vec::new();
    for ch in ['a', 'b', 'c', '1'] {
        rels.push(c.release(ch).await);
    }
    let pool = c.fx.db.pool.clone();
    for (i, rel) in rels.iter().enumerate() {
        let r: Uuid = rel.parse().unwrap();
        let e: Uuid = env.parse().unwrap();
        sqlx::query(
            "INSERT INTO dbt.deployments (project_id, environment_id, release_id, kind, status, \
             requested_at) VALUES ($1, $2, $3, 'promote', $4, now() + make_interval(secs => $5))",
        )
        .bind(c.project)
        .bind(e)
        .bind(r)
        .bind(if i == 3 { "active" } else { "superseded" })
        .bind(i as f64)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO dbt.release_schema_refs (release_id, environment_id, schema_name) \
             VALUES ($1, $2, $3)",
        )
        .bind(r)
        .bind(e)
        .bind(format!("mart__r{}", i + 1))
        .execute(&pool)
        .await
        .unwrap();
    }
    sqlx::query("UPDATE dbt.environments SET release_id = $2 WHERE id = $1")
        .bind(env.parse::<Uuid>().unwrap())
        .bind(rels[3].parse::<Uuid>().unwrap())
        .execute(&pool)
        .await
        .unwrap();
    Gc { c, env, rels }
}

impl Gc {
    fn gc_env(&self) -> egret_dbt::GcEnv {
        egret_dbt::GcEnv {
            workspace: self.c.fx.ws.0,
            project: self.c.project,
            environment: self.env.parse().unwrap(),
            database: Uuid::new_v4(),
            catalog: "analytics".into(),
            run_as: "svc_dbt_ws_staging".into(),
        }
    }

    async fn run(&self, e: &Engine, g: &Guard) -> egret_dbt::GcOutcome {
        egret_dbt::collect_wap_schemas(
            &self.c.fx.db.pool,
            e,
            g,
            Some(&self.c.fx.audit_sink()),
            &self.gc_env(),
        )
        .await
        .unwrap()
    }
}

#[tokio::test]
async fn gc_keeps_the_active_release_and_the_two_before_it_and_drops_the_rest() {
    let w = gc_world().await;
    actions(&w.c.fx).await;
    let (e, g) = (Engine::default(), Guard::default());
    let out = w.run(&e, &g).await;
    assert_eq!(
        out.dropped,
        ["mart__r1"],
        "r2, r3 (previous) and r4 (active) are needed"
    );
    assert_eq!(*e.dropped.lock().unwrap(), ["mart__r1"]);
    assert_eq!(
        *g.0.lock().unwrap(),
        ["mart__r1"],
        "grant revoked after the drop"
    );
    assert_eq!(actions(&w.c.fx).await, ["dbt_release:gc"]);
    // Idempotent.
    let again = w.run(&e, &g).await;
    assert!(again.dropped.is_empty());
}

#[tokio::test]
async fn gc_keeps_a_release_schema_with_base_tables_that_have_no_published_name() {
    let c = setup().await;
    let env = c.env("mart").await;
    let env_id: Uuid = env.parse().unwrap();
    let rel = c.release('a').await;
    let rel_id: Uuid = rel.parse().unwrap();
    sqlx::query(
        "INSERT INTO dbt.release_schema_refs (release_id, environment_id, schema_name) \
         VALUES ($1, $2, 'mart__r1')",
    )
    .bind(rel_id)
    .bind(env_id)
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    let e = Engine::default();
    e.base.lock().unwrap().insert(
        "mart__r1".into(),
        vec!["lookup_hand".into(), "orders".into()],
    );
    let g = Guard::default();
    let out = egret_dbt::collect_wap_schemas(
        &c.fx.db.pool,
        &e,
        &g,
        Some(&c.fx.audit_sink()),
        &egret_dbt::GcEnv {
            workspace: c.fx.ws.0,
            project: c.project,
            environment: env_id,
            database: Uuid::new_v4(),
            catalog: "analytics".into(),
            run_as: "svc_dbt_ws_mart".into(),
        },
    )
    .await
    .unwrap();
    assert!(out.dropped.is_empty(), "{out:?}");
    assert!(e.dropped.lock().unwrap().is_empty());
    assert!(
        g.0.lock().unwrap().is_empty(),
        "no revoke for a kept schema"
    );
    assert_eq!(out.failed.len(), 1, "{out:?}");
    assert_eq!(out.failed[0].0, "mart__r1", "{out:?}");
    let why = &out.failed[0].1;
    assert!(why.contains("lookup_hand"), "{why}");
    assert!(why.contains("orders"), "{why}");

    // A published view for lookup_hand still leaves orders unreachable.
    e.relations
        .lock()
        .unwrap()
        .insert("mart".into(), vec!["lookup_hand".into()]);
    let out = egret_dbt::collect_wap_schemas(
        &c.fx.db.pool,
        &e,
        &g,
        Some(&c.fx.audit_sink()),
        &egret_dbt::GcEnv {
            workspace: c.fx.ws.0,
            project: c.project,
            environment: env_id,
            database: Uuid::new_v4(),
            catalog: "analytics".into(),
            run_as: "svc_dbt_ws_mart".into(),
        },
    )
    .await
    .unwrap();
    assert!(out.dropped.is_empty(), "{out:?}");
    assert!(out.failed[0].1.contains("orders"), "{out:?}");
    assert!(!out.failed[0].1.contains("lookup_hand"), "{out:?}");

    // Once both names are published, the schema can go.
    e.relations
        .lock()
        .unwrap()
        .insert("mart".into(), vec!["lookup_hand".into(), "orders".into()]);
    let out = egret_dbt::collect_wap_schemas(
        &c.fx.db.pool,
        &e,
        &g,
        Some(&c.fx.audit_sink()),
        &egret_dbt::GcEnv {
            workspace: c.fx.ws.0,
            project: c.project,
            environment: env_id,
            database: Uuid::new_v4(),
            catalog: "analytics".into(),
            run_as: "svc_dbt_ws_mart".into(),
        },
    )
    .await
    .unwrap();
    assert_eq!(out.dropped, ["mart__r1"], "{out:?}");
    assert!(out.failed.is_empty(), "{out:?}");
}

#[tokio::test]
async fn gc_never_drops_a_schema_a_published_view_still_points_to() {
    let w = gc_world().await;
    sqlx::query(
        "UPDATE dbt.release_schema_refs SET published_view_count = 2 \
         WHERE schema_name = 'mart__r1' AND environment_id = $1",
    )
    .bind(w.env.parse::<Uuid>().unwrap())
    .execute(&w.c.fx.db.pool)
    .await
    .unwrap();
    let (e, g) = (Engine::default(), Guard::default());
    assert!(w.run(&e, &g).await.dropped.is_empty());
    assert!(e.dropped.lock().unwrap().is_empty());
    // Once the views move on, it goes.
    sqlx::query(
        "UPDATE dbt.release_schema_refs SET published_view_count = 0 WHERE environment_id = $1",
    )
    .bind(w.env.parse::<Uuid>().unwrap())
    .execute(&w.c.fx.db.pool)
    .await
    .unwrap();
    assert_eq!(w.run(&e, &g).await.dropped, ["mart__r1"]);
}

#[tokio::test]
async fn gc_can_be_switched_off_and_a_failed_drop_is_retried_later() {
    let w = gc_world().await;
    sqlx::query(
        "UPDATE dbt.environments SET wap = jsonb_set(wap, '{gc_enabled}', 'false'::jsonb) WHERE id = $1",
    )
    .bind(w.env.parse::<Uuid>().unwrap())
    .execute(&w.c.fx.db.pool)
    .await
    .unwrap();
    let (e, g) = (Engine::default(), Guard::default());
    assert_eq!(w.run(&e, &g).await, egret_dbt::GcOutcome::default());
    sqlx::query(
        "UPDATE dbt.environments SET wap = jsonb_set(wap, '{gc_enabled}', 'true'::jsonb) WHERE id = $1",
    )
    .bind(w.env.parse::<Uuid>().unwrap())
    .execute(&w.c.fx.db.pool)
    .await
    .unwrap();
    e.fail.lock().unwrap().push("mart__r1".into());
    let out = w.run(&e, &g).await;
    assert!(out.dropped.is_empty());
    assert_eq!(out.failed[0].0, "mart__r1");
    assert!(
        g.0.lock().unwrap().is_empty(),
        "no revoke for a schema that was not dropped"
    );
    e.fail.lock().unwrap().clear();
    let again = w.run(&e, &g).await;
    assert_eq!(again.dropped, ["mart__r1"], "{again:?}");
    let _ = &w.rels;
}
