//! What the read routes answer from the store (design §8).

mod common;

use axum::http::StatusCode;
use common::{role, Fixture, Row};
use egret_airflow::{AirflowPhase, AirflowReason, AirflowStore};
use egret_config::AirflowConfig;
use serde_json::{json, Value};
use uuid::Uuid;

const CP: &str = "/api/control-plane/airflow";
const REASONS: [&str; 10] = [
    "namespace",
    "admission_policy",
    "network_policy",
    "database_access",
    "database_unreachable",
    "keys",
    "log_store",
    "image",
    "migration",
    "quota",
];

fn detail_uri(id: Uuid) -> String {
    format!("{CP}/instances/{id}")
}

fn listed(list: &Value, id: Uuid) -> Option<&Value> {
    list["instances"]
        .as_array()
        .expect("instances")
        .iter()
        .find(|i| i["id"] == json!(id))
}

#[tokio::test]
async fn a_new_instance_is_listed_and_has_nothing_to_show_yet() {
    let f = Fixture::new().await;
    let admin = f.platform_user("platform_admin").await;
    let row = Row::default();
    let (name, namespace) = (row.name.clone(), row.namespace.clone());
    let id = f.instance(f.ws.0, row).await;
    let list = f.get(&admin, &format!("{CP}/instances")).await;
    let item = listed(&list, id).expect("listed");
    assert_eq!(item["name"], json!(name));
    assert_eq!(item["namespace"], json!(namespace));
    assert_eq!(item["workspace_id"], json!(f.ws.0));
    assert_eq!(item["workspace_name"], "air");
    assert_eq!(item["tier"], "production");
    assert_eq!(item["desired"], "running");
    assert_eq!(item["phase"], "waiting");
    assert_eq!(item["max_task_pods"], 5);
    for field in ["reason", "detail", "version"] {
        assert_eq!(item[field], Value::Null, "{field}");
    }
    let one = f.get(&admin, &detail_uri(id)).await;
    assert_eq!(&one["instance"], item);
    assert_eq!(one["creation_step"], "waiting");
    assert_eq!(one["running_task_pods"], Value::Null);
    assert_eq!(one["namespace_gone"], false);
    assert_eq!(one["fix"], Value::Null);
    for field in ["components", "checks", "environments", "events", "keys"] {
        assert_eq!(one[field], json!([]), "{field}");
    }
}

#[tokio::test]
async fn checks_components_keys_and_environments_are_answered_from_their_rows() {
    let f = Fixture::new().await;
    let admin = f.platform_user("platform_admin").await;
    let id = f.instance(f.ws.0, Row::default()).await;
    f.exec(
        "UPDATE airflow.instances SET running_task_pods = 3, namespace_gone = true, \
         running_version = '3.4.1' WHERE id = $1",
        id,
    )
    .await;
    f.exec(
        "INSERT INTO airflow.instance_components (instance_id, component, ready, replicas, \
         ready_replicas) VALUES ($1, 'scheduler', false, 2, 1), ($1, 'api_server', true, NULL, NULL)",
        id,
    )
    .await;
    f.exec(
        "INSERT INTO airflow.instance_checks (instance_id, check_name, state, checked_at) \
         VALUES ($1, 'task_pods', 'not_checked', NULL), \
                ($1, 'network', 'failed', '2027-01-02T03:04:05Z')",
        id,
    )
    .await;
    f.exec(
        "WITH s AS (INSERT INTO secrets (kind) VALUES ('airflow_test') RETURNING id) \
         INSERT INTO airflow.instance_keys (instance_id, purpose, kid, secret_id, state) \
         SELECT $1, 'fernet', 'k1', s.id, 'active' FROM s",
        id,
    )
    .await;
    let (project, env) = f.environment(f.ws.0, "production").await;
    f.map(env, id, project).await;
    let one = f.get(&admin, &detail_uri(id)).await;
    assert_eq!(one["running_task_pods"], 3);
    assert_eq!(one["namespace_gone"], true);
    assert_eq!(one["instance"]["version"], "3.4.1");
    assert_eq!(
        one["components"],
        json!([
            { "component": "api_server", "ready": true, "replicas": null, "ready_replicas": null },
            { "component": "scheduler", "ready": false, "replicas": 2, "ready_replicas": 1 },
        ])
    );
    assert_eq!(
        one["checks"],
        json!([
            { "check": "network", "state": "failed", "checked_at": "2027-01-02T03:04:05Z" },
            { "check": "task_pods", "state": "not_checked", "checked_at": null },
        ])
    );
    let key = &one["keys"][0];
    assert_eq!(
        (&key["purpose"], &key["kid"], &key["state"]),
        (&json!("fernet"), &json!("k1"), &json!("active"))
    );
    assert_eq!(key.as_object().expect("key").len(), 4, "{key}");
    assert_eq!(one["environments"][0]["environment_id"], json!(env));
    assert_eq!(one["environments"][0]["project_id"], json!(project));
}

