//! P4.4 pipelines: what a release carries is listed, read, validated and converted.

mod common;
use axum::http::StatusCode;
use common::{engine, set_pipelines, Fixture};
use serde_json::{json, Value};
use uuid::Uuid;

const DAILY: &str = "name: daily\ntriggers:\n  - kind: schedule\n    cron: '0 6 * * *'\n    timezone: UTC\nsteps:\n  - id: build\n    type: dbt.build\n";
const BROKEN: &str = "name: [\n";
const MISNAMED: &str = "name: other\nsteps:\n  - id: a\n    type: dbt.build\n";

async fn project(fx: &Fixture, sha: &str, files: &[(&str, &str)]) -> (Uuid, Value) {
    let admin = fx.member("ws_admin").await;
    let eng = engine(fx, fx.ws.0, "trino", Some("ranger"), 1).await;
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
    set_pipelines(sha, files);
    let (s, r) = fx
        .send_json(
            "POST",
            &format!("/projects/{pid}/releases"),
            Some(&admin),
            true,
            &json!({ "sha": sha }).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{r}");
    (pid, r)
}

#[tokio::test]
async fn a_release_lists_reads_and_flags_its_pipelines() {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let (pid, _) = project(
        &fx,
        &"b".repeat(40),
        &[
            ("daily.yml", DAILY),
            ("broken.yml", BROKEN),
            ("x.yml", MISNAMED),
        ],
    )
    .await;
    let viewer = fx.member("ws_editor").await;

    let (s, b) = fx
        .send_json(
            "GET",
            &format!("/projects/{pid}/pipelines"),
            Some(&viewer),
            true,
            "",
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let names: Vec<&str> = b["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["broken", "daily", "x"]);
    let st = |n: &str| {
        b["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["name"] == n)
            .unwrap()["status"]
            .clone()
    };
    assert_eq!(st("daily"), "ok");
    assert_eq!(st("broken"), "invalid");
    assert_eq!(st("x"), "invalid");

    // filters, paging
    let (_, f) = fx
        .send_json(
            "GET",
            &format!("/projects/{pid}/pipelines?status=invalid&q=BRO"),
            Some(&viewer),
            true,
            "",
        )
        .await;
    assert_eq!(f["items"].as_array().unwrap().len(), 1);
    let (_, p1) = fx
        .send_json(
            "GET",
            &format!("/projects/{pid}/pipelines?limit=2"),
            Some(&viewer),
            true,
            "",
        )
        .await;
    assert_eq!(p1["items"].as_array().unwrap().len(), 2);
    let cur = p1["next_cursor"].as_str().unwrap();
    let (_, p2) = fx
        .send_json(
            "GET",
            &format!("/projects/{pid}/pipelines?limit=2&cursor={cur}"),
            Some(&viewer),
            true,
            "",
        )
        .await;
    assert_eq!(p2["items"][0]["name"], "x");
    assert!(p2["next_cursor"].is_null());
    let (s, _) = fx
        .send_json(
            "GET",
            &format!("/projects/{pid}/pipelines?cursor=zz"),
            Some(&viewer),
            true,
            "",
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    // detail
    let (s, d) = fx
        .send_json(
            "GET",
            &format!("/projects/{pid}/pipelines/daily"),
            Some(&viewer),
            true,
            "",
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{d}");
    assert_eq!(d["spec"]["steps"][0]["id"], "build");
    assert_eq!(d["has_comments"], false);
    let (s, d) = fx
        .send_json(
            "GET",
            &format!("/projects/{pid}/pipelines/broken"),
            Some(&viewer),
            true,
            "",
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{d}");
    assert_eq!(d["compiled"]["errors"][0]["code"], "yaml_syntax");
    let (s, _) = fx
        .send_json(
            "GET",
            &format!("/projects/{pid}/pipelines/nope"),
            Some(&viewer),
            true,
            "",
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn validate_convert_and_step_types_need_dbt_develop_and_a_project_of_this_workspace() {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    let (pid, _) = project(&fx, &"c".repeat(40), &[("daily.yml", DAILY)]).await;
    let editor = fx.member("ws_editor").await;
    let viewer = fx.member("ws_viewer").await;
    let base = format!("/projects/{pid}/pipelines");

    let (s, v) = fx
        .send_json(
            "POST",
            &format!("{base}/validate"),
            Some(&editor),
            true,
            &json!({"yaml": DAILY}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["valid"], true, "{v}");
    let (s, v) = fx
        .send_json(
            "POST",
            &format!("{base}/validate"),
            Some(&editor),
            true,
            &json!({"yaml": MISNAMED}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["valid"], true, "no file name given: {v}");
    let (s, _) = fx
        .send_json(
            "POST",
            &format!("{base}/validate"),
            Some(&editor),
            true,
            "{}",
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = fx
        .send_json(
            "POST",
            &format!("{base}/validate"),
            Some(&viewer),
            true,
            &json!({"yaml": DAILY}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);

    let (s, c) = fx
        .send_json(
            "POST",
            &format!("{base}/convert"),
            Some(&editor),
            true,
            &json!({"yaml": DAILY}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{c}");
    let (s, c2) = fx
        .send_json(
            "POST",
            &format!("{base}/convert"),
            Some(&editor),
            true,
            &json!({"spec": c["spec"]}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{c2}");
    assert!(c2["yaml"].as_str().unwrap().starts_with("name: daily"));
    let (s, e) = fx
        .send_json(
            "POST",
            &format!("{base}/convert"),
            Some(&editor),
            true,
            &json!({"yaml": "name: ["}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{e}");
    assert_eq!(e["code"], "yaml_syntax");

    let (s, t) = fx
        .send_json(
            "GET",
            &format!("{base}/step-types"),
            Some(&editor),
            true,
            "",
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{t}");
    assert!(t.as_array().is_none_or(|a| !a.is_empty()));

    // another project id of nobody's: 404, not an answer
    let other = Uuid::new_v4();
    let (s, _) = fx
        .send_json(
            "POST",
            &format!("/projects/{other}/pipelines/validate"),
            Some(&editor),
            true,
            &json!({"yaml": DAILY}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}
