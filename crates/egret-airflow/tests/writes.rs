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
async fn a_start_of_an_instance_that_is_held_is_a_new_generation() {
    let (_db, f, admin) = fixture().await;
    let id = f.instance(f.ws.0, Row::default()).await;
    f.exec(
        "UPDATE airflow.instances SET held = true, halted = true WHERE id = $1",
        id,
    )
    .await;
    // The second one finds nothing held any more.
    for _ in 0..2 {
        let (status, body) = f
            .call(Some(&admin), "POST", &format!("{CP}/{id}/start"))
            .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{body}");
        assert_eq!(body["generation"], 2);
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

// ── delete ──────────────────────────────────────────────────────────────────

async fn mappings(f: &Fixture, id: Uuid) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM airflow.environment_instances WHERE instance_id = $1")
        .bind(id)
        .fetch_one(&f.db.pool)
        .await
        .expect("mappings")
}

async fn removal(f: &Fixture, id: Uuid) -> (String, bool, bool) {
    sqlx::query_as(
        "SELECT desired, delete_data, cluster_already_removed \
         FROM airflow.instances WHERE id = $1",
    )
    .bind(id)
    .fetch_one(&f.db.pool)
    .await
    .expect("instance")
}

/// An instance named `doomed` with one mapped environment.
async fn doomed(f: &Fixture) -> Uuid {
    let id = f
        .instance(
            f.ws.0,
            Row {
                name: "doomed".into(),
                ..Default::default()
            },
        )
        .await;
    let (project, env) = f.environment(f.ws.0, "production").await;
    f.map(env, id, project).await;
    id
}

#[tokio::test]
async fn delete_wants_it_gone_and_removes_the_mappings() {
    let (_db, f, admin) = fixture().await;
    let id = doomed(&f).await;
    f.exec(LATER, id).await;
    let (status, body) = f
        .send(Some(&admin), "DELETE", &format!("{CP}/{id}"), json!({}))
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    assert_eq!(body["desired"], "deleted");
    assert_eq!(body["delete_data"], false);
    assert_eq!(body["generation"], 2);
    assert_eq!(wanted(&f, id).await, ("deleted".into(), 2, 0, true));
    assert_eq!(mappings(&f, id).await, 0);
    assert_eq!(
        f.audited(),
        [(
            "airflow_instance:delete".to_string(),
            Some(f.ws.0),
            Some(id.to_string()),
            json!({ "name": "doomed", "delete_data": false, "cluster_already_removed": false })
        )]
    );
}

#[tokio::test]
async fn delete_checks_the_name_and_the_claim_about_the_cluster() {
    let (_db, f, admin) = fixture().await;
    let id = doomed(&f).await;
    let uri = format!("{CP}/{id}");
    for (body, field) in [
        (json!({ "delete_data": true }), "confirm_name"),
        (
            json!({ "delete_data": true, "confirm_name": "Doomed" }),
            "confirm_name",
        ),
        (json!({ "confirm_name": "other" }), "confirm_name"),
        (json!({ "confirm_name": 1 }), "confirm_name"),
        (json!({ "delete_data": "yes" }), "delete_data"),
        (
            json!({ "cluster_already_removed": true }),
            "cluster_already_removed",
        ),
        (
            json!({ "cluster_already_removed": 1 }),
            "cluster_already_removed",
        ),
    ] {
        let (status, answer) = f.send(Some(&admin), "DELETE", &uri, body.clone()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body} {answer}");
        assert_eq!(answer["details"], json!({ "field": field }), "{body}");
    }
    assert_eq!(removal(&f, id).await, ("running".into(), false, false));
    assert_eq!(mappings(&f, id).await, 1);

    let body = json!({ "delete_data": true, "confirm_name": "doomed" });
    let (status, answer) = f.send(Some(&admin), "DELETE", &uri, body).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
    assert_eq!(removal(&f, id).await, ("deleted".into(), true, false));
}

#[tokio::test]
async fn a_second_delete_is_busy_unless_it_says_the_cluster_objects_are_gone() {
    let (_db, f, admin) = fixture().await;
    let id = doomed(&f).await;
    let uri = format!("{CP}/{id}");
    let (status, _) = f.send(Some(&admin), "DELETE", &uri, json!({})).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    f.audited();
    let answer = f.send(Some(&admin), "DELETE", &uri, json!({})).await;
    assert_eq!(coded(&answer), (409, "airflow_busy"));
    assert_eq!(f.audited()[0].3["refused"], "airflow_busy");

    // The reconciler finds the namespace gone while it deletes.
    f.exec(
        "UPDATE airflow.instances SET namespace_gone = true, phase = 'blocked', \
         reason = 'namespace' WHERE id = $1",
        id,
    )
    .await;
    let answer = f.send(Some(&admin), "DELETE", &uri, json!({})).await;
    assert_eq!(coded(&answer), (409, "airflow_busy"));
    f.audited();
    let body = json!({ "cluster_already_removed": true });
    let (status, answer) = f.send(Some(&admin), "DELETE", &uri, body.clone()).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
    assert_eq!(removal(&f, id).await, ("deleted".into(), false, true));
    assert_eq!(f.audited()[0].3["cluster_already_removed"], true);
    // Said once; there is nothing more to say.
    let answer = f.send(Some(&admin), "DELETE", &uri, body).await;
    assert_eq!(coded(&answer), (409, "airflow_busy"));
}

#[tokio::test]
async fn the_data_chosen_for_removal_stays_chosen_when_the_cluster_is_said_to_be_gone() {
    let (_db, f, admin) = fixture().await;
    let keep = json!({});
    let drop = json!({ "delete_data": true, "confirm_name": "doomed" });
    let gone = json!({ "cluster_already_removed": true });
    let gone_drop = json!({ "cluster_already_removed": true, "delete_data": true,
                            "confirm_name": "doomed" });
    for (first, second, removed) in [
        (&drop, &gone, true),
        (&keep, &gone_drop, true),
        (&drop, &gone_drop, true),
        (&keep, &gone, false),
    ] {
        let id = doomed(&f).await;
        let uri = format!("{CP}/{id}");
        let (status, answer) = f.send(Some(&admin), "DELETE", &uri, first.clone()).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
        f.exec(
            "UPDATE airflow.instances SET namespace_gone = true, phase = 'blocked', \
             reason = 'namespace' WHERE id = $1",
            id,
        )
        .await;
        // The name is asked for as in the first request, and a refusal changes nothing.
        for (body, field) in [
            (
                json!({ "cluster_already_removed": true, "delete_data": true }),
                "confirm_name",
            ),
            (
                json!({ "cluster_already_removed": true, "confirm_name": "other" }),
                "confirm_name",
            ),
        ] {
            let (status, answer) = f.send(Some(&admin), "DELETE", &uri, body).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
            assert_eq!(answer["details"], json!({ "field": field }));
        }
        let before = first["delete_data"] == true;
        assert_eq!(removal(&f, id).await, ("deleted".into(), before, false));
        f.audited();
        let (status, answer) = f.send(Some(&admin), "DELETE", &uri, second.clone()).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{answer}");
        assert_eq!(answer["delete_data"], removed, "{first} {second}");
        assert_eq!(removal(&f, id).await, ("deleted".into(), removed, true));
        // The audit log says what happens to the data, not only what this request repeated.
        assert_eq!(f.audited()[0].3["delete_data"], removed);
        sqlx::query("DELETE FROM airflow.instances")
            .execute(&f.db.pool)
            .await
            .expect("clear");
    }
}

#[tokio::test]
async fn delete_of_no_instance_is_404() {
    let (_db, f, admin) = fixture().await;
    let uri = format!("{CP}/{}", Uuid::new_v4());
    let (status, _) = f.send(Some(&admin), "DELETE", &uri, json!({})).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(f.audited(), []);
}

#[tokio::test]
async fn of_two_deletes_at_once_one_wins() {
    let (_db, f, admin) = fixture().await;
    let keep = json!({});
    let drop = json!({ "delete_data": true, "confirm_name": "doomed" });
    for (first, second) in [(&keep, &drop), (&drop, &keep)] {
        let id = doomed(&f).await;
        let uri = format!("{CP}/{id}");
        let (x, y) = common::in_turn(
            &f,
            id,
            f.send(Some(&admin), "DELETE", &uri, first.clone()),
            f.send(Some(&admin), "DELETE", &uri, second.clone()),
        )
        .await;
        assert_eq!(coded(&x), (202, ""), "{}", x.1);
        assert_eq!(coded(&y), (409, "airflow_busy"), "{}", y.1);
        assert_eq!(removal(&f, id).await.1, first["delete_data"] == true);
        sqlx::query("DELETE FROM airflow.instances")
            .execute(&f.db.pool)
            .await
            .expect("clear");
    }
}

// ── map and unmap ───────────────────────────────────────────────────────────

fn map_uri(slug: &str, env: Uuid) -> String {
    format!("/api/ws/{slug}/airflow/environments/{env}")
}

async fn used_by(f: &Fixture, env: Uuid) -> Option<Uuid> {
    sqlx::query_scalar(
        "SELECT instance_id FROM airflow.environment_instances WHERE environment_id = $1",
    )
    .bind(env)
    .fetch_optional(&f.db.pool)
    .await
    .expect("mapping")
}

fn to(instance: Uuid) -> Value {
    json!({ "instance_id": instance })
}

/// One more staging environment of the project.
async fn staging_env(f: &Fixture, project: Uuid) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO dbt.environments (project_id, name, deployment_type, target_catalog, \
         target_schema, dbt_version, run_as_principal) \
         VALUES ($1, $2, 'staging', 'c', 's', '1.10', 'svc') RETURNING id",
    )
    .bind(project)
    .bind(format!("env{}", tag()))
    .fetch_one(&f.db.pool)
    .await
    .expect("environment")
}

