//! Co-editing T8 — sheets and a chart's own sheet as ops
//! (plan 2026-12-28-r5-sheets-coedit-plan.md, "T8").

mod common;
mod g4_common;

use axum::http::StatusCode;
use chrono::Utc;
use common::Fixture;
use egret_core::ids::{UserId, WorkspaceId};
use egret_sheets::collab::lease::WriteGuard;
use egret_sheets::sheet::content::{SheetContent, StoredExtract};
use egret_sheets::store::{self, ImportPut};
use g4_common::*;
use serde_json::{json, Value};
use uuid::Uuid;

fn tab(key: &str, name: &str) -> Value {
    json!({ "key": key, "name": name, "kind": "sheet" })
}

fn tab_obj(key: &str, name: &str, objects: Vec<Value>) -> Value {
    json!({ "key": key, "name": name, "kind": "sheet", "objects": objects })
}

fn base(tabs: Vec<Value>, active: &str) -> Value {
    json!({ "schema": 2, "active_tab": active, "tabs": tabs })
}

fn chart(id: &str, range_tab: &str, r: u32, c: u32) -> Value {
    json!({
        "type": "chart", "id": id, "name": format!("Chart {id}"),
        "anchor": { "r": r, "c": c }, "px": { "w": 480, "h": 300 },
        "viz": {
            "source": { "range": { "tab": range_tab,
                                   "range": { "r0": 0, "c0": 0, "r1": 2, "c1": 1 } } },
            "viz_type": "bar", "filters": [],
            "params": { "version": 2, "settings": {}, "spec": {
                "metrics": [], "dimensions": [], "columns": [], "filters": [], "orderby": [],
                "row_limit": 1000, "rollup_groups": [], "temporal_units": {} } }
        }
    })
}

fn rule_on_amount(id: &str, a: &str) -> Value {
    json!({ "id": id, "target": { "kind": "columns", "columns": ["amount"] },
            "when": { "kind": "number", "op": "gt", "a": a },
            "style": { "fill": "#fde2e1" } })
}

/// Table `t1` with a conditional rule and a filter: neither may come back in any answer.
fn secret_table(t: &T, id: &str, name: &str) -> Value {
    let mut tbl = table(id, name, 0, 0, t.f.table_source("orders"));
    tbl["cond_formats"] = json!([rule_on_amount("cf_secret", "48151623")]);
    tbl["filters"] = json!([{ "column": "amount", "op": "eq", "values": ["777123"] }]);
    tbl
}

const SECRETS: [&str; 3] = ["cf_secret", "48151623", "777123"];

fn clean(what: &str, v: &Value) {
    let text = v.to_string();
    for s in SECRETS {
        assert!(!text.contains(s), "{what} holds {s}: {text}");
    }
}

