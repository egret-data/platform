//! Who may call the routes, and what they answer while no instance can be created yet.
//! Real database, real Cedar PDP, real sessions and the production CSRF layer.

mod common;

use axum::http::StatusCode;
use common::{role, Fixture};
use serde_json::{json, Value};

const ID: &str = "00000000-0000-0000-0000-000000000001";

fn reads() -> [String; 3] {
    let cp = "/api/control-plane/airflow";
    [
        format!("{cp}/instances"),
        format!("{cp}/options"),
        format!("{cp}/instances/{ID}"),
    ]
}

/// Every control-plane write, with the permission it needs.
fn writes() -> Vec<(&'static str, String, &'static str)> {
    let cp = "/api/control-plane/airflow";
    let mut v = vec![
        ("POST", format!("{cp}/instances"), "airflow:manage"),
        ("POST", format!("{cp}/keys/rotate"), "airflow:manage"),
        ("DELETE", format!("{cp}/instances/{ID}"), "airflow:delete"),
    ];
    for a in ["stop", "start", "check"] {
        v.push(("POST", format!("{cp}/instances/{ID}/{a}"), "airflow:manage"));
    }
    v
}

fn ws_routes(slug: &str) -> [(&'static str, String); 2] {
    [
        ("GET", format!("/api/ws/{slug}/airflow")),
        ("PUT", format!("/api/ws/{slug}/airflow/environments/{ID}")),
    ]
}

#[tokio::test]
async fn not_signed_in_is_401_on_every_route() {
    let f = Fixture::new().await;
    let mut all: Vec<(&str, String)> = reads().into_iter().map(|u| ("GET", u)).collect();
    all.extend(writes().into_iter().map(|(m, u, _)| (m, u)));
    all.extend(ws_routes(&f.slug));
    for (method, uri) in all {
        let (status, _) = f.call(None, method, &uri).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {uri}");
    }
}

#[tokio::test]
async fn a_role_without_the_permissions_gets_403_on_every_route() {
    let f = Fixture::new().await;
    let (_, admin_of_ws) = f.member("ws_admin").await;
    let mut all: Vec<(&str, String)> = reads().into_iter().map(|u| ("GET", u)).collect();
    all.extend(writes().into_iter().map(|(m, u, _)| (m, u)));
    for (method, uri) in all {
        let (status, body) = f.call(Some(&admin_of_ws), method, &uri).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {uri} {body}");
    }
    let nothing = role(&f.db, "workspace", &["query:run"]).await;
    let f = f.rebuilt().await;
    let (_, token) = f.member(&nothing).await;
    for (method, uri) in ws_routes(&f.slug) {
        let (status, body) = f.call(Some(&token), method, &uri).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {uri} {body}");
    }
}

#[tokio::test]
async fn a_platform_admin_reads_an_empty_list_and_what_is_missing() {
    // A database of its own: other tests leave instances behind.
    let own = egret_test_db::fresh().await.expect("test database");
    let f = Fixture::on(own.url(), Default::default()).await;
    let admin = f.platform_user("platform_admin").await;
    let [list, options, one] = reads();
    let (status, body) = f.call(Some(&admin), "GET", &list).await;
    assert_eq!((status, body), (StatusCode::OK, json!({ "instances": [] })));
    let (status, body) = f.call(Some(&admin), "GET", &options).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({
            "configured": false,
            "missing": ["enabled", "namespaces", "image", "database_egress", "logs_egress"],
            "namespaces": [],
            "max_task_pods": 20,
            "database_mode": null,
            "version": null,
        })
    );
    let (status, _) = f.call(Some(&admin), "GET", &one).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn every_write_answers_not_configured_after_the_permission_check() {
    let f = Fixture::new().await;
    let admin = f.platform_user("platform_admin").await;
    for (method, uri, _) in writes() {
        let (status, body) = f.call(Some(&admin), method, &uri).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{method} {uri}");
        assert_eq!(body["code"], "airflow_not_configured", "{method} {uri}");
    }
}

#[tokio::test]
async fn each_platform_permission_opens_only_its_routes() {
    let f = Fixture::new().await;
    for perm in ["airflow:read", "airflow:manage", "airflow:delete"] {
        let name = role(&f.db, "platform", &[perm]).await;
        let f2 = f.clone().rebuilt().await;
        let token = f2.platform_user(&name).await;
        for uri in reads() {
            let (status, _) = f2.call(Some(&token), "GET", &uri).await;
            assert_eq!(
                status != StatusCode::FORBIDDEN,
                perm == "airflow:read",
                "{perm} GET {uri}"
            );
        }
        for (method, uri, needs) in writes() {
            let (status, _) = f2.call(Some(&token), method, &uri).await;
            let want = if perm == needs {
                StatusCode::UNPROCESSABLE_ENTITY
            } else {
                StatusCode::FORBIDDEN
            };
            assert_eq!(status, want, "{perm} {method} {uri}");
        }
    }
}

#[tokio::test]
async fn the_workspace_routes_follow_the_environment_permissions() {
    let f = Fixture::new().await;
    let reader = role(&f.db, "workspace", &["dbt:environment:read"]).await;
    let manager = role(
        &f.db,
        "workspace",
        &["dbt:read", "dbt:environment:read", "dbt:environment:manage"],
    )
    .await;
    let f = f.rebuilt().await;
    let [(_, list), (_, map)] = ws_routes(&f.slug);
    let (_, reader) = f.member(&reader).await;
    let (status, body) = f.call(Some(&reader), "GET", &list).await;
    assert_eq!(
        (status, body),
        (
            StatusCode::OK,
            json!({ "enabled": false, "instances": [], "environments": [] })
        )
    );
    let (status, _) = f.call(Some(&reader), "PUT", &map).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (_, manager) = f.member(&manager).await;
    let (status, body) = f.call(Some(&manager), "PUT", &map).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["code"], "airflow_not_configured");
}