#[tokio::test]
async fn blocked_says_why_for_every_reason_and_the_step_it_stopped_at() {
    let f = Fixture::new().await;
    let admin = f.platform_user("platform_admin").await;
    let id = f.instance(f.ws.0, Row::default()).await;
    let store = AirflowStore::new(f.db.clone());
    store
        .add_event(id, AirflowPhase::Migrating, None)
        .await
        .expect("event");
    for reason in REASONS {
        sqlx::query("UPDATE airflow.instances SET phase = 'blocked', reason = $2 WHERE id = $1")
            .bind(id)
            .bind(reason)
            .execute(&f.db.pool)
            .await
            .expect("blocked");
        let one = f.get(&admin, &detail_uri(id)).await;
        let parsed: AirflowReason = serde_json::from_value(json!(reason)).expect("reason");
        assert_eq!(one["instance"]["reason"], json!(reason));
        assert_eq!(one["instance"]["detail"], json!(parsed.detail()));
        assert_eq!(one["creation_step"], "migrating", "{reason}");
    }
    // Once it has run, there is no creation step any more.
    f.exec(
        "UPDATE airflow.instances SET phase = 'running', reason = NULL WHERE id = $1",
        id,
    )
    .await;
    f.exec(
        "UPDATE airflow.instances SET phase = 'checking' WHERE id = $1",
        id,
    )
    .await;
    let one = f.get(&admin, &detail_uri(id)).await;
    assert_eq!(one["creation_step"], Value::Null);
}

#[tokio::test]
async fn events_are_newest_first_and_at_most_200_are_kept() {
    let f = Fixture::new().await;
    let admin = f.platform_user("platform_admin").await;
    let id = f.instance(f.ws.0, Row::default()).await;
    let other = f
        .instance(
            f.ws.0,
            Row {
                tier: "non_production",
                ..Row::default()
            },
        )
        .await;
    let store = AirflowStore::new(f.db.clone());
    store
        .add_event(other, AirflowPhase::Waiting, None)
        .await
        .expect("other");
    f.exec(
        "INSERT INTO airflow.instance_events (instance_id, phase) \
         SELECT $1, 'checking' FROM generate_series(1, 199)",
        id,
    )
    .await;
    store
        .add_event(id, AirflowPhase::Blocked, Some(AirflowReason::Quota))
        .await
        .expect("200th");
    // Writers at the same time must not leave one too many.
    let adds = (0..8).map(|_| {
        let store = store.clone();
        tokio::spawn(async move { store.add_event(id, AirflowPhase::Running, None).await })
    });
    for add in adds.collect::<Vec<_>>() {
        add.await.expect("join").expect("add");
    }
    let count = |i: Uuid| {
        let pool = f.db.pool.clone();
        async move {
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM airflow.instance_events WHERE instance_id = $1",
            )
            .bind(i)
            .fetch_one(&pool)
            .await
            .expect("count")
        }
    };
    assert_eq!(count(id).await, 200);
    assert_eq!(count(other).await, 1);
    let one = f.get(&admin, &detail_uri(id)).await;
    let events = one["events"].as_array().expect("events");
    assert_eq!(events.len(), 200);
    assert_eq!(events[0]["phase"], "running");
    assert_eq!(events[0]["reason"], Value::Null);
    assert_eq!(events[8]["phase"], "blocked");
    assert_eq!(events[8]["message"], json!(AirflowReason::Quota.detail()));
}

