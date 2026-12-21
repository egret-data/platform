//! Project CRUD + connection test against a real database, the real Cedar PDP and the real
//! `WsContext`: workspace containment, engine/secret cross-checks, audit, and the redaction
//! of a git credential in the probe result.

mod common;
use axum::http::StatusCode;
use common::{engine, unknown_engine, Fixture, User};
use egret_audit::AuditEvent;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use uuid::Uuid;

fn body(engine_id: Uuid, name: &str) -> Value {
    json!({
        "name": name,
        "repo_url": "https://git.example.test:1/acme/shop.git",
        "engine_database_id": engine_id,
        "dev_catalog": "dbt_dev",
    })
}

async fn create(fx: &Fixture, who: &User, v: &Value) -> (StatusCode, Value) {
    fx.send_json("POST", "/projects", Some(who), true, &v.to_string())
        .await
}

async fn setup() -> (Fixture, User, Uuid) {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let admin = fx.member("dbt_secret_manager").await;
    let eng = engine(&fx, fx.ws.0, "trino", Some("ranger"), 1).await;
    (fx, admin, eng)
}

#[tokio::test]
async fn crud_roundtrip_applies_defaults_and_audits() {
    let (fx, admin, eng) = setup().await;
    let (s, p) = create(&fx, &admin, &body(eng, "Shop")).await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    assert_eq!(p["default_branch"], "main");
    assert_eq!(p["subdirectory"], "");
    assert_eq!(p["dbt_version"], "1.10");
    assert_eq!(p["git_secret_id"], Value::Null);
    let id = p["id"].as_str().unwrap().to_string();

    let (s, list) = fx.send("GET", "/projects", Some(&admin), false).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(list.as_array().unwrap().len(), 1);
    let (s, got) = fx
        .send("GET", &format!("/projects/{id}"), Some(&admin), false)
        .await;
    assert_eq!((s, got["name"].as_str()), (StatusCode::OK, Some("Shop")));

    let patch = json!({"name": "Shop2", "subdirectory": "/analytics/", "default_branch": "trunk"});
    let (s, up) = fx
        .send_json(
            "PATCH",
            &format!("/projects/{id}"),
            Some(&admin),
            true,
            &patch.to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{up}");
    assert_eq!(up["name"], "Shop2");
    assert_eq!(up["subdirectory"], "analytics");
    assert_eq!(up["default_branch"], "trunk");
    assert_eq!(
        up["repo_url"], "https://git.example.test:1/acme/shop.git",
        "untouched"
    );

    let (s, _) = fx
        .send("DELETE", &format!("/projects/{id}"), Some(&admin), true)
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (s, _) = fx
        .send("GET", &format!("/projects/{id}"), Some(&admin), false)
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    let actions: Vec<String> = fx
        .drain_audit()
        .await
        .into_iter()
        .filter_map(|e| match e {
            AuditEvent::Mutation {
                action,
                workspace_id,
                resource_id,
                ..
            } => {
                assert_eq!(workspace_id, Some(fx.ws.0));
                assert_eq!(resource_id.as_deref(), Some(id.as_str()));
                Some(action)
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        actions,
        [
            "dbt_project:create",
            "dbt_project:update",
            "dbt_project:delete"
        ]
    );
}

#[tokio::test]
async fn duplicate_name_is_409() {
    let (fx, admin, eng) = setup().await;
    assert_eq!(
        create(&fx, &admin, &body(eng, "Dup")).await.0,
        StatusCode::CREATED
    );
    let (s, b) = create(&fx, &admin, &body(eng, "Dup")).await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
}

#[tokio::test]
async fn a_project_of_another_workspace_is_404_everywhere() {
    let (fx, admin, eng) = setup().await;
    let (_, p) = create(&fx, &admin, &body(eng, "Mine")).await;
    let id = p["id"].as_str().unwrap().to_string();

    // A second workspace with its own admin and the same feature switched on.
    let other = Fixture::new().await;
    other.set_feature(true).await;
    let intruder = other.member("ws_admin").await;
    // Same project id, addressed through the OTHER workspace's slug.
    for (m, rest) in [
        ("GET", format!("/projects/{id}")),
        ("PATCH", format!("/projects/{id}")),
        ("DELETE", format!("/projects/{id}")),
        ("POST", format!("/projects/{id}/test-connection")),
    ] {
        let (s, b) = other.send(m, &rest, Some(&intruder), true).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{m} {rest}: {b}");
    }
    let (_, list) = other.send("GET", "/projects", Some(&intruder), false).await;
    assert_eq!(list.as_array().unwrap().len(), 0);
    // ... and it is intact for its owner.
    let (s, _) = fx
        .send("GET", &format!("/projects/{id}"), Some(&admin), false)
        .await;
    assert_eq!(s, StatusCode::OK);
}

#[tokio::test]
async fn engine_must_be_ranger_trino_or_starrocks_of_this_workspace() {
    let (fx, admin, _) = setup().await;
    // OPA profile and a plain (unlinked) connection cannot enforce a personal schema.
    let opa = engine(&fx, fx.ws.0, "trino", Some("opa"), 1).await;
    let plain = engine(&fx, fx.ws.0, "trino", None, 1).await;
    for e in [opa, plain] {
        let (s, b) = create(&fx, &admin, &body(e, "X")).await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{b}");
        assert_eq!(b["code"], "personal_schema_unsupported");
    }
    // StarRocks binds for CI, preview and data diff, whatever its profile.
    for (i, mech) in [Some("ranger"), None].into_iter().enumerate() {
        let sr = engine(&fx, fx.ws.0, "starrocks", mech, 1).await;
        let (s, b) = create(&fx, &admin, &body(sr, &format!("SR{i}"))).await;
        assert_eq!(s, StatusCode::CREATED, "{b}");
        assert_eq!(b["engine_kind"], "starrocks");
    }
    // Any other engine is refused with the sentence the form shows.
    for kind in ["postgres", "mysql", "clickhouse"] {
        let e = unknown_engine(&fx, fx.ws.0, kind).await;
        let (s, b) = create(&fx, &admin, &body(e, "X")).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{kind}: {b}");
        assert!(
            b.to_string()
                .contains(&format!("dbt supports Trino and StarRocks, not {kind}")),
            "{kind}: {b}"
        );
    }
    // A connection of another workspace is invisible, whatever its engine, and so is a missing id.
    let other = Fixture::new().await;
    for kind in ["trino", "starrocks"] {
        let foreign = engine(&other, other.ws.0, kind, Some("ranger"), 1).await;
        let (s, b) = create(&fx, &admin, &body(foreign, "X")).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{kind}: {b}");
        assert!(b
            .to_string()
            .contains("no such connection in this workspace"));
    }
    let (s, _) = create(&fx, &admin, &body(Uuid::new_v4(), "X")).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (_, list) = fx.send("GET", "/projects", Some(&admin), false).await;
    assert_eq!(
        list.as_array().unwrap().len(),
        2,
        "only the two StarRocks projects"
    );
}

#[tokio::test]
async fn the_engine_can_be_changed_between_trino_and_starrocks_but_not_to_another_engine() {
    let (fx, admin, trino) = setup().await;
    let sr = engine(&fx, fx.ws.0, "starrocks", Some("ranger"), 1).await;
    let pg = unknown_engine(&fx, fx.ws.0, "postgres").await;
    let opa = engine(&fx, fx.ws.0, "trino", Some("opa"), 1).await;
    let other = Fixture::new().await;
    let foreign = engine(&other, other.ws.0, "starrocks", Some("ranger"), 1).await;
    let (s, p) = create(&fx, &admin, &body(trino, "Swap")).await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    let url = format!("/projects/{}", p["id"].as_str().unwrap());
    let patch = |e: Uuid| json!({ "engine_database_id": e }).to_string();

    let (s, r) = fx
        .send_json("PATCH", &url, Some(&admin), true, &patch(sr))
        .await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert_eq!(r["engine_kind"], "starrocks");
    let (s, r) = fx
        .send_json("PATCH", &url, Some(&admin), true, &patch(trino))
        .await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert_eq!(r["engine_kind"], "trino");
    // Refused moves leave the project where it was.
    let (s, r) = fx
        .send_json("PATCH", &url, Some(&admin), true, &patch(pg))
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{r}");
    assert!(r
        .to_string()
        .contains("dbt supports Trino and StarRocks, not postgres"));
    let (s, r) = fx
        .send_json("PATCH", &url, Some(&admin), true, &patch(foreign))
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{r}");
    let (s, r) = fx
        .send_json("PATCH", &url, Some(&admin), true, &patch(opa))
        .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{r}");
    assert_eq!(r["code"], "personal_schema_unsupported");
    let (_, got) = fx.send("GET", &url, Some(&admin), false).await;
    assert_eq!(got["engine_kind"], "trino");
    assert_eq!(got["engine_database_id"], json!(trino));
}

#[tokio::test]
async fn binding_a_starrocks_connection_needs_the_same_rights_as_a_trino_one() {
    let (fx, admin, _) = setup().await;
    let sr = engine(&fx, fx.ws.0, "starrocks", Some("ranger"), 1).await;
    let reader = fx.member("ws_editor").await;
    let (s, _) = create(&fx, &reader, &body(sr, "NoRights")).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (_, list) = fx.send("GET", "/projects", Some(&admin), false).await;
    assert!(list.as_array().unwrap().is_empty());
}

#[tokio::test]
async fn git_secret_must_be_a_git_credential_of_this_workspace() {
    let (fx, admin, eng) = setup().await;
    let pat = BTreeMap::from([
        ("username".to_string(), "bot".to_string()),
        ("password".to_string(), "S3cretPAT-1234".to_string()),
    ]);
    let good = fx
        .secrets
        .create_typed(
            Some(fx.ws.0),
            "git-pat",
            None,
            "kubernetes.io/basic-auth",
            &pat,
        )
        .await
        .unwrap();
    let opaque = fx
        .secrets
        .create_typed(
            Some(fx.ws.0),
            "not-git",
            None,
            "Opaque",
            &BTreeMap::from([("k".to_string(), "v".to_string())]),
        )
        .await
        .unwrap();
    let other = Fixture::new().await;
    let foreign = other
        .secrets
        .create_typed(
            Some(other.ws.0),
            "git-pat",
            None,
            "kubernetes.io/basic-auth",
            &pat,
        )
        .await
        .unwrap();

    for bad in [opaque, foreign, Uuid::new_v4()] {
        let mut b = body(eng, "S");
        b["git_secret_id"] = json!(bad);
        let (s, r) = create(&fx, &admin, &b).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{r}");
    }
    let mut b = body(eng, "S");
    b["git_secret_id"] = json!(good);
    let (s, p) = create(&fx, &admin, &b).await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    assert_eq!(p["git_secret_id"], json!(good));

    // The credential is never echoed; it can be detached, but not both ways at once.
    assert!(!p.to_string().contains("S3cretPAT"));
    let id = p["id"].as_str().unwrap();
    let both = json!({"git_secret_id": good, "clear_git_secret": true});
    let (s, _) = fx
        .send_json(
            "PATCH",
            &format!("/projects/{id}"),
            Some(&admin),
            true,
            &both.to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, up) = fx
        .send_json(
            "PATCH",
            &format!("/projects/{id}"),
            Some(&admin),
            true,
            &json!({"clear_git_secret": true}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{up}");
    assert_eq!(up["git_secret_id"], Value::Null);
}

#[tokio::test]
async fn hostile_input_is_refused_before_it_reaches_git() {
    let (fx, admin, eng) = setup().await;
    for url in [
        "-oProxyCommand=evil",
        "ext::sh -c evil",
        "file:///etc/passwd",
        "https://user:pat@github.com/a/b.git",
    ] {
        let mut b = body(eng, "H");
        b["repo_url"] = json!(url);
        let (s, r) = create(&fx, &admin, &b).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{url}: {r}");
    }
    for (field, v) in [
        ("subdirectory", "../../etc"),
        ("dev_catalog", "a; DROP"),
        ("default_branch", "-x"),
        ("dbt_version", "0.1"),
        ("name", ""),
    ] {
        let mut b = body(eng, "H");
        b[field] = json!(v);
        let (s, r) = create(&fx, &admin, &b).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{field}={v}: {r}");
    }
}

#[tokio::test]
async fn a_live_session_blocks_delete() {
    let (fx, admin, eng) = setup().await;
    let (_, p) = create(&fx, &admin, &body(eng, "Busy")).await;
    let id: Uuid = p["id"].as_str().unwrap().parse().unwrap();
    sqlx::query("INSERT INTO dbt.sessions (project_id, user_id, state) VALUES ($1,$2,'ready')")
        .bind(id)
        .bind(fx.owner.0)
        .execute(&fx.db.pool)
        .await
        .unwrap();
    let (s, b) = fx
        .send("DELETE", &format!("/projects/{id}"), Some(&admin), true)
        .await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    sqlx::query("UPDATE dbt.sessions SET state='stopped' WHERE project_id=$1")
        .bind(id)
        .execute(&fx.db.pool)
        .await
        .unwrap();
    let (s, _) = fx
        .send("DELETE", &format!("/projects/{id}"), Some(&admin), true)
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn test_connection_reports_both_probes_and_never_leaks_the_credential() {
    let (fx, admin, _) = setup().await;
    // A listener stands in for a reachable engine.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port() as i32;
    let up = engine(&fx, fx.ws.0, "trino", Some("ranger"), port).await;
    let pat = BTreeMap::from([
        ("username".to_string(), "bot".to_string()),
        ("password".to_string(), "S3cretPAT-1234".to_string()),
    ]);
    let sid = fx
        .secrets
        .create_typed(
            Some(fx.ws.0),
            "git-pat",
            None,
            "kubernetes.io/basic-auth",
            &pat,
        )
        .await
        .unwrap();
    let mut b = body(up, "Probe");
    b["git_secret_id"] = json!(sid);
    let (s, p) = create(&fx, &admin, &b).await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    let id = p["id"].as_str().unwrap();

    let (s, r) = fx
        .send(
            "POST",
            &format!("/projects/{id}/test-connection"),
            Some(&admin),
            true,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert_eq!(r["engine"]["ok"], true, "{r}");
    assert_eq!(r["personal_schema_supported"], true);
    // Port 1 refuses: the git probe fails, with a short message that carries no secret.
    assert_eq!(r["git"]["ok"], false, "{r}");
    assert!(r["git"]["error"].is_string());
    assert!(!r.to_string().contains("S3cretPAT"), "{r}");
    assert!(!r.to_string().contains("Basic "), "{r}");

    // An unreachable engine is reported, not an error.
    drop(listener);
    let (_, r) = fx
        .send(
            "POST",
            &format!("/projects/{id}/test-connection"),
            Some(&admin),
            true,
        )
        .await;
    assert_eq!(r["engine"]["ok"], false, "{r}");
}

#[tokio::test]
async fn project_reports_engine_kind_and_test_connection_capabilities() {
    let (fx, admin, _) = setup().await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port() as i32;
    let eng = engine(&fx, fx.ws.0, "trino", Some("ranger"), port).await;

    let (s, p) = create(&fx, &admin, &body(eng, "Caps")).await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    assert_eq!(p["engine_kind"], "trino");
    assert_eq!(
        p["capabilities"],
        json!({
            "personal_schema": true,
            "write_audit_publish": true,
            "data_diff": true,
            "preview": true
        })
    );
    let id = p["id"].as_str().unwrap().to_string();

    let url = format!("/projects/{id}");
    let test_url = format!("/projects/{id}/test-connection");
    let (s, r) = fx.send("POST", &test_url, Some(&admin), true).await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert_eq!(r["engine_kind"], "trino");
    assert_eq!(r["adapter_ready"], true);
    assert_eq!(r["personal_schema_supported"], true);
    assert_eq!(
        r["capabilities"],
        json!({
            "personal_schema": true,
            "write_audit_publish": true,
            "data_diff": true,
            "preview": true
        })
    );

    // An existing project can have its connection edited to StarRocks after it was bound.
    sqlx::query("UPDATE query.databases SET engine = 'starrocks' WHERE id = $1")
        .bind(eng)
        .execute(&fx.db.pool)
        .await
        .unwrap();

    let sr_caps = json!({
        "personal_schema": false,
        "write_audit_publish": false,
        "data_diff": true,
        "preview": true
    });
    let (s, got) = fx.send("GET", &url, Some(&admin), false).await;
    assert_eq!(s, StatusCode::OK, "{got}");
    assert_eq!(got["engine_kind"], "starrocks");
    assert_eq!(got["capabilities"], sr_caps);
    let (s, list) = fx.send("GET", "/projects", Some(&admin), false).await;
    assert_eq!(s, StatusCode::OK, "{list}");
    assert_eq!(list[0]["engine_kind"], "starrocks");
    assert_eq!(list[0]["capabilities"], sr_caps);
    let (s, up) = fx
        .send_json(
            "PATCH",
            &url,
            Some(&admin),
            true,
            &json!({"name": "Caps SR"}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{up}");
    assert_eq!(up["engine_kind"], "starrocks");
    assert_eq!(up["capabilities"], sr_caps);

    let (s, r) = fx.send("POST", &test_url, Some(&admin), true).await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert_eq!(r["engine_kind"], "starrocks");
    assert_eq!(r["adapter_ready"], true);
    assert_eq!(r["personal_schema_supported"], false);
    assert_eq!(
        r["capabilities"],
        json!({
            "personal_schema": false,
            "write_audit_publish": false,
            "data_diff": true,
            "preview": true
        })
    );
}

#[tokio::test]
async fn test_connection_trino_without_ranger_reports_personal_schema_false() {
    let (fx, admin, _) = setup().await;
    let trino = engine(&fx, fx.ws.0, "trino", Some("ranger"), 1).await;
    let (s, p) = create(&fx, &admin, &body(trino, "NoRanger")).await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    let id = p["id"].as_str().unwrap();
    // The connection can change after the project was created: unlink its Ranger profile.
    sqlx::query("UPDATE query.databases SET engine_id = NULL WHERE id = $1")
        .bind(trino)
        .execute(&fx.db.pool)
        .await
        .unwrap();

    let (s, r) = fx
        .send(
            "POST",
            &format!("/projects/{id}/test-connection"),
            Some(&admin),
            true,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert_eq!(r["engine_kind"], "trino");
    assert_eq!(r["adapter_ready"], true);
    assert_eq!(r["personal_schema_supported"], false);
    let no_ranger = json!({
        "personal_schema": false,
        "write_audit_publish": true,
        "data_diff": true,
        "preview": true
    });
    assert_eq!(r["capabilities"], no_ranger);
    let (s, got) = fx
        .send("GET", &format!("/projects/{id}"), Some(&admin), false)
        .await;
    assert_eq!(s, StatusCode::OK, "{got}");
    assert_eq!(got["capabilities"], no_ranger);
    let (s, list) = fx.send("GET", "/projects", Some(&admin), false).await;
    assert_eq!(s, StatusCode::OK, "{list}");
    assert_eq!(list[0]["capabilities"], no_ranger);
}

#[tokio::test]
async fn a_project_with_an_unknown_engine_kind_does_not_500_the_list() {
    let (fx, admin, trino) = setup().await;
    let (s, p) = create(&fx, &admin, &body(trino, "Good")).await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    let good_id = p["id"].as_str().unwrap().to_string();
    let bad_eng = engine(&fx, fx.ws.0, "trino", Some("ranger"), 1).await;
    let (s, bad) = create(&fx, &admin, &body(bad_eng, "Odd")).await;
    assert_eq!(s, StatusCode::CREATED, "{bad}");
    let bad_id = bad["id"].as_str().unwrap().to_string();

    // Simulate a stored connection whose engine the schema no longer knows.
    let mut tx = fx.db.pool.begin().await.unwrap();
    sqlx::query("ALTER TABLE query.databases DROP CONSTRAINT databases_engine_check")
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("UPDATE query.databases SET engine = 'postgres' WHERE id = $1")
        .bind(bad_eng)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query(
        "ALTER TABLE query.databases ADD CONSTRAINT databases_engine_check \
         CHECK (engine = ANY (ARRAY['trino'::text, 'starrocks'::text])) NOT VALID",
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let (s, list) = fx.send("GET", "/projects", Some(&admin), false).await;
    assert_eq!(s, StatusCode::OK, "{list}");
    let ids: Vec<&str> = list
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|p| p["id"].as_str())
        .collect();
    assert!(ids.contains(&good_id.as_str()), "{list}");
    assert!(!ids.contains(&bad_id.as_str()), "{list}");
}

#[tokio::test]
async fn read_only_roles_cannot_write_and_viewers_see_nothing() {
    let (fx, admin, eng) = setup().await;
    let (_, p) = create(&fx, &admin, &body(eng, "RO")).await;
    let id = p["id"].as_str().unwrap();
    let editor = fx.member("ws_editor").await;
    let viewer = fx.member("ws_viewer").await;
    let (s, g) = fx
        .send("GET", &format!("/projects/{id}"), Some(&editor), false)
        .await;
    assert_eq!((s, g["name"].as_str()), (StatusCode::OK, Some("RO")));
    let (s, _) = create(&fx, &editor, &body(eng, "Nope")).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) = fx
        .send("GET", &format!("/projects/{id}"), Some(&viewer), false)
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
}

async fn pat(fx: &Fixture) -> Uuid {
    fx.secrets
        .create_typed(
            Some(fx.ws.0),
            &format!("pat-{}", Uuid::new_v4().simple()),
            None,
            "kubernetes.io/basic-auth",
            &BTreeMap::from([
                ("username".to_string(), "bot".to_string()),
                ("password".to_string(), "S3cretPAT-1234".to_string()),
            ]),
        )
        .await
        .unwrap()
}

/// `dbt:manage` alone must not let a caller aim a workspace credential at a host of their choice.
/// The Platform `secret:read` still counts as a bind right (the fallback for custom roles).
#[tokio::test]
async fn attaching_or_redirecting_a_credential_needs_a_bind_right() {
    let (fx, full, eng) = setup().await;
    let weak = fx.member("dbt_manager_only").await;
    let sid = pat(&fx).await;

    // create with a secret: 403 without secret:read, nothing written.
    let mut b = body(eng, "Weak");
    b["git_secret_id"] = json!(sid);
    let (s, r) = create(&fx, &weak, &b).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{r}");
    assert_eq!(r["code"], "git_secret_bind_forbidden", "{r}");
    assert_eq!(r["error"], "forbidden", "message is unchanged: {r}");
    let (_, list) = fx.send("GET", "/projects", Some(&full), false).await;
    assert!(list.as_array().unwrap().is_empty());
    // ... but the same caller can create a project without a credential.
    let (s, plain) = create(&fx, &weak, &body(eng, "Plain")).await;
    assert_eq!(s, StatusCode::CREATED, "{plain}");
    let plain_id = plain["id"].as_str().unwrap();

    // attach a secret by PATCH: 403.
    let (s, r) = fx
        .send_json(
            "PATCH",
            &format!("/projects/{plain_id}"),
            Some(&weak),
            true,
            &json!({ "git_secret_id": sid }).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    assert_eq!(r["code"], "git_secret_bind_forbidden", "{r}");

    // A credentialed project made by someone who may read secrets...
    let mut b = body(eng, "Cred");
    b["git_secret_id"] = json!(sid);
    let (s, cred) = create(&fx, &full, &b).await;
    assert_eq!(s, StatusCode::CREATED, "{cred}");
    let cid = cred["id"].as_str().unwrap();
    // ... cannot be re-pointed at another host by the weak caller (the PAT would follow),
    let (s, r) = fx
        .send_json(
            "PATCH",
            &format!("/projects/{cid}"),
            Some(&weak),
            true,
            &json!({ "repo_url": "https://other.example.test:1/evil.git" }).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    assert_eq!(r["code"], "git_host_change_requires_bind", "{r}");
    assert_eq!(r["error"], "forbidden", "message is unchanged: {r}");
    // but may change unrelated fields, which never move the credential,
    let (s, r) = fx
        .send_json(
            "PATCH",
            &format!("/projects/{cid}"),
            Some(&weak),
            true,
            &json!({ "default_branch": "trunk" }).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{r}");
    // and may drop the credential and re-point in one request.
    let (s, r) = fx
        .send_json(
            "PATCH",
            &format!("/projects/{cid}"),
            Some(&weak),
            true,
            &json!({ "repo_url": "https://other.example.test:1/x.git", "clear_git_secret": true })
                .to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{r}");
    // The privileged caller can re-point a credentialed project.
    let (s, r) = fx
        .send_json(
            "PATCH",
            &format!("/projects/{cid}"),
            Some(&full),
            true,
            &json!({ "git_secret_id": sid, "repo_url": "https://git.example.test:1/y.git" })
                .to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{r}");
}

/// Internal address space is refused with 422 `repo_host_blocked`, on create and on update, and
/// the probe never dials it.
#[tokio::test]
async fn repo_hosts_in_internal_space_are_refused() {
    let (fx, admin, eng) = setup().await;
    for bad in [
        "https://127.0.0.1/x.git",
        "https://127.0.0.1:8443/x.git",
        "git@10.0.0.1:x.git",
        "ssh://git@10.1.2.3/x.git",
        "https://169.254.169.254/latest.git",
        "https://[::1]/x.git",
        "https://internal.example.test/x.git",
    ] {
        let mut b = body(eng, "Ssrf");
        b["repo_url"] = json!(bad);
        let (s, r) = create(&fx, &admin, &b).await;
        assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{bad}: {r}");
        assert_eq!(r["code"], "repo_host_blocked", "{bad}: {r}");
    }
    let (s, p) = create(&fx, &admin, &body(eng, "Ok")).await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    let id = p["id"].as_str().unwrap();
    let (s, r) = fx
        .send_json(
            "PATCH",
            &format!("/projects/{id}"),
            Some(&admin),
            true,
            &json!({ "repo_url": "git@10.0.0.1:x.git" }).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{r}");
    // A row that predates the guard (or whose DNS moved) is stopped at probe time.
    sqlx::query(
        "UPDATE dbt.projects SET repo_url = 'https://169.254.169.254/x.git' WHERE id = $1::uuid",
    )
    .bind(id)
    .execute(&fx.db.pool)
    .await
    .unwrap();
    let (s, r) = fx
        .send(
            "POST",
            &format!("/projects/{id}/test-connection"),
            Some(&admin),
            true,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert_eq!(r["git"]["ok"], false, "{r}");
    assert_eq!(r["git"]["error"], "the repository host is not allowed");
}

/// The workspace-scoped `secret:use` is enough to bind a credential and to move a credentialed
/// repository to another host, without the Platform `secret:read`.
#[tokio::test]
async fn secret_use_in_the_workspace_binds_without_secret_read() {
    let (fx, _full, eng) = setup().await;
    let user = fx.member("dbt_secret_user").await;
    let sid = pat(&fx).await;

    let mut b = body(eng, "Use");
    b["git_secret_id"] = json!(sid);
    let (s, p) = create(&fx, &user, &b).await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    let id = p["id"].as_str().unwrap();
    let (s, r) = fx
        .send_json(
            "PATCH",
            &format!("/projects/{id}"),
            Some(&user),
            true,
            &json!({ "repo_url": "https://other.example.test:1/x.git" }).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{r}");

    let (s, plain) = create(&fx, &user, &body(eng, "Plain")).await;
    assert_eq!(s, StatusCode::CREATED, "{plain}");
    let (s, r) = fx
        .send_json(
            "PATCH",
            &format!("/projects/{}", plain["id"].as_str().unwrap()),
            Some(&user),
            true,
            &json!({ "git_secret_id": sid }).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{r}");
}

/// Only a secret owned by this workspace can be bound: a Platform (global) secret and another
/// workspace's secret are "no such secret", for a caller who holds the bind right.
#[tokio::test]
async fn only_a_secret_of_this_workspace_can_be_bound() {
    let (fx, _full, eng) = setup().await;
    let user = fx.member("dbt_secret_user").await;
    let data = BTreeMap::from([
        ("username".to_string(), "bot".to_string()),
        ("password".to_string(), "S3cretPAT-1234".to_string()),
    ]);
    let global = fx
        .secrets
        .create_typed(
            None,
            &format!("g-{}", Uuid::new_v4().simple()),
            None,
            "kubernetes.io/basic-auth",
            &data,
        )
        .await
        .unwrap();
    let other_ws = Uuid::new_v4();
    sqlx::query("INSERT INTO workspaces (id, slug, name) VALUES ($1, $2, $2)")
        .bind(other_ws)
        .bind(format!("o-{}", other_ws.simple()))
        .execute(&fx.db.pool)
        .await
        .expect("other workspace");
    let foreign = fx
        .secrets
        .create_typed(
            Some(other_ws),
            &format!("f-{}", Uuid::new_v4().simple()),
            None,
            "kubernetes.io/basic-auth",
            &data,
        )
        .await
        .unwrap();
    for sid in [global, foreign] {
        let mut b = body(eng, "Nope");
        b["git_secret_id"] = json!(sid);
        let (s, r) = create(&fx, &user, &b).await;
        assert!(s.is_client_error() && s != StatusCode::FORBIDDEN, "{s} {r}");
        assert!(
            r["error"].as_str().unwrap().contains("no such secret"),
            "{r}"
        );
    }
}

/// A credentialed repository changes host only with a bind right; a change that stays on the same
/// host and port (path, `.git` suffix) is a `dbt:manage` act.
#[tokio::test]
async fn only_a_host_change_needs_the_bind_right() {
    let (fx, full, eng) = setup().await;
    let weak = fx.member("dbt_manager_only").await;
    let sid = pat(&fx).await;
    let mut b = body(eng, "Cred");
    b["git_secret_id"] = json!(sid);
    let (s, cred) = create(&fx, &full, &b).await;
    assert_eq!(s, StatusCode::CREATED, "{cred}");
    let cid = cred["id"].as_str().unwrap();
    let patch = |url: &str| json!({ "repo_url": url }).to_string();
    let go = |url: String| {
        let fx = &fx;
        let weak = &weak;
        async move {
            fx.send_json("PATCH", &format!("/projects/{cid}"), Some(weak), true, &url)
                .await
                .0
        }
    };
    // Same host and port, other path: allowed.
    assert_eq!(
        go(patch("https://git.example.test:1/acme/other.git")).await,
        StatusCode::OK
    );
    // Same host, other port, other host: refused. The port is part of where the PAT goes.
    assert_eq!(
        go(patch("https://git.example.test:2/acme/other.git")).await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        go(patch("https://other.example.test:1/acme/other.git")).await,
        StatusCode::FORBIDDEN
    );
    // The same host over ssh is a different transport and port: refused.
    assert_eq!(
        go(patch("git@git.example.test:acme/other.git")).await,
        StatusCode::FORBIDDEN
    );
}

/// The transport is part of where a credential goes: the same host and port over ssh instead
/// of https is a different place, even when the port number is the same.
#[tokio::test]
async fn changing_only_the_transport_needs_the_bind_right() {
    let (fx, full, eng) = setup().await;
    let weak = fx.member("dbt_manager_only").await;
    let sid = pat(&fx).await;
    let mut b = body(eng, "Transport");
    b["git_secret_id"] = json!(sid);
    b["repo_url"] = json!("https://git.example.test:443/acme/a.git");
    let (s, cred) = create(&fx, &full, &b).await;
    assert_eq!(s, StatusCode::CREATED, "{cred}");
    let cid = cred["id"].as_str().unwrap();
    let to = |url: &str| json!({ "repo_url": url }).to_string();
    let (s, r) = fx
        .send_json(
            "PATCH",
            &format!("/projects/{cid}"),
            Some(&weak),
            true,
            &to("ssh://git@git.example.test:443/acme/a.git"),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{r}");
    assert_eq!(r["code"], "git_host_change_requires_bind", "{r}");
    // Same transport and port, other path: still fine.
    let (s, r) = fx
        .send_json(
            "PATCH",
            &format!("/projects/{cid}"),
            Some(&weak),
            true,
            &to("https://git.example.test/acme/b.git"),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{r}");
}

/// A policy engine that fails on `secret:use` is an error, never a second chance: the fallback to
/// `secret:read` is for a refusal only.
#[tokio::test]
async fn a_failing_policy_engine_does_not_fall_back_to_secret_read() {
    let (fx, full, eng) = setup().await;
    let sid = pat(&fx).await;
    let mut b = body(eng, "Broken");
    b["git_secret_id"] = json!(sid);
    // `full` holds secret:read, so a fallback on any error would let this through.
    let broken = fx.router_failing_on("secret:use");
    let (s, r) = fx
        .send_via(&broken, "POST", "/projects", &full, &b.to_string())
        .await;
    assert_eq!(s, StatusCode::INTERNAL_SERVER_ERROR, "{r}");
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM dbt.projects WHERE workspace_id = $1")
        .bind(fx.ws.0)
        .fetch_one(&fx.db.pool)
        .await
        .unwrap();
    assert_eq!(n, 0);
    // The healthy engine lets the same caller through via the fallback.
    let (s, r) = create(&fx, &full, &b).await;
    assert_eq!(s, StatusCode::CREATED, "{r}");
}

/// The migration seeds `secret:use` for `ws_admin` and nobody else (editors and viewers keep
/// out; custom roles get nothing automatically), and a seeded `ws_admin` can bind.
#[tokio::test]
async fn secret_use_is_seeded_for_ws_admin_only() {
    let (fx, _full, eng) = setup().await;
    let holders: Vec<String> = sqlx::query_scalar(
        "SELECT r.name FROM role_permissions rp JOIN roles r ON r.id = rp.role_id \
         WHERE rp.permission = 'secret:use' AND r.name NOT LIKE 'dbt\\_%' ORDER BY r.name",
    )
    .fetch_all(&fx.db.pool)
    .await
    .expect("holders");
    assert_eq!(holders, vec!["ws_admin".to_string()]);
    let sid = pat(&fx).await;
    let mut b = body(eng, "Seeded");
    b["git_secret_id"] = json!(sid);
    let admin = fx.member("ws_admin").await;
    let (s, r) = create(&fx, &admin, &b).await;
    assert_eq!(s, StatusCode::CREATED, "{r}");
}

/// A stored `repo_url` that does not parse (a row that predates the validator) has no known host,
/// so moving it is a change of host: it needs the bind right, and it is judged the same way for
/// the caller who holds it.
#[tokio::test]
async fn an_unparseable_stored_remote_counts_as_a_host_change() {
    let (fx, full, eng) = setup().await;
    let weak = fx.member("dbt_manager_only").await;
    let user = fx.member("dbt_secret_user").await;
    let sid = pat(&fx).await;
    let mut b = body(eng, "Odd");
    b["git_secret_id"] = json!(sid);
    let (s, cred) = create(&fx, &full, &b).await;
    assert_eq!(s, StatusCode::CREATED, "{cred}");
    let cid = cred["id"].as_str().unwrap();
    sqlx::query("UPDATE dbt.projects SET repo_url = 'not a remote' WHERE id = $1")
        .bind(Uuid::parse_str(cid).unwrap())
        .execute(&fx.db.pool)
        .await
        .expect("plant an unparseable remote");
    let url = json!({ "repo_url": "https://git.example.test:1/acme/shop.git" }).to_string();
    let (s, r) = fx
        .send_json(
            "PATCH",
            &format!("/projects/{cid}"),
            Some(&weak),
            true,
            &url,
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{r}");
    assert_eq!(r["code"], "git_host_change_requires_bind", "{r}");
    let (s, r) = fx
        .send_json(
            "PATCH",
            &format!("/projects/{cid}"),
            Some(&user),
            true,
            &url,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{r}");
}

/// L1: a default branch that is not on the remote is refused on create and on update, with a
/// clear 422; a remote that cannot be asked does not block the save.
#[tokio::test]
async fn a_default_branch_missing_on_the_remote_is_refused() {
    let (fx, admin, eng) = setup().await;
    let mut b = body(eng, "Shop");
    b["default_branch"] = json!("no-such-branch");
    let (s, r) = create(&fx, &admin, &b).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{r}");
    assert_eq!(r["code"], "default_branch_not_found", "{r}");
    assert!(r["error"].as_str().unwrap_or("").contains("branch"), "{r}");
    let (_, list) = fx.send("GET", "/projects", Some(&admin), false).await;
    assert!(list.as_array().unwrap().is_empty(), "nothing was saved");

    let (s, p) = create(&fx, &admin, &body(eng, "Shop")).await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    let id = p["id"].as_str().unwrap();
    let (s, r) = fx
        .send_json(
            "PATCH",
            &format!("/projects/{id}"),
            Some(&admin),
            true,
            &json!({"default_branch": "no-such-branch"}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{r}");
    assert_eq!(r["code"], "default_branch_not_found", "{r}");

    // The remote cannot be asked: the save goes through (the first session reports it).
    let (s, r) = fx
        .send_json(
            "PATCH",
            &format!("/projects/{id}"),
            Some(&admin),
            true,
            &json!({"default_branch": "unreachable"}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{r}");
}

/// KI-420: a subdirectory that is not in the repository on the configured branch is refused
/// at save with 422 naming the path and the branch; a valid subdirectory is still accepted,
/// `../x` stays a 400, and a remote that cannot be asked does not block the save.
#[tokio::test]
async fn a_subdirectory_missing_on_the_branch_is_refused_at_save() {
    let (fx, admin, eng) = setup().await;
    let mut b = body(eng, "Shop");
    b["default_branch"] = json!("trunk");
    b["subdirectory"] = json!("nope/dir");
    let (s, r) = create(&fx, &admin, &b).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{r}");
    assert_eq!(r["code"], "subdirectory_not_found", "{r}");
    let msg = r["error"].as_str().unwrap_or("");
    assert!(msg.contains("nope/dir"), "names the subdirectory: {r}");
    assert!(msg.contains("trunk"), "names the branch: {r}");
    let (_, list) = fx.send("GET", "/projects", Some(&admin), false).await;
    assert!(list.as_array().unwrap().is_empty(), "nothing was saved");

    // Control: a valid subdirectory still creates.
    let mut ok = body(eng, "Shop");
    ok["default_branch"] = json!("trunk");
    ok["subdirectory"] = json!("analytics/shop");
    let (s, p) = create(&fx, &admin, &ok).await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    let id = p["id"].as_str().unwrap().to_string();

    // PATCH to a missing subdirectory: 422 naming the path and the configured branch; the
    // stored subdirectory is unchanged.
    let (s, r) = fx
        .send_json(
            "PATCH",
            &format!("/projects/{id}"),
            Some(&admin),
            true,
            &json!({"subdirectory": "nope/dir"}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{r}");
    assert_eq!(r["code"], "subdirectory_not_found", "{r}");
    let msg = r["error"].as_str().unwrap_or("");
    assert!(
        msg.contains("nope/dir") && msg.contains("trunk"),
        "names both the subdirectory and the branch: {r}"
    );
    let (_, got) = fx
        .send("GET", &format!("/projects/{id}"), Some(&admin), false)
        .await;
    assert_eq!(
        got["subdirectory"], "analytics/shop",
        "the bad save changed nothing"
    );

    // Control: a valid subdirectory PATCH is accepted.
    let (s, up) = fx
        .send_json(
            "PATCH",
            &format!("/projects/{id}"),
            Some(&admin),
            true,
            &json!({"subdirectory": "analytics/other"}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{up}");
    assert_eq!(up["subdirectory"], "analytics/other");

    // `../x` stays a 400, not a 422.
    let (s, r) = fx
        .send_json(
            "PATCH",
            &format!("/projects/{id}"),
            Some(&admin),
            true,
            &json!({"subdirectory": "../x"}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{r}");

    // The remote cannot be asked at save time: the save goes through (the first session reports).
    let (s, up) = fx
        .send_json(
            "PATCH",
            &format!("/projects/{id}"),
            Some(&admin),
            true,
            &json!({"subdirectory": "unreachable/dir"}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{up}");
    assert_eq!(up["subdirectory"], "unreachable/dir");
}

/// KI-420 follow-up: a subdirectory probe against a remote that never answers gives up at the
/// short save-time timeout, and the save still succeeds (fail-open; session start reports it).
#[tokio::test]
async fn a_save_succeeds_when_the_subdirectory_probe_times_out() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let hang = tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((stream, _)) = listener.accept().await {
            held.push(stream);
        }
    });
    let fx = Fixture::new()
        .await
        .with_subdirectories(std::sync::Arc::new(
            egret_dbt::GitSubdirectoryProbeWithTimeout(std::time::Duration::from_millis(300)),
        ));
    fx.set_feature(true).await;
    let admin = fx.member("dbt_secret_manager").await;
    let eng = engine(&fx, fx.ws.0, "trino", Some("ranger"), 1).await;
    let mut b = body(eng, "Shop");
    b["repo_url"] = json!(format!("https://git.example.test:{port}/acme/shop.git"));
    let (s, p) = create(&fx, &admin, &b).await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    let id = p["id"].as_str().unwrap();
    let started = std::time::Instant::now();
    let (s, up) = tokio::time::timeout(
        std::time::Duration::from_secs(30),
        fx.send_json(
            "PATCH",
            &format!("/projects/{id}"),
            Some(&admin),
            true,
            &json!({"subdirectory": "analytics/shop"}).to_string(),
        ),
    )
    .await
    .expect("the save-time probe must give up at its short timeout");
    hang.abort();
    assert_eq!(s, StatusCode::OK, "{up}");
    assert_eq!(up["subdirectory"], "analytics/shop");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(30),
        "the probe did not stop at a short timeout"
    );
}
