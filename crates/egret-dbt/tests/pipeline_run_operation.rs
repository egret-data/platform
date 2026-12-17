//! G8 T5: what `validate` says about a `dbt.run_operation` step depends on the `run_operations`
//! list of the project's stored `egret.yml` policy.

mod common;
use axum::http::StatusCode;
use common::{engine, set_pipelines, Fixture, User};
use serde_json::{json, Value};
use uuid::Uuid;

const SENTINEL: &str = "SENTINEL-do-not-log";

async fn project(fx: &Fixture, admin: &User, name: &str) -> Uuid {
    let eng = engine(fx, fx.ws.0, "trino", Some("ranger"), 1).await;
    let (s, p) = fx
        .send_json(
            "POST",
            "/projects",
            Some(admin),
            true,
            &json!({"name": name, "repo_url": format!("https://git.example.test:1/acme/{name}.git"),
                    "engine_database_id": eng, "dev_catalog": format!("dev_{name}")})
            .to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    p["id"].as_str().unwrap().parse().unwrap()
}

/// Stores the list as a reload of `egret.yml` would (the effective policy with the list set).
async fn allow(fx: &Fixture, admin: &User, pid: Uuid, macros: &[&str], errors: Value) {
    let (s, p) = fx
        .send_json(
            "GET",
            &format!("/projects/{pid}/policy"),
            Some(admin),
            false,
            "",
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{p}");
    let mut doc = p["effective"].clone();
    doc["run_operations"] = json!(macros);
    sqlx::query(
        "INSERT INTO dbt.project_policy (project_id, doc, errors) VALUES ($1, $2, $3) \
         ON CONFLICT (project_id) DO UPDATE SET doc = $2, errors = $3, loaded_at = now()",
    )
    .bind(pid)
    .bind(doc)
    .bind(errors)
    .execute(&fx.db.pool)
    .await
    .unwrap();
}

fn yaml(macros: &[&str]) -> String {
    let mut y = String::from("name: cleanup\nsteps:\n");
    for (i, m) in macros.iter().enumerate() {
        y.push_str(&format!(
            "  - id: s{i}\n    type: dbt.run_operation\n    params:\n      macro: \"{m}\"\n      args:\n        note: {SENTINEL}\n        days: 7\n"
        ));
    }
    y
}

async fn validate(fx: &Fixture, pid: Uuid, who: &User, body: &str) -> (StatusCode, Value) {
    fx.send_json(
        "POST",
        &format!("/projects/{pid}/pipelines/validate"),
        Some(who),
        true,
        &json!({ "yaml": body }).to_string(),
    )
    .await
}

fn issues(b: &Value) -> Vec<(String, String, String)> {
    b["errors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                e["code"].as_str().unwrap().to_string(),
                e["path"].as_str().unwrap().to_string(),
                e["message"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

#[tokio::test]
async fn validate_refuses_a_macro_the_project_policy_does_not_list() {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let admin = fx.member("ws_admin").await;
    let pid = project(&fx, &admin, "shop").await;
    let one = yaml(&["iceberg_maintenance"]);

    // no stored policy: nothing is allowed
    let (s, b) = validate(&fx, pid, &admin, &one).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["valid"], false, "{b}");
    assert_eq!(
        issues(&b),
        [(
            "macro_not_allowed".to_string(),
            "steps[0].params.macro".to_string(),
            "macro is not listed in run_operations of egret.yml".to_string()
        )],
        "{b}"
    );
    assert!(!b.to_string().contains(SENTINEL), "{b}");

    // a list with other names, or this one written differently, does not help
    for listed in [
        vec![],
        vec!["other"],
        vec!["Iceberg_Maintenance"],
        vec!["iceberg_maintenance "],
        vec!["iceberg"],
    ] {
        allow(&fx, &admin, pid, &listed, json!([])).await;
        let (_, b) = validate(&fx, pid, &admin, &one).await;
        assert_eq!(b["valid"], false, "{listed:?} {b}");
        assert_eq!(issues(&b)[0].0, "macro_not_allowed", "{listed:?} {b}");
    }

    // the list of another project does not help this one
    let other = project(&fx, &admin, "other").await;
    allow(&fx, &admin, other, &["iceberg_maintenance"], json!([])).await;
    let (_, b) = validate(&fx, pid, &admin, &one).await;
    assert_eq!(b["valid"], false, "{b}");
    let (_, b) = validate(&fx, other, &admin, &one).await;
    assert_eq!(b["valid"], true, "{b}");

    // listed (and a later bad file recorded as errors keeps the last valid list)
    allow(
        &fx,
        &admin,
        pid,
        &["x", "iceberg_maintenance"],
        json!([{"line": 1, "column": 1, "message": "a later file is bad"}]),
    )
    .await;
    let (_, b) = validate(&fx, pid, &admin, &one).await;
    assert_eq!(b["valid"], true, "{b}");
    assert!(issues(&b).is_empty(), "{b}");
}

#[tokio::test]
async fn validate_names_each_unlisted_step_and_leaves_other_steps_alone() {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let admin = fx.member("ws_admin").await;
    let pid = project(&fx, &admin, "shop").await;
    allow(&fx, &admin, pid, &["good_one"], json!([])).await;
    let y = format!(
        "{}  - id: b\n    type: dbt.build\n",
        yaml(&["good_one", "bad_one", "bad_one"])
    );
    let (s, b) = validate(&fx, pid, &admin, &y).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let paths: Vec<String> = issues(&b).into_iter().map(|i| i.1).collect();
    assert_eq!(
        paths,
        ["steps[1].params.macro", "steps[2].params.macro"],
        "{b}"
    );
    // a file with no run_operation step never reads the list
    let (_, b) = validate(
        &fx,
        pid,
        &admin,
        "name: p\nsteps:\n  - id: a\n    type: dbt.build\n",
    )
    .await;
    assert_eq!(b["valid"], true, "{b}");
}

#[tokio::test]
async fn a_shape_error_is_reported_once_and_not_as_an_allowlist_miss() {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let admin = fx.member("ws_admin").await;
    let pid = project(&fx, &admin, "shop").await;
    let (_, b) = validate(&fx, pid, &admin, &yaml(&["pkg.purge"])).await;
    let codes: Vec<String> = issues(&b).into_iter().map(|i| i.0).collect();
    assert_eq!(codes, ["param_invalid"], "{b}");
}

#[tokio::test]
async fn validate_needs_pipeline_run_operation_to_author_the_step() {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let admin = fx.member("ws_admin").await;
    let editor = fx.member("ws_editor").await;
    let pid = project(&fx, &admin, "shop").await;
    allow(&fx, &admin, pid, &["iceberg_maintenance"], json!([])).await;
    let one = yaml(&["iceberg_maintenance"]);

    // `ws_admin` holds the permission: the file is valid.
    let (_, b) = validate(&fx, pid, &admin, &one).await;
    assert_eq!(b["valid"], true, "{b}");

    // An editor does not (it is `ws_admin` only), even for a listed macro.
    let (s, b) = validate(&fx, pid, &editor, &one).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["valid"], false, "{b}");
    let i = issues(&b);
    assert_eq!(i.len(), 1, "{b}");
    assert_eq!(
        (i[0].0.as_str(), i[0].1.as_str()),
        ("permission_denied", "steps[0].type"),
        "{b}"
    );
    assert!(i[0].2.contains("pipeline:run_operation"), "{b}");
    assert!(!b.to_string().contains(SENTINEL), "{b}");

    // A file without the step is not asked for the permission.
    let (_, b) = validate(
        &fx,
        pid,
        &editor,
        "name: p\nsteps:\n  - id: a\n    type: dbt.build\n",
    )
    .await;
    assert_eq!(b["valid"], true, "{b}");

    // Both findings show when both are true (unlisted and not permitted), once each.
    let (_, b) = validate(&fx, pid, &editor, &yaml(&["other_macro"])).await;
    let mut codes: Vec<String> = issues(&b).into_iter().map(|i| i.0).collect();
    codes.sort();
    assert_eq!(codes, ["macro_not_allowed", "permission_denied"], "{b}");
}

#[tokio::test]
async fn the_release_list_refuses_a_macro_the_project_policy_does_not_list() {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let admin = fx.member("ws_admin").await;
    let pid = project(&fx, &admin, "shop").await;
    let sha = "b".repeat(40);
    let doc = yaml(&["iceberg_maintenance"]);
    set_pipelines(&sha, &[("cleanup.yml", &doc)]);
    let (s, rel) = fx
        .send_json(
            "POST",
            &format!("/projects/{pid}/releases"),
            Some(&admin),
            true,
            &json!({ "sha": sha }).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{rel}");

    let list = || async {
        let (s, b) = fx
            .send_json(
                "GET",
                &format!("/projects/{pid}/pipelines"),
                Some(&admin),
                true,
                "",
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{b}");
        b
    };

    // No stored policy: nothing is allowed, and the release list agrees with validate.
    let b = list().await;
    assert_eq!(b["items"][0]["name"], "cleanup", "{b}");
    assert_eq!(b["items"][0]["status"], "invalid", "{b}");
    assert_eq!(b["items"][0]["error"]["code"], "macro_not_allowed", "{b}");
    assert_eq!(
        b["items"][0]["error"]["message"], "macro is not listed in run_operations of egret.yml",
        "{b}"
    );
    assert!(!b.to_string().contains(SENTINEL), "{b}");
    let (s, f) = fx
        .send_json(
            "GET",
            &format!("/projects/{pid}/pipelines?status=invalid"),
            Some(&admin),
            true,
            "",
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{f}");
    assert_eq!(f["items"].as_array().unwrap().len(), 1, "{f}");

    // Allowing it makes the same release ok without a new release; removing it flips back.
    allow(&fx, &admin, pid, &["iceberg_maintenance"], json!([])).await;
    let b = list().await;
    assert_eq!(b["items"][0]["status"], "ok", "{b}");
    assert!(b["items"][0]["error"].is_null(), "{b}");
    allow(&fx, &admin, pid, &["other"], json!([])).await;
    let b = list().await;
    assert_eq!(b["items"][0]["status"], "invalid", "{b}");
    assert_eq!(b["items"][0]["error"]["code"], "macro_not_allowed", "{b}");
}

#[tokio::test]
async fn the_migration_grants_run_operation_to_ws_admin_only_like_script() {
    let fx = Fixture::new().await;
    let holders = |perm: &'static str| {
        let pool = fx.db.pool.clone();
        async move {
            sqlx::query_scalar::<_, String>(
                "SELECT r.scope || ':' || r.name FROM role_permissions p JOIN roles r ON r.id = p.role_id \
                 WHERE p.permission = $1 ORDER BY 1",
            )
            .bind(perm)
            .fetch_all(&pool)
            .await
            .unwrap()
        }
    };
    let run_operation = holders("pipeline:run_operation").await;
    assert_eq!(run_operation, ["workspace:ws_admin"]);
    assert_eq!(run_operation, holders("pipeline:script").await);
    // The grant is declared in the catalog, so a custom role can be given it.
    assert!(egret_core::rbac::PERMISSIONS
        .iter()
        .any(|p| p.key == "pipeline:run_operation"));
}