#[tokio::test]
async fn a_deleted_instance_is_gone_from_every_read() {
    let f = Fixture::new().await;
    let admin = f.platform_user("platform_admin").await;
    let (_, member) = f.member("ws_admin").await;
    let id = f
        .instance(
            f.ws.0,
            Row {
                phase: "deleted",
                ..Row::default()
            },
        )
        .await;
    let list = f.get(&admin, &format!("{CP}/instances")).await;
    assert_eq!(listed(&list, id), None);
    let (status, body) = f.call(Some(&admin), "GET", &detail_uri(id)).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    let (_, unknown) = f
        .call(Some(&admin), "GET", &detail_uri(Uuid::new_v4()))
        .await;
    assert_eq!(body, unknown);
    let mine = f.get(&member, &format!("/api/ws/{}/airflow", f.slug)).await;
    assert_eq!(mine["instances"], json!([]));
}

#[tokio::test]
async fn the_workspace_name_is_the_one_kept_at_creation() {
    let f = Fixture::new().await;
    let admin = f.platform_user("platform_admin").await;
    let id = f.instance(f.ws.0, Row::default()).await;
    f.exec(
        "UPDATE workspaces SET name = 'renamed' WHERE id = $1",
        f.ws.0,
    )
    .await;
    let one = f.get(&admin, &detail_uri(id)).await;
    assert_eq!(one["instance"]["workspace_name"], "air");
}

fn settings(namespaces: &[&str]) -> AirflowConfig {
    let mut c = AirflowConfig {
        enabled: true,
        namespaces: namespaces.iter().map(|s| s.to_string()).collect(),
        image: "registry.example/airflow:1".into(),
        max_task_pods: 7,
        ..AirflowConfig::default()
    };
    c.database.egress = vec![json!({ "cidr": "10.0.0.5/32", "port": 5432 })];
    c.logs.egress = vec![json!({ "cidr": "10.0.0.6/32", "port": 9000 })];
    c
}

#[tokio::test]
async fn options_offer_the_listed_namespaces_no_live_instance_uses() {
    let used = format!("ns-used-{}", common::tag());
    let freed = format!("ns-freed-{}", common::tag());
    let free = format!("ns-free-{}", common::tag());
    let mut config = settings(&[&used, &freed, &free]);
    let f = Fixture::with(config.clone()).await;
    let admin = f.platform_user("platform_admin").await;
    f.instance(
        f.ws.0,
        Row {
            namespace: used.clone(),
            ..Row::default()
        },
    )
    .await;
    f.instance(
        f.ws.0,
        Row {
            namespace: freed.clone(),
            tier: "non_production",
            phase: "deleted",
            ..Row::default()
        },
    )
    .await;
    let options = f.get(&admin, &format!("{CP}/options")).await;
    assert_eq!(
        options,
        json!({
            "configured": true,
            "missing": [],
            "namespaces": [freed, free],
            "max_task_pods": 7,
            "database_mode": "supplied",
            "version": null,
        })
    );
    config.database.admin_url = "postgres://admin:pw@db/postgres".into();
    config.image = String::new();
    let f = Fixture { config, ..f }.rebuilt().await;
    let options = f.get(&admin, &format!("{CP}/options")).await;
    assert_eq!(options["database_mode"], "managed");
    assert_eq!(options["configured"], false);
    assert_eq!(options["missing"], json!(["image"]));
}

