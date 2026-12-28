//! G7b B7 over HTTP — a file holds only the rules its exporter may see run. Real masks
//! (`mask_common`), a fake engine whose rows depend on who asks (`g4_common`).

mod common;
mod g4_common;
mod mask_common;

use std::io::{Cursor, Read};
use std::time::Duration;

use axum::http::StatusCode;
use g4_common::*;
use serde_json::{json, Value};

/// The finished job, and every part of the file as one text.
async fn exported(t: &T, tok: &str, tab: &str) -> (Value, String) {
    let body = json!({ "format": "xlsx", "scope": "tab", "session": null });
    let job = t.post(tok, tab, "export", body).await;
    assert_eq!(job.0, StatusCode::ACCEPTED, "{}", job.1);
    let path = format!("/{}/exports/{}", t.wb, job.1["id"].as_str().unwrap());
    let mut done = Value::Null;
    for _ in 0..1_000 {
        done = t.f.call("GET", &path, tok, None).await.1;
        assert_ne!(done["state"], "failed", "{done}");
        if done["state"] == "done" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let req = axum::http::Request::get(format!("/v1/ws/{}/sheets{path}/file", t.f.slug))
        .header("Cookie", format!("egret_session={tok}"))
        .body(axum::body::Body::empty())
        .unwrap();
    let app = t.f.app.clone();
    let resp = tower::ServiceExt::oneshot(app, req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK, "{done}");
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 22)
        .await
        .unwrap();
    let mut z = zip::ZipArchive::new(Cursor::new(bytes.to_vec())).unwrap();
    let mut all = String::new();
    for i in 0..z.len() {
        z.by_index(i).unwrap().read_to_string(&mut all).unwrap();
    }
    (done, all)
}

fn rule(id: &str, (r, c): (u32, u32), when: Value, fill: &str) -> Value {
    let on = json!({ "r0": r, "c0": c, "r1": r, "c1": c });
    json!({ "id": id, "target": { "kind": "cells", "ranges": [on] }, "when": when,
            "style": { "fill": fill } })
}

fn gt(a: &str) -> Value {
    json!({ "kind": "number", "op": "gt", "a": a })
}

async fn add(t: &T, tab: &str, rules: Vec<Value>) {
    let ops: Vec<Value> = rules
        .into_iter()
        .enumerate()
        .map(|(at, rule)| json!({ "op": "cond_insert", "rule": rule, "at": at }))
        .collect();
    t.ops(&t.f.owner_tok, tab, None, json!(ops)).await.ok();
}

fn left_out(done: &Value) -> Option<(u64, String)> {
    let list = done["warnings"].as_array()?;
    let w = list.iter().find(|w| w["code"] == "rules_not_exported")?;
    let text = w["message"].as_str().unwrap().to_string();
    Some((w["count"].as_u64().unwrap(), text))
}

#[tokio::test]
async fn export_leaves_out_masked_rules() {
    let t = T::new(vec![], vec![]).await;
    let (f, db) = (&t.f, &t.f.db);
    let catalog =
        mask_common::mask_column(db, &f.slug, f.database, "amount", f.editor, f.owner).await;
    let mut source = f.table_source("orders");
    source["catalog"] = json!(catalog);
    let pay = table("pay", "Pay", 20, 0, source);
    let insert = json!([{ "op": "object_insert", "object": pay }]);
    t.ops(&f.owner_tok, "s2", None, insert).await.ok();
    let cells = json!([[0, 0, "=SUM(Pay[amount])"], [1, 0, "=A1*2"], [0, 1, "5"]]);
    t.set(&f.owner_tok, "s1", None, cells).await;
    let reads = json!({ "kind": "formula", "formula": "=$A$2>48151622" });
    add(
        &t,
        "s1",
        vec![
            rule("direct", (0, 0), gt("48151623"), "#0a0b01"),
            rule("through_a_cell", (0, 1), reads, "#0a0b02"),
            rule("own_number", (0, 1), gt("4"), "#0a0b03"),
        ],
    )
    .await;

    let (done, file) = exported(&t, &f.owner_tok, "s1").await;
    assert_eq!(left_out(&done), None, "{done}");
    for text in ["48151623", "48151622", "0A0B01", "0A0B02", "0A0B03"] {
        assert!(file.contains(text), "the owner's file has {text}");
    }
    let (done, file) = exported(&t, &f.editor_tok, "s1").await;
    let (n, says) = left_out(&done).expect("a notice");
    assert_eq!(n, 2);
    assert_eq!(
        says,
        "2 conditional formatting rules and ranges of alternating colours were left out of the \
         file; its colours are not exported."
    );
    for text in ["48151623", "48151622", "0A0B01", "0A0B02"] {
        assert!(!file.contains(text), "the editor's file has {text}");
    }
    assert!(
        file.contains("0A0B03"),
        "their own number still has its rule"
    );
}

#[tokio::test]
async fn export_leaves_out_rules_over_a_source_the_exporter_may_not_read() {
    let t = T::new(vec![], vec![]).await;
    let cells = json!([[0, 0, "=SUM(Orders[amount])"], [0, 1, "5"]]);
    t.set(&t.f.owner_tok, "s1", None, cells).await;
    add(
        &t,
        "s1",
        vec![
            rule("theirs", (0, 0), gt("48151623"), "#0a0b01"),
            rule("own", (0, 1), gt("4"), "#0a0b03"),
        ],
    )
    .await;
    t.e.forbidden.lock().unwrap().insert(t.f.editor);
    let (done, file) = exported(&t, &t.f.editor_tok, "s1").await;
    assert_eq!(left_out(&done).map(|w| w.0), Some(1), "{done}");
    assert!(!file.contains("48151623") && !file.contains("0A0B01"));
    assert!(file.contains("0A0B03"));
    let (done, file) = exported(&t, &t.f.owner_tok, "s1").await;
    assert_eq!(left_out(&done), None, "{done}");
    assert!(file.contains("48151623"));
}

/// The blank cells a table leaves in the file are not "empty" for the tab's rules.
#[tokio::test]
async fn export_keeps_rules_off_the_cells_of_a_table() {
    let t = T::new(vec![], vec![]).await;
    let orders = table("orders", "Placed", 2, 0, t.f.table_source("orders"));
    let insert = json!([{ "op": "object_insert", "object": orders }]);
    t.ops(&t.f.owner_tok, "s1", None, insert).await.ok();
    let on = json!({ "r0": 0, "c0": 0, "r1": 4, "c1": 0 });
    let empty = json!({ "id": "e", "target": { "kind": "cells", "ranges": [on] },
                        "when": { "kind": "empty" }, "style": { "fill": "#0a0b01" } });
    add(&t, "s1", vec![empty]).await;
    let (done, file) = exported(&t, &t.f.owner_tok, "s1").await;
    assert_eq!(left_out(&done), None, "{done}");
    assert!(
        file.contains(r#"<conditionalFormatting sqref="A1:A2">"#),
        "{file}"
    );
}
