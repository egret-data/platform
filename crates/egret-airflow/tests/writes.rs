//! The writes: they only record what is wanted (design §8).

mod common;

use axum::http::StatusCode;
use common::{tag, Fixture, Row};
use egret_config::AirflowConfig;
use serde_json::{json, Value};
use uuid::Uuid;

const CP: &str = "/api/control-plane/airflow/instances";

fn enabled(namespaces: &[&str]) -> AirflowConfig {
    AirflowConfig {
        enabled: true,
        namespaces: namespaces.iter().map(|n| n.to_string()).collect(),
        ..Default::default()
    }
}

/// An enabled Airflow on a database of its own, with three listed namespaces.
async fn fixture() -> (egret_test_db::TestDatabase, Fixture, String) {
    let own = egret_test_db::fresh().await.expect("test database");
    let f = Fixture::on(own.url(), enabled(&["one", "two", "three"])).await;
    let admin = f.platform_user("platform_admin").await;
    (own, f, admin)
}

fn new_instance(ws: Uuid, name: &str, tier: &str, namespace: &str) -> Value {
    json!({
        "name": name,
        "workspace_id": ws,
        "tier": tier,
        "namespace": namespace,
        "max_task_pods": 5,
    })
}

fn with(mut body: Value, field: &str, value: Value) -> Value {
    body[field] = value;
    body
}

fn coded(answer: &(StatusCode, Value)) -> (u16, &str) {
    (
        answer.0.as_u16(),
        answer.1["code"].as_str().unwrap_or_default(),
    )
}

// ── create ──────────────────────────────────────────────────────────────────

