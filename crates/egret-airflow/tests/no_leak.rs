//! No answer carries a secret, a secret's id, or what a server said when it failed.

mod common;

use axum::http::StatusCode;
use common::{Fixture, Row};
use uuid::Uuid;

#[tokio::test]
async fn no_answer_holds_the_marker_of_anything_internal() {
    let f = Fixture::new().await;
    let admin = f.platform_user("platform_admin").await;
    let marker = format!("LEAK{}", common::tag());
    let secret: Uuid = sqlx::query_scalar("INSERT INTO secrets (kind) VALUES ($1) RETURNING id")
        .bind(&marker)
        .fetch_one(&f.db.pool)
        .await
        .expect("secret");
    sqlx::query(
        "INSERT INTO secret_data (secret_id, key, nonce, ciphertext, key_id) \
         VALUES ($1, $2, $3, $3, $2)",
    )
    .bind(secret)
    .bind(&marker)
    .bind(marker.as_bytes())
    .execute(&f.db.pool)
    .await
    .expect("secret data");
    let id = f.instance(f.ws.0, Row::default()).await;
    let lease = Uuid::new_v4();
    sqlx::query(
        "UPDATE airflow.instances SET running_image = $2, lease_token = $3, \
         lease_until = now(), tries = 4 WHERE id = $1",
    )
    .bind(id)
    .bind(format!("{marker}.example/airflow:1"))
    .bind(lease)
    .execute(&f.db.pool)
    .await
    .expect("internal columns");
    sqlx::query(
        "INSERT INTO airflow.instance_keys (instance_id, purpose, kid, secret_id, state) \
         VALUES ($1, 'db_password', 'k1', $2, 'active')",
    )
    .bind(id)
    .bind(secret)
    .execute(&f.db.pool)
    .await
    .expect("key");
    f.exec(
        "INSERT INTO airflow.instance_events (instance_id, phase, reason) \
         VALUES ($1, 'blocked', 'database_unreachable')",
        id,
    )
    .await;
    let (project, env) = f.environment(f.ws.0, "production").await;
    f.map(env, id, project).await;

    let cp = "/api/control-plane/airflow";
    let mut calls = vec![
        ("GET", format!("{cp}/instances")),
        ("GET", format!("{cp}/options")),
        ("GET", format!("{cp}/instances/{id}")),
        ("GET", format!("/api/ws/{}/airflow", f.slug)),
        (
            "PUT",
            format!("/api/ws/{}/airflow/environments/{env}", f.slug),
        ),
        ("POST", format!("{cp}/instances")),
        ("POST", format!("{cp}/keys/rotate")),
        ("DELETE", format!("{cp}/instances/{id}")),
    ];
    for action in ["stop", "start", "check"] {
        calls.push(("POST", format!("{cp}/instances/{id}/{action}")));
    }
    for (method, uri) in calls {
        let (status, body) = f.call(Some(&admin), method, &uri).await;
        assert!(!status.is_server_error(), "{method} {uri} {body}");
        if method == "GET" {
            assert_eq!(status, StatusCode::OK, "{method} {uri} {body}");
        }
        let text = body.to_string();
        for internal in [marker.clone(), secret.to_string(), lease.to_string()] {
            assert!(!text.contains(&internal), "{method} {uri} holds {internal}");
        }
    }
}
