//! Co-editing T1: with `sheets.coedit` off the server answers as it did before co-editing
//! (plan 2026-12-28-r5-sheets-coedit-plan.md, "Global Constraints").
//!
//! `fixtures/coedit/off.txt` holds the answers of the server before the first co-editing change
//! (`2018bb2a0`), as sent: status, `ETag` and body, or the frames of the stream. Ids, tokens and
//! times are replaced by names; nothing else is changed, so a field that is new, gone or in
//! another place fails here.
//!
//! A later change that is not about co-editing may change an answer on purpose. Record again with
//! `EGRET_CE_RECORD=1` and look at the difference: it must hold that change only.

mod common;

use std::collections::HashMap;
use std::fmt::Write as _;
use std::time::Duration;

use axum::body::Body;
use axum::http::Request;
use common::{fixture_with, Fixture};
use futures_util::StreamExt;
use serde_json::{json, Value};
use tower::ServiceExt;
use uuid::Uuid;

const GOLDEN: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/coedit/off.txt");
const EDITOR_TAB: &str = "00000000-0000-0000-0000-0000000000e1";
const OWNER_TAB: &str = "00000000-0000-0000-0000-0000000000a1";
const WRITE_ID: &str = "00000000-0000-0000-0000-0000000000f1";

/// Replaces what differs from run to run by its kind and the order it first came in.
#[derive(Default)]
struct Names {
    seen: HashMap<String, String>,
    counts: HashMap<&'static str, usize>,
}

impl Names {
    fn name(&mut self, kind: &'static str, raw: &str) -> String {
        if let Some(n) = self.seen.get(raw) {
            return n.clone();
        }
        let n = self.counts.entry(kind).or_default();
        *n += 1;
        let name = format!("<{kind} {n}>");
        self.seen.insert(raw.into(), name.clone());
        name
    }

    fn clean(&mut self, text: &str) -> String {
        let mut out = String::new();
        let mut rest = text;
        while let Some(ch) = rest.chars().next() {
            if let Some(id) = rest.get(..36).filter(|s| Uuid::parse_str(s).is_ok()) {
                out.push_str(&self.name("id", id));
                rest = &rest[36..];
                continue;
            }
            if ch == '"' {
                let word = rest[1..].find('"').map(|end| rest[1..=end].to_string());
                if let Some(w) = word {
                    // Times are not numbered: two of them may or may not be the same instant.
                    let time = w.starts_with("20") && w.contains('T') && w.ends_with('Z');
                    let name = match time {
                        true => Some("<time>".to_string()),
                        false => w.starts_with("v1.").then(|| self.name("token", &w)),
                    };
                    if let Some(name) = name {
                        let _ = write!(out, "\"{name}\"");
                        rest = &rest[w.len() + 2..];
                        continue;
                    }
                }
                let clocks = ["\"remaining_ms\":", "\"expires_in_ms\":", "\"idle_ms\":"];
                if let Some(key) = clocks.iter().find(|k| rest.starts_with(**k)) {
                    let after = &rest[key.len()..];
                    let digits = after.bytes().take_while(u8::is_ascii_digit).count();
                    out.push_str(key);
                    if digits > 0 {
                        out.push_str("<ms>");
                    }
                    rest = &after[digits..];
                    continue;
                }
            }
            out.push(ch);
            rest = &rest[ch.len_utf8()..];
        }
        out
    }
}

struct Recorder<'a> {
    f: &'a Fixture,
    names: Names,
    out: String,
    count: usize,
}