async fn create_wb(f: &Fixture, doc: Value) -> Uuid {
    let (s, v) = f
        .call(
            "POST",
            "",
            &f.owner_tok,
            Some(json!({ "name": format!("wb {}", Uuid::new_v4()), "doc": doc })),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    v["id"].as_str().unwrap().parse().unwrap()
}

async fn rev(f: &Fixture, wb: Uuid) -> i64 {
    sqlx::query_scalar("SELECT rev FROM sheets.workbooks WHERE id = $1")
        .bind(wb)
        .fetch_one(&f.db.pool)
        .await
        .unwrap()
}

async fn stored_text(f: &Fixture, wb: Uuid) -> String {
    sqlx::query_scalar(
        "SELECT doc::text FROM sheets.workbook_versions \
          WHERE workbook_id = $1 ORDER BY version DESC LIMIT 1",
    )
    .bind(wb)
    .fetch_one(&f.db.pool)
    .await
    .unwrap()
}

async fn stored_doc(f: &Fixture, wb: Uuid) -> Value {
    serde_json::from_str(&stored_text(f, wb).await).unwrap()
}

async fn send_ops(
    f: &Fixture,
    wb: Uuid,
    tab: &str,
    tok: &str,
    rev: i64,
    ops: Value,
) -> (StatusCode, Value) {
    let r = rev.to_string();
    let path = format!("/{wb}/tabs/{tab}/cells");
    let (s, _, v) = f
        .call_with(
            "POST",
            &path,
            tok,
            &[("If-Match", r.as_str())],
            Some(json!({ "ops": ops })),
        )
        .await;
    (s, v)
}

async fn ok_ops(f: &Fixture, wb: Uuid, tok: &str, rev: i64, ops: Value) -> Value {
    ok_ops_on(f, wb, "s1", tok, rev, ops).await
}

async fn ok_ops_on(f: &Fixture, wb: Uuid, tab: &str, tok: &str, rev: i64, ops: Value) -> Value {
    let (s, v) = send_ops(f, wb, tab, tok, rev, ops).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    v
}

async fn refused_ops(
    f: &Fixture,
    wb: Uuid,
    tok: &str,
    rev: i64,
    ops: Value,
) -> (StatusCode, Value) {
    refused_ops_on(f, wb, "s1", tok, rev, ops).await
}

async fn refused_ops_on(
    f: &Fixture,
    wb: Uuid,
    tab: &str,
    tok: &str,
    rev: i64,
    ops: Value,
) -> (StatusCode, Value) {
    let (s, v) = send_ops(f, wb, tab, tok, rev, ops).await;
    assert!(s != StatusCode::OK, "the ops must be refused: {v}");
    (s, v)
}

async fn put_doc(f: &Fixture, wb: Uuid, tok: &str, rev: i64, doc: Value) -> (StatusCode, Value) {
    let r = rev.to_string();
    let (s, _, v) = f
        .call_with(
            "PUT",
            &format!("/{wb}"),
            tok,
            &[("If-Match", r.as_str())],
            Some(json!({ "doc": doc })),
        )
        .await;
    (s, v)
}

/// One op on an old page against the equivalent PUT on a twin workbook: both store the same
/// document bytes, and the op's inverse restores the twin byte for byte.
async fn same_as_put(
    t: &T,
    base: Value,
    setup: Option<Value>,
    op: Value,
    inverse: Option<Value>,
    put_edit: impl FnOnce(Value) -> Value,
) {
    let (a, b) = (
        create_wb(&t.f, base.clone()).await,
        create_wb(&t.f, base).await,
    );
    if let Some(ops) = setup {
        let ra = rev(&t.f, a).await;
        ok_ops(&t.f, a, &t.f.owner_tok, ra, ops.clone()).await;
        let rb = rev(&t.f, b).await;
        ok_ops(&t.f, b, &t.f.owner_tok, rb, ops).await;
    }
    let initial = stored_text(&t.f, a).await;
    assert_eq!(initial, stored_text(&t.f, b).await, "the twins start equal");

    let new_doc = put_edit(stored_doc(&t.f, b).await);
    let rb = rev(&t.f, b).await;
    let (s, v) = put_doc(&t.f, b, &t.f.owner_tok, rb, new_doc).await;
    assert_eq!(s, StatusCode::OK, "put: {v}");

    let ra = rev(&t.f, a).await;
    let (s, v) = send_ops(&t.f, a, "s1", &t.f.owner_tok, ra, json!([op.clone()])).await;
    assert_eq!(s, StatusCode::OK, "op {op}: {v}");
    assert_eq!(
        stored_text(&t.f, a).await,
        stored_text(&t.f, b).await,
        "op {op} stores the document the PUT stores"
    );
    if let Some(want) = inverse {
        assert_eq!(v["inverse"], want, "inverse of {op}");
    }
    if op["op"] == "tab_delete" {
        assert_eq!(
            v["inverse"],
            json!([{ "op": "tab_restore", "key": op["key"], "seq": v["rev"] }]),
            "the inverse names the write that deleted it"
        );
    }
    let undo = v["inverse"].clone();
    let undo_tab = stored_doc(&t.f, a).await["active_tab"]
        .as_str()
        .unwrap()
        .to_string();
    let ra = rev(&t.f, a).await;
    ok_ops_on(&t.f, a, &undo_tab, &t.f.owner_tok, ra, undo).await;
    assert_eq!(
        stored_text(&t.f, a).await,
        initial,
        "the inverse of {op} restores the stored document"
    );
}

// ── each op ────────────────────────────────────────────────────────────────

#[tokio::test]
async fn each_sheet_op_stores_the_document_the_put_stores() {
    let t = T::new(vec![], vec![]).await;

    // tab_insert: appended, in its place, made active.
    same_as_put(
        &t,
        base(vec![tab("s1", "One"), tab("s2", "Two")], "s2"),
        None,
        json!({ "op": "tab_insert", "key": "s9", "name": "Nine", "index": 1 }),
        Some(json!([{ "op": "tab_delete", "key": "s9" }])),
        |mut d| {
            d["tabs"]
                .as_array_mut()
                .unwrap()
                .insert(1, tab("s9", "Nine"));
            d["active_tab"] = json!("s9");
            d
        },
    )
    .await;

    // tab_duplicate: right after its source, new object ids, same content ref.
    same_as_put(
        &t,
        base(
            vec![
                tab_obj("s1", "One", vec![chart("c1", "s1", 1, 2)]),
                tab("s2", "Two"),
            ],
            "s2",
        ),
        None,
        json!({ "op": "tab_duplicate", "from": "s1", "key": "s9", "name": "Copy",
                "ids": { "c1": "c9" } }),
        Some(json!([{ "op": "tab_delete", "key": "s9" }])),
        |mut d| {
            let mut copy = d["tabs"][0].clone();
            copy["key"] = json!("s9");
            copy["name"] = json!("Copy");
            copy["objects"][0]["id"] = json!("c9");
            copy["objects"][0]["viz"]["source"]["range"]["tab"] = json!("s9");
            d["tabs"].as_array_mut().unwrap().insert(1, copy);
            d["active_tab"] = json!("s9");
            d
        },
    )
    .await;

    // tab_rename: formulas on every sheet are rewritten by the same save.
    same_as_put(
        &t,
        base(vec![tab("s1", "One"), tab("s2", "Two")], "s1"),
        Some(json!([
            { "op": "set", "tab": "s1", "r": 0, "c": 1, "input": "=One!A1" },
            { "op": "set", "tab": "s2", "r": 0, "c": 0, "input": "=One!A1+1" }
        ])),
        json!({ "op": "tab_rename", "key": "s1", "name": "Renamed" }),
        Some(json!([{ "op": "tab_rename", "key": "s1", "name": "One" }])),
        |mut d| {
            d["tabs"][0]["name"] = json!("Renamed");
            d
        },
    )
    .await;

    // tab_move: within the list, active tab kept.
    same_as_put(
        &t,
        base(vec![tab("s1", "One"), tab("s2", "Two")], "s1"),
        None,
        json!({ "op": "tab_move", "key": "s2", "index": 0 }),
        Some(json!([{ "op": "tab_move", "key": "s2", "index": 1 }])),
        |mut d| {
            let tabs = d["tabs"].as_array_mut().unwrap();
            let s2 = tabs.remove(1);
            tabs.insert(0, s2);
            d
        },
    )
    .await;

    // tab_delete: the active tab moves to the next one; its inverse is tab_restore.
    same_as_put(
        &t,
        base(vec![tab("s1", "One"), tab("s2", "Two")], "s1"),
        None,
        json!({ "op": "tab_delete", "key": "s1" }),
        None,
        |mut d| {
            d["tabs"].as_array_mut().unwrap().remove(0);
            d["active_tab"] = json!("s2");
            d
        },
    )
    .await;

    // chart_own_sheet: a new sheet after the others; the chart keeps its id.
    same_as_put(
        &t,
        base(
            vec![
                tab_obj("s1", "One", vec![chart("c1", "s1", 1, 2)]),
                tab("s2", "Two"),
            ],
            "s1",
        ),
        None,
        json!({ "op": "chart_own_sheet", "id": "c1", "key": "s9", "name": "Chart 1" }),
        Some(
            json!([{ "op": "chart_move_back", "id": "c1", "to_tab": "s1",
                     "anchor": { "r": 1, "c": 2 } }]),
        ),
        |mut d| {
            let mut c = d["tabs"][0]["objects"][0].clone();
            d["tabs"][0]["objects"] = json!([]);
            c["anchor"] = json!({ "r": 0, "c": 0 });
            c["fill_sheet"] = json!(true);
            c["home"] = json!({ "tab": "s1", "anchor": { "r": 1, "c": 2 } });
            let own = tab_obj("s9", "Chart 1", vec![c]);
            d["tabs"].as_array_mut().unwrap().push(own);
            d["active_tab"] = json!("s9");
            d
        },
    )
    .await;

    // chart_move_back: back to the home anchor, its own sheet deleted.
    let mut own = chart("c1", "s2", 0, 0);
    own["fill_sheet"] = json!(true);
    own["home"] = json!({ "tab": "s2", "anchor": { "r": 1, "c": 2 } });
    same_as_put(
        &t,
        base(
            vec![tab("s2", "Two"), tab_obj("s1", "Chart 1", vec![own])],
            "s1",
        ),
        None,
        json!({ "op": "chart_move_back", "id": "c1", "to_tab": "s2",
                "anchor": { "r": 1, "c": 2 } }),
        Some(json!([{ "op": "chart_own_sheet", "id": "c1", "key": "s1",
                     "name": "Chart 1" }])),
        |mut d| {
            let mut c = d["tabs"][1]["objects"][0].clone();
            c.as_object_mut().unwrap().remove("fill_sheet");
            c.as_object_mut().unwrap().remove("home");
            c["anchor"] = json!({ "r": 1, "c": 2 });
            d["tabs"][0]["objects"] = json!([c]);
            d["tabs"].as_array_mut().unwrap().remove(1);
            d["active_tab"] = json!("s2");
            d
        },
    )
    .await;
}

// ── rights ────────────────────────────────────────────────────────────────

#[tokio::test]
async fn restoring_a_sheet_checks_every_source_and_names_no_rule() {
    let t = T::new(vec![], vec![]).await;
    let doc = base(
        vec![
            tab_obj("s1", "One", vec![secret_table(&t, "t1", "Orders")]),
            tab("s2", "Two"),
            tab_obj(
                "s3",
                "Three",
                vec![table("t2", "Orders 2", 0, 0, t.f.table_source("orders"))],
            ),
        ],
        "s1",
    );
    let wb = create_wb(&t.f, doc).await;
    // Deleting the sheet answers without its table, rule or filter.
    let r = rev(&t.f, wb).await;
    let v = ok_ops(
        &t.f,
        wb,
        &t.f.owner_tok,
        r,
        json!([{ "op": "tab_delete", "key": "s1" }]),
    )
    .await;
    clean("tab_delete", &v);
    let seq = v["rev"].as_i64().unwrap();
    assert_eq!(v["inverse"][0]["op"], "tab_restore");
    assert_eq!(v["inverse"][0]["seq"], json!(seq));

    let restore = json!([{ "op": "tab_restore", "key": "s1", "seq": seq }]);
    let before = stored_text(&t.f, wb).await;
    let r = rev(&t.f, wb).await;

    // Someone who cannot read the table's source may not bring it back.
    t.e.forbidden.lock().unwrap().insert(t.f.editor);
    let (s, v) = refused_ops_on(&t.f, wb, "s2", &t.f.editor_tok, r, restore.clone()).await;
    assert_eq!(
        (s, v["code"].as_str()),
        (StatusCode::FORBIDDEN, Some("source_forbidden")),
        "{v}"
    );
    clean("a refused restore", &v);
    assert_eq!(stored_text(&t.f, wb).await, before, "nothing was restored");
    assert_eq!(rev(&t.f, wb).await, r, "the rev did not move");

    // Even the person who deleted it is checked again.
    t.e.forbidden.lock().unwrap().insert(t.f.owner);
    let (s, v) = refused_ops_on(&t.f, wb, "s2", &t.f.owner_tok, r, restore.clone()).await;
    assert_eq!(
        (s, v["code"].as_str()),
        (StatusCode::FORBIDDEN, Some("source_forbidden")),
        "{v}"
    );
    clean("a refused own restore", &v);
    assert_eq!(stored_text(&t.f, wb).await, before);

    // Allowed: restored with its table and rules stored, its answer still clean.
    t.e.forbidden.lock().unwrap().remove(&t.f.owner);
    let v = ok_ops_on(&t.f, wb, "s2", &t.f.owner_tok, r, restore).await;
    clean("tab_restore", &v);
    let stored = stored_doc(&t.f, wb).await;
    let s1 = stored["tabs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["key"] == "s1")
        .expect("s1 is back");
    assert_eq!(s1["objects"][0]["cond_formats"][0]["id"], "cf_secret");
}

// ── retention ─────────────────────────────────────────────────────────────

#[tokio::test]
async fn a_deleted_sheets_content_stays_for_a_day() {
    let t = T::new(vec![], vec![]).await;
    let wb = create_wb(&t.f, base(vec![tab("s1", "One"), tab("s2", "Two")], "s1")).await;
    let r = rev(&t.f, wb).await;
    ok_ops(
        &t.f,
        wb,
        &t.f.owner_tok,
        r,
        json!([{ "op": "set", "tab": "s1", "r": 0, "c": 0, "input": "kept" }]),
    )
    .await;
    let hash = {
        let d = stored_doc(&t.f, wb).await;
        d["tabs"][0]["content"].as_str().unwrap().to_string()
    };
    let r = rev(&t.f, wb).await;
    let v = ok_ops(
        &t.f,
        wb,
        &t.f.owner_tok,
        r,
        json!([{ "op": "tab_delete", "key": "s1" }]),
    )
    .await;
    let seq = v["rev"].as_i64().unwrap();
    let pinned: Option<bool> = sqlx::query_scalar(
        "SELECT pinned_until > now() + interval '23 hours' AND pinned_until < now() + interval '25 hours' \
           FROM sheets.tab_contents WHERE workbook_id = $1 AND hash = decode($2, 'hex')",
    )
    .bind(wb)
    .bind(hash.strip_prefix("sha256:").unwrap())
    .fetch_optional(&t.f.db.pool)
    .await
    .unwrap()
    .flatten();
    assert_eq!(
        pinned,
        Some(true),
        "the deleted content is pinned for about a day"
    );

    // More saves than the version retention keeps, by alternating authors so none coalesces.
    for i in 0..205 {
        let (s, cur) =
            t.f.call("GET", &format!("/{wb}"), &t.f.owner_tok, None)
                .await;
        assert_eq!(s, StatusCode::OK, "{cur}");
        let doc = cur["doc"].clone();
        let (tok, rev_now) = if i % 2 == 0 {
            (&t.f.owner_tok, rev(&t.f, wb).await)
        } else {
            (&t.f.editor_tok, rev(&t.f, wb).await)
        };
        let r = rev_now.to_string();
        let (s, _, v) =
            t.f.call_with(
                "PUT",
                &format!("/{wb}"),
                tok,
                &[("If-Match", r.as_str())],
                Some(json!({ "name": format!("n {i}"), "doc": doc })),
            )
            .await;
        assert_eq!(s, StatusCode::OK, "save {i}: {v}");
    }
    let versions: i64 =
        sqlx::query_scalar("SELECT count(*) FROM sheets.workbook_versions WHERE workbook_id = $1")
            .bind(wb)
            .fetch_one(&t.f.db.pool)
            .await
            .unwrap();
    assert_eq!(versions, 200, "the old versions were pruned");
    let still: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM sheets.tab_contents \
          WHERE workbook_id = $1 AND hash = decode($2, 'hex'))",
    )
    .bind(wb)
    .bind(hash.strip_prefix("sha256:").unwrap())
    .fetch_one(&t.f.db.pool)
    .await
    .unwrap();
    assert!(
        still,
        "the deleted content is still stored after 200 versions"
    );

    let r = rev(&t.f, wb).await;
    ok_ops_on(
        &t.f,
        wb,
        "s2",
        &t.f.owner_tok,
        r,
        json!([{ "op": "tab_restore", "key": "s1", "seq": seq }]),
    )
    .await;
    let restored = stored_doc(&t.f, wb).await;
    let s1 = restored["tabs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["key"] == "s1")
        .expect("s1 is back");
    assert_eq!(s1["content"], json!(hash));
    let content: Value = sqlx::query_scalar(
        "SELECT content FROM sheets.tab_contents WHERE workbook_id = $1 AND hash = decode($2, 'hex')",
    )
    .bind(wb)
    .bind(hash.strip_prefix("sha256:").unwrap())
    .fetch_one(&t.f.db.pool)
    .await
    .unwrap();
    assert!(
        content.to_string().contains("kept"),
        "the restored content still holds its cell: {content}"
    );
}

// ── formulas and duplicate ────────────────────────────────────────────────

async fn input_of(f: &Fixture, wb: Uuid, tab_key: &str, r: u32, c: u32) -> Option<String> {
    let doc = stored_doc(f, wb).await;
    let tab = doc["tabs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["key"] == tab_key)?;
    let hash = tab["content"]
        .as_str()?
        .strip_prefix("sha256:")?
        .to_string();
    let content: Value = sqlx::query_scalar(
        "SELECT content FROM sheets.tab_contents WHERE workbook_id = $1 AND hash = decode($2, 'hex')",
    )
    .bind(wb)
    .bind(hash)
    .fetch_optional(&f.db.pool)
    .await
    .unwrap()?;
    content["cells"]
        .as_array()?
        .iter()
        .find(|cell| cell[0] == json!(r) && cell[1] == json!(c))
        .map(|cell| cell[2].as_str().unwrap_or_default().to_string())
}

async fn extracts_of(f: &Fixture, wb: Uuid, tab_key: &str) -> usize {
    let doc = stored_doc(f, wb).await;
    let tab = doc["tabs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["key"] == tab_key)
        .unwrap();
    let hash = tab["content"]
        .as_str()
        .unwrap()
        .strip_prefix("sha256:")
        .unwrap();
    let content: Value = sqlx::query_scalar(
        "SELECT content FROM sheets.tab_contents WHERE workbook_id = $1 AND hash = decode($2, 'hex')",
    )
    .bind(wb)
    .bind(hash)
    .fetch_one(&f.db.pool)
    .await
    .unwrap();
    content["extracts"].as_array().map_or(0, Vec::len)
}

#[tokio::test]
async fn tab_rename_rewrites_formulas_on_every_sheet() {
    let t = T::new(vec![], vec![]).await;
    let wb = create_wb(&t.f, base(vec![tab("s1", "One"), tab("s2", "Two")], "s1")).await;
    let r = rev(&t.f, wb).await;
    ok_ops(
        &t.f,
        wb,
        &t.f.owner_tok,
        r,
        json!([
            { "op": "set", "tab": "s1", "r": 0, "c": 1, "input": "=One!A1" },
            { "op": "set", "tab": "s2", "r": 0, "c": 0, "input": "=One!A1+1" }
        ]),
    )
    .await;
    let r = rev(&t.f, wb).await;
    ok_ops(
        &t.f,
        wb,
        &t.f.owner_tok,
        r,
        json!([{ "op": "tab_rename", "key": "s1", "name": "Renamed" }]),
    )
    .await;
    assert_eq!(
        input_of(&t.f, wb, "s1", 0, 1).await.as_deref(),
        Some("=Renamed!A1")
    );
    assert_eq!(
        input_of(&t.f, wb, "s2", 0, 0).await.as_deref(),
        Some("=Renamed!A1+1")
    );
}

#[tokio::test]
async fn tab_duplicate_gives_objects_new_ids_and_copies_no_extract_link() {
    let t = T::new(vec![], vec![]).await;
    let wb = create_wb(
        &t.f,
        base(
            vec![
                tab_obj("s1", "One", vec![chart("c1", "s1", 1, 2)]),
                tab("s2", "Two"),
            ],
            "s1",
        ),
    )
    .await;
    let ws: Uuid = sqlx::query_scalar("SELECT id FROM workspaces WHERE slug = $1")
        .bind(&t.f.slug)
        .fetch_one(&t.f.db.pool)
        .await
        .unwrap();
    let content = SheetContent {
        cells: vec![(0, 0, "extracted".to_string(), 0)],
        extracts: vec![StoredExtract {
            at: Utc::now(),
            columns: vec!["amount".into()],
            header: true,
            id: "ex1".into(),
            object: "t1".into(),
            range: [0, 0, 2, 1],
        }],
        ..SheetContent::default()
    };
    let guard = WriteGuard::none(UserId(t.f.owner));
    let stored = store::put_import_content(&t.f.db, WorkspaceId(ws), wb, &guard, content, 1)
        .await
        .unwrap();
    let ImportPut::Stored(imported) = stored else {
        panic!("the import content was not stored: {stored:?}");
    };
    let r = rev(&t.f, wb).await;
    ok_ops(
        &t.f,
        wb,
        &t.f.owner_tok,
        r,
        json!([{ "op": "tab_insert", "key": "s3", "name": "Imported", "index": 2,
                 "content": imported }]),
    )
    .await;
    assert_eq!(extracts_of(&t.f, wb, "s3").await, 1);

    let r = rev(&t.f, wb).await;
    ok_ops(
        &t.f,
        wb,
        &t.f.owner_tok,
        r,
        json!([{ "op": "tab_duplicate", "from": "s3", "key": "s4", "name": "Copy",
                 "ids": {} }]),
    )
    .await;
    assert_eq!(
        extracts_of(&t.f, wb, "s3").await,
        1,
        "the source keeps its link"
    );
    assert_eq!(extracts_of(&t.f, wb, "s4").await, 0, "the copy has no link");

    // Objects get the ids the op gives them.
    let r = rev(&t.f, wb).await;
    ok_ops(
        &t.f,
        wb,
        &t.f.owner_tok,
        r,
        json!([{ "op": "tab_duplicate", "from": "s1", "key": "s5", "name": "One copy",
                 "ids": { "c1": "c5" } }]),
    )
    .await;
    let doc = stored_doc(&t.f, wb).await;
    let copy = doc["tabs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["key"] == "s5")
        .unwrap();
    assert_eq!(copy["objects"][0]["id"], "c5");
    let original = doc["tabs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["key"] == "s1")
        .unwrap();
    assert_eq!(
        original["objects"][0]["id"], "c1",
        "the source keeps its id"
    );
}

// ── import content ────────────────────────────────────────────────────────

#[tokio::test]
async fn an_import_adds_its_sheet_and_another_workbooks_content_is_refused() {
    let t = T::new(vec![], vec![]).await;
    let ws: Uuid = sqlx::query_scalar("SELECT id FROM workspaces WHERE slug = $1")
        .bind(&t.f.slug)
        .fetch_one(&t.f.db.pool)
        .await
        .unwrap();
    let owner = t.f.owner;
    let db = t.f.db.clone();
    let put = |wb: Uuid, text: &str| {
        let content = SheetContent {
            cells: vec![(0, 0, text.to_string(), 0)],
            ..SheetContent::default()
        };
        let db = db.clone();
        async move {
            let guard = WriteGuard::none(UserId(owner));
            let out = store::put_import_content(&db, WorkspaceId(ws), wb, &guard, content, 1)
                .await
                .unwrap();
            let ImportPut::Stored(r) = out else {
                panic!("the import content was not stored");
            };
            r
        }
    };
    let a = create_wb(&t.f, base(vec![tab("s1", "One")], "s1")).await;
    let b = create_wb(&t.f, base(vec![tab("s1", "One")], "s1")).await;
    let mine = put(a, "from import").await;
    let theirs = put(b, "another workbook").await;
    assert_ne!(mine, theirs);
    let r = rev(&t.f, a).await;
    ok_ops(
        &t.f,
        a,
        &t.f.owner_tok,
        r,
        json!([{ "op": "tab_insert", "key": "s2", "name": "Imported", "index": 1,
                 "content": mine }]),
    )
    .await;
    assert_eq!(
        input_of(&t.f, a, "s2", 0, 0).await.as_deref(),
        Some("from import")
    );

    let before = stored_text(&t.f, a).await;
    let r = rev(&t.f, a).await;
    let (s, v) = refused_ops(
        &t.f,
        a,
        &t.f.owner_tok,
        r,
        json!([{ "op": "tab_insert", "key": "s3", "name": "Theirs", "index": 2,
                 "content": theirs }]),
    )
    .await;
    assert_eq!(
        (s, v["code"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_op")),
        "{v}"
    );
    assert_eq!(
        stored_text(&t.f, a).await,
        before,
        "the document is unchanged"
    );
    assert_eq!(rev(&t.f, a).await, r);
}

// ── edge cases ────────────────────────────────────────────────────────────

#[tokio::test]
async fn the_last_sheet_cannot_be_deleted() {
    let t = T::new(vec![], vec![]).await;
    let wb = create_wb(&t.f, base(vec![tab("s1", "Only")], "s1")).await;
    let before = stored_text(&t.f, wb).await;
    let r = rev(&t.f, wb).await;
    let (s, v) = refused_ops(
        &t.f,
        wb,
        &t.f.owner_tok,
        r,
        json!([{ "op": "tab_delete", "key": "s1" }]),
    )
    .await;
    assert_eq!(
        (s, v["code"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_op")),
        "{v}"
    );
    assert_eq!(stored_text(&t.f, wb).await, before);
}

#[tokio::test]
async fn twenty_sheets_is_the_end() {
    let t = T::new(vec![], vec![]).await;
    let tabs: Vec<Value> = (1..=20)
        .map(|i| tab(&format!("t{i}"), &format!("Sheet {i}")))
        .collect();
    let wb = create_wb(&t.f, base(tabs, "t1")).await;
    let before = stored_text(&t.f, wb).await;
    for op in [
        json!({ "op": "tab_insert", "key": "t21", "name": "Sheet 21", "index": 20 }),
        json!({ "op": "tab_duplicate", "from": "t1", "key": "t21", "name": "Copy", "ids": {} }),
    ] {
        let r = rev(&t.f, wb).await;
        let (s, v) = refused_ops_on(&t.f, wb, "t1", &t.f.owner_tok, r, json!([op])).await;
        assert_eq!(
            (s, v["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("invalid_input")),
            "{v}"
        );
        assert_eq!(stored_text(&t.f, wb).await, before);
    }
}

#[tokio::test]
async fn a_key_taken_by_a_tab_or_an_object_is_refused() {
    let t = T::new(vec![], vec![]).await;
    let wb = create_wb(
        &t.f,
        base(
            vec![
                tab_obj("s1", "One", vec![chart("c1", "s1", 1, 2)]),
                tab("s2", "Two"),
            ],
            "s1",
        ),
    )
    .await;
    let before = stored_text(&t.f, wb).await;
    for op in [
        json!({ "op": "tab_insert", "key": "s1", "name": "Again", "index": 0 }),
        json!({ "op": "tab_insert", "key": "c1", "name": "Object id", "index": 0 }),
        json!({ "op": "tab_duplicate", "from": "s1", "key": "s2", "name": "Copy",
                 "ids": { "c1": "c2" } }),
        json!({ "op": "chart_own_sheet", "id": "c1", "key": "s1", "name": "Own" }),
    ] {
        let r = rev(&t.f, wb).await;
        let (s, v) = refused_ops(&t.f, wb, &t.f.owner_tok, r, json!([op])).await;
        assert_eq!(
            (s, v["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("invalid_op")),
            "{v}"
        );
        assert_eq!(stored_text(&t.f, wb).await, before);
    }
}

#[tokio::test]
async fn a_chart_keeps_its_id_wherever_it_goes() {
    let t = T::new(vec![], vec![]).await;
    let wb = create_wb(
        &t.f,
        base(
            vec![
                tab_obj("s1", "One", vec![chart("c1", "s1", 1, 2)]),
                tab("s2", "Two"),
            ],
            "s1",
        ),
    )
    .await;
    let r = rev(&t.f, wb).await;
    let v = ok_ops(
        &t.f,
        wb,
        &t.f.owner_tok,
        r,
        json!([{ "op": "chart_own_sheet", "id": "c1", "key": "s9", "name": "Chart 1" }]),
    )
    .await;
    let doc = stored_doc(&t.f, wb).await;
    let own = doc["tabs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["key"] == "s9")
        .unwrap();
    assert_eq!(own["objects"][0]["id"], "c1");
    let r = rev(&t.f, wb).await;
    ok_ops(&t.f, wb, &t.f.owner_tok, r, v["inverse"].clone()).await;
    let doc = stored_doc(&t.f, wb).await;
    let host = doc["tabs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["key"] == "s1")
        .unwrap();
    assert_eq!(
        host["objects"][0]["id"], "c1",
        "the chart keeps its id going back"
    );
}

// ── every inverse restores the document byte for byte ─────────────────────

async fn inverse_restores(t: &T, doc: Value, op: Value) {
    let wb = create_wb(&t.f, doc).await;
    let before = stored_text(&t.f, wb).await;
    let tab = stored_doc(&t.f, wb).await["active_tab"]
        .as_str()
        .unwrap()
        .to_string();
    let r = rev(&t.f, wb).await;
    let v = ok_ops_on(&t.f, wb, &tab, &t.f.owner_tok, r, json!([op.clone()])).await;
    let inverse = v["inverse"].clone();
    let undo_tab = stored_doc(&t.f, wb).await["active_tab"]
        .as_str()
        .unwrap()
        .to_string();
    let r = rev(&t.f, wb).await;
    ok_ops_on(&t.f, wb, &undo_tab, &t.f.owner_tok, r, inverse.clone()).await;
    assert_eq!(
        stored_text(&t.f, wb).await,
        before,
        "inverse of {op} restores the document byte for byte: {inverse}"
    );
}

async fn restore_inverse_restores(t: &T, doc: Value, key: &str, active_after: &str) {
    let wb = create_wb(&t.f, doc).await;
    let r = rev(&t.f, wb).await;
    let deleted = ok_ops(
        &t.f,
        wb,
        &t.f.owner_tok,
        r,
        json!([{ "op": "tab_delete", "key": key }]),
    )
    .await;
    let seq = deleted["rev"].as_i64().unwrap();
    let mut changed = stored_doc(&t.f, wb).await;
    changed["active_tab"] = json!(active_after);
    let r = rev(&t.f, wb).await;
    let (s, v) = put_doc(&t.f, wb, &t.f.owner_tok, r, changed).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let before = stored_text(&t.f, wb).await;
    let r = rev(&t.f, wb).await;
    let v = ok_ops_on(
        &t.f,
        wb,
        active_after,
        &t.f.owner_tok,
        r,
        json!([{ "op": "tab_restore", "key": key, "seq": seq }]),
    )
    .await;
    let inverse = v["inverse"].clone();
    let undo_tab = stored_doc(&t.f, wb).await["active_tab"]
        .as_str()
        .unwrap()
        .to_string();
    let r = rev(&t.f, wb).await;
    ok_ops_on(&t.f, wb, &undo_tab, &t.f.owner_tok, r, inverse.clone()).await;
    assert_eq!(
        stored_text(&t.f, wb).await,
        before,
        "inverse of tab_restore {key} restores the document byte for byte: {inverse}"
    );
}

/// The first, middle and last place of the tab or object each op acts on.
#[tokio::test]
async fn every_sheet_ops_inverse_restores_the_document_byte_for_byte_from_first_middle_and_last() {
    let t = T::new(vec![], vec![]).await;
    let three = |active: &str| {
        base(
            vec![tab("s1", "One"), tab("s2", "Two"), tab("s3", "Three")],
            active,
        )
    };

    for at in [0, 1, 3] {
        inverse_restores(
            &t,
            three("s2"),
            json!({ "op": "tab_insert", "key": "s9", "name": "Nine", "index": at }),
        )
        .await;
    }
    for from in ["s1", "s2", "s3"] {
        inverse_restores(
            &t,
            three("s1"),
            json!({ "op": "tab_duplicate", "from": from, "key": "s9", "name": "Copy",
                    "ids": {} }),
        )
        .await;
    }
    for key in ["s1", "s2", "s3"] {
        inverse_restores(
            &t,
            three("s2"),
            json!({ "op": "tab_rename", "key": key, "name": "Renamed" }),
        )
        .await;
    }
    for (key, index) in [("s1", 2u32), ("s2", 0), ("s3", 1)] {
        inverse_restores(
            &t,
            three("s2"),
            json!({ "op": "tab_move", "key": key, "index": index }),
        )
        .await;
    }
    for key in ["s1", "s2", "s3"] {
        inverse_restores(&t, three("s2"), json!({ "op": "tab_delete", "key": key })).await;
    }
    restore_inverse_restores(&t, three("s1"), "s1", "s3").await;
    restore_inverse_restores(&t, three("s2"), "s2", "s1").await;
    restore_inverse_restores(&t, three("s3"), "s3", "s1").await;

    for id in ["c1", "c2", "c3"] {
        let doc = base(
            vec![
                tab_obj(
                    "s1",
                    "One",
                    vec![
                        chart("c1", "s1", 1, 1),
                        chart("c2", "s1", 3, 1),
                        chart("c3", "s1", 5, 1),
                    ],
                ),
                tab("s2", "Two"),
                tab("s3", "Three"),
            ],
            "s2",
        );
        inverse_restores(
            &t,
            doc,
            json!({ "op": "chart_own_sheet", "id": id, "key": "s9", "name": "Own" }),
        )
        .await;
    }

    for own_at in [0, 1, 3] {
        let mut own_chart = chart("c1", "s2", 2, 3);
        own_chart["fill_sheet"] = json!(true);
        own_chart["anchor"] = json!({ "r": 2, "c": 3 });
        own_chart["home"] = json!({ "tab": "s1", "anchor": { "r": 1, "c": 2 } });
        let own = tab_obj("own", "Own", vec![own_chart]);
        let mut tabs = vec![tab("s1", "One"), tab("s2", "Two"), tab("s3", "Three")];
        tabs.insert(own_at, own);
        inverse_restores(
            &t,
            base(tabs, "s3"),
            json!({ "op": "chart_move_back", "id": "c1", "to_tab": "s2",
                    "anchor": { "r": 5, "c": 5 } }),
        )
        .await;
    }
}

#[tokio::test]
async fn a_sheet_op_on_an_unknown_tab_is_404_and_changes_nothing() {
    let t = T::new(vec![], vec![]).await;
    let wb = create_wb(&t.f, base(vec![tab("s1", "One"), tab("s2", "Two")], "s1")).await;
    let before = stored_text(&t.f, wb).await;
    let r = rev(&t.f, wb).await;
    let _ = t.f.drain_audit().await;
    let rt = r.to_string();
    let (s, _, v) =
        t.f.call_with(
            "POST",
            &format!("/{wb}/tabs/nope/cells"),
            &t.f.owner_tok,
            &[("If-Match", rt.as_str())],
            Some(
                json!({ "ops": [{ "op": "tab_insert", "key": "s9", "name": "Nine",
                                    "index": 1 }] }),
            ),
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{v}");
    assert_eq!(stored_text(&t.f, wb).await, before);
    assert_eq!(rev(&t.f, wb).await, r, "the rev did not move");
    assert!(
        t.f.drain_audit().await.is_empty(),
        "no audit record was written"
    );
}

// ── co-edit mode ──────────────────────────────────────────────────────────

async fn together() -> T {
    let t = T::with(vec![], vec![], |st| {
        st.sheets.coedit_ready = true;
    })
    .await;
    let (s, v) =
        t.f.call(
            "PUT",
            "/settings",
            &t.f.admin_tok,
            Some(json!({ "coedit": "on" })),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    t
}

#[tokio::test]
async fn in_co_edit_mode_put_refuses_a_document_change_but_not_the_name() {
    let t = together().await;
    let wb = create_wb(&t.f, base(vec![tab("s1", "One"), tab("s2", "Two")], "s1")).await;
    let doc = stored_doc(&t.f, wb).await;
    let before = stored_text(&t.f, wb).await;

    let mut changed = doc.clone();
    changed["tabs"][0]["name"] = json!("Changed");
    let r = rev(&t.f, wb).await;
    let (s, v) = put_doc(&t.f, wb, &t.f.owner_tok, r, changed).await;
    assert_eq!(
        (s, v["code"].as_str()),
        (StatusCode::CONFLICT, Some("coedit_active")),
        "{v}"
    );
    assert_eq!(stored_text(&t.f, wb).await, before);
    assert_eq!(rev(&t.f, wb).await, r);

    let r = rev(&t.f, wb).await;
    let rtext = r.to_string();
    let (s, _, v) =
        t.f.call_with(
            "PUT",
            &format!("/{wb}"),
            &t.f.owner_tok,
            &[("If-Match", rtext.as_str())],
            Some(json!({ "name": "Renamed workbook", "doc": doc })),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["name"], "Renamed workbook");
    assert_eq!(
        stored_text(&t.f, wb).await,
        before,
        "the document did not change"
    );
}

#[tokio::test]
async fn a_version_restore_in_co_edit_mode_does_not_ask_for_the_lease() {
    let t = together().await;
    let wb = create_wb(&t.f, base(vec![tab("s1", "One")], "s1")).await;
    let r = rev(&t.f, wb).await;
    ok_ops(
        &t.f,
        wb,
        &t.f.owner_tok,
        r,
        json!([{ "op": "set", "r": 0, "c": 0, "input": "1" }]),
    )
    .await;
    // A one-editor lock left in the table before co-editing was turned on.
    let (s, v) =
        t.f.call(
            "PUT",
            "/settings",
            &t.f.admin_tok,
            Some(json!({ "coedit": "off" })),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (s, v) =
        t.f.call(
            "POST",
            &format!("/{wb}/edit/start"),
            &t.f.editor_tok,
            Some(json!({ "client": Uuid::new_v4() })),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(v["lease_id"].is_string(), "{v}");
    let (s, v) =
        t.f.call(
            "PUT",
            "/settings",
            &t.f.admin_tok,
            Some(json!({ "coedit": "on" })),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");

    // The permission check stays.
    let (s, v) =
        t.f.call(
            "POST",
            &format!("/{wb}/versions/1/restore"),
            &t.f.viewer_tok,
            None,
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    // The left-over lock is not asked for in co-edit mode.
    let (s, v) =
        t.f.call(
            "POST",
            &format!("/{wb}/versions/1/restore"),
            &t.f.owner_tok,
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
}

async fn log_rows(f: &Fixture, wb: Uuid) -> Vec<i64> {
    sqlx::query_scalar("SELECT seq FROM sheets.workbook_ops WHERE workbook_id = $1 ORDER BY seq")
        .bind(wb)
        .fetch_all(&f.db.pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn two_restores_at_once_have_one_order_and_no_lost_log_entry() {
    let t = together().await;
    let wb = create_wb(&t.f, base(vec![tab("s1", "One")], "s1")).await;
    let r = rev(&t.f, wb).await;
    ok_ops(
        &t.f,
        wb,
        &t.f.owner_tok,
        r,
        json!([{ "op": "set", "r": 0, "c": 0, "input": "1" }]),
    )
    .await;
    let before_rev = rev(&t.f, wb).await;
    let before_rows = log_rows(&t.f, wb).await;
    let path = format!("/{wb}/versions/1/restore");
    let tag = before_rev.to_string();
    let headers = [("if-match", tag.as_str())];
    let (a, b) = tokio::join!(
        t.f.call_with("POST", &path, &t.f.owner_tok, &headers, None),
        t.f.call_with("POST", &path, &t.f.editor_tok, &headers, None),
    );
    let (a, b) = ((a.0, a.2), (b.0, b.2));
    let mut statuses = [a.0, b.0];
    statuses.sort();
    assert_eq!(
        statuses,
        [StatusCode::OK, StatusCode::CONFLICT],
        "{a:?} {b:?}"
    );
    let conflict = if a.0 == StatusCode::CONFLICT {
        &a.1
    } else {
        &b.1
    };
    assert_eq!(conflict["code"], "version_conflict", "{conflict}");
    assert_eq!(rev(&t.f, wb).await, before_rev + 1);
    let after_rows = log_rows(&t.f, wb).await;
    assert_eq!(after_rows.len(), before_rows.len() + 1, "{after_rows:?}");
    assert_eq!(after_rows.last(), Some(&(before_rev + 1)), "{after_rows:?}");
    // Both readers end at the same document.
    let (s1, one) =
        t.f.call("GET", &format!("/{wb}"), &t.f.owner_tok, None)
            .await;
    let (s2, two) =
        t.f.call("GET", &format!("/{wb}"), &t.f.viewer_tok, None)
            .await;
    assert_eq!((s1, s2), (StatusCode::OK, StatusCode::OK));
    assert_eq!(one["doc"], two["doc"]);
    assert_eq!(one["rev"], two["rev"]);
}

#[tokio::test]
async fn a_restore_racing_a_cell_write_has_one_order_and_no_lost_log_entry() {
    let t = together().await;
    let wb = create_wb(&t.f, base(vec![tab("s1", "One")], "s1")).await;
    let r = rev(&t.f, wb).await;
    ok_ops(
        &t.f,
        wb,
        &t.f.owner_tok,
        r,
        json!([{ "op": "set", "r": 0, "c": 0, "input": "1" }]),
    )
    .await;
    let base = rev(&t.f, wb).await;
    let before_rows = log_rows(&t.f, wb).await;
    let wid = Uuid::new_v4().to_string();
    let write_path = format!("/{wb}/tabs/s1/cells");
    let restore_path = format!("/{wb}/versions/1/restore");
    let write_headers = [("x-egret-sheet-write", wid.as_str())];
    let write = t.f.call_with(
        "POST",
        &write_path,
        &t.f.owner_tok,
        &write_headers,
        Some(json!({
            "ops": [{ "op": "set", "r": 1, "c": 0, "input": "2" }],
            "base_rev": base,
            "client": Uuid::new_v4(),
        })),
    );
    let tag = base.to_string();
    let restore_headers = [("if-match", tag.as_str())];
    let restore = t.f.call_with(
        "POST",
        &restore_path,
        &t.f.editor_tok,
        &restore_headers,
        None,
    );
    let (w, r) = tokio::join!(write, restore);
    let (w, r) = ((w.0, w.2), (r.0, r.2));
    let (ws, rstatus) = (w.0, r.0);
    let ok = [(ws == StatusCode::OK), (rstatus == StatusCode::OK)];
    assert_eq!(ok.iter().filter(|ok| **ok).count(), 1, "{w:?} {r:?}");
    assert_eq!(rev(&t.f, wb).await, base + 1);
    let after_rows = log_rows(&t.f, wb).await;
    assert_eq!(after_rows.len(), before_rows.len() + 1, "{after_rows:?}");
    assert_eq!(after_rows.last(), Some(&(base + 1)), "{after_rows:?}");
    let (s1, one) =
        t.f.call("GET", &format!("/{wb}"), &t.f.owner_tok, None)
            .await;
    let (s2, two) =
        t.f.call("GET", &format!("/{wb}"), &t.f.viewer_tok, None)
            .await;
    assert_eq!((s1, s2), (StatusCode::OK, StatusCode::OK));
    assert_eq!(one["doc"], two["doc"]);
    assert_eq!(one["rev"], two["rev"]);
}

#[tokio::test]
async fn a_version_restore_writes_reset_in_co_edit_mode_only() {
    let t = together().await;
    let wb = create_wb(&t.f, base(vec![tab("s1", "One")], "s1")).await;
    let r = rev(&t.f, wb).await;
    ok_ops(
        &t.f,
        wb,
        &t.f.owner_tok,
        r,
        json!([{ "op": "set", "r": 0, "c": 0, "input": "1" }]),
    )
    .await;
    let (s, v) =
        t.f.call(
            "POST",
            &format!("/{wb}/versions/1/restore"),
            &t.f.owner_tok,
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let seq = rev(&t.f, wb).await;
    let steps: Value = sqlx::query_scalar(
        "SELECT steps FROM sheets.workbook_ops WHERE workbook_id = $1 AND seq = $2",
    )
    .bind(wb)
    .bind(seq)
    .fetch_one(&t.f.db.pool)
    .await
    .unwrap();
    assert_eq!(steps, json!([{ "step": "reset" }]));

    let off = T::new(vec![], vec![]).await;
    let wb2 = create_wb(&off.f, base(vec![tab("s1", "One")], "s1")).await;
    let r = rev(&off.f, wb2).await;
    ok_ops(
        &off.f,
        wb2,
        &off.f.owner_tok,
        r,
        json!([{ "op": "set", "r": 0, "c": 0, "input": "1" }]),
    )
    .await;
    let (s, v) = off
        .f
        .call(
            "POST",
            &format!("/{wb2}/versions/1/restore"),
            &off.f.owner_tok,
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let rows: i64 =
        sqlx::query_scalar("SELECT count(*) FROM sheets.workbook_ops WHERE workbook_id = $1")
            .bind(wb2)
            .fetch_one(&off.f.db.pool)
            .await
            .unwrap();
    assert_eq!(rows, 0, "no log row when one person edits at a time");
}
