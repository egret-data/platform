//! R1.5 PR 7: the report of the workspace's own flows and the export to a draft pipeline.

mod common;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::http::StatusCode;
use common::{engine, Fixture};
use egret_dbt_api::ports::{LegacyFlowPort, LegacyFlowSource};
use serde_json::{json, Value};
use uuid::Uuid;

const GOOD: &str = "id: nightly\nnamespace: ops\ndescription: Nightly load\ntasks:\n  - id: load\n    type: egret.sql\n    database: warehouse\n    sql: select 1\n  - id: pause\n    type: io.kestra.plugin.core.flow.Sleep\n    duration: PT1M\ntriggers:\n  - id: t\n    type: io.kestra.plugin.core.trigger.Schedule\n    cron: '0 6 * * *'\n    timezone: UTC\n";
const BAD: &str = "id: fanout\nnamespace: ops\ntasks:\n  - id: p\n    type: io.kestra.plugin.core.flow.Parallel\n    tasks: []\n";

#[derive(Default)]
struct Fake {
    flows: Mutex<Vec<(Uuid, LegacyFlowSource)>>,
    gets: Mutex<u32>,
}

#[async_trait]
impl LegacyFlowPort for Fake {
    async fn list(
        &self,
        workspace: Uuid,
        limit: i64,
    ) -> egret_core::Result<(Vec<LegacyFlowSource>, bool)> {
        let all: Vec<_> = self
            .flows
            .lock()
            .unwrap()
            .iter()
            .filter(|(w, _)| *w == workspace)
            .map(|(_, f)| f.clone())
            .collect();
        let cut = all.len() as i64 > limit;
        Ok((all.into_iter().take(limit as usize).collect(), cut))
    }
    async fn get(&self, workspace: Uuid, id: Uuid) -> egret_core::Result<LegacyFlowSource> {
        *self.gets.lock().unwrap() += 1;
        self.flows
            .lock()
            .unwrap()
            .iter()
            .find(|(w, f)| *w == workspace && f.id == id)
            .map(|(_, f)| f.clone())
            .ok_or(egret_core::Error::NotFound("flow not found".into()))
    }
    async fn connections(&self, _workspace: Uuid) -> egret_core::Result<Vec<(Uuid, String)>> {
        Ok(vec![(Uuid::from_u128(1), "warehouse".into())])
    }
}

fn flow(flow_id: &str, source: &str) -> LegacyFlowSource {
    LegacyFlowSource {
        id: Uuid::new_v4(),
        namespace: "ops".into(),
        flow_id: flow_id.into(),
        folder_id: None,
        source: source.into(),
    }
}

