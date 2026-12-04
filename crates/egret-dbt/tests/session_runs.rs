//! Preview, compile, commands and manifest over HTTP: real database, real Cedar PDP, real
//! `WsContext`; the session server is an in-process fake that records what it is sent. Nothing
//! here runs dbt (the real server is exercised by `session_e2e.rs` and the Python suite).

mod common;
use axum::body::Body;
use axum::extract::State;
use axum::http::{Request, StatusCode};
use axum::response::{IntoResponse, Response};
use common::rig::*;
use common::User;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Debug, Clone)]
struct Seen {
    method: String,
    path: String,
    query: String,
    auth: String,
    body: Value,
}

#[derive(Clone, Default)]
struct Pod {
    seen: Arc<Mutex<Vec<Seen>>>,
    /// "METHOD /path" (an invocation id is written `ID`) -> (status, body)
    replies: Arc<Mutex<HashMap<String, (u16, Value)>>>,
}

impl Pod {
    fn reply(&self, key: &str, status: u16, body: Value) {
        self.replies
            .lock()
            .unwrap()
            .insert(key.to_string(), (status, body));
    }
    fn calls(&self, method: &str, path: &str) -> Vec<Seen> {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .filter(|s| s.method == method && s.path == path)
            .cloned()
            .collect()
    }
}

fn normalise(path: &str) -> String {
    path.split('/')
        .map(|p| {
            if uuid::Uuid::parse_str(p).is_ok() {
                "ID"
            } else {
                p
            }
        })
        .collect::<Vec<_>>()
        .join("/")
}

async fn pod_handler(State(p): State<Pod>, req: Request<Body>) -> Response {
    let (parts, body) = req.into_parts();
    let bytes = axum::body::to_bytes(body, usize::MAX).await.unwrap();
    let seen = Seen {
        method: parts.method.to_string(),
        path: parts.uri.path().to_string(),
        query: parts.uri.query().unwrap_or("").to_string(),
        auth: parts
            .headers
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string(),
        body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    };
    let key = format!("{} {}", seen.method, normalise(&seen.path));
    let after: u64 = seen
        .query
        .split('&')
        .find_map(|kv| kv.strip_prefix("after="))
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    p.seen.lock().unwrap().push(seen);
    let (status, mut body) = p
        .replies
        .lock()
        .unwrap()
        .get(&key)
        .cloned()
        .unwrap_or_else(|| match key.as_str() {
            "POST /init" => (200, json!({"cloned": true, "dbt_version": "1.10.23"})),
            _ => (200, json!({})),
        });
    if let Some(lines) = body.get_mut("lines").and_then(Value::as_array_mut) {
        lines.retain(|l| l["seq"].as_u64().unwrap_or(0) > after);
    }
    (StatusCode::from_u16(status).unwrap(), axum::Json(body)).into_response()
}

async fn ready_rig() -> (Rig, Pod) {
    let pod = Pod::default();
    let app = axum::Router::new()
        .fallback(pod_handler)
        .with_state(pod.clone());
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    let launcher = FakeLauncher::default();
    *launcher.endpoint.lock().unwrap() = Some(url);
    let r = rig_with(launcher, false, "ranger").await;
    r.start(&r.dev).await;
    assert_eq!(r.settle(&r.dev).await["state"], "ready");
    (r, pod)
}

impl Rig {
    async fn call(&self, who: &User, m: &str, rest: &str, body: &str) -> (StatusCode, Value) {
        let path = format!("/projects/{}/session{rest}", self.project);
        self.fx
            .send_json(m, &path, Some(who), m != "GET", body)
            .await
    }

    /// Wait until the invocation reaches `want` (the watcher polls about every second).
    async fn wait_status(&self, who: &User, id: &str, want: &str) -> Value {
        for _ in 0..80 {
            let (s, v) = self
                .call(who, "GET", &format!("/invocations/{id}"), "")
                .await;
            assert_eq!(s, StatusCode::OK, "{v}");
            if v["status"] == want {
                return v;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        panic!("invocation never reached {want}");
    }
}

fn finished(status: &str) -> Value {
    json!({
        "status": status, "error": null, "last_seq": 3,
        "lines": [
            {"seq": 1, "ts": "2026-12-04T10:00:00+00:00", "level": "info", "message": "start"},
            {"seq": 2, "ts": "2026-12-04T10:00:01+00:00", "level": "info", "message": "1 of 1 OK"},
            {"seq": 3, "ts": "2026-12-04T10:00:02+00:00", "level": "error", "message": "done"},
        ],
        "results": [{
            "unique_id": "model.shop.orders", "name": "orders", "resource_type": "model",
            "status": "success", "execution_time_s": 1.5, "message": "OK",
            "rows_affected": 7, "compiled_sql": null
        }],
        "summary": {"success": 1, "error": 0, "skipped": 0, "warn": 0, "pass": 0, "fail": 0},
    })
}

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
        .call(&r.dev, "POST", "/invocations", &body.to_string())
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
    let (s, list) = r.call(&r.dev, "GET", "/invocations", "").await;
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
            .call(&r.dev, "POST", "/invocations", &body.to_string())
            .await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{body} -> {v}");
    }
    assert!(pod.calls("POST", "/invocations").is_empty());
    let (_, list) = r.call(&r.dev, "GET", "/invocations", "").await;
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
        .call(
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
    let (_, list) = r.call(&r.dev, "GET", "/invocations", "").await;
    assert_eq!(list[0]["status"], "error");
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
        .call(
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
        .call(&r.dev, "POST", &format!("/invocations/{id}/cancel"), "")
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
        .call(&r.dev, "POST", &format!("/invocations/{id}/cancel"), "")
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
        .call(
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
        .call(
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
        let (s, _) = r.call(&other, "GET", &rest, "").await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{rest}");
    }
    let (s, _) = r
        .call(&other, "POST", &format!("/invocations/{id}/cancel"), "")
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (_, list) = r.call(&other, "GET", "/invocations", "").await;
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
    let (s, v) = r.call(&r.dev, "POST", "/preview", &body.to_string()).await;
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
    let (_, list) = r.call(&r.dev, "GET", "/invocations", "").await;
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
        let (s, v) = r.call(&r.dev, "POST", rest, &body.to_string()).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{rest} {body} -> {v}");
        // The generic 400 carries no machine-readable `code`, only the message.
        assert!(
            v.get("code").is_none_or(|c| c.is_null()),
            "{rest} {body} -> {v}"
        );
    }
    let (s, v) = r
        .call(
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
        .call(
            &r.dev,
            "POST",
            "/compile",
            &json!({"sql": "select {{"}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(v["error"].as_str().unwrap().contains("Compilation Error"));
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
        .call(&r.dev, "GET", "/manifest/lineage?select=2%2Borders", "")
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["stale"], true);
    assert!(pod.calls("GET", "/manifest/lineage")[0]
        .query
        .contains("select=2%2Borders"));
    let (s, v) = r.call(&r.dev, "GET", "/manifest/index", "").await;
    assert_eq!((s, v["macros"].clone()), (StatusCode::OK, json!([])));
    pod.reply(
        "GET /manifest/index",
        404,
        json!({"error": "no manifest", "code": "manifest_not_found"}),
    );
    let (s, _) = r.call(&r.dev, "GET", "/manifest/index", "").await;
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
        let (s, _) = r.call(&viewer, m, rest, &body.to_string()).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{m} {rest}");
    }
    // A user with no session of their own gets 404, not the dev's pod.
    let other = r.fx.member("ws_editor").await;
    let (s, _) = r
        .call(
            &other,
            "POST",
            "/invocations",
            &json!({"command": "run"}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}