fn non_production() -> Row {
    Row {
        tier: "non_production",
        ..Default::default()
    }
}

#[tokio::test]
async fn map_and_unmap_answer_the_instance_and_are_audited() {
    let (_db, f, _) = fixture().await;
    let (_, token) = f.member("ws_admin").await;
    let id = f.instance(f.ws.0, Row::default()).await;
    let (project, env) = f.environment(f.ws.0, "production").await;
    let uri = map_uri(&f.slug, env);
    let detail = |audited: &[(String, Option<Uuid>, Option<String>, Value)]| {
        audited
            .iter()
            .map(|(action, ws, id, detail)| {
                assert_eq!(*ws, Some(f.ws.0));
                assert_eq!(detail["environment_id"], json!(env));
                assert_eq!(detail["project_id"], json!(project));
                (action.clone(), id.clone())
            })
            .collect::<Vec<_>>()
    };
    let (status, body) = f.send(Some(&token), "PUT", &uri, to(id)).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    assert_eq!(body["id"], json!(id));
    assert_eq!(
        body["environments"],
        json!([{ "environment_id": env, "project_id": project }])
    );
    assert_eq!(used_by(&f, env).await, Some(id));
    assert_eq!(wanted(&f, id).await, ("running".into(), 2, 0, true));
    let mapped = (
        "airflow_instance:map_environment".into(),
        Some(id.to_string()),
    );
    assert_eq!(detail(&f.audited()), [mapped]);

    // Said again, nothing changes.
    let (status, _) = f.send(Some(&token), "PUT", &uri, to(id)).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(wanted(&f, id).await.1, 2);
    assert_eq!(f.audited(), []);

    let none = json!({ "instance_id": null });
    let (status, body) = f.send(Some(&token), "PUT", &uri, none.clone()).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    assert_eq!(
        (&body["id"], &body["environments"]),
        (&json!(id), &json!([]))
    );
    assert_eq!(used_by(&f, env).await, None);
    assert_eq!(wanted(&f, id).await.1, 3);
    let unmapped = (
        "airflow_instance:unmap_environment".into(),
        Some(id.to_string()),
    );
    assert_eq!(detail(&f.audited()), [unmapped]);

    let (status, _) = f.send(Some(&token), "PUT", &uri, none).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "nothing to unmap");
}