#[tokio::test]
async fn create_records_the_wanted_instance_and_audits_it() {
    let (_db, f, admin) = fixture().await;
    let name = format!("a{}", tag());
    let (status, body) = f
        .send(
            Some(&admin),
            "POST",
            CP,
            new_instance(f.ws.0, &name, "production", "one"),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    assert_eq!(body["name"], name.as_str());
    assert_eq!(body["workspace_id"], json!(f.ws.0));
    assert_eq!(body["workspace_name"], "air");
    assert_eq!(body["tier"], "production");
    assert_eq!(body["namespace"], "one");
    assert_eq!(body["max_task_pods"], 5);
    assert_eq!(body["desired"], "running");
    assert_eq!(body["phase"], "waiting");
    let id = body["id"].as_str().expect("id").to_string();
    assert_eq!(
        f.audited(),
        [(
            "airflow_instance:create".to_string(),
            Some(f.ws.0),
            Some(id),
            json!({ "name": name })
        )]
    );
}

#[tokio::test]
async fn create_names_the_invalid_field() {
    let (_db, f, admin) = fixture().await;
    let good = new_instance(f.ws.0, "good", "production", "one");
    let cases = [
        ("name", json!("Bad_Name")),
        ("name", json!("-a")),
        ("name", json!("a-")),
        ("name", json!("")),
        ("name", json!("a".repeat(41))),
        ("name", Value::Null),
        ("workspace_id", json!("nope")),
        ("tier", json!("staging")),
        ("namespace", json!("")),
        ("namespace", json!(3)),
        ("max_task_pods", json!(0)),
        ("max_task_pods", json!(21)),
        ("max_task_pods", json!(1.5)),
        ("max_task_pods", json!(5_000_000_000_i64)),
    ];
    for (field, value) in cases {
        let (status, body) = f
            .send(Some(&admin), "POST", CP, with(good.clone(), field, value))
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{field} {body}");
        assert_eq!(body["details"], json!({ "field": field }), "{body}");
    }
    assert_eq!(f.audited(), []);
    let (status, _) = f.send(Some(&admin), "POST", CP, good).await;
    assert_eq!(status, StatusCode::ACCEPTED);
}

#[tokio::test]
async fn create_answers_each_refusal_with_its_code() {
    let (_db, f, admin) = fixture().await;
    let other = common::workspace(&f).await;
    let first = new_instance(f.ws.0, "first", "production", "one");
    let (status, body) = f.send(Some(&admin), "POST", CP, first).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    f.audited();

    for (body, want) in [
        (
            new_instance(other, "x", "production", "elsewhere"),
            (422, "airflow_namespace_not_listed"),
        ),
        (
            new_instance(other, "first", "production", "two"),
            (409, "airflow_name_in_use"),
        ),
        (
            new_instance(other, "x", "production", "one"),
            (409, "airflow_namespace_in_use"),
        ),
        (
            new_instance(f.ws.0, "x", "production", "two"),
            (409, "airflow_tier_exists"),
        ),
    ] {
        let answer = f.send(Some(&admin), "POST", CP, body).await;
        assert_eq!(coded(&answer), want, "{}", answer.1);
        let audited = f.audited();
        assert_eq!(audited.len(), 1, "{want:?}");
        assert_eq!(audited[0].0, "airflow_instance:create");
        assert_eq!(audited[0].3["refused"], want.1);
    }

    let unknown = new_instance(Uuid::new_v4(), "x", "production", "two");
    let (status, _) = f.send(Some(&admin), "POST", CP, unknown).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    sqlx::query("UPDATE workspaces SET status = 'archived' WHERE id = $1")
        .bind(other)
        .execute(&f.db.pool)
        .await
        .expect("archive");
    let archived = new_instance(other, "x", "production", "two");
    let (status, _) = f.send(Some(&admin), "POST", CP, archived).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn of_two_creates_at_once_one_wins() {
    let (_db, f, admin) = fixture().await;
    let other = common::workspace(&f).await;
    let third = common::workspace(&f).await;
    // Same name, same namespace, same workspace and tier: each pair both ways round.
    let pairs = [
        (
            new_instance(f.ws.0, "same", "production", "one"),
            new_instance(other, "same", "production", "two"),
            "airflow_name_in_use",
        ),
        (
            new_instance(f.ws.0, "n1", "production", "one"),
            new_instance(other, "n2", "production", "one"),
            "airflow_namespace_in_use",
        ),
        (
            new_instance(third, "t1", "non_production", "one"),
            new_instance(third, "t2", "non_production", "two"),
            "airflow_tier_exists",
        ),
    ];
    for (a, b, code) in pairs {
        for (first, second) in [(&a, &b), (&b, &a)] {
            let (x, y) = tokio::join!(
                f.send(Some(&admin), "POST", CP, first.clone()),
                f.send(Some(&admin), "POST", CP, second.clone()),
            );
            let mut got = [coded(&x), coded(&y)];
            got.sort_unstable();
            assert_eq!(got, [(202, ""), (409, code)], "{} {}", x.1, y.1);
            sqlx::query("DELETE FROM airflow.instances")
                .execute(&f.db.pool)
                .await
                .expect("clear");
        }
    }
}

// ── stop, start, check ──────────────────────────────────────────────────────

async fn wanted(f: &Fixture, id: Uuid) -> (String, i64, i32, bool) {
    sqlx::query_as(
        "SELECT desired, generation, tries, next_at <= now() \
         FROM airflow.instances WHERE id = $1",
    )
    .bind(id)
    .fetch_one(&f.db.pool)
    .await
    .expect("instance")
}

/// Puts the reconciler's next turn off, as after a few failed tries.
const LATER: &str = "UPDATE airflow.instances SET next_at = now() + interval '1 hour', tries = 3 \
                     WHERE id = $1";

#[tokio::test]
async fn stop_start_and_check_record_what_is_wanted() {
    let (_db, f, admin) = fixture().await;
    let id = f.instance(f.ws.0, Row::default()).await;
    // Only a change of what is wanted, and every check, is a new generation.
    for (action, desired, generation) in [
        ("stop", "stopped", 2),
        ("stop", "stopped", 2),
        ("start", "running", 3),
        ("check", "running", 4),
        ("check", "running", 5),
    ] {
        f.exec(LATER, id).await;
        let uri = format!("{CP}/{id}/{action}");
        let (status, body) = f.call(Some(&admin), "POST", &uri).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{action} {body}");
        assert_eq!(body["desired"], desired);
        assert_eq!(body["generation"], generation);
        assert_eq!(body["phase"], "waiting", "the phase is the reconciler's");
        assert_eq!(
            wanted(&f, id).await,
            (desired.to_string(), generation, 0, true),
            "{action}"
        );
        let audited = f.audited();
        assert_eq!(audited.len(), 1);
        assert_eq!(audited[0].0, format!("airflow_instance:{action}"));
        assert_eq!(audited[0].2, Some(id.to_string()));
    }
}

#[tokio::test]
async fn stop_start_and_check_of_no_instance_or_a_deleted_one() {
    let (_db, f, admin) = fixture().await;
    let gone = f
        .instance(
            f.ws.0,
            Row {
                phase: "deleted",
                ..Default::default()
            },
        )
        .await;
    let going = f.instance(f.ws.0, Row::default()).await;
    f.exec(
        "UPDATE airflow.instances SET desired = 'deleted' WHERE id = $1",
        going,
    )
    .await;
    for action in ["stop", "start", "check"] {
        for id in [Uuid::new_v4(), gone] {
            let uri = format!("{CP}/{id}/{action}");
            let (status, body) = f.call(Some(&admin), "POST", &uri).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{action} {body}");
        }
        assert_eq!(f.audited(), []);
        let uri = format!("{CP}/{going}/{action}");
        let answer = f.call(Some(&admin), "POST", &uri).await;
        assert_eq!(coded(&answer), (409, "airflow_busy"), "{action}");
        assert_eq!(f.audited()[0].3["refused"], "airflow_busy");
        assert_eq!(wanted(&f, going).await.1, 1);
    }
}
