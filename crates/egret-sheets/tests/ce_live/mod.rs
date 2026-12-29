//! Shared by `ce_stream.rs` and `ce_presence.rs`: an open stream read frame by frame, and writes
//! and presence sent as a browser tab sends them.
#![allow(dead_code)]

use std::time::Duration;

use axum::body::{Body, BodyDataStream};
use axum::http::{Request, StatusCode};
use axum::Router;
use egret_sheets::collab::hub::LiveHub;
use futures_util::StreamExt;
use serde_json::{json, Value};
use tower::ServiceExt;
use uuid::Uuid;

use crate::common::Fixture;
use crate::s5_common::WRITE;

pub const WAIT: Duration = Duration::from_secs(20);

#[derive(Debug, Clone)]
pub struct Frame {
    pub event: String,
    /// The `data:` line as it came.
    pub text: String,
    pub data: Value,
}

pub struct Sse {
    body: BodyDataStream,
    buf: String,
}

impl Sse {
    /// The next event within `wait`. Keep-alive comments do not count.
    pub async fn next_within(&mut self, wait: Duration) -> Option<Frame> {
        let until = tokio::time::Instant::now() + wait;
        loop {
            if let Some(i) = self.buf.find("\n\n") {
                let block: String = self.buf.drain(..i + 2).collect();
                let mut f = Frame {
                    event: String::new(),
                    text: String::new(),
                    data: Value::Null,
                };
                for line in block.lines() {
                    if let Some(e) = line.strip_prefix("event:") {
                        f.event = e.trim().to_string();
                    } else if let Some(d) = line.strip_prefix("data:") {
                        // Only the one space of the framing: the bytes are compared.
                        f.text = d.strip_prefix(' ').unwrap_or(d).to_string();
                        f.data = serde_json::from_str(&f.text).unwrap_or(Value::Null);
                    }
                }
                if f.event.is_empty() {
                    continue; // a keep-alive comment
                }
                return Some(f);
            }
            match tokio::time::timeout_at(until, self.body.next()).await {
                Ok(Some(Ok(bytes))) => self.buf.push_str(&String::from_utf8_lossy(&bytes)),
                _ => return None,
            }
        }
    }

    pub async fn next(&mut self) -> Option<Frame> {
        self.next_within(WAIT).await
    }

    /// Frames up to the first `event`, and that one.
    pub async fn until(&mut self, event: &str) -> (Frame, Vec<Frame>) {
        let mut seen = Vec::new();
        while let Some(f) = self.next().await {
            if f.event == event {
                return (f, seen);
            }
            seen.push(f);
        }
        panic!("no `{event}` event; saw {seen:?}");
    }

    /// Everything that comes until the stream is silent for `quiet`.
    pub async fn drain(&mut self, quiet: Duration) -> Vec<Frame> {
        let mut out = Vec::new();
        while let Some(f) = self.next_within(quiet).await {
            out.push(f);
        }
        out
    }
}

/// An open stream, its `hello` read, on a hub that listens.
pub async fn open(f: &Fixture, wb: Uuid, tok: &str, client: Uuid, extra: &str) -> (Sse, Value) {
    open_on(f, &f.app, &f.state.hub, wb, tok, client, extra).await
}

/// The same against another replica: its own router and hub.
pub async fn open_on(
    f: &Fixture,
    app: &Router,
    hub: &LiveHub,
    wb: Uuid,
    tok: &str,
    client: Uuid,
    extra: &str,
) -> (Sse, Value) {
    let req = Request::builder()
        .uri(format!(
            "/v1/ws/{}/sheets/{wb}/stream?client={client}{extra}",
            f.slug
        ))
        .header("Cookie", format!("egret_session={tok}"))
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let mut sse = Sse {
        body: resp.into_body().into_data_stream(),
        buf: String::new(),
    };
    let first = sse.next().await.expect("a first frame");
    assert_eq!(first.event, "hello", "{first:?}");
    tokio::time::timeout(WAIT, async {
        while !hub.listening() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the hub never listened");
    (sse, first.data)
}

pub async fn rev(f: &Fixture, wb: Uuid) -> i64 {
    sqlx::query_scalar("SELECT rev FROM sheets.workbooks WHERE id = $1")
        .bind(wb)
        .fetch_one(&f.db.pool)
        .await
        .unwrap()
}

pub async fn together(f: &Fixture, coedit: &str) {
    let body = json!({ "coedit": coedit });
    let (s, v) = f.call("PUT", "/settings", &f.admin_tok, Some(body)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
}

/// `ops` on sheet `tab` from browser tab `client`, on the head; the new rev.
pub async fn write(f: &Fixture, wb: Uuid, tok: &str, client: Uuid, tab: &str, ops: Value) -> i64 {
    let base = rev(f, wb).await;
    let id = Uuid::new_v4().to_string();
    let body = json!({ "ops": ops, "base_rev": base, "client": client });
    let path = format!("/{wb}/tabs/{tab}/cells");
    let (s, _, v) = f
        .call_with("POST", &path, tok, &[(WRITE, &id)], Some(body))
        .await;
    assert_eq!(s, StatusCode::OK, "{tab}: {v}");
    v["rev"].as_i64().expect("rev")
}

pub fn put(r: u32, c: u32, input: &str) -> Value {
    json!({ "op": "set", "r": r, "c": c, "input": input })
}

pub async fn say(f: &Fixture, wb: Uuid, tok: &str, body: Value) -> (u16, Value) {
    let path = format!("/{wb}/presence");
    let (s, v) = f.call("POST", &path, tok, Some(body)).await;
    (s.as_u16(), v)
}

pub fn range(r0: u32, c0: u32, r1: u32, c1: u32) -> Value {
    json!({ "r0": r0, "c0": c0, "r1": r1, "c1": c1 })
}

pub fn at(client: Uuid, tab: &str, sel: Value) -> Value {
    json!({ "client": client, "tab": tab, "sel": sel, "editing": false })
}

/// The revs of the `edits` among `frames`.
pub fn edit_revs(frames: &[Frame]) -> Vec<i64> {
    let edits = frames.iter().filter(|f| f.event == "edits");
    edits
        .map(|f| f.data["rev"].as_i64().expect("rev"))
        .collect()
}