impl Recorder<'_> {
    fn note(&mut self, title: &str, text: &str) {
        self.count += 1;
        let text = self.names.clean(text);
        let _ = write!(self.out, "### {title}\n{text}\n\n");
    }

    /// Sends one request, records the answer as sent and returns its body.
    async fn send(
        &mut self,
        title: &str,
        method: &str,
        path: &str,
        tok: &str,
        headers: &[(&str, &str)],
        body: Value,
    ) -> Value {
        let mut req = Request::builder()
            .method(method)
            .uri(format!("/v1/ws/{}/sheets{path}", self.f.slug))
            .header("Cookie", format!("egret_session={tok}"));
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        let body = match body {
            Value::Null => Body::empty(),
            b => {
                req = req.header("content-type", "application/json");
                Body::from(b.to_string())
            }
        };
        let resp = self.f.app.clone().oneshot(req.body(body).unwrap()).await;
        let resp = resp.unwrap();
        let status = resp.status().as_u16();
        let etag = resp.headers().get("etag");
        let etag = etag.map_or("-".into(), |v| v.to_str().unwrap().to_string());
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 22).await;
        let text = String::from_utf8(bytes.unwrap().to_vec()).unwrap();
        self.note(title, &format!("{status} etag {etag}\n{text}"));
        serde_json::from_str(&text).unwrap_or(Value::Null)
    }

    /// The frames of a reader's stream until `last` has come, as sent. After `hello` the editor
    /// starts to edit when `edit` says so.
    async fn stream(&mut self, wb: Uuid, last: &str, mut edit: bool) {
        let f = self.f;
        let req = Request::builder()
            .uri(format!(
                "/v1/ws/{}/sheets/{wb}/stream?client={OWNER_TAB}",
                f.slug
            ))
            .header("Cookie", format!("egret_session={}", f.viewer_tok))
            .body(Body::empty())
            .unwrap();
        let resp = f.app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status().as_u16(), 200);
        let mut body = resp.into_body().into_data_stream();
        let mut raw = String::new();
        while !raw.contains(&format!("event: {last}\n")) || !raw.ends_with("\n\n") {
            if edit && raw.contains("event: hello\n") {
                edit = false;
                let path = format!("/{wb}/edit/start");
                let tab = json!({ "client": EDITOR_TAB });
                let (s, v) = f.call("POST", &path, &f.editor_tok, Some(tab)).await;
                assert_eq!(s.as_u16(), 200, "{v}");
            }
            let next = tokio::time::timeout(Duration::from_secs(20), body.next()).await;
            let chunk = next.expect("a frame in time").expect("not ended").unwrap();
            raw.push_str(&String::from_utf8_lossy(&chunk));
        }
        self.note(&format!("stream until {last}"), raw.trim_end());
    }
}

fn sheet(key: &str, name: &str) -> Value {
    json!({ "key": key, "name": name, "kind": "sheet", "columns": [], "order": [],
            "frozen": { "columns": 0 }, "sort": [], "filters": [] })
}

fn chart(r: u32) -> Value {
    json!({ "type": "chart", "id": "c1", "name": "Chart", "anchor": { "r": r, "c": 1 },
            "px": { "w": 480, "h": 300 },
            "viz": { "source": { "tab": "o1" }, "viz_type": "bar", "filters": [],
                     "params": { "version": 2, "settings": {}, "spec": {
                         "metrics": [], "dimensions": [], "columns": [], "filters": [],
                         "orderby": [], "row_limit": 1000, "rollup_groups": [],
                         "temporal_units": {} } } } })
}

/// Edits of the sheet `s1`, in order. Each is one request; the last ones are refused.
fn edits(f: &Fixture) -> Vec<Value> {
    let r = |r0: u32, c0: u32, r1: u32, c1: u32| json!({ "r0": r0, "c0": c0, "r1": r1, "c1": c1 });
    let from =
        |r0: u32, c0: u32, r1: u32, c1: u32| json!({ "tab": "s1", "range": r(r0, c0, r1, c1) });
    let rule = json!({ "id": "r1", "target": { "kind": "cells", "ranges": [r(0, 0, 4, 0)] },
                       "when": { "kind": "number", "op": "gt", "a": "1" },
                       "style": { "b": true } });
    let table = json!({ "type": "table", "id": "o1", "name": "Orders",
                        "anchor": { "r": 0, "c": 10 }, "size": { "rows": 5, "cols": 2 },
                        "source": f.table_source("orders") });
    vec![
        json!({ "op": "set", "r": 0, "c": 0, "input": "1" }),
        json!({ "op": "set", "r": 1, "c": 0, "input": "=A1+1" }),
        json!({ "op": "set_range", "r": 2, "c": 0, "inputs": [["3", "x"], ["4", "y"]] }),
        json!({ "op": "set_all", "range": r(0, 1, 1, 1), "input": "=A1*2" }),
        json!({ "op": "copy", "src": from(0, 0, 1, 0), "dst": r(0, 3, 1, 3), "mode": "all" }),
        json!({ "op": "move", "src": from(0, 3, 0, 3), "dst": { "r": 6, "c": 3 } }),
        json!({ "op": "fill", "src": r(1, 3, 1, 3), "dst": r(1, 3, 4, 3), "series": true }),
        json!({ "op": "clear", "range": r(3, 0, 3, 1), "what": "all" }),
        json!({ "op": "format", "range": r(0, 0, 1, 0), "style": { "bold": true } }),
        json!({ "op": "insert_rows", "at": 1, "count": 2 }),
        json!({ "op": "delete_rows", "at": 1, "count": 1 }),
        json!({ "op": "insert_cols", "at": 1, "count": 1 }),
        json!({ "op": "delete_cols", "at": 1, "count": 1 }),
        json!({ "op": "resize", "cols": { "0": 90 }, "rows": { "0": 30 } }),
        json!({ "op": "freeze", "rows": 1, "columns": 1 }),
        json!({ "op": "borders", "range": r(0, 0, 1, 1), "preset": "none" }),
        json!({ "op": "merge", "range": r(8, 0, 9, 1), "mode": "all" }),
        json!({ "op": "unmerge", "range": r(8, 0, 9, 1) }),
        json!({ "op": "cond_insert", "rule": rule, "at": 0 }),
        json!({ "op": "cond_delete", "id": "r1" }),
        json!({ "op": "object_insert", "object": table }),
        json!({ "op": "object_insert", "object": chart(20) }),
        json!({ "op": "object_order", "id": "c1", "index": 0 }),
        json!({ "op": "object_move", "id": "c1", "anchor": { "r": 22, "c": 1 } }),
        json!({ "op": "object_resize", "id": "c1", "px": { "w": 500, "h": 320 } }),
        json!({ "op": "object_update", "object": chart(22) }),
        json!({ "op": "object_delete", "id": "c1" }),
        json!({ "op": "comment_attach", "items": [] }),
        json!({ "op": "set", "r": 1, "c": 11, "input": "in the table" }),
        json!({ "op": "set", "r": 200_000, "c": 0, "input": "x" }),
        json!({ "op": "tab_frobnicate", "key": "s1" }),
        json!({ "op": "object_delete", "id": "nope" }),
        json!({ "op": "clear", "range": r(0, 0, 999, 199), "what": "all" }),
    ]
}

