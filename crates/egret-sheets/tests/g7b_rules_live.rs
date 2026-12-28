//! G7b — a change of rules or alternating colours reaches the others who have the workbook open:
//! the `rev` event of the live stream moves `doc_rev`, which makes a client open the tab again.
//! The event tells nothing about the rule. So does a table or a pivot changed where it stands.

mod common;
mod g4_common;

use std::time::Duration;

use axum::body::{Body, BodyDataStream};
use axum::http::{Request, StatusCode};
use futures_util::StreamExt;
use g4_common::*;
use serde_json::{json, Value};
use tower::ServiceExt;
use uuid::Uuid;

const WAIT: Duration = Duration::from_secs(10);

struct Stream(BodyDataStream, String);

impl Stream {
    async fn open(t: &T, tok: &str) -> Self {
        let uri = format!(
            "/v1/ws/{}/sheets/{}/stream?client={}",
            t.f.slug,
            t.wb,
            Uuid::new_v4()
        );
        let req = Request::builder()
            .uri(uri)
            .header("Cookie", format!("egret_session={tok}"))
            .body(Body::empty())
            .unwrap();
        let resp = t.f.app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let mut s = Self(resp.into_body().into_data_stream(), String::new());
        s.until("hello", 0).await;
        tokio::time::timeout(WAIT, async {
            while !t.f.state.hub.listening() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the hub never listened");
        s
    }

    /// The first `event` frame whose `rev` is at least `rev`.
    async fn until(&mut self, event: &str, rev: i64) -> Value {
        loop {
            while let Some(i) = self.1.find("\n\n") {
                let block: String = self.1.drain(..i + 2).collect();
                let field = |f: &str| {
                    let mut lines = block.lines();
                    lines.find_map(|l| l.strip_prefix(f).map(str::trim))
                };
                if field("event:") != Some(event) {
                    continue;
                }
                let data: Value = serde_json::from_str(field("data:").unwrap_or("null")).unwrap();
                if event != "rev" || data["rev"].as_i64().unwrap() >= rev {
                    return data;
                }
            }
            match tokio::time::timeout(WAIT, self.0.next()).await {
                Ok(Some(Ok(b))) => self.1.push_str(&String::from_utf8_lossy(&b)),
                _ => panic!("no `{event}` event"),
            }
        }
    }
}

fn rule(id: &str, target: Value) -> Value {
    json!({ "id": id, "target": target, "when": { "kind": "number", "op": "gt", "a": "48151623" },
            "style": { "fill": "#fde2e1" } })
}

/// Applies `ops`; whether the others were told to open the tab again.
async fn told(t: &T, s: &mut Stream, ops: Value) -> (bool, Value) {
    let v = t.ops(&t.f.owner_tok, "data", None, ops.clone()).await.ok();
    let rev = v["rev"].as_i64().unwrap();
    let event = s.until("rev", rev).await;
    let keys: Vec<_> = event.as_object().unwrap().keys().cloned().collect();
    let only = ["rev", "version", "layout_rev", "doc_rev", "refresh_min_ms"];
    assert!(
        keys.len() == only.len() && only.iter().all(|k| keys.contains(&k.to_string())),
        "{ops}: {event}"
    );
    assert!(
        event["layout_rev"].as_i64().unwrap() < rev,
        "{ops}: {event}"
    );
    (event["doc_rev"] == v["rev"], v["inverse"].clone())
}

#[tokio::test]
async fn others_are_told_to_read_changed_rules_again() {
    let t = T::new(vec![], vec![]).await;
    let mut s = Stream::open(&t, &t.f.viewer_tok).await;
    let far = json!({ "r0": 60, "c0": 20, "r1": 69, "c1": 20 });
    let cells = json!({ "kind": "cells", "ranges": [far] });
    let columns = json!({ "kind": "columns", "columns": ["amount"] });
    let band = json!({ "id": "b", "range": far, "first": "#ffffff", "second": "#f3f4f6" });
    let set = json!([{ "op": "set", "r": 60, "c": 20, "input": "1" }]);
    assert!(!told(&t, &mut s, set.clone()).await.0, "a value alone");

    let mut lists = vec![json!([{ "op": "band_set", "band": band }])];
    for (object, target) in [(Value::Null, cells), (json!("t1"), columns)] {
        let with = |mut op: Value| {
            if !object.is_null() {
                op["object"] = object.clone();
            }
            json!([op])
        };
        let mut other = rule("a", target.clone());
        other["when"]["op"] = json!("lt");
        lists.extend([
            with(json!({ "op": "cond_insert", "rule": rule("a", target.clone()), "at": 0 })),
            with(json!({ "op": "cond_insert", "rule": rule("z", target), "at": 1 })),
            with(json!({ "op": "cond_update", "rule": other })),
            with(json!({ "op": "cond_move", "id": "a", "to": 1 })),
            with(json!({ "op": "cond_delete", "id": "z" })),
        ]);
    }
    // A cut takes the rule and the colours of its cells with it.
    lists.push(
        json!([{ "op": "move", "src": { "tab": "data", "range": far },
                        "dst": { "r": 80, "c": 20 } }]),
    );
    lists.push(json!([{ "op": "band_delete", "id": "b" }]));
    for ops in lists {
        let (yes, inverse) = told(&t, &mut s, ops.clone()).await;
        assert!(yes, "{ops}");
        let (yes, redo) = told(&t, &mut s, inverse.clone()).await;
        assert!(yes, "undo of {ops}");
        assert!(told(&t, &mut s, redo).await.0, "redo of {ops}");
    }
    assert!(!told(&t, &mut s, set).await.0, "a value beside rules");

    // What the others then read has the new rules.
    let (v, _) = t.open(&t.f.viewer_tok, "data").await;
    assert_eq!(v["sheet"]["cond_formats"][0]["id"], "a", "{v}");
    assert_eq!(v["objects"][0]["cond_formats"][0]["when"]["op"], "lt");
}

#[tokio::test]
async fn others_are_told_to_read_a_changed_table_or_pivot_again() {
    let t = T::new(vec![], vec![]).await;
    let add = json!([{ "op": "object_insert", "object": pivot("p1", 40, 10) }]);
    t.ops(&t.f.owner_tok, "data", None, add).await.ok();
    let mut s = Stream::open(&t, &t.f.viewer_tok).await;
    let path = format!("/{}", t.wb);
    let (_, wb) = t.f.call("GET", &path, &t.f.owner_tok, None).await;
    let objects = wb["doc"]["tabs"][2]["objects"].as_array().unwrap();
    let object = |id: &str| objects.iter().find(|o| o["id"] == id).unwrap().clone();
    let (table, pivot) = (object("t1"), object("p1"));
    let with = |of: &Value, key: &str, value: Value| {
        let mut o = of.clone();
        o[key] = value;
        json!([{ "op": "object_update", "object": o }])
    };
    let part = json!([{ "part": "values", "style": { "b": true } }]);
    for ops in [
        with(
            &table,
            "sort",
            json!([{ "column": "amount", "dir": "desc" }]),
        ),
        with(
            &table,
            "filters",
            json!([{ "column": "amount", "op": "gt", "values": ["48151623"] }]),
        ),
        with(&table, "frozen", json!({ "columns": 1 })),
        with(&pivot, "styles", part),
    ] {
        let (yes, inverse) = told(&t, &mut s, ops.clone()).await;
        assert!(yes, "{ops}");
        assert!(told(&t, &mut s, inverse).await.0, "undo of {ops}");
    }
    // The same table once more changes nothing.
    let same = json!([{ "op": "object_update", "object": table }]);
    assert!(!told(&t, &mut s, same).await.0, "nothing changed");
}