#[tokio::test]
async fn a_foreign_workspace_answers_like_an_unknown_one() {
    let f = Fixture::new().await;
    let (_, token) = f.member("ws_admin").await;
    for ((method, foreign), (_, unknown)) in ws_routes(&f.foreign)
        .into_iter()
        .zip(ws_routes("no-such-workspace"))
    {
        let (a, mut foreign_body) = f.call(Some(&token), method, &foreign).await;
        let (b, unknown_body) = f.call(Some(&token), method, &unknown).await;
        assert_eq!((a, b), (StatusCode::NOT_FOUND, StatusCode::NOT_FOUND));
        let text = foreign_body["error"]
            .as_str()
            .expect("error")
            .replace(&f.foreign, "no-such-workspace");
        foreign_body["error"] = Value::String(text);
        assert_eq!(foreign_body, unknown_body, "{method}");
    }
}

#[tokio::test]
async fn an_archived_workspace_is_unknown() {
    let f = Fixture::new().await;
    let admin = f.platform_user("platform_admin").await;
    sqlx::query("UPDATE workspaces SET status = 'archived' WHERE id = $1")
        .bind(f.ws.0)
        .execute(&f.db.pool)
        .await
        .expect("archive");
    for (method, uri) in ws_routes(&f.slug) {
        let (status, _) = f.call(Some(&admin), method, &uri).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} {uri}");
    }
}

#[tokio::test]
async fn without_dbt_a_member_is_told_so_and_a_stranger_learns_nothing() {
    let f = Fixture::new().await;
    f.dbt(false).await;
    let (_, token) = f.member("ws_admin").await;
    for (method, uri) in ws_routes(&f.slug) {
        let (status, body) = f.call(Some(&token), method, &uri).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {uri}");
        assert_eq!(body["code"], "feature_disabled", "{method} {uri}");
    }
    for (method, uri) in ws_routes(&f.foreign) {
        let (status, _) = f.call(Some(&token), method, &uri).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} {uri}");
    }
}
