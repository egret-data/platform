//! Preview, compile, commands and manifest over HTTP: real database, real Cedar PDP, real
//! `WsContext`; the session server is an in-process fake that records what it is sent. Nothing
//! here runs dbt (the real server is exercised by `session_e2e.rs` and the Python suite).

mod common;
use axum::http::StatusCode;
use common::pod::*;
use common::rig::Rig;
use serde_json::{json, Value};
use uuid::Uuid;

#[tokio::test]
async fn a_command_is_followed_to_the_end_and_its_log_is_replayable() {
    let (r, pod) = ready_rig().await;
    pod.reply(
        "POST /invocations",
        200,
        json!({"status": "running", "git_sha": "abc123", "lines": [], "last_seq": 0}),
    );
    pod.reply("GET /invocations/ID", 200, finished("success"));
    let body = json!({"command": "run", "select": "orders+", "flags": {"full_refresh": true, "threads": 4}});
    let (s, v) = r
        .pcall(&r.dev, "POST", "/invocations", &body.to_string())
        .await;
    assert_eq!(s, StatusCode::ACCEPTED, "{v}");
    assert_eq!(v["kind"], "command");
    assert_eq!(
        v["argv"],
        json!([
            "run",
            "--select",
            "orders+",
            "--full-refresh",
            "--threads",
            "4"
        ])
    );
    let id = v["id"].as_str().unwrap().to_string();

    // What the pod was told: the allowlisted request, the engine, a token that lives the
    // configured TTL, and the session bearer.
    let started = pod.calls("POST", "/invocations");
    assert_eq!(started.len(), 1);
    let b = &started[0].body;
    assert_eq!(b["id"], id.as_str());
    assert_eq!(b["command"], "run");
    assert_eq!(b["deadline_s"], 3600);
    assert_eq!(b["engine"]["token"], "TEST-ENGINE-JWT-ttl3600");
    assert_eq!(b["engine"]["catalog"], "dbt_dev");
    assert!(b["engine"]["schema"].as_str().unwrap().starts_with("dbt_"));
    assert_eq!(b["engine"]["host"], "127.0.0.1");
    assert_eq!(started[0].auth.len(), "Bearer ".len() + 64);

    let done = r.wait_status(&r.dev, &id, "success").await;
    assert_eq!(done["git_sha"], "abc123");
    assert_eq!(done["summary"]["success"], 1);
    assert_eq!(done["results"][0]["name"], "orders");
    assert_eq!(done["results"][0]["rows_affected"], 7);
    assert!(done["finished_at"].is_string());

    // The log is replayed in full after completion, ends with `event: end`, resumes by `after`.
    let logs = format!("/projects/{}/session/invocations/{id}/logs", r.project);
    let (s, text) = r.fx.get_text(&logs, &r.dev).await;
    assert_eq!(s, StatusCode::OK);
    for n in 1..=3 {
        assert!(text.contains(&format!("id: {n}")), "{text}");
    }
    assert!(text.contains("1 of 1 OK"));
    assert!(text.trim_end().ends_with("data: end"), "{text}");
    let (_, resumed) = r.fx.get_text(&format!("{logs}?after=2"), &r.dev).await;
    assert!(
        !resumed.contains("id: 2") && resumed.contains("id: 3"),
        "{resumed}"
    );

    // Listed, and audited without the token.
    let (s, list) = r.pcall(&r.dev, "GET", "/invocations", "").await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(list.as_array().unwrap().len(), 1);
    let audit = format!("{:?}", r.fx.drain_audit().await);
    assert!(audit.contains("dbt.invocation.start"), "{audit}");
    assert!(!audit.contains("TEST-ENGINE-JWT"), "{audit}");
}

