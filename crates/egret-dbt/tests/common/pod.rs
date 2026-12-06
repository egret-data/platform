//! An in-process fake of the dbt session server, plus a ready rig wired to it. Shared by the
//! test binaries that follow commands (`session_runs.rs`, `runs_reclaim.rs`).
#![allow(dead_code)]

use super::rig::*;
use super::User;
use axum::body::Body;
use axum::extract::State;
use axum::http::{Request, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct Seen {
    pub method: String,
    pub path: String,
    pub query: String,
    pub auth: String,
    pub body: Value,
}

#[derive(Clone, Default)]
pub struct Pod {
    pub seen: Arc<Mutex<Vec<Seen>>>,
    /// "METHOD /path" (an invocation id is written `ID`) -> (status, body)
    pub replies: Arc<Mutex<HashMap<String, (u16, Value)>>>,
}

impl Pod {
    pub fn reply(&self, key: &str, status: u16, body: Value) {
        self.replies
            .lock()
            .unwrap()
            .insert(key.to_string(), (status, body));
    }
    pub fn calls(&self, method: &str, path: &str) -> Vec<Seen> {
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
            // the git sidecar registering a credential grant
            "POST /grants" => (200, json!({"grant": "grant-1"})),
            _ => (200, json!({})),
        });
    if let Some(lines) = body.get_mut("lines").and_then(Value::as_array_mut) {
        lines.retain(|l| l["seq"].as_u64().unwrap_or(0) > after);
    }
    (StatusCode::from_u16(status).unwrap(), axum::Json(body)).into_response()
}

pub async fn ready_rig() -> (Rig, Pod) {
    ready_rig_with(FakeLauncher::default()).await
}

pub async fn ready_rig_with(launcher: FakeLauncher) -> (Rig, Pod) {
    let pod = Pod::default();
    let app = axum::Router::new()
        .fallback(pod_handler)
        .with_state(pod.clone());
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    *launcher.endpoint.lock().unwrap() = Some(url);
    let r = rig_with(launcher, false, "ranger").await;
    r.start(&r.dev).await;
    assert_eq!(r.settle(&r.dev).await["state"], "ready");
    (r, pod)
}

impl Rig {
    pub async fn pcall(&self, who: &User, m: &str, rest: &str, body: &str) -> (StatusCode, Value) {
        let path = format!("/projects/{}/session{rest}", self.project);
        self.fx
            .send_json(m, &path, Some(who), m != "GET", body)
            .await
    }

    /// Wait until the invocation reaches `want` (the watcher polls about every second).
    pub async fn wait_status(&self, who: &User, id: &str, want: &str) -> Value {
        for _ in 0..80 {
            let (s, v) = self
                .pcall(who, "GET", &format!("/invocations/{id}"), "")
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

pub fn finished(status: &str) -> Value {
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