#[tokio::test]
async fn mapping_stays_inside_the_workspace_both_ways() {
    let (_db, f, _) = fixture().await;
    let (_, token) = f.member("ws_admin").await;
    let other = common::workspace(&f).await;
    let mine = f.instance(f.ws.0, Row::default()).await;
    let theirs = f.instance(other, Row::default()).await;
    let (_, my_env) = f.environment(f.ws.0, "production").await;
    let (their_project, their_env) = f.environment(other, "production").await;
    for (env, instance) in [
        (my_env, theirs),
        (their_env, mine),
        (their_env, theirs),
        (Uuid::new_v4(), mine),
        (my_env, Uuid::new_v4()),
    ] {
        let uri = map_uri(&f.slug, env);
        let (status, body) = f.send(Some(&token), "PUT", &uri, to(instance)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    }
    // Nor can another workspace's mapping be taken away.
    f.map(their_env, theirs, their_project).await;
    let uri = map_uri(&f.slug, their_env);
    let none = json!({ "instance_id": null });
    let (status, _) = f.send(Some(&token), "PUT", &uri, none).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(used_by(&f, their_env).await, Some(theirs));
    assert_eq!(f.audited(), []);
}

#[tokio::test]
async fn map_answers_each_refusal_with_its_code() {
    let (_db, f, _) = fixture().await;
    let (_, token) = f.member("ws_admin").await;
    let production = f.instance(f.ws.0, Row::default()).await;
    let (project, env) = f.environment(f.ws.0, "production").await;
    let (_, staging) = f.environment(f.ws.0, "staging").await;
    let development = f.instance(f.ws.0, non_production()).await;
    let second = staging_env(&f, project).await;
    let third = staging_env(&f, project).await;

    let uri = map_uri(&f.slug, env);
    for body in [json!({}), json!({ "instance_id": "x" })] {
        let (status, answer) = f.send(Some(&token), "PUT", &uri, body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
        assert_eq!(answer["details"], json!({ "field": "instance_id" }));
    }
    let answer = f
        .send(
            Some(&token),
            "PUT",
            &map_uri(&f.slug, staging),
            to(production),
        )
        .await;
    assert_eq!(coded(&answer), (422, "airflow_tier_mismatch"));
    assert_eq!(f.audited()[0].3["refused"], "airflow_tier_mismatch");

    let uri = map_uri(&f.slug, second);
    let (status, _) = f.send(Some(&token), "PUT", &uri, to(development)).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let uri = map_uri(&f.slug, third);
    let answer = f.send(Some(&token), "PUT", &uri, to(development)).await;
    assert_eq!(coded(&answer), (409, "airflow_environment_mapped"));

    f.exec(
        "UPDATE airflow.instances SET desired = 'deleted' WHERE id = $1",
        development,
    )
    .await;
    let answer = f.send(Some(&token), "PUT", &uri, to(development)).await;
    assert_eq!(coded(&answer), (409, "airflow_busy"));
}

#[tokio::test]
async fn a_mapping_and_a_delete_at_once_leave_no_mapping() {
    let (_db, f, admin) = fixture().await;
    let (_, token) = f.member("ws_admin").await;
    for mapping_first in [true, false] {
        let id = f
            .instance(
                f.ws.0,
                Row {
                    tier: "production",
                    ..Default::default()
                },
            )
            .await;
        let (_, env) = f.environment(f.ws.0, "production").await;
        let (map, delete) = (map_uri(&f.slug, env), format!("{CP}/{id}"));
        let map = f.send(Some(&token), "PUT", &map, to(id));
        let delete = f.send(Some(&admin), "DELETE", &delete, json!({}));
        let (mapped, deleted) = if mapping_first {
            common::in_turn(&f, id, map, delete).await
        } else {
            let (d, m) = common::in_turn(&f, id, delete, map).await;
            (m, d)
        };
        assert_eq!(coded(&deleted), (202, ""), "{}", deleted.1);
        let want = if mapping_first {
            (202, "")
        } else {
            (409, "airflow_busy")
        };
        assert_eq!(coded(&mapped), want, "{}", mapped.1);
        assert_eq!(used_by(&f, env).await, None);
        sqlx::query("DELETE FROM airflow.instances")
            .execute(&f.db.pool)
            .await
            .expect("clear");
    }
}

#[tokio::test]
async fn of_two_mappings_at_once_both_apply_in_turn() {
    let (_db, f, _) = fixture().await;
    let (_, token) = f.member("ws_admin").await;
    for reversed in [false, true] {
        let a = f.instance(f.ws.0, non_production()).await;
        let (project, one) = f.environment(f.ws.0, "staging").await;
        let two = staging_env(&f, project).await;
        // Two environments of one project want the same instance: one gets it.
        let (first, second) = if reversed { (two, one) } else { (one, two) };
        let (u, v) = (map_uri(&f.slug, first), map_uri(&f.slug, second));
        let (x, y) = common::in_turn(
            &f,
            a,
            f.send(Some(&token), "PUT", &u, to(a)),
            f.send(Some(&token), "PUT", &v, to(a)),
        )
        .await;
        assert_eq!(coded(&x), (202, ""), "{}", x.1);
        assert_eq!(coded(&y), (409, "airflow_environment_mapped"), "{}", y.1);
        assert_eq!(used_by(&f, first).await, Some(a));
        assert_eq!(used_by(&f, second).await, None);
        sqlx::query("DELETE FROM airflow.environment_instances")
            .execute(&f.db.pool)
            .await
            .expect("clear");
        sqlx::query("DELETE FROM airflow.instances")
            .execute(&f.db.pool)
            .await
            .expect("clear");
    }
}

#[tokio::test]
async fn an_environment_with_safe_publish_is_not_mapped() {
    let (_db, f, _) = fixture().await;
    let (_, token) = f.member("ws_admin").await;
    let id = f.instance(f.ws.0, non_production()).await;
    let (_, env) = f.environment(f.ws.0, "staging").await;
    sqlx::query(
        "UPDATE dbt.environments SET wap = jsonb_build_object('enabled', true) WHERE id = $1",
    )
    .bind(env)
    .execute(&f.db.pool)
    .await
    .expect("safe publish");
    let answer = f
        .send(Some(&token), "PUT", &map_uri(&f.slug, env), to(id))
        .await;
    assert_eq!(
        coded(&answer),
        (409, "airflow_safe_publish"),
        "{}",
        answer.1
    );
    assert_eq!(used_by(&f, env).await, None);
}

#[tokio::test]
async fn a_held_pointer_keeps_the_mapping_and_the_instance() {
    let (_db, f, admin) = fixture().await;
    let (_, token) = f.member("ws_admin").await;
    let id = f.instance(f.ws.0, non_production()).await;
    let (project, env) = f.environment(f.ws.0, "staging").await;
    f.map(env, id, project).await;
    let uri = map_uri(&f.slug, env);
    for holder in ["deployment", "try"] {
        sqlx::query(
            "UPDATE airflow.pointers SET holder_kind = $2, holder_id = gen_random_uuid(), \
             held_since = now() WHERE environment_id = $1",
        )
        .bind(env)
        .bind(holder)
        .execute(&f.db.pool)
        .await
        .expect("hold");
        for answer in [
            f.send(Some(&token), "PUT", &uri, json!({ "instance_id": null }))
                .await,
            f.send(Some(&admin), "DELETE", &format!("{CP}/{id}"), json!({}))
                .await,
        ] {
            assert_eq!(
                coded(&answer),
                (409, "airflow_pointer_held"),
                "{}",
                answer.1
            );
            assert_eq!(answer.1["details"], json!({ "holder": holder }));
        }
        assert_eq!(used_by(&f, env).await, Some(id));
        assert_eq!(removal(&f, id).await.0, "running");
    }
}

/// Until somebody waits for a lock in this test's database.
async fn somebody_waits(pool: &sqlx::PgPool) {
    for _ in 0..500 {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity \
             WHERE datname = current_database() AND wait_event_type = 'Lock'",
        )
        .fetch_one(pool)
        .await
        .expect("activity");
        if waiting > 0 {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("nobody waits for a lock");
}

/// The order of all of A4 is project, then instance. A mapping that took the instance first
/// would end in a deadlock with whoever holds the project and then wants the instance.
#[tokio::test]
async fn a_mapping_locks_the_project_before_the_instance() {
    let (_db, f, _) = fixture().await;
    let (_, token) = f.member("ws_admin").await;
    let id = f.instance(f.ws.0, non_production()).await;
    let (project, env) = f.environment(f.ws.0, "staging").await;
    let uri = map_uri(&f.slug, env);
    // Ten new mappings, each unmapped again.
    for _ in 0..10 {
        let mut holder = f.db.pool.begin().await.expect("begin");
        sqlx::query("SELECT id FROM dbt.projects WHERE id = $1 FOR UPDATE")
            .bind(project)
            .execute(&mut *holder)
            .await
            .expect("project");
        let wants_the_instance = async {
            somebody_waits(&f.db.pool).await;
            sqlx::query("SELECT id FROM airflow.instances WHERE id = $1 FOR SHARE")
                .bind(id)
                .execute(&mut *holder)
                .await
                .expect("the instance, without a deadlock");
            holder.commit().await.expect("commit");
        };
        let (mapped, ()) = tokio::join!(
            f.send(Some(&token), "PUT", &uri, json!({ "instance_id": id })),
            wants_the_instance
        );
        assert_eq!(mapped.0, StatusCode::ACCEPTED, "{}", mapped.1);
        let unmapped = f
            .send(Some(&token), "PUT", &uri, json!({ "instance_id": null }))
            .await;
        assert_eq!(unmapped.0, StatusCode::ACCEPTED, "{}", unmapped.1);
    }
}