#[tokio::test]
async fn argv_comes_only_from_the_allowlist() {
    let (r, pod) = ready_rig().await;
    for body in [
        json!({"command": "run", "select": "--profiles-dir /tmp"}),
        json!({"command": "run", "select": "a $(id)"}),
        json!({"command": "run", "flags": {"target": "prod"}}),
        json!({"command": "run", "flags": {"defer": true}}),
        json!({"command": "run", "flags": {"threads": 99}}),
        json!({"command": "parse", "select": "a"}),
        json!({"command": "sh -c id"}),
    ] {
        let (s, v) = r
            .pcall(&r.dev, "POST", "/invocations", &body.to_string())
            .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{body} -> {v}");
    }
    assert!(pod.calls("POST", "/invocations").is_empty());
    let (_, list) = r.pcall(&r.dev, "GET", "/invocations", "").await;
    assert!(
        list.as_array().unwrap().is_empty(),
        "refused runs leave no history"
    );
}

#[tokio::test]
async fn a_busy_session_refuses_and_leaves_no_running_row() {
    let (r, pod) = ready_rig().await;
    pod.reply(
        "POST /invocations",
        409,
        json!({"error": "another dbt command is running", "code": "session_busy"}),
    );
    let (s, v) = r
        .pcall(
            &r.dev,
            "POST",
            "/invocations",
            &json!({"command": "build"}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    assert_eq!(
        v["code"], "session_busy",
        "the client can tell busy from other conflicts"
    );
    let (_, list) = r.pcall(&r.dev, "GET", "/invocations", "").await;
    assert_eq!(
        list.as_array().map(Vec::len),
        Some(0),
        "a refusal is not a run and must not sit in the history as an error: {list}"
    );
}

#[tokio::test]
async fn cancel_still_reaches_the_pod_when_the_row_already_ended_as_an_error() {
    let (r, pod) = ready_rig().await;
    pod.reply(
        "POST /invocations",
        200,
        json!({"status": "running", "lines": [], "last_seq": 0}),
    );
    pod.reply(
        "GET /invocations/ID",
        200,
        json!({"status": "running", "lines": [], "last_seq": 0}),
    );
    let (_, v) = r
        .pcall(
            &r.dev,
            "POST",
            "/invocations",
            &json!({"command": "build"}).to_string(),
        )
        .await;
    let id: uuid::Uuid = v["id"].as_str().unwrap().parse().unwrap();
    // egret gave up on the row (restart, watcher failure) while the pod keeps running it.
    let repo = egret_dbt::InvocationRepo::new(r.fx.db.clone());
    assert!(repo
        .finish(
            id,
            &egret_dbt::Finish {
                status: egret_dbt_api::DbtInvocationStatus::Error,
                error: Some("egret restarted".into()),
                results: None,
                summary: None,
            },
        )
        .await
        .unwrap());
    let path = format!("/invocations/{id}/cancel");
    let (s, v) = r.pcall(&r.dev, "POST", &path, "").await;
    assert_eq!((s, v["status"].as_str()), (StatusCode::OK, Some("error")));
    assert_eq!(
        pod.calls("POST", &path).len(),
        1,
        "the pod was told to stop, so the session stops being busy"
    );
    // A pod that cannot be reached does not turn the answer into an error.
    pod.reply("POST /invocations/ID/cancel", 404, json!({"error": "gone"}));
    let (s, _) = r.pcall(&r.dev, "POST", &path, "").await;
    assert_eq!(s, StatusCode::OK);
}

#[tokio::test]
async fn a_command_egret_cannot_record_is_cancelled_at_the_pod() {
    let (r, pod) = ready_rig().await;
    // A trigger makes recording this one run fail, as a database outage would.
    let pool = &r.fx.db.pool;
    sqlx::query(
        "CREATE OR REPLACE FUNCTION dbt.test_refuse_poison() RETURNS trigger AS $$ \
         BEGIN IF NEW.git_sha = 'poison' THEN RAISE EXCEPTION 'poisoned'; END IF; RETURN NEW; END \
         $$ LANGUAGE plpgsql",
    )
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("DROP TRIGGER IF EXISTS test_refuse_poison ON dbt.invocations")
        .execute(pool)
        .await
        .unwrap();
    sqlx::query(
        "CREATE TRIGGER test_refuse_poison BEFORE UPDATE ON dbt.invocations \
         FOR EACH ROW EXECUTE FUNCTION dbt.test_refuse_poison()",
    )
    .execute(pool)
    .await
    .unwrap();
    pod.reply(
        "POST /invocations",
        200,
        json!({"status": "running", "git_sha": "poison", "lines": [], "last_seq": 0}),
    );
    pod.reply("POST /invocations/ID/cancel", 200, finished("cancelled"));
    let (s, _) = r
        .pcall(
            &r.dev,
            "POST",
            "/invocations",
            &json!({"command": "build"}).to_string(),
        )
        .await;
    sqlx::query("DROP TRIGGER test_refuse_poison ON dbt.invocations")
        .execute(pool)
        .await
        .unwrap();
    assert!(s.is_server_error(), "{s}");
    let cancels: Vec<_> = pod
        .seen
        .lock()
        .unwrap()
        .iter()
        .filter(|c| c.method == "POST" && c.path.ends_with("/cancel"))
        .cloned()
        .collect();
    assert_eq!(cancels.len(), 1, "the pod must not keep running it");
    let (_, list) = r.pcall(&r.dev, "GET", "/invocations", "").await;
    assert_eq!(list[0]["status"], "error", "{list}");
}

#[tokio::test]
async fn cancel_stops_the_command_and_records_it() {
    let (r, pod) = ready_rig().await;
    pod.reply(
        "POST /invocations",
        200,
        json!({"status": "running", "git_sha": null, "lines": [], "last_seq": 0}),
    );
    pod.reply(
        "GET /invocations/ID",
        200,
        json!({"status": "running", "lines": [], "last_seq": 0}),
    );
    let (_, v) = r
        .pcall(
            &r.dev,
            "POST",
            "/invocations",
            &json!({"command": "build"}).to_string(),
        )
        .await;
    let id = v["id"].as_str().unwrap().to_string();
    pod.reply("POST /invocations/ID/cancel", 200, {
        let mut f = finished("cancelled");
        f["results"] = json!([]);
        f["summary"] = Value::Null;
        f
    });
    let (s, v) = r
        .pcall(&r.dev, "POST", &format!("/invocations/{id}/cancel"), "")
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["status"], "cancelled");
    assert_eq!(
        pod.calls("POST", &format!("/invocations/{id}/cancel"))
            .len(),
        1
    );
    // Cancelling again is a no-op that does not reach the pod.
    let (s, v) = r
        .pcall(&r.dev, "POST", &format!("/invocations/{id}/cancel"), "")
        .await;
    assert_eq!(
        (s, v["status"].as_str()),
        (StatusCode::OK, Some("cancelled"))
    );
    assert_eq!(
        pod.calls("POST", &format!("/invocations/{id}/cancel"))
            .len(),
        1
    );
    let audit = format!("{:?}", r.fx.drain_audit().await);
    assert!(audit.contains("dbt.invocation.cancel"), "{audit}");
}

#[tokio::test]
async fn a_pod_that_forgets_the_command_ends_it_as_an_error() {
    let (r, pod) = ready_rig().await;
    pod.reply(
        "POST /invocations",
        200,
        json!({"status": "running", "lines": [], "last_seq": 0}),
    );
    pod.reply(
        "GET /invocations/ID",
        404,
        json!({"error": "no such invocation", "code": "not_found"}),
    );
    let (_, v) = r
        .pcall(
            &r.dev,
            "POST",
            "/invocations",
            &json!({"command": "run"}).to_string(),
        )
        .await;
    let id = v["id"].as_str().unwrap().to_string();
    let done = r.wait_status(&r.dev, &id, "error").await;
    assert!(done["finished_at"].is_string());
}

#[tokio::test]
async fn invocations_are_private_to_their_user_and_workspace() {
    let (r, pod) = ready_rig().await;
    pod.reply(
        "POST /invocations",
        200,
        json!({"status": "running", "lines": [], "last_seq": 0}),
    );
    pod.reply("GET /invocations/ID", 200, finished("success"));
    let (_, v) = r
        .pcall(
            &r.dev,
            "POST",
            "/invocations",
            &json!({"command": "run"}).to_string(),
        )
        .await;
    let id = v["id"].as_str().unwrap().to_string();
    let other = r.fx.member("ws_editor").await;
    for rest in [
        format!("/invocations/{id}"),
        format!("/invocations/{id}/logs"),
    ] {
        let (s, _) = r.pcall(&other, "GET", &rest, "").await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{rest}");
    }
    let (s, _) = r
        .pcall(&other, "POST", &format!("/invocations/{id}/cancel"), "")
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (_, list) = r.pcall(&other, "GET", "/invocations", "").await;
    assert!(list.as_array().unwrap().is_empty());
    assert!(pod
        .calls("POST", &format!("/invocations/{id}/cancel"))
        .is_empty());
}

#[tokio::test]
async fn preview_passes_an_engine_and_never_audits_the_sql() {
    let (r, pod) = ready_rig().await;
    pod.reply(
        "POST /preview",
        200,
        json!({"columns": [{"name": "n", "type": "number"}], "rows": [[1]], "row_count": 1,
               "truncated": false, "compiled_sql": "select 1 as n", "elapsed_ms": 12}),
    );
    let body = json!({"sql": "select 'hunter2' as n", "limit": 10});
    let (s, v) = r.pcall(&r.dev, "POST", "/preview", &body.to_string()).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["rows"], json!([[1]]));
    let sent = &pod.calls("POST", "/preview")[0].body;
    assert_eq!(sent["sql"], "select 'hunter2' as n");
    assert_eq!(sent["engine"]["token"], "TEST-ENGINE-JWT-ttl900");
    let audit = format!("{:?}", r.fx.drain_audit().await);
    assert!(audit.contains("dbt.preview"), "{audit}");
    assert!(
        !audit.contains("hunter2") && !audit.contains("TEST-ENGINE-JWT"),
        "{audit}"
    );
    // Nothing is stored for previews.
    let (_, list) = r.pcall(&r.dev, "GET", "/invocations", "").await;
    assert!(list.as_array().unwrap().is_empty());
}