async fn setup() -> (Fixture, Uuid, Arc<Fake>, [Uuid; 2], Uuid) {
    let fake = Arc::new(Fake::default());
    let fx = Fixture::new().await.with_legacy_flows(fake.clone());
    fx.set_feature(true).await;
    let admin = fx.member("ws_admin").await;
    let eng = engine(&fx, fx.ws.0, "trino", Some("ranger"), 1).await;
    let (s, p) = fx
        .send_json(
            "POST",
            "/projects",
            Some(&admin),
            true,
            &json!({"name": "Shop", "repo_url": "https://git.example.test:1/acme/shop.git",
                    "engine_database_id": eng, "dev_catalog": "dbt_dev"})
            .to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    let pid: Uuid = p["id"].as_str().unwrap().parse().unwrap();
    let (good, bad) = (flow("nightly", GOOD), flow("fanout", BAD));
    let ids = [good.id, bad.id];
    // A flow of another workspace must never show.
    let other = flow("stranger", GOOD);
    let other_id = other.id;
    {
        let mut v = fake.flows.lock().unwrap();
        v.push((fx.ws.0, good));
        v.push((fx.ws.0, bad));
        v.push((Uuid::new_v4(), other));
    }
    (fx, pid, fake, ids, other_id)
}

#[tokio::test]
async fn the_report_lists_mappable_flows_and_the_reasons_for_the_rest() {
    let (fx, pid, _fake, ids, other) = setup().await;
    let u = fx.member("dbt_dev_and_wf").await;
    let (s, b) = fx
        .send_json(
            "GET",
            &format!("/projects/{pid}/pipelines/legacy-flows"),
            Some(&u),
            true,
            "",
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(
        (
            b["total"].as_i64(),
            b["mappable"].as_i64(),
            b["not_mappable"].as_i64()
        ),
        (Some(2), Some(1), Some(1))
    );
    assert_eq!(b["truncated"], false);
    let flows = b["flows"].as_array().unwrap();
    let find = |id: Uuid| flows.iter().find(|f| f["id"] == id.to_string()).unwrap();
    let good = find(ids[0]);
    assert_eq!(good["mappable"], true);
    assert_eq!(good["pipeline_name"], "nightly");
    assert_eq!(good["reasons"], json!([]));
    assert!(good["notes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|n| n.as_str().unwrap().contains("catalog")));
    let bad = find(ids[1]);
    assert_eq!(bad["mappable"], false);
    assert_eq!(bad["pipeline_name"], Value::Null);
    assert_eq!(bad["reasons"][0]["code"], "flowable_unsupported");
    assert_eq!(bad["reasons"][0]["task_id"], "p");
    assert_eq!(bad["reasons"][0]["path"], "tasks[0]");
    assert!(
        flows.iter().all(|f| f["id"] != other.to_string()),
        "another workspace's flow"
    );
}

#[tokio::test]
async fn export_returns_a_valid_looking_draft_and_changes_nothing() {
    let (fx, pid, fake, ids, _) = setup().await;
    let u = fx.member("dbt_dev_and_wf").await;
    let before = fake
        .flows
        .lock()
        .unwrap()
        .iter()
        .map(|(_, f)| f.source.clone())
        .collect::<Vec<_>>();
    let (s, b) = fx
        .send_json(
            "POST",
            &format!("/projects/{pid}/pipelines/legacy-flows/{}/export", ids[0]),
            Some(&u),
            true,
            "",
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["mappable"], true);
    let yaml = b["yaml"].as_str().unwrap();
    assert!(
        yaml.contains("name: nightly") && yaml.contains("sql.query") && yaml.contains("wait.time"),
        "{yaml}"
    );
    assert_eq!(b["spec"]["steps"].as_array().unwrap().len(), 2);
    assert_eq!(b["spec"]["steps"][1]["after"], json!(["load"]));
    assert_eq!(b["spec"]["triggers"][0]["kind"], "schedule");
    // The draft is a start: the catalog is still to pick, and validate says so.
    let errs = b["errors"].as_array().unwrap();
    assert!(
        errs.iter()
            .all(|e| e["path"].as_str().unwrap().contains("catalog")),
        "{errs:?}"
    );
    assert!(!errs.is_empty());
    let after = fake
        .flows
        .lock()
        .unwrap()
        .iter()
        .map(|(_, f)| f.source.clone())
        .collect::<Vec<_>>();
    assert_eq!(before, after, "the flow is not touched");

    let events = fx.drain_audit().await;
    let ev = events
        .iter()
        .map(|e| format!("{e:?}"))
        .find(|t| t.contains("dbt.pipeline.legacy_flow_export"))
        .expect("audited");
    assert!(ev.contains(&ids[0].to_string()), "{ev}");
    assert!(!ev.contains("select 1"), "the source is not in the audit");
}

#[tokio::test]
async fn export_of_an_unmappable_flow_says_why_and_gives_no_draft() {
    let (fx, pid, _f, ids, _) = setup().await;
    let u = fx.member("dbt_dev_and_wf").await;
    let (s, b) = fx
        .send_json(
            "POST",
            &format!("/projects/{pid}/pipelines/legacy-flows/{}/export", ids[1]),
            Some(&u),
            true,
            "",
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["mappable"], false);
    assert_eq!(b["yaml"], Value::Null);
    assert_eq!(b["spec"], Value::Null);
    assert_eq!(b["reasons"][0]["code"], "flowable_unsupported");
}

#[tokio::test]
async fn export_of_an_unknown_or_foreign_flow_is_404() {
    let (fx, pid, _f, _ids, other) = setup().await;
    let u = fx.member("dbt_dev_and_wf").await;
    for id in [Uuid::new_v4(), other] {
        let (s, b) = fx
            .send_json(
                "POST",
                &format!("/projects/{pid}/pipelines/legacy-flows/{id}/export"),
                Some(&u),
                true,
                "",
            )
            .await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{b}");
    }
}

#[tokio::test]
async fn both_dbt_develop_and_workflow_read_are_needed() {
    let (fx, pid, fake, ids, _) = setup().await;
    let list = format!("/projects/{pid}/pipelines/legacy-flows");
    let export = format!("{list}/{}/export", ids[0]);
    for role in ["dbt_dev_only", "dbt_wf_only"] {
        let u = fx.member(role).await;
        let (s, b) = fx.send_json("GET", &list, Some(&u), true, "").await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{role} report {b}");
        let (s, b) = fx.send_json("POST", &export, Some(&u), true, "").await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{role} export {b}");
    }
    assert_eq!(*fake.gets.lock().unwrap(), 0, "a refusal reads nothing");
    assert!(fx
        .drain_audit()
        .await
        .iter()
        .all(|e| !format!("{e:?}").contains("legacy_flow_export")));
    // Signed out.
    let (s, _) = fx.send_json("GET", &list, None, false, "").await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    // The workspace admin holds both.
    let admin = fx.member("ws_admin").await;
    let (s, _) = fx.send_json("GET", &list, Some(&admin), true, "").await;
    assert_eq!(s, StatusCode::OK);
}

#[tokio::test]
async fn without_the_workflow_engine_the_answer_is_503() {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let admin = fx.member("ws_admin").await;
    let eng = engine(&fx, fx.ws.0, "trino", Some("ranger"), 1).await;
    let (_, p) = fx
        .send_json(
            "POST",
            "/projects",
            Some(&admin),
            true,
            &json!({"name": "Shop", "repo_url": "https://git.example.test:1/acme/shop.git",
                    "engine_database_id": eng, "dev_catalog": "dbt_dev"})
            .to_string(),
        )
        .await;
    let pid = p["id"].as_str().unwrap();
    let (s, b) = fx
        .send_json(
            "GET",
            &format!("/projects/{pid}/pipelines/legacy-flows"),
            Some(&admin),
            true,
            "",
        )
        .await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE, "{b}");
    assert_eq!(
        b["error"]["code"].as_str().or(b["code"].as_str()),
        Some("dbt_not_configured")
    );
}

/// A deny of `workflow:read` for `user` on one object (a flow, or a folder holding flows).
async fn deny_read(fx: &Fixture, user: &common::User, object_type: &str, object: Uuid) {
    let (role,): (Uuid,) = sqlx::query_as("SELECT id FROM roles WHERE name = 'dbt_deny_wf_read'")
        .fetch_one(&fx.db.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO access_grants \
           (principal_type, principal_id, role_id, scope_type, object_type, scope_id, effect, granted_by) \
         VALUES ('user', $1, $2, 'object', $3, $4, 'deny', $5)",
    )
    .bind(user.id)
    .bind(role)
    .bind(object_type)
    .bind(object)
    .bind(fx.owner.0)
    .execute(&fx.db.pool)
    .await
    .unwrap();
}

#[tokio::test]
async fn a_deny_on_one_flow_leaves_it_out_of_the_report_and_refuses_its_export() {
    let (fx, pid, fake, ids, _) = setup().await;
    let u = fx.member("dbt_dev_and_wf").await;
    let list = format!("/projects/{pid}/pipelines/legacy-flows");
    // Before the deny the caller reads both.
    let (s, b) = fx.send_json("GET", &list, Some(&u), true, "").await;
    assert_eq!((s, b["total"].as_i64()), (StatusCode::OK, Some(2)), "{b}");
    deny_read(&fx, &u, "workflow", ids[0]).await;
    let (s, b) = fx.send_json("GET", &list, Some(&u), true, "").await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["total"], 1, "{b}");
    let shown: Vec<_> = b["flows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["id"].clone())
        .collect();
    assert_eq!(shown, vec![json!(ids[1].to_string())]);
    assert!(
        !b.to_string().contains("nightly"),
        "the denied flow's name leaked: {b}"
    );
    // The export of the denied flow is a 403 and audits nothing; the other still exports.
    fx.drain_audit().await;
    let (s, b) = fx
        .send_json(
            "POST",
            &format!("{list}/{}/export", ids[0]),
            Some(&u),
            true,
            "",
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    assert!(
        !b.to_string().contains("nightly") && !b.to_string().contains("select 1"),
        "{b}"
    );
    assert!(fx
        .drain_audit()
        .await
        .iter()
        .all(|e| !format!("{e:?}").contains("legacy_flow_export")));
    let (s, _) = fx
        .send_json(
            "POST",
            &format!("{list}/{}/export", ids[1]),
            Some(&u),
            true,
            "",
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    // Someone the deny does not name still reads both.
    let other = fx.member("dbt_dev_and_wf").await;
    let (_, b) = fx.send_json("GET", &list, Some(&other), true, "").await;
    assert_eq!(b["total"], 2, "{b}");
    assert!(*fake.gets.lock().unwrap() >= 2);
}

#[tokio::test]
async fn a_deny_on_the_folder_of_a_flow_reaches_the_flow() {
    let (fx, pid, fake, ids, _) = setup().await;
    let folder = Uuid::new_v4();
    for (_, f) in fake.flows.lock().unwrap().iter_mut() {
        if f.id == ids[0] {
            f.folder_id = Some(folder);
        }
    }
    let u = fx.member("dbt_dev_and_wf").await;
    deny_read(&fx, &u, "folder", folder).await;
    let list = format!("/projects/{pid}/pipelines/legacy-flows");
    let (s, b) = fx.send_json("GET", &list, Some(&u), true, "").await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["total"], 1, "{b}");
    assert_eq!(b["flows"][0]["id"], ids[1].to_string());
    let (s, b) = fx
        .send_json(
            "POST",
            &format!("{list}/{}/export", ids[0]),
            Some(&u),
            true,
            "",
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
}