#[tokio::test]
async fn the_workspace_view_shows_only_what_the_member_may_read() {
    let f = Fixture::with(settings(&[])).await;
    let reader = role(&f.db, "workspace", &["dbt:environment:read"]).await;
    let full = role(&f.db, "workspace", &["dbt:read", "dbt:environment:read"]).await;
    let f = f.rebuilt().await;
    let (_, reader) = f.member(&reader).await;
    let (_, full) = f.member(&full).await;
    let id = f.instance(f.ws.0, Row::default()).await;
    let (project, mapped) = f.environment(f.ws.0, "production").await;
    let (_, unmapped) = f.environment(f.ws.0, "staging").await;
    f.map(mapped, id, project).await;
    // Another workspace's instance and environment never show.
    let other: Uuid = sqlx::query_scalar("SELECT id FROM workspaces WHERE slug = $1")
        .bind(&f.foreign)
        .fetch_one(&f.db.pool)
        .await
        .expect("other");
    f.instance(other, Row::default()).await;
    f.environment(other, "production").await;

    let uri = format!("/api/ws/{}/airflow", f.slug);
    let seen = f.get(&full, &uri).await;
    assert_eq!(seen["enabled"], true);
    assert_eq!(seen["instances"].as_array().expect("instances").len(), 1);
    let instance = &seen["instances"][0];
    assert_eq!(instance["state"], "waiting");
    assert_eq!(
        instance["environments"],
        json!([{ "environment_id": mapped, "project_id": project }])
    );
    assert!(instance.get("namespace").is_none(), "{instance}");
    let envs = seen["environments"].as_array().expect("environments");
    assert_eq!(envs.len(), 2);
    let find = |env: Uuid| {
        envs.iter()
            .find(|e| e["environment_id"] == json!(env))
            .expect("environment")
    };
    assert_eq!(find(mapped)["instance_id"], json!(id));
    assert_eq!(find(mapped)["deployment_type"], "production");
    assert_eq!(find(unmapped)["instance_id"], Value::Null);
    assert_eq!(find(unmapped)["deployment_type"], "staging");

    let hidden = f.get(&reader, &uri).await;
    assert_eq!(hidden["environments"], json!([]));
    assert_eq!(hidden["instances"][0]["environments"], json!([]));
}

/// The database refuses both mappings today; the view does not show them should one be there.
#[tokio::test]
async fn the_workspace_view_names_no_instance_of_another_workspace_and_no_deleted_one() {
    let f = Fixture::with(settings(&[])).await;
    let full = role(&f.db, "workspace", &["dbt:read", "dbt:environment:read"]).await;
    let f = f.rebuilt().await;
    let (_, full) = f.member(&full).await;
    let other: Uuid = sqlx::query_scalar("SELECT id FROM workspaces WHERE slug = $1")
        .bind(&f.foreign)
        .fetch_one(&f.db.pool)
        .await
        .expect("other");
    let foreign = f.instance(other, Row::default()).await;
    let (project, of_foreign) = f.environment(f.ws.0, "production").await;
    // Written past the triggers, for this one transaction.
    let mut tx = f.db.pool.begin().await.expect("begin");
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *tx)
        .await
        .expect("replica");
    sqlx::query(
        "INSERT INTO airflow.environment_instances (environment_id, instance_id, project_id) \
         VALUES ($1, $2, $3)",
    )
    .bind(of_foreign)
    .bind(foreign)
    .bind(project)
    .execute(&mut *tx)
    .await
    .expect("foreign mapping");
    tx.commit().await.expect("commit");
    let gone = f
        .instance(
            f.ws.0,
            Row {
                tier: "non_production",
                ..Row::default()
            },
        )
        .await;
    let (project, of_gone) = f.environment(f.ws.0, "staging").await;
    f.map(of_gone, gone, project).await;
    f.exec(
        "UPDATE airflow.instances SET phase = 'deleted' WHERE id = $1",
        gone,
    )
    .await;

    let seen = f.get(&full, &format!("/api/ws/{}/airflow", f.slug)).await;
    assert_eq!(seen["instances"], json!([]));
    let envs = seen["environments"].as_array().expect("environments");
    for env in [of_foreign, of_gone] {
        let one = envs
            .iter()
            .find(|e| e["environment_id"] == json!(env))
            .expect("environment");
        assert_eq!(one["instance_id"], Value::Null, "{one}");
    }
}