#[tokio::test]
async fn preview_and_compile_validate_before_the_pod() {
    let (r, pod) = ready_rig().await;
    for (rest, body) in [
        ("/preview", json!({})),
        (
            "/preview",
            json!({"sql": "select 1", "path": "models/a.sql"}),
        ),
        (
            "/preview",
            json!({"path": "models/a.sql", "selection": "select 1"}),
        ),
        ("/preview", json!({"sql": "select 1", "limit": 0})),
        ("/preview", json!({"sql": "select 1", "limit": 10001})),
        ("/compile", json!({})),
        ("/compile", json!({"sql": "x", "path": "y"})),
    ] {
        let (s, v) = r.pcall(&r.dev, "POST", rest, &body.to_string()).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{rest} {body} -> {v}");
        // The generic 400 carries no machine-readable `code`, only the message.
        assert!(
            v.get("code").is_none_or(|c| c.is_null()),
            "{rest} {body} -> {v}"
        );
    }
    let (s, v) = r
        .pcall(
            &r.dev,
            "POST",
            "/preview",
            &json!({"sql": "select 1", "limit": 10001}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(
        v["error"]
            .as_str()
            .unwrap()
            .contains("limit must be between 1 and 10000"),
        "{v}"
    );
    assert!(pod.calls("POST", "/preview").is_empty() && pod.calls("POST", "/compile").is_empty());
}

#[tokio::test]
async fn a_failing_preview_surfaces_the_pod_message() {
    let (r, pod) = ready_rig().await;
    pod.reply(
        "POST /compile",
        400,
        json!({"error": "Compilation Error in model a", "code": "compile_failed"}),
    );
    let (s, v) = r
        .pcall(
            &r.dev,
            "POST",
            "/compile",
            &json!({"sql": "select {{"}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(v["error"].as_str().unwrap().contains("Compilation Error"));
}

/// F-06: the first Preview on a model whose upstream is not built answers a named code with the
/// models to build, and `build-upstream` builds exactly those in the caller's own session.
#[tokio::test]
async fn a_preview_with_unbuilt_upstream_names_the_models_and_build_upstream_builds_them() {
    let (r, pod) = ready_rig().await;
    pod.reply(
        "POST /preview",
        409,
        json!({"error": "upstream models are not built in your personal schema: stg_orders",
               "code": "upstream_not_built", "missing": ["stg_orders", "raw_orders"]}),
    );
    let (s, v) = r
        .pcall(
            &r.dev,
            "POST",
            "/preview",
            &json!({"path": "models/orders.sql"}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["code"], "upstream_not_built");
    assert_eq!(v["details"]["missing"], json!(["stg_orders", "raw_orders"]));
    assert_eq!(v["details"]["build_select"], "+stg_orders +raw_orders");
    assert!(
        v["error"].as_str().unwrap().contains("Build upstream"),
        "{v}"
    );

    pod.reply(
        "POST /invocations",
        200,
        json!({"status": "running", "git_sha": "abc123", "lines": [], "last_seq": 0}),
    );
    let body = json!({"models": ["stg_orders", "raw_orders"]});
    let (s, v) = r
        .pcall(&r.dev, "POST", "/build-upstream", &body.to_string())
        .await;
    assert_eq!(s, StatusCode::ACCEPTED, "{v}");
    assert_eq!(
        v["argv"],
        json!(["build", "--select", "+stg_orders +raw_orders"])
    );
    let sent = &pod.calls("POST", "/invocations")[0].body;
    assert_eq!(sent["command"], "build");
    assert_eq!(sent["select"], "+stg_orders +raw_orders");
    let audit = format!("{:?}", r.fx.drain_audit().await);
    assert!(audit.contains("dbt.build_upstream"), "{audit}");
}

/// A pod that claims `upstream_not_built` with a name that is not a model name is not passed on
/// as a selector: the caller gets the generic conflict.
#[tokio::test]
async fn an_unsafe_name_from_the_pod_is_dropped() {
    let (r, pod) = ready_rig().await;
    pod.reply(
        "POST /preview",
        409,
        json!({"error": "x", "code": "upstream_not_built", "missing": ["--vars", "a b"]}),
    );
    let (s, v) = r
        .pcall(
            &r.dev,
            "POST",
            "/preview",
            &json!({"sql": "select 1"}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    assert_ne!(v["code"], "upstream_not_built");
}

#[tokio::test]
async fn build_upstream_validates_names_before_the_pod_and_needs_dbt_develop() {
    let (r, pod) = ready_rig().await;
    let too_many: Vec<String> = (0..51).map(|i| format!("m{i}")).collect();
    for models in [
        json!([]),
        json!(["--vars"]),
        json!(["a b"]),
        json!(["a;b"]),
        json!(["+a"]),
        json!(too_many),
    ] {
        let (s, v) = r
            .pcall(
                &r.dev,
                "POST",
                "/build-upstream",
                &json!({"models": models}).to_string(),
            )
            .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{models} {v}");
    }
    assert!(pod.calls("POST", "/invocations").is_empty());
    let viewer = r.fx.member("ws_viewer").await;
    let (s, _) = r
        .pcall(
            &viewer,
            "POST",
            "/build-upstream",
            &json!({"models": ["a"]}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn manifest_routes_forward_the_selection() {
    let (r, pod) = ready_rig().await;
    pod.reply(
        "GET /manifest/lineage",
        200,
        json!({"nodes": [], "edges": [], "stale": true}),
    );
    pod.reply(
        "GET /manifest/index",
        200,
        json!({"nodes": [], "macros": []}),
    );
    let (s, v) = r
        .pcall(&r.dev, "GET", "/manifest/lineage?select=2%2Borders", "")
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["stale"], true);
    assert!(pod.calls("GET", "/manifest/lineage")[0]
        .query
        .contains("select=2%2Borders"));
    let (s, v) = r.pcall(&r.dev, "GET", "/manifest/index", "").await;
    assert_eq!((s, v["macros"].clone()), (StatusCode::OK, json!([])));
    pod.reply(
        "GET /manifest/index",
        404,
        json!({"error": "no manifest", "code": "manifest_not_found"}),
    );
    // Nothing compiled yet is the normal state of a fresh session: an empty index, not a 404 the
    // browser logs as a failed request on every editor open.
    let (s, v) = r.pcall(&r.dev, "GET", "/manifest/index", "").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v, json!({"nodes": [], "macros": []}));
    // The same pod code on another route stays a 404: lineage has nothing to show without one.
    pod.reply(
        "GET /manifest/lineage",
        404,
        json!({"error": "no manifest", "code": "manifest_not_found"}),
    );
    let (s, _) = r.pcall(&r.dev, "GET", "/manifest/lineage", "").await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn runs_need_dbt_develop_and_a_ready_session() {
    let (r, _pod) = ready_rig().await;
    let viewer = r.fx.member("ws_viewer").await;
    for (m, rest, body) in [
        ("POST", "/preview", json!({"sql": "select 1"})),
        ("POST", "/compile", json!({"sql": "select 1"})),
        ("POST", "/invocations", json!({"command": "run"})),
        ("GET", "/invocations", json!(null)),
        ("GET", "/manifest/index", json!(null)),
    ] {
        let (s, _) = r.pcall(&viewer, m, rest, &body.to_string()).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{m} {rest}");
    }
    // A user with no session of their own gets 404, not the dev's pod.
    let other = r.fx.member("ws_editor").await;
    let (s, _) = r
        .pcall(
            &other,
            "POST",
            "/invocations",
            &json!({"command": "run"}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

/// An environment of the rig's project with a job and one successful run that kept a manifest.
async fn env_with_state(r: &Rig, name: &str) -> (String, String) {
    let admin = r.fx.member("ws_admin").await;
    let base = format!("/projects/{}", r.project);
    let (s, e) =
        r.fx.send_json(
            "POST",
            &format!("{base}/environments"),
            Some(&admin),
            true,
            &json!({"name": name, "deployment_type": "production",
                    "target_catalog": "analytics", "target_schema": name})
            .to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{e}");
    let env = e["id"].as_str().unwrap().to_string();
    let (s, j) =
        r.fx.send_json(
            "POST",
            &format!("{base}/jobs"),
            Some(&admin),
            true,
            &json!({"name": format!("{name}_job"), "environment_id": env, "steps": ["build"],
                    "on_overlap": "queue", "timeout_s": 60})
            .to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{j}");
    let run: (uuid::Uuid,) = sqlx::query_as(
        "INSERT INTO dbt.job_runs (project_id, job_id, environment_id, status, triggered_kind, \
         started_at, finished_at) VALUES ($1,$2,$3,'success','user',now(),now()) RETURNING id",
    )
    .bind(r.project)
    .bind(uuid::Uuid::parse_str(j["id"].as_str().unwrap()).unwrap())
    .bind(uuid::Uuid::parse_str(&env).unwrap())
    .fetch_one(&r.fx.db.pool)
    .await
    .unwrap();
    let m = br#"{"nodes":{}}"#.to_vec();
    sqlx::query(
        "INSERT INTO dbt.job_run_artifacts (run_id, name, size, content) \
         VALUES ($1,'manifest.json',$2,$3)",
    )
    .bind(run.0)
    .bind(m.len() as i64)
    .bind(m)
    .execute(&r.fx.db.pool)
    .await
    .unwrap();
    (env, run.0.to_string())
}

#[tokio::test]
async fn a_session_defers_to_an_environments_state_and_its_commands_say_so() {
    let (r, pod) = ready_rig().await;
    let none = Uuid::new_v4();
    // no state yet: 409, nothing staged; unknown environment: 404
    let (s, _) = r
        .pcall(
            &r.dev,
            "POST",
            "/defer",
            &json!({"environment": none}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    let (env, run) = env_with_state(&r, "prod").await;
    let (s, v) = r
        .pcall(
            &r.dev,
            "POST",
            "/defer",
            &json!({"environment": env}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["defer"]["environment"], env.as_str());
    assert_eq!(v["defer"]["state_run_id"], run.as_str());
    let staged = pod.calls("PUT", "/defer-state");
    assert_eq!(staged.len(), 1);
    assert_eq!(staged[0].body["run_id"], run.as_str());

    pod.reply(
        "POST /invocations",
        200,
        json!({"status": "running", "git_sha": "abc", "lines": [], "last_seq": 0}),
    );
    let (s, v) = r
        .pcall(
            &r.dev,
            "POST",
            "/invocations",
            &json!({"command": "build"}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::ACCEPTED, "{v}");
    assert_eq!(v["deferred_to"], env.as_str());
    let started = pod.calls("POST", "/invocations");
    assert_eq!(started.last().unwrap().body["defer"], true);

    // the user can't smuggle the flag in
    let (s, _) = r
        .pcall(
            &r.dev,
            "POST",
            "/invocations",
            &json!({"command": "build", "flags": {"defer": true}}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    // null stops deferring
    let (s, v) = r
        .pcall(
            &r.dev,
            "POST",
            "/defer",
            &json!({"environment": null}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(v["defer"].is_null(), "{v}");
    assert_eq!(pod.calls("DELETE", "/defer-state").len(), 1);
}

#[tokio::test]
async fn deferring_to_an_environment_without_state_is_409() {
    let (r, pod) = ready_rig().await;
    let admin = r.fx.member("ws_admin").await;
    let (s, e) =
        r.fx.send_json(
            "POST",
            &format!("/projects/{}/environments", r.project),
            Some(&admin),
            true,
            &json!({"name": "empty", "deployment_type": "production",
                    "target_catalog": "analytics", "target_schema": "empty"})
            .to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{e}");
    let (s, v) = r
        .pcall(
            &r.dev,
            "POST",
            "/defer",
            &json!({"environment": e["id"]}).to_string(),
        )
        .await;
    assert_eq!(
        (s, v["code"].as_str()),
        (StatusCode::CONFLICT, Some("no_deferral_state"))
    );
    assert!(pod.calls("PUT", "/defer-state").is_empty());
}

/// The session server takes a 12 MiB body and the manifest travels inside it: a state over
/// 11 MiB is refused as a 400 (invalid input) before anything is staged; exactly 11 MiB is accepted.
#[tokio::test]
async fn deferring_to_an_oversized_manifest_is_400_and_stages_nothing() {
    let (r, pod) = ready_rig().await;
    let (env, run) = env_with_state(&r, "big").await;
    let set_size = |n: i64| {
        let pool = r.fx.db.pool.clone();
        let run: Uuid = run.parse().unwrap();
        async move {
            sqlx::query("UPDATE dbt.job_run_artifacts SET size = $2 WHERE run_id = $1")
                .bind(run)
                .bind(n)
                .execute(&pool)
                .await
                .unwrap();
        }
    };
    set_size(11 * 1024 * 1024 + 1).await;
    let (s, v) = r
        .pcall(
            &r.dev,
            "POST",
            "/defer",
            &json!({"environment": env}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert!(
        v["error"].as_str().unwrap_or("").contains("limit 11 MiB"),
        "{v}"
    );
    assert!(
        pod.calls("PUT", "/defer-state").is_empty(),
        "nothing staged"
    );
    set_size(11 * 1024 * 1024).await;
    let (s, v) = r
        .pcall(
            &r.dev,
            "POST",
            "/defer",
            &json!({"environment": env}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(pod.calls("PUT", "/defer-state").len(), 1);
}