#[tokio::test]
async fn with_the_setting_off_every_answer_is_as_before() {
    let f = fixture_with(|st| st.sheets.doc_schema = 2).await;
    for (id, name) in [(f.owner, "Lan"), (f.editor, "Minh")] {
        sqlx::query("UPDATE users SET name = $2 WHERE id = $1")
            .bind(id)
            .bind(name)
            .execute(&f.db.pool)
            .await
            .unwrap();
    }
    let mut r = Recorder {
        f: &f,
        names: Names::default(),
        out: String::new(),
        count: 0,
    };
    let (owner, editor, viewer, admin) = (&f.owner_tok, &f.editor_tok, &f.viewer_tok, &f.admin_tok);
    let none = Value::Null;

    // Settings.
    let limits = json!({ "max_tabs": 19, "paste_from_data": "allow" });
    let (over, under) = (json!({ "max_tabs": 21 }), json!({ "max_tabs": 18 }));
    r.send("settings", "GET", "/settings", viewer, &[], none.clone())
        .await;
    for (title, tok, body) in [
        ("settings changed", admin, limits),
        ("settings unchanged", admin, json!({})),
        ("settings refused", admin, over),
        ("settings by an editor", editor, under),
    ] {
        r.send(title, "PUT", "/settings", tok, &[], body).await;
    }

    // A workbook, and who edits it.
    let doc = json!({ "schema": 2, "active_tab": "s1",
                      "tabs": [sheet("s1", "Sheet 1"), sheet("s2", "Sheet 2")] });
    let new = json!({ "name": "Sales", "doc": doc });
    let made = r.send("create", "POST", "", owner, &[], new).await;
    let wb = Uuid::parse_str(made["id"].as_str().expect("created")).unwrap();
    let b = format!("/{wb}");
    let state = format!("{b}/edit?client={OWNER_TAB}");
    r.send("get", "GET", &b, owner, &[], none.clone()).await;
    for (title, tok) in [
        ("edit state, free", owner),
        ("edit state, a reader", viewer),
    ] {
        r.send(title, "GET", &state, tok, &[], none.clone()).await;
    }
    r.stream(wb, "hello", false).await;

    let start = format!("{b}/edit/start");
    let tab = |t: &str| json!({ "client": t });
    let grant = r
        .send("start", "POST", &start, editor, &[], tab(EDITOR_TAB))
        .await;
    let lease = grant["lease_id"].as_str().expect("granted").to_string();
    r.send("start, held", "POST", &start, owner, &[], tab(OWNER_TAB))
        .await;
    r.send("edit state, held", "GET", &state, owner, &[], none.clone())
        .await;
    let hold = json!({ "client": EDITOR_TAB, "lease_id": lease });
    let renew = format!("{b}/edit/renew");
    r.send("renew", "POST", &renew, editor, &[], hold.clone())
        .await;

    // Writes: who may, and on which rev.
    let cells = format!("{b}/tabs/s1/cells");
    let one = json!({ "ops": [{ "op": "set", "r": 30, "c": 0, "input": "a" }] });
    let mine = [
        ("if-match", "1"),
        ("x-egret-sheet-lease", lease.as_str()),
        ("x-egret-sheet-write", WRITE_ID),
    ];
    let other_lease = [("if-match", "1"), ("x-egret-sheet-lease", WRITE_ID)];
    let bad_id = [("if-match", "2"), ("x-egret-sheet-write", "x")];
    for (title, tok, heads, body) in [
        ("write without the lease", owner, &mine[..1], &one),
        ("write with another lease", editor, &other_lease[..], &one),
        ("write", editor, &mine[..], &one),
        ("the same write again", editor, &mine[..], &one),
        ("write on an old rev", editor, &mine[..2], &one),
        ("write without If-Match", editor, &[], &one),
        ("no If-Match, no ops", editor, &[], &json!({})),
        ("no If-Match, no object", editor, &[], &json!("x")),
        ("write with a bad write id", editor, &bad_id[..], &one),
        ("write by a reader", viewer, &bad_id[..1], &one),
    ] {
        r.send(title, "POST", &cells, tok, heads, body.clone())
            .await;
    }
    let release = format!("{b}/edit/release");
    r.send("release", "POST", &release, editor, &[], hold).await;

    // Every edit, on the rev the last one left.
    let mut rev = 2;
    for op in edits(&f) {
        let title = format!("op {}", op["op"].as_str().unwrap());
        let on = rev.to_string();
        let heads = [("if-match", on.as_str())];
        let body = json!({ "ops": [op] });
        let v = r.send(&title, "POST", &cells, owner, &heads, body).await;
        rev = v["rev"].as_i64().unwrap_or(rev);
    }
    let read = format!("{cells}/read");
    let range = |r0: u32, r1: u32| json!({ "range": { "r0": r0, "c0": 0, "r1": r1, "c1": 9 } });
    r.send("read", "POST", &read, owner, &[], range(0, 9)).await;
    r.send("read, a bad range", "POST", &read, owner, &[], range(2, 1))
        .await;
    let open = format!("{b}/tabs/s1/open");
    r.send("open", "POST", &open, owner, &[], none.clone())
        .await;

    // The document, its versions and the stream of a change.
    let now = r
        .send("get after the edits", "GET", &b, owner, &[], none.clone())
        .await;
    let mut renamed = now["doc"].clone();
    renamed["tabs"][1]["name"] = json!("Second");
    let body = json!({ "name": "Sales 2", "doc": renamed });
    let (on, after) = (rev.to_string(), (rev + 1).to_string());
    for (title, on) in [("save on an old rev", "1"), ("save", on.as_str())] {
        r.send(title, "PUT", &b, owner, &[("if-match", on)], body.clone())
            .await;
    }
    let versions = format!("{b}/versions");
    r.send("versions", "GET", &versions, owner, &[], none.clone())
        .await;
    let restore = format!("{versions}/1/restore");
    let on = [("if-match", after.as_str())];
    r.send("restore", "POST", &restore, owner, &on, none.clone())
        .await;
    r.stream(wb, "state", true).await;
    let duplicate = format!("{b}/duplicate");
    r.send(
        "duplicate",
        "POST",
        &duplicate,
        admin,
        &[],
        json!({ "name": "Copy" }),
    )
    .await;
    let trash = format!("{b}/trash");
    r.send("trash", "POST", &trash, owner, &[], none.clone())
        .await;
    r.send("edit state, trashed", "GET", &state, owner, &[], none)
        .await;

    for e in f.drain_audit().await {
        if let egret_audit::AuditEvent::Mutation { action, detail, .. } = e {
            r.note(&format!("audit {action}"), &detail.to_string());
        }
    }
    assert!(r.count > 75, "{} answers", r.count);
    let logged: i64 = sqlx::query_scalar("SELECT count(*) FROM sheets.workbook_ops")
        .fetch_one(&f.db.pool)
        .await
        .unwrap();
    assert_eq!(logged, 0, "nothing is logged while the setting is off");

    if std::env::var_os("EGRET_CE_RECORD").is_some() {
        std::fs::write(GOLDEN, &r.out).unwrap();
    }
    let want = std::fs::read_to_string(GOLDEN).expect("the recorded answers");
    let got: Vec<&str> = r.out.split("### ").collect();
    let want: Vec<&str> = want.split("### ").collect();
    for (got, want) in got.iter().zip(&want) {
        assert_eq!(got, want);
    }
    assert_eq!(got.len(), want.len());
}
