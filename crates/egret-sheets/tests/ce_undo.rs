//! Co-editing T9 — undo on the server (plan 2026-12-28-r5-sheets-coedit-plan.md, "T9"): a request
//! with `undo: true` takes back the write at its `base_rev`, keeping what others changed since.

mod common;
mod s5_common;

use std::collections::BTreeMap;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use common::{fixture_with, Fixture};
use s5_common::*;
use serde_json::{json, Value};
use tower::ServiceExt;
use uuid::Uuid;

/// A server that can co-edit, with the setting on, and a workbook of one empty sheet (rev 1).
struct Bench {
    f: Fixture,
    wb: Uuid,
}

impl Bench {
    async fn new() -> Self {
        Self::with(true).await
    }

    async fn with(together: bool) -> Self {
        let f = fixture_with(|st| {
            st.sheets.coedit_ready = true;
            st.sheets.doc_schema = 2;
        })
        .await;
        if together {
            set(&f, "on").await;
        }
        let wb = sheet_workbook(&f).await;
        Self { f, wb }
    }

    fn writer(&self) -> Writer<'_> {
        self.writer_as(&self.f.owner_tok)
    }

    fn writer_as<'a>(&'a self, tok: &'a str) -> Writer<'a> {
        Writer {
            app: self.f.app.clone(),
            slug: &self.f.slug,
            wb: self.wb,
            tok,
            client: Uuid::new_v4(),
        }
    }

    /// The typed text of every filled cell of `A1:J300`, by `(r, c)`.
    async fn cells(&self) -> BTreeMap<(u64, u64), String> {
        let (s, v) = self
            .f
            .call(
                "POST",
                &format!("/{}/tabs/s1/cells/read", self.wb),
                &self.f.owner_tok,
                Some(json!({ "range": { "r0": 0, "c0": 0, "r1": 299, "c1": 9 } })),
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        v["cells"]
            .as_array()
            .expect("cells")
            .iter()
            .filter_map(|c| {
                let at = (c["r"].as_u64()?, c["c"].as_u64()?);
                Some((at, c["i"].as_str()?.to_string()))
            })
            .collect()
    }
}

async fn set(f: &Fixture, coedit: &str) {
    let body = json!({ "coedit": coedit });
    let (s, v) = f.call("PUT", "/settings", &f.admin_tok, Some(body)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
}

/// One browser tab.
struct Writer<'a> {
    app: Router,
    slug: &'a str,
    wb: Uuid,
    tok: &'a str,
    client: Uuid,
}

impl Writer<'_> {
    fn request(&self, tab: &str, heads: &[(&str, &str)]) -> axum::http::request::Builder {
        let mut req = Request::builder()
            .method("POST")
            .uri(format!(
                "/v1/ws/{}/sheets/{}/tabs/{tab}/cells",
                self.slug, self.wb
            ))
            .header("Cookie", format!("egret_session={}", self.tok))
            .header("content-type", "application/json");
        for (k, v) in heads {
            req = req.header(*k, *v);
        }
        req
    }

    async fn send(&self, heads: &[(&str, &str)], body: Value) -> (u16, Value) {
        self.send_tab("s1", heads, body).await
    }

    async fn send_tab(&self, tab: &str, heads: &[(&str, &str)], body: Value) -> (u16, Value) {
        let req = self
            .request(tab, heads)
            .body(Body::from(body.to_string()))
            .unwrap();
        let resp = self.app.clone().oneshot(req).await.unwrap();
        let status = resp.status().as_u16();
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 22)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn write_as(&self, id: Uuid, base: i64, ops: Value) -> (u16, Value) {
        let body = json!({ "ops": ops, "base_rev": base, "client": self.client });
        self.send(&[(WRITE, &id.to_string())], body).await
    }

    async fn write(&self, base: i64, ops: Value) -> (u16, Value) {
        self.write_as(Uuid::new_v4(), base, ops).await
    }

    async fn write_on(&self, tab: &str, base: i64, ops: Value) -> (u16, Value) {
        let body = json!({ "ops": ops, "base_rev": base, "client": self.client });
        self.send_tab(tab, &[(WRITE, &Uuid::new_v4().to_string())], body)
            .await
    }

    async fn ok(&self, base: i64, ops: Value) -> Value {
        let (s, v) = self.write(base, ops).await;
        assert_eq!(s, 200, "{v}");
        v
    }
}

impl Writer<'_> {
    /// Takes back the write `of` answered, with the inverse it got.
    async fn undo(&self, of: &Value) -> Value {
        let (s, v) = self
            .try_undo(of["rev"].as_i64().unwrap(), &of["inverse"])
            .await;
        assert_eq!(s, 200, "{v}");
        v
    }

    async fn try_undo(&self, of_rev: i64, ops: &Value) -> (u16, Value) {
        let body = json!({ "ops": ops, "base_rev": of_rev, "client": self.client, "undo": true });
        self.send(&[(WRITE, &Uuid::new_v4().to_string())], body)
            .await
    }
}

fn put(r: u32, c: u32, input: &str) -> Value {
    json!({ "op": "set", "r": r, "c": c, "input": input })
}

fn texts(list: &[(u64, u64, &str)]) -> BTreeMap<(u64, u64), String> {
    list.iter()
        .map(|(r, c, t)| ((*r, *c), (*t).to_string()))
        .collect()
}

fn lines(op: &str, at: u32, count: u32) -> Value {
    json!({ "op": op, "at": at, "count": count })
}

fn area(r0: u32, c0: u32, r1: u32, c1: u32) -> Value {
    json!({ "r0": r0, "c0": c0, "r1": r1, "c1": c1 })
}

fn bold(r: u32, c: u32) -> Value {
    json!({ "op": "format", "range": area(r, c, r, c), "style": { "b": true } })
}

/// `(cells, reason)` of every `dropped` of an answer.
fn dropped(v: &Value) -> Vec<(u64, String)> {
    v["dropped"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|d| {
            (
                d["cells"].as_u64().unwrap(),
                d["reason"].as_str().unwrap().into(),
            )
        })
        .collect()
}

fn by_other(cells: u64) -> (u64, String) {
    (cells, "changed_by_other".into())
}

impl Bench {
    /// The id of the cell's style; 0 is the default.
    async fn style(&self, r: u64, c: u64) -> u64 {
        let (s, v) = self
            .f
            .call(
                "POST",
                &format!("/{}/tabs/s1/cells/read", self.wb),
                &self.f.owner_tok,
                Some(json!({ "range": { "r0": 0, "c0": 0, "r1": 99, "c1": 9 } })),
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        v["cells"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["r"].as_u64() == Some(r) && x["c"].as_u64() == Some(c))
            .and_then(|x| x["s"].as_u64())
            .unwrap_or(0)
    }
}

// ── what others changed is kept ─────────────────────────────────────────────

#[tokio::test]
async fn undo_keeps_the_other_persons_cell() {
    let b = Bench::new().await;
    let me = b.writer();
    let lan = b.writer_as(&b.f.editor_tok);
    let mine = me.ok(1, json!([put(0, 0, "a"), put(1, 0, "b")])).await;
    lan.ok(2, json!([put(0, 0, "lan")])).await;

    let v = me.undo(&mine).await;
    assert_eq!(dropped(&v), [by_other(1)], "{v}");
    assert_eq!(v["dropped"][0]["by"]["id"], json!(b.f.editor), "{v}");
    assert!(v["dropped"][0]["by"]["name"].is_string(), "{v}");
    assert_eq!(b.cells().await, texts(&[(0, 0, "lan")]));
}

#[tokio::test]
async fn an_undo_of_cells_nobody_else_changed_is_whole() {
    let b = Bench::new().await;
    let me = b.writer();
    let lan = b.writer_as(&b.f.editor_tok);
    let mine = me.ok(1, json!([put(0, 0, "a")])).await;
    lan.ok(2, json!([put(5, 0, "lan")])).await;

    let v = me.undo(&mine).await;
    assert!(dropped(&v).is_empty(), "{v}");
    assert_eq!(b.cells().await, texts(&[(5, 0, "lan")]));
}

#[tokio::test]
async fn a_format_by_another_person_does_not_protect_the_text() {
    let b = Bench::new().await;
    let me = b.writer();
    let lan = b.writer_as(&b.f.editor_tok);
    let mine = me.ok(1, json!([put(0, 0, "a")])).await;
    lan.ok(2, json!([bold(0, 0)])).await;
    let theirs = b.style(0, 0).await;
    assert_ne!(theirs, 0);

    let v = me.undo(&mine).await;
    assert!(dropped(&v).is_empty(), "{v}");
    assert_eq!(b.cells().await, texts(&[]));
    assert_eq!(b.style(0, 0).await, theirs);
}

#[tokio::test]
async fn a_text_by_another_person_does_not_protect_the_format() {
    let b = Bench::new().await;
    let me = b.writer();
    let lan = b.writer_as(&b.f.editor_tok);
    me.ok(1, json!([put(0, 0, "a")])).await;
    let mine = me.ok(2, json!([bold(0, 0)])).await;
    lan.ok(3, json!([put(0, 0, "lan")])).await;

    let v = me.undo(&mine).await;
    assert!(dropped(&v).is_empty(), "{v}");
    assert_eq!(b.cells().await, texts(&[(0, 0, "lan")]));
    assert_eq!(b.style(0, 0).await, 0);
}

#[tokio::test]
async fn a_formula_another_persons_insert_rewrote_is_still_mine() {
    let b = Bench::new().await;
    let me = b.writer();
    let lan = b.writer_as(&b.f.editor_tok);
    me.ok(1, json!([put(5, 0, "1")])).await;
    let mine = me.ok(2, json!([put(0, 1, "=A6")])).await;
    lan.ok(3, json!([lines("insert_rows", 3, 1)])).await;

    let v = me.undo(&mine).await;
    assert!(dropped(&v).is_empty(), "{v}");
    assert_eq!(b.cells().await, texts(&[(6, 0, "1")]));
}

#[tokio::test]
async fn what_another_person_typed_and_took_back_does_not_protect() {
    let b = Bench::new().await;
    let me = b.writer();
    let lan = b.writer_as(&b.f.editor_tok);
    let mine = me.ok(1, json!([put(0, 0, "a")])).await;
    let theirs = lan.ok(2, json!([put(0, 0, "lan")])).await;
    lan.undo(&theirs).await;

    let v = me.undo(&mine).await;
    assert!(dropped(&v).is_empty(), "{v}");
    assert_eq!(b.cells().await, texts(&[]));
}

#[tokio::test]
async fn an_undo_of_an_insert_spares_the_row_another_person_typed_in() {
    let b = Bench::new().await;
    let me = b.writer();
    let lan = b.writer_as(&b.f.editor_tok);
    me.ok(1, json!([put(0, 0, "top"), put(1, 0, "bottom")]))
        .await;
    let mine = me.ok(2, json!([lines("insert_rows", 1, 3)])).await;
    lan.ok(3, json!([put(2, 0, "lan")])).await;

    let v = me.undo(&mine).await;
    assert_eq!(dropped(&v), [by_other(1)], "{v}");
    assert_eq!(
        b.cells().await,
        texts(&[(0, 0, "top"), (1, 0, "lan"), (2, 0, "bottom")])
    );
}

#[tokio::test]
async fn an_undo_of_a_cut_keeps_what_another_person_typed_where_it_was() {
    let b = Bench::new().await;
    let me = b.writer();
    let lan = b.writer_as(&b.f.editor_tok);
    me.ok(1, json!([put(0, 0, "a")])).await;
    let cut = json!([{ "op": "move", "src": { "tab": "s1", "range": area(0, 0, 0, 0) },
                       "dst": { "r": 3, "c": 0 } }]);
    let mine = me.ok(2, cut).await;
    lan.ok(3, json!([put(0, 0, "lan")])).await;

    let v = me.undo(&mine).await;
    assert_eq!(dropped(&v), [by_other(1)], "{v}");
    assert_eq!(b.cells().await, texts(&[(0, 0, "lan")]));
}

/// No inverse holds a `move`, a `copy` or a `fill`, but a client can send one as an undo.
#[tokio::test]
async fn an_undo_that_would_paste_over_another_persons_text_is_refused() {
    let b = Bench::new().await;
    let me = b.writer();
    let lan = b.writer_as(&b.f.editor_tok);
    let mine = me.ok(1, json!([put(0, 0, "a")])).await;
    lan.ok(2, json!([put(3, 0, "lan")])).await;
    let src = json!({ "tab": "s1", "range": area(0, 0, 0, 0) });
    for op in [
        json!({ "op": "move", "src": src, "dst": { "r": 3, "c": 0 } }),
        json!({ "op": "copy", "src": src, "dst": area(3, 0, 3, 0), "mode": "all" }),
        json!({ "op": "fill", "src": area(0, 0, 0, 0), "dst": area(0, 0, 3, 0), "series": false }),
    ] {
        let (s, v) = me
            .try_undo(mine["rev"].as_i64().unwrap(), &json!([op]))
            .await;
        assert_eq!(s, 409, "{v}");
        assert_eq!(v["code"], "op_rejected", "{v}");
        assert_eq!(v["details"]["reason"], "changed", "{v}");
    }
    assert_eq!(b.cells().await, texts(&[(0, 0, "a"), (3, 0, "lan")]));
}

/// Every kind of op that writes cells leaves another person's out.
#[tokio::test]
async fn every_cell_op_of_an_undo_leaves_other_peoples_cells() {
    let b = Bench::new().await;
    let me = b.writer();
    let lan = b.writer_as(&b.f.editor_tok);
    let mine = me.ok(1, json!([put(9, 9, "z")])).await;
    lan.ok(
        2,
        json!([put(0, 0, "lan"), bold(0, 0), put(1, 1, "lan2"), bold(2, 2)]),
    )
    .await;
    let base = mine["rev"].as_i64().unwrap();
    let (at_a1, at_c3) = (b.style(0, 0).await, b.style(2, 2).await);
    assert!(at_a1 != 0 && at_c3 != 0);
    let ops = json!([
        { "op": "set_range", "r": 0, "c": 0, "inputs": [["1", "2"], ["3", "4"]] },
        { "op": "set_all", "range": area(0, 0, 0, 1), "input": "all" },
        { "op": "clear", "range": area(1, 0, 2, 2), "what": "contents" },
        { "op": "format", "range": area(0, 0, 0, 1), "style": { "i": true } },
    ]);
    let (s, v) = me.try_undo(base, &ops).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(
        dropped(&v),
        [by_other(2), by_other(1), by_other(1), by_other(1)],
        "{v}"
    );
    assert_eq!(
        b.cells().await,
        texts(&[(0, 0, "lan"), (0, 1, "all"), (1, 1, "lan2"), (9, 9, "z")])
    );
    assert_eq!(b.style(0, 0).await, at_a1);

    // All of a cell, where only its text or only its style is another person's.
    let clear = json!([{ "op": "clear", "range": area(0, 0, 2, 2), "what": "all" }]);
    let (s, v) = me.try_undo(base, &clear).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(
        b.cells().await,
        texts(&[(0, 0, "lan"), (1, 1, "lan2"), (9, 9, "z")])
    );
    assert_eq!(b.style(0, 0).await, at_a1);
    assert_eq!(b.style(2, 2).await, at_c3);
}

#[tokio::test]
async fn what_is_held_moves_with_the_undos_own_lines() {
    let b = Bench::new().await;
    let me = b.writer();
    let lan = b.writer_as(&b.f.editor_tok);
    let mine = me.ok(1, json!([put(9, 9, "z")])).await;
    lan.ok(2, json!([put(4, 0, "lan")])).await;
    let ops = json!([
        lines("insert_rows", 0, 2),
        put(6, 0, "mine"),
        lines("delete_rows", 0, 3),
        put(3, 0, "mine"),
    ]);
    let (s, v) = me.try_undo(mine["rev"].as_i64().unwrap(), &ops).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(dropped(&v), [by_other(1), by_other(1)], "{v}");
    assert_eq!(b.cells().await, texts(&[(3, 0, "lan"), (8, 9, "z")]));
}

// ── whose changes ───────────────────────────────────────────────────────────

#[tokio::test]
async fn my_later_changes_in_the_same_tab_do_not_stop_my_undo() {
    let b = Bench::new().await;
    let me = b.writer();
    let mine = me.ok(1, json!([put(0, 0, "a")])).await;
    me.ok(2, json!([put(0, 0, "later")])).await;

    let v = me.undo(&mine).await;
    assert!(dropped(&v).is_empty(), "{v}");
    assert_eq!(b.cells().await, texts(&[]));
}

#[tokio::test]
async fn my_changes_from_a_second_tab_stop_my_undo() {
    let b = Bench::new().await;
    let me = b.writer();
    let other_tab = b.writer();
    let mine = me.ok(1, json!([put(0, 0, "a")])).await;
    other_tab.ok(2, json!([put(0, 0, "tab two")])).await;

    let v = me.undo(&mine).await;
    assert_eq!(dropped(&v), [by_other(1)], "{v}");
    assert_eq!(b.cells().await, texts(&[(0, 0, "tab two")]));
}

#[tokio::test]
async fn another_person_who_sends_my_tab_id_is_still_another_person() {
    let b = Bench::new().await;
    let me = b.writer();
    let mut lan = b.writer_as(&b.f.editor_tok);
    lan.client = me.client;
    let mine = me.ok(1, json!([put(0, 0, "a")])).await;
    lan.ok(2, json!([put(0, 0, "lan")])).await;

    let v = me.undo(&mine).await;
    assert_eq!(dropped(&v), [by_other(1)], "{v}");
    assert_eq!(b.cells().await, texts(&[(0, 0, "lan")]));
}

// ── through an undone delete ────────────────────────────────────────────────

/// Types "x" in row 6, deletes the row, undoes the delete, then does `between` and undoes the
/// typing.
#[tokio::test]
async fn undo_reaches_through_an_undone_delete() {
    let b = Bench::new().await;
    let me = b.writer();
    let typed = me.ok(1, json!([put(5, 0, "x")])).await;
    let gone = me.ok(2, json!([lines("delete_rows", 5, 1)])).await;
    me.undo(&gone).await;
    assert_eq!(b.cells().await, texts(&[(5, 0, "x")]));

    let v = me.undo(&typed).await;
    assert!(dropped(&v).is_empty(), "{v}");
    assert_eq!(b.cells().await, texts(&[]));
}

#[tokio::test]
async fn undo_reaches_through_an_undone_delete_with_another_persons_rows_between() {
    let b = Bench::new().await;
    let me = b.writer();
    let lan = b.writer_as(&b.f.editor_tok);
    let typed = me.ok(1, json!([put(5, 0, "x")])).await;
    let gone = me.ok(2, json!([lines("delete_rows", 5, 1)])).await;
    lan.ok(3, json!([lines("insert_rows", 0, 2)])).await;
    lan.ok(4, json!([put(0, 0, "lan")])).await;
    me.undo(&gone).await;
    assert_eq!(b.cells().await, texts(&[(0, 0, "lan"), (7, 0, "x")]));

    let v = me.undo(&typed).await;
    assert!(dropped(&v).is_empty(), "{v}");
    assert_eq!(b.cells().await, texts(&[(0, 0, "lan")]));
}

#[tokio::test]
async fn undo_reaches_through_an_undone_delete_their_insert_split() {
    let b = Bench::new().await;
    let me = b.writer();
    let lan = b.writer_as(&b.f.editor_tok);
    let typed = me.ok(1, json!([put(4, 0, "x"), put(5, 0, "y")])).await;
    lan.ok(2, json!([lines("insert_rows", 5, 1)])).await;
    lan.ok(3, json!([put(5, 0, "lan")])).await;
    // Made on rev 2: Lan's row is inside the block and stays.
    let gone = me.ok(2, json!([lines("delete_rows", 4, 2)])).await;
    assert_eq!(b.cells().await, texts(&[(4, 0, "lan")]));
    me.undo(&gone).await;
    assert_eq!(
        b.cells().await,
        texts(&[(4, 0, "x"), (5, 0, "lan"), (6, 0, "y")])
    );

    let v = me.undo(&typed).await;
    assert!(dropped(&v).is_empty(), "{v}");
    assert_eq!(b.cells().await, texts(&[(5, 0, "lan")]));
}

#[tokio::test]
async fn a_delete_nobody_undid_still_drops_the_undo() {
    let b = Bench::new().await;
    let me = b.writer();
    let typed = me.ok(1, json!([put(5, 0, "x")])).await;
    me.ok(2, json!([lines("delete_rows", 5, 1)])).await;

    let v = me.undo(&typed).await;
    assert_eq!(dropped(&v), [(1, "deleted".to_string())], "{v}");
    assert_eq!(b.cells().await, texts(&[]));
}

#[tokio::test]
async fn a_delete_made_again_by_redo_drops_the_undo() {
    let b = Bench::new().await;
    let me = b.writer();
    let typed = me.ok(1, json!([put(5, 0, "x"), put(9, 0, "keep")])).await;
    let gone = me.ok(2, json!([lines("delete_rows", 5, 1)])).await;
    let back = me.undo(&gone).await;
    me.undo(&back).await;
    assert_eq!(b.cells().await, texts(&[(8, 0, "keep")]));

    let v = me.undo(&typed).await;
    assert_eq!(dropped(&v), [(1, "deleted".to_string())], "{v}");
    assert_eq!(b.cells().await, texts(&[]));
}

// ── redo, several requests, a log too short ─────────────────────────────────

#[tokio::test]
async fn a_redo_brings_the_write_back_and_keeps_others() {
    let b = Bench::new().await;
    let me = b.writer();
    let lan = b.writer_as(&b.f.editor_tok);
    let mine = me.ok(1, json!([put(0, 0, "a"), put(1, 0, "b")])).await;
    let undone = me.undo(&mine).await;
    lan.ok(3, json!([put(1, 0, "lan")])).await;

    let v = me.undo(&undone).await;
    assert_eq!(dropped(&v), [by_other(1)], "{v}");
    assert_eq!(b.cells().await, texts(&[(0, 0, "a"), (1, 0, "lan")]));
}

#[tokio::test]
async fn one_undo_sent_as_three_requests_is_one_undo() {
    let b = Bench::new().await;
    let me = b.writer();
    let lan = b.writer_as(&b.f.editor_tok);
    let rows: Vec<Value> = (0..30).map(|r| put(r, 0, &format!("v{r}"))).collect();
    me.ok(1, json!(rows)).await;
    let gone = me.ok(2, json!([lines("delete_rows", 10, 6)])).await;
    lan.ok(3, json!([lines("insert_rows", 0, 1)])).await;

    let inverse = gone["inverse"].as_array().unwrap().clone();
    assert!(inverse.len() >= 2, "{gone}");
    // The insert alone, then the contents in two halves.
    let rest = &inverse[1..];
    let parts = [
        inverse[..1].to_vec(),
        rest[..rest.len() / 2].to_vec(),
        rest[rest.len() / 2..].to_vec(),
    ];
    let base = gone["rev"].as_i64().unwrap();
    for part in parts.iter().filter(|p| !p.is_empty()) {
        let (s, v) = me.try_undo(base, &json!(part)).await;
        assert_eq!(s, 200, "{v}");
        assert!(dropped(&v).is_empty(), "{v}");
    }
    let mut want: BTreeMap<(u64, u64), String> =
        (0..30).map(|r| ((r + 1, 0), format!("v{r}"))).collect();
    want.retain(|_, v| !v.is_empty());
    assert_eq!(b.cells().await, want);
}

#[tokio::test]
async fn an_undo_of_1200_ops_in_three_requests_takes_all_of_them_back() {
    let b = Bench::new().await;
    let me = b.writer();
    let lan = b.writer_as(&b.f.editor_tok);
    // 1200 bold cells with a plain one between each: one italic over all of them comes back as
    // one op per bold cell and more. A write holds 500 ops at most, so the undo is sent in parts.
    let plain: Vec<Value> = (0..1200).map(|i| bold(i * 2, 0)).collect();
    for (base, part) in (1..).zip(plain.chunks(400)) {
        me.ok(base, json!(part)).await;
    }
    let italic = json!({ "op": "format", "range": area(0, 0, 2399, 0), "style": { "i": true } });
    let mine = me.ok(4, json!([italic])).await;
    lan.ok(5, json!([bold(250, 0)])).await;

    let inverse = mine["inverse"].as_array().unwrap();
    assert!(inverse.len() >= 1200, "{}", inverse.len());
    let mut left = Vec::new();
    for part in inverse.chunks(inverse.len().div_ceil(3)) {
        let (s, v) = me
            .try_undo(mine["rev"].as_i64().unwrap(), &json!(part))
            .await;
        assert_eq!(s, 200, "{v}");
        left.extend(dropped(&v));
    }
    // The other person's cell is left out of both ops that would write it.
    assert_eq!(left, [by_other(1), by_other(1)]);
}

#[tokio::test]
async fn the_log_says_what_an_undo_undid() {
    let b = Bench::new().await;
    let me = b.writer();
    let mine = me.ok(1, json!([put(0, 0, "a")])).await;
    me.undo(&mine).await;
    let rows: Vec<(i64, Option<Vec<i64>>)> = sqlx::query_as(
        "SELECT seq, undoes FROM sheets.workbook_ops WHERE workbook_id = $1 ORDER BY seq",
    )
    .bind(b.wb)
    .fetch_all(&b.f.db.pool)
    .await
    .unwrap();
    assert_eq!(rows, [(2, None), (3, Some(vec![2]))]);
}

#[tokio::test]
async fn an_undo_of_a_write_the_log_no_longer_has_is_too_old() {
    let b = Bench::new().await;
    let me = b.writer();
    let mine = me.ok(1, json!([put(0, 0, "a")])).await;
    sqlx::query("DELETE FROM sheets.workbook_ops WHERE workbook_id = $1")
        .bind(b.wb)
        .execute(&b.f.db.pool)
        .await
        .unwrap();

    let (s, v) = me
        .try_undo(mine["rev"].as_i64().unwrap(), &mine["inverse"])
        .await;
    assert_eq!(s, 409, "{v}");
    assert_eq!(v["code"], "version_too_old", "{v}");
    assert_eq!(b.cells().await, texts(&[(0, 0, "a")]));
}

fn cut(from: u32, to: u32) -> Value {
    json!({ "op": "move", "src": { "tab": "s1", "range": area(from, 0, from, 0) },
            "dst": { "r": to, "c": 0 } })
}

#[tokio::test]
async fn an_undo_keeps_what_another_person_pasted_over_my_cell() {
    let b = Bench::new().await;
    let me = b.writer();
    let lan = b.writer_as(&b.f.editor_tok);
    lan.ok(1, json!([put(0, 0, "lan")])).await;
    let mine = me.ok(2, json!([put(3, 0, "mine")])).await;
    lan.ok(3, json!([cut(0, 3)])).await;

    let v = me.undo(&mine).await;
    assert_eq!(dropped(&v), [by_other(1)], "{v}");
    assert_eq!(b.cells().await, texts(&[(3, 0, "lan")]));
}

#[tokio::test]
async fn an_undo_with_nothing_left_to_apply_answers_the_sheet_size() {
    let b = Bench::new().await;
    let me = b.writer();
    let lan = b.writer_as(&b.f.editor_tok);
    me.ok(1, json!([put(1200, 30, "far")])).await;
    let mine = me.ok(2, json!([put(0, 0, "mine")])).await;
    lan.ok(3, json!([put(0, 0, "lan")])).await;

    let v = me.undo(&mine).await;
    assert_eq!(dropped(&v), [by_other(1)], "{v}");
    assert_eq!(
        (v["rows"].as_u64(), v["cols"].as_u64()),
        (Some(1201), Some(31)),
        "{v}"
    );
}

#[tokio::test]
async fn an_undo_follows_my_cell_that_another_person_cut() {
    let b = Bench::new().await;
    let me = b.writer();
    let lan = b.writer_as(&b.f.editor_tok);
    let mine = me.ok(1, json!([put(0, 0, "mine")])).await;
    lan.ok(2, json!([cut(0, 3)])).await;

    let v = me.undo(&mine).await;
    assert!(dropped(&v).is_empty(), "{v}");
    assert_eq!(b.cells().await, texts(&[]));
}

#[tokio::test]
async fn undo_reaches_through_an_undone_cut() {
    let b = Bench::new().await;
    let me = b.writer();
    let lan = b.writer_as(&b.f.editor_tok);
    lan.ok(1, json!([put(3, 0, "lan")])).await;
    let mine = me.ok(2, json!([put(0, 0, "mine")])).await;
    let moved = me.ok(3, json!([cut(0, 3)])).await;
    me.undo(&moved).await;
    assert_eq!(b.cells().await, texts(&[(0, 0, "mine"), (3, 0, "lan")]));

    let v = me.undo(&mine).await;
    assert!(dropped(&v).is_empty(), "{v}");
    assert_eq!(b.cells().await, texts(&[(3, 0, "lan")]));
}

/// Their text sits in a column that was not there when I wrote, on a row I want to take out.
#[tokio::test]
async fn an_undo_of_an_insert_spares_their_text_in_a_column_they_added() {
    let b = Bench::new().await;
    let me = b.writer();
    let lan = b.writer_as(&b.f.editor_tok);
    me.ok(1, json!([put(0, 0, "top"), put(1, 0, "bottom")]))
        .await;
    let mine = me.ok(2, json!([lines("insert_rows", 1, 3)])).await;
    lan.ok(3, json!([lines("insert_cols", 1, 1)])).await;
    lan.ok(4, json!([put(2, 1, "lan")])).await;

    let v = me.undo(&mine).await;
    assert_eq!(dropped(&v), [by_other(1)], "{v}");
    assert_eq!(
        b.cells().await,
        texts(&[(0, 0, "top"), (1, 1, "lan"), (2, 0, "bottom")])
    );
}

#[tokio::test]
async fn an_undo_keeps_what_another_person_typed_after_pasting_over_my_cell() {
    let b = Bench::new().await;
    let me = b.writer();
    let lan = b.writer_as(&b.f.editor_tok);
    lan.ok(1, json!([put(0, 0, "lan")])).await;
    let mine = me.ok(2, json!([put(3, 0, "mine")])).await;
    lan.ok(3, json!([cut(0, 3)])).await;
    lan.ok(4, json!([put(3, 0, "later")])).await;

    let v = me.undo(&mine).await;
    assert_eq!(dropped(&v), [by_other(1)], "{v}");
    assert_eq!(b.cells().await, texts(&[(3, 0, "later")]));
}

/// A delete of lines does not follow a cut, so what a cut carried into my column would go with it.
#[tokio::test]
async fn an_undo_of_an_insert_spares_what_another_person_cut_into_it() {
    let b = Bench::new().await;
    let me = b.writer();
    let lan = b.writer_as(&b.f.editor_tok);
    me.ok(1, json!([put(0, 0, "a")])).await;
    let mine = me.ok(2, json!([lines("insert_cols", 1, 1)])).await;
    // Two cells one column on, so the column I added is both cut from and pasted into.
    let cut = json!([{ "op": "move", "src": { "tab": "s1", "range": area(0, 0, 0, 1) },
                       "dst": { "r": 0, "c": 1 } }]);
    lan.ok(3, cut).await;

    let v = me.undo(&mine).await;
    assert_eq!(dropped(&v).len(), 1, "{v}");
    assert_eq!(b.cells().await, texts(&[(0, 1, "a")]));
}

// ── a cut is taken back cell by cell ────────────────────────────────────────

fn cut_one(r: u32, c: u32, to_r: u32, to_c: u32) -> Value {
    json!({ "op": "move", "src": { "tab": "s1", "range": area(r, c, r, c) },
            "dst": { "r": to_r, "c": to_c } })
}

#[tokio::test]
async fn an_undo_of_a_cut_leaves_their_text_where_it_cannot_go_back() {
    let b = Bench::new().await;
    let me = b.writer();
    let lan = b.writer_as(&b.f.editor_tok);
    lan.ok(1, json!([put(2, 2, "lan-first")])).await;
    let mine = me.ok(2, json!([cut_one(2, 2, 3, 0)])).await;
    lan.ok(3, json!([put(2, 2, "lan-second")])).await;

    let v = me.undo(&mine).await;
    assert_eq!(dropped(&v), [by_other(1), by_other(1)], "{v}");
    assert_eq!(
        b.cells().await,
        texts(&[(2, 2, "lan-second"), (3, 0, "lan-first")])
    );
}

#[tokio::test]
async fn an_undo_of_a_cut_takes_back_the_cells_that_can_go_back() {
    let b = Bench::new().await;
    let me = b.writer();
    let lan = b.writer_as(&b.f.editor_tok);
    lan.ok(1, json!([put(0, 0, "one"), put(1, 0, "two")])).await;
    let block = json!([{ "op": "move", "src": { "tab": "s1", "range": area(0, 0, 1, 0) },
                         "dst": { "r": 0, "c": 3 } }]);
    let mine = me.ok(2, block).await;
    lan.ok(3, json!([put(0, 0, "new")])).await;

    me.undo(&mine).await;
    assert_eq!(
        b.cells().await,
        texts(&[(0, 0, "new"), (0, 3, "one"), (1, 0, "two")])
    );
}

#[tokio::test]
async fn an_undo_of_a_cut_from_a_deleted_row_leaves_their_text() {
    let b = Bench::new().await;
    let me = b.writer();
    let lan = b.writer_as(&b.f.editor_tok);
    lan.ok(1, json!([put(5, 0, "lan")])).await;
    let mine = me.ok(2, json!([cut_one(5, 0, 1, 1)])).await;
    lan.ok(3, json!([lines("delete_rows", 5, 1)])).await;

    me.undo(&mine).await;
    assert_eq!(b.cells().await, texts(&[(1, 1, "lan")]));
}

#[tokio::test]
async fn an_older_undo_does_not_write_over_what_a_cut_left_behind() {
    let b = Bench::new().await;
    let me = b.writer();
    let lan = b.writer_as(&b.f.editor_tok);
    lan.ok(1, json!([put(2, 2, "lan-first")])).await;
    let typed = me.ok(2, json!([put(3, 0, "mine")])).await;
    let mine = me.ok(3, json!([cut_one(2, 2, 3, 0)])).await;
    lan.ok(4, json!([put(2, 2, "lan-second")])).await;
    me.undo(&mine).await;

    let v = me.undo(&typed).await;
    assert_eq!(dropped(&v), [by_other(1)], "{v}");
    assert_eq!(
        b.cells().await,
        texts(&[(2, 2, "lan-second"), (3, 0, "lan-first")])
    );
}

#[tokio::test]
async fn an_undo_of_a_redone_cut_leaves_their_text_the_redo_copied() {
    let b = Bench::new().await;
    let me = b.writer();
    let lan = b.writer_as(&b.f.editor_tok);
    lan.ok(1, json!([put(2, 2, "lan-first")])).await;
    let mine = me.ok(2, json!([cut_one(2, 2, 3, 0)])).await;
    let undone = me.undo(&mine).await;
    lan.ok(4, json!([put(2, 2, "lan-second")])).await;
    let redone = me.undo(&undone).await;

    me.undo(&redone).await;
    assert_eq!(
        b.cells().await,
        texts(&[(2, 2, "lan-second"), (3, 0, "lan-first")])
    );
}

// ── only what an undo wrote is taken back ───────────────────────────────────

#[tokio::test]
async fn an_undo_sent_in_part_takes_back_only_what_it_wrote() {
    let b = Bench::new().await;
    let me = b.writer();
    let lan = b.writer_as(&b.f.editor_tok);
    let mine = me.ok(1, json!([put(0, 0, "a1")])).await;
    let theirs = lan.ok(2, json!([put(0, 0, "b1"), put(1, 1, "b2")])).await;
    let (s, v) = lan
        .try_undo(theirs["rev"].as_i64().unwrap(), &json!([put(1, 1, "")]))
        .await;
    assert_eq!(s, 200, "{v}");

    let v = me.undo(&mine).await;
    assert_eq!(dropped(&v), [by_other(1)], "{v}");
    assert_eq!(b.cells().await, texts(&[(0, 0, "b1")]));
}

#[tokio::test]
async fn what_an_undo_wrote_besides_taking_back_is_a_write() {
    let b = Bench::new().await;
    let me = b.writer();
    let lan = b.writer_as(&b.f.editor_tok);
    let mine = me.ok(1, json!([put(0, 0, "a1")])).await;
    let theirs = lan.ok(2, json!([put(1, 1, "b1")])).await;
    let (s, v) = lan
        .try_undo(theirs["rev"].as_i64().unwrap(), &json!([put(0, 0, "new")]))
        .await;
    assert_eq!(s, 200, "{v}");

    let v = me.undo(&mine).await;
    assert_eq!(dropped(&v), [by_other(1)], "{v}");
    assert_eq!(b.cells().await, texts(&[(0, 0, "new"), (1, 1, "b1")]));
}

#[tokio::test]
async fn borders_an_undo_left_in_place_are_still_their_writers() {
    let b = Bench::new().await;
    let me = b.writer();
    let lan = b.writer_as(&b.f.editor_tok);
    let third = b.writer_as(&b.f.admin_tok);
    let fill = json!([{ "op": "format", "range": area(0, 0, 0, 1), "style": { "i": true } }]);
    let mine = me.ok(1, fill).await;
    let borders = json!({ "op": "borders", "range": area(0, 0, 0, 1), "preset": "outer",
                          "side": { "style": "thin", "color": "#000000" } });
    let theirs = lan.ok(2, json!([borders, put(2, 2, "b")])).await;
    let bolded = third.ok(3, json!([bold(0, 0)])).await;
    // The bold keeps lan's undo off (0,0), then goes: the borders there are still lan's.
    lan.undo(&theirs).await;
    third.undo(&bolded).await;

    let v = me.undo(&mine).await;
    assert_eq!(dropped(&v), [by_other(1)], "{v}");
}

#[tokio::test]
async fn a_cut_another_person_took_back_does_not_protect() {
    let b = Bench::new().await;
    let me = b.writer();
    let lan = b.writer_as(&b.f.editor_tok);
    let mine = me.ok(1, json!([put(2, 2, "a")])).await;
    let cut = lan.ok(2, json!([cut_one(2, 2, 3, 0)])).await;
    lan.undo(&cut).await;

    let v = me.undo(&mine).await;
    assert_eq!(dropped(&v), [], "{v}");
    assert_eq!(b.cells().await, texts(&[]));
}

// ── a merge that is gone again ──────────────────────────────────────────────

/// `theirs` is committed, one write each; then a write made on the sheet before any of it sets
/// `keep` into the cell B2. Returns the answer and the cells.
async fn late_b2(theirs: &[Value]) -> (Value, BTreeMap<(u64, u64), String>) {
    let b = Bench::new().await;
    let me = b.writer();
    let lan = b.writer_as(&b.f.editor_tok);
    let mut rev = 1;
    for op in theirs {
        rev = me.ok(rev, json!([op])).await["rev"].as_i64().unwrap();
    }
    let late = lan.ok(1, json!([put(1, 1, "keep")])).await;
    (late, b.cells().await)
}

#[tokio::test]
async fn a_late_write_into_a_cell_a_merge_hid_and_gave_back_is_written() {
    let block = area(0, 1, 1, 2);
    let merge = json!({ "op": "merge", "range": block, "mode": "all" });
    let unmerge = json!({ "op": "unmerge", "range": block });
    let kept = texts(&[(1, 1, "keep")]);
    let (v, cells) = late_b2(&[merge.clone(), unmerge.clone()]).await;
    assert_eq!((dropped(&v), cells), (Vec::new(), kept.clone()), "{v}");

    // The merge grew by a row and was shrunk again before it was taken apart.
    let grown = [
        merge.clone(),
        lines("insert_rows", 1, 1),
        lines("delete_rows", 1, 1),
        unmerge.clone(),
    ];
    let (v, cells) = late_b2(&grown).await;
    assert_eq!((dropped(&v), cells), (Vec::new(), kept), "{v}");

    // Merged once more: the cell is hidden.
    let (v, cells) = late_b2(&[merge.clone(), unmerge, merge]).await;
    assert_eq!(dropped(&v), [(1, "merged".to_string())], "{v}");
    assert_eq!(cells, texts(&[]));
}

// ── at random ───────────────────────────────────────────────────────────────

/// A merge of all of the block.
fn merge(r0: u32, c0: u32, r1: u32, c1: u32) -> Value {
    json!({ "op": "merge", "range": area(r0, c0, r1, c1), "mode": "all" })
}

/// A fixed run of numbers for a seed.
struct Lcg(u64);
impl Lcg {
    fn n(&mut self, n: u64) -> u32 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((self.0 >> 33) % n) as u32
    }
}

fn random_op(g: &mut Lcg, merges: bool, text: &mut impl FnMut() -> String) -> Value {
    let (r, c) = (g.n(6), g.n(4));
    let (h, w) = (g.n(3), g.n(2));
    match g.n(if merges { 12 } else { 10 }) {
        0 | 1 => put(r, c, &text()),
        2 => json!({ "op": "set_range", "r": r, "c": c,
                     "inputs": [[text(), text()], [text(), text()]] }),
        3 => json!({ "op": "set_all", "range": area(r, c, r + h, c + w), "input": text() }),
        4 => json!({ "op": "clear", "range": area(r, c, r + h, c + w), "what": "contents" }),
        5 => lines("insert_rows", r, 1 + h),
        6 => lines("delete_rows", r, 1 + w),
        7 => lines("insert_cols", c, 1),
        8 => lines("delete_cols", c, 1),
        9 => json!({ "op": "move", "src": { "tab": "s1", "range": area(r, c, r + w, c + w) },
                     "dst": { "r": g.n(6), "c": g.n(4) } }),
        10 => merge(r, c, r + w, c + 1),
        _ => json!({ "op": "unmerge", "range": area(r, c, r + h, c + 1) }),
    }
}

fn count_of(cells: &BTreeMap<(u64, u64), String>, mine: char) -> BTreeMap<String, usize> {
    let mut out = BTreeMap::new();
    for t in cells.values().filter(|t| t.starts_with(mine)) {
        *out.entry(t.clone()).or_insert(0) += 1;
    }
    out
}

/// Two people write, undo and redo on current and old revs, then the first takes back all of
/// theirs: no text of the second may be gone, or be there less often. The seeds are fixed; those
/// named lost text before.
async fn undo_all_keeps_the_others_text(seeds: &[u64], merges: bool) {
    for &seed in seeds {
        let mut g = Lcg(seed.wrapping_mul(2654435761) + 7);
        let b = Bench::new().await;
        let who = [b.writer(), b.writer_as(&b.f.editor_tok)];
        let mut stacks: [Vec<Value>; 2] = [Vec::new(), Vec::new()];
        let mut redos: [Vec<Value>; 2] = [Vec::new(), Vec::new()];
        let (mut head, mut seen) = (1i64, [1i64, 1]);
        let mut trail = Vec::new();
        let mut n = 0;
        for _ in 0..24 {
            let i = g.n(2) as usize;
            let kind = g.n(10);
            let (s, v, sent) = if kind == 0 && !stacks[i].is_empty() {
                let of = stacks[i].pop().unwrap();
                let (s, v) = who[i]
                    .try_undo(of["rev"].as_i64().unwrap(), &of["inverse"])
                    .await;
                if s == 200 {
                    redos[i].push(v.clone());
                }
                (s, v, format!("undo of {}", of["rev"]))
            } else if kind == 1 && !redos[i].is_empty() {
                let of = redos[i].pop().unwrap();
                let (s, v) = who[i]
                    .try_undo(of["rev"].as_i64().unwrap(), &of["inverse"])
                    .await;
                if s == 200 {
                    stacks[i].push(v.clone());
                }
                (s, v, format!("redo of {}", of["rev"]))
            } else {
                let p = if i == 0 { 'a' } else { 'b' };
                let mut text = || {
                    n += 1;
                    format!("{p}{n}")
                };
                let op = random_op(&mut g, merges, &mut text);
                let base = if g.n(3) == 0 { seen[i] } else { head };
                let (s, v) = who[i].write(base, json!([op])).await;
                if s == 200 && v["inverse"].as_array().is_some_and(|x| !x.is_empty()) {
                    stacks[i].push(v.clone());
                    redos[i].clear();
                }
                (s, v, format!("base {base} {op}"))
            };
            assert!(s < 500, "seed {seed}: {s} {v} {sent} {trail:#?}");
            if s == 200 {
                head = head.max(v["rev"].as_i64().unwrap_or(head));
                seen[i] = head;
            }
            trail.push(format!("{i} {sent} -> {s} rev {}", v["rev"]));
        }
        let before = count_of(&b.cells().await, 'b');
        while let Some(of) = stacks[0].pop() {
            let (s, v) = who[0]
                .try_undo(of["rev"].as_i64().unwrap(), &of["inverse"])
                .await;
            assert!(s < 500, "seed {seed}: {s} {v} {trail:#?}");
            trail.push(format!("0 undo all, of {} -> {s}", of["rev"]));
            let after = count_of(&b.cells().await, 'b');
            let kept = |(t, n): (&String, &usize)| after.get(t).is_some_and(|m| m >= n);
            assert!(
                before.iter().all(kept),
                "seed {seed}: {before:?} became {after:?}\n{trail:#?}"
            );
        }
    }
}

#[tokio::test]
async fn undo_of_all_keeps_the_others_text_past_moves() {
    let seeds = [238, 523, 564, 670, 0, 1, 2, 3, 4, 5, 6, 7];
    undo_all_keeps_the_others_text(&seeds, false).await;
}

#[tokio::test]
async fn undo_of_all_keeps_the_others_text_past_moves_and_merges() {
    let seeds = [105, 200, 327, 352, 548, 8, 9, 10, 11, 12, 13, 14];
    undo_all_keeps_the_others_text(&seeds, true).await;
}

// ── whole things another person touched ─────────────────────────────────────

impl Bench {
    /// The stored document of the workbook, as the owner reads it.
    async fn doc(&self) -> Value {
        let (v, _) = get_wb(&self.f, self.wb, &self.f.owner_tok).await;
        v["doc"].clone()
    }

    /// A tab's layout: frozen panes, merges, rules, bands.
    async fn layout(&self, tab: &str) -> Value {
        let (s, v) = self
            .f
            .call(
                "POST",
                &format!("/{}/tabs/{tab}/cells/read", self.wb),
                &self.f.owner_tok,
                Some(json!({ "range": area(0, 0, 0, 0), "layout": true })),
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{v}");
        v["layout"].clone()
    }

    /// A refused undo step: `changed`, naming the other person, and nothing changed.
    async fn refused_step(&self, of: &Value, who: Uuid) -> Value {
        let me = self.writer();
        let (s, v) = me
            .try_undo(of["rev"].as_i64().unwrap(), &of["inverse"])
            .await;
        assert_eq!(s, 409, "{v}");
        assert_eq!(v["code"], "op_rejected", "{v}");
        assert_eq!(v["details"]["reason"], "changed", "{v}");
        assert_eq!(v["details"]["by"]["id"], json!(who), "{v}");
        v
    }
}

fn rule_json(id: &str, fill: &str) -> Value {
    json!({
        "id": id,
        "target": { "kind": "cells", "ranges": [area(0, 0, 0, 0)] },
        "when": { "kind": "number", "op": "gt", "a": "5" },
        "style": { "fill": fill }
    })
}

fn band_json(id: &str, r0: u32, c0: u32, r1: u32, c1: u32) -> Value {
    json!({ "id": id, "range": area(r0, c0, r1, c1),
            "first": "#ffffff", "second": "#eeeeee" })
}

#[tokio::test]
async fn undo_of_a_new_tab_keeps_it_when_another_person_froze_it() {
    let b = Bench::new().await;
    let me = b.writer();
    let lan = b.writer_as(&b.f.editor_tok);
    let mine = me
        .ok(
            1,
            json!([{ "op": "tab_insert", "key": "s2", "name": "Two", "index": 1 }]),
        )
        .await;
    let (s, v) = lan
        .write_on(
            "s2",
            mine["rev"].as_i64().unwrap(),
            json!([{ "op": "freeze", "rows": 2, "columns": 0 }]),
        )
        .await;
    assert_eq!(s, 200, "{v}");

    b.refused_step(&mine, b.f.editor).await;
    let doc = b.doc().await;
    assert!(
        doc["tabs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["key"] == "s2"),
        "{doc}"
    );
    assert_eq!(b.layout("s2").await["frozen"]["rows"], 2);
}

#[tokio::test]
async fn undo_of_a_new_rule_keeps_it_when_another_person_changed_it() {
    let b = Bench::new().await;
    let me = b.writer();
    let lan = b.writer_as(&b.f.editor_tok);
    let mine = me
        .ok(
            1,
            json!([{ "op": "cond_insert", "rule": rule_json("cf_1", "#ff0000"), "at": 0 }]),
        )
        .await;
    let (s, v) = lan
        .write(
            mine["rev"].as_i64().unwrap(),
            json!([{ "op": "cond_update", "rule": rule_json("cf_1", "#00ff00") }]),
        )
        .await;
    assert_eq!(s, 200, "{v}");

    b.refused_step(&mine, b.f.editor).await;
    let lay = b.layout("s1").await;
    let rules = lay["cond_formats"].as_array().unwrap();
    assert_eq!(rules.len(), 1, "{lay}");
    assert_eq!(rules[0]["style"]["fill"], "#00ff00", "{lay}");
}

#[tokio::test]
async fn undo_of_a_merge_keeps_the_merge_another_person_made_over_it() {
    let b = Bench::new().await;
    let me = b.writer();
    let lan = b.writer_as(&b.f.editor_tok);
    let mine = me
        .ok(
            1,
            json!([{ "op": "merge", "range": area(0, 0, 1, 1), "mode": "all" }]),
        )
        .await;
    let (s, v) = lan
        .write(
            mine["rev"].as_i64().unwrap(),
            json!([
                { "op": "unmerge", "range": area(0, 0, 1, 1) },
                { "op": "merge", "range": area(0, 0, 2, 2), "mode": "all" }
            ]),
        )
        .await;
    assert_eq!(s, 200, "{v}");

    b.refused_step(&mine, b.f.editor).await;
    let lay = b.layout("s1").await;
    let merges = lay["merges"].as_array().unwrap();
    assert_eq!(merges.len(), 1, "{lay}");
    assert_eq!(merges[0]["r1"], 2, "{lay}");
    assert_eq!(merges[0]["c1"], 2, "{lay}");
}

#[tokio::test]
async fn undo_of_a_resize_keeps_the_size_another_person_set() {
    let b = Bench::new().await;
    let me = b.writer();
    let lan = b.writer_as(&b.f.editor_tok);
    let mine = me
        .ok(1, json!([{ "op": "resize", "rows": { "0": 30 } }]))
        .await;
    let (s, v) = lan
        .write(
            mine["rev"].as_i64().unwrap(),
            json!([{ "op": "resize", "rows": { "0": 50 } }]),
        )
        .await;
    assert_eq!(s, 200, "{v}");

    b.refused_step(&mine, b.f.editor).await;
    assert_eq!(b.layout("s1").await["row_heights"]["0"], 50);
}

#[tokio::test]
async fn undo_of_a_freeze_keeps_the_freeze_another_person_set() {
    let b = Bench::new().await;
    let me = b.writer();
    let lan = b.writer_as(&b.f.editor_tok);
    let mine = me
        .ok(1, json!([{ "op": "freeze", "rows": 1, "columns": 0 }]))
        .await;
    let (s, v) = lan
        .write(
            mine["rev"].as_i64().unwrap(),
            json!([{ "op": "freeze", "rows": 2, "columns": 0 }]),
        )
        .await;
    assert_eq!(s, 200, "{v}");

    b.refused_step(&mine, b.f.editor).await;
    assert_eq!(b.layout("s1").await["frozen"]["rows"], 2);
}

fn chart_json(id: &str, r: u32, c: u32) -> Value {
    json!({
        "type": "chart", "id": id, "name": "Chart",
        "anchor": { "r": r, "c": c }, "px": { "w": 480, "h": 300 },
        "viz": {
            "source": { "range": { "tab": "s1",
                                   "range": area(0, 0, 0, 0) } },
            "viz_type": "bar", "filters": [],
            "params": { "version": 2, "settings": {}, "spec": {
                "metrics": [], "dimensions": [], "columns": [], "filters": [],
                "orderby": [], "row_limit": 1000, "rollup_groups": [],
                "temporal_units": {} } }
        }
    })
}

#[tokio::test]
async fn undo_of_inserted_rows_keeps_the_line_another_persons_chart_sits_on() {
    let b = Bench::new().await;
    let me = b.writer();
    let lan = b.writer_as(&b.f.editor_tok);
    let mine = me.ok(1, json!([lines("insert_rows", 1, 3)])).await;
    let (s, v) = lan
        .write(
            mine["rev"].as_i64().unwrap(),
            json!([{ "op": "object_insert", "object": chart_json("c1", 2, 0) }]),
        )
        .await;
    assert_eq!(s, 200, "{v}");

    let v = me.undo(&mine).await;
    let dropped = dropped(&v);
    assert!(dropped.iter().any(|(_, r)| r == "changed_by_other"), "{v}");
    assert_eq!(v["dropped"][0]["by"]["id"], json!(b.f.editor), "{v}");
    let doc = b.doc().await;
    let chart = doc["tabs"]
        .as_array()
        .and_then(|tabs| tabs.iter().find(|t| t["key"] == "s1"))
        .and_then(|t| t["objects"].as_array())
        .and_then(|o| o.iter().find(|o| o["id"] == "c1"))
        .cloned();
    assert!(chart.is_some(), "{doc}");
}

#[tokio::test]
async fn redo_of_a_merges_keeps_the_merge_another_person_made_after_the_undo() {
    let b = Bench::new().await;
    let me = b.writer();
    let lan = b.writer_as(&b.f.editor_tok);
    let mine = me
        .ok(
            1,
            json!([{ "op": "merge", "range": area(0, 0, 1, 1), "mode": "all" }]),
        )
        .await;
    let undone = me.undo(&mine).await;
    let (s, v) = lan
        .write(
            undone["rev"].as_i64().unwrap(),
            json!([{ "op": "merge", "range": area(0, 0, 1, 1), "mode": "all" }]),
        )
        .await;
    assert_eq!(s, 200, "{v}");

    b.refused_step(&undone, b.f.editor).await;
    let lay = b.layout("s1").await;
    assert_eq!(lay["merges"].as_array().map(Vec::len), Some(1), "{lay}");
}

fn chart_named(id: &str, name: &str, r: u32, c: u32) -> Value {
    let mut chart = chart_json(id, r, c);
    chart["name"] = json!(name);
    chart
}

fn chart_in_doc(doc: &Value, id: &str) -> Option<Value> {
    doc["tabs"]
        .as_array()?
        .iter()
        .flat_map(|t| t["objects"].as_array().cloned().unwrap_or_default())
        .find(|o| o["id"] == id)
}

/// QA R20-1: A inserts a chart, B retitles it, A moves it, A undoes the insert: B's title is
/// still a reason to refuse, and the chart stays.
#[tokio::test]
async fn undo_of_an_inserted_chart_keeps_it_when_another_person_retitled_it_then_i_moved_it() {
    let b = Bench::new().await;
    let me = b.writer();
    let lan = b.writer_as(&b.f.editor_tok);
    let mine = me
        .ok(
            1,
            json!([{ "op": "object_insert", "object": chart_json("c1", 0, 0) }]),
        )
        .await;
    let (s, v) = lan
        .write(
            mine["rev"].as_i64().unwrap(),
            json!([{ "op": "object_update", "object": chart_named("c1", "Their title", 0, 0) }]),
        )
        .await;
    assert_eq!(s, 200, "{v}");
    let (s, v) = me
        .write(
            v["rev"].as_i64().unwrap(),
            json!([{ "op": "object_move", "id": "c1", "anchor": { "r": 1, "c": 0 } }]),
        )
        .await;
    assert_eq!(s, 200, "{v}");

    let (s, v) = me
        .try_undo(mine["rev"].as_i64().unwrap(), &mine["inverse"])
        .await;
    assert_eq!(s, 409, "{v}");
    assert_eq!(v["code"], "op_rejected", "{v}");
    assert_eq!(v["details"]["reason"], "changed", "{v}");
    assert_eq!(v["details"]["by"]["id"], json!(b.f.editor), "{v}");
    let doc = b.doc().await;
    let chart = chart_in_doc(&doc, "c1").expect("the chart stayed");
    assert_eq!(chart["name"], "Their title", "{chart}");
    assert_eq!(chart["anchor"]["r"], 1, "{chart}");
}

/// QA R20-1: A adds a sheet, B adds a rule on it, A recolours that rule, A undoes the sheet:
/// B's rule is still a reason to refuse, and both stay.
#[tokio::test]
async fn undo_of_a_new_sheet_keeps_it_when_another_person_added_a_rule_then_i_recoloured_it() {
    let b = Bench::new().await;
    let me = b.writer();
    let lan = b.writer_as(&b.f.editor_tok);
    let mine = me
        .ok(
            1,
            json!([{ "op": "tab_insert", "key": "s2", "name": "Two", "index": 1 }]),
        )
        .await;
    let (s, v) = lan
        .write_on(
            "s2",
            mine["rev"].as_i64().unwrap(),
            json!([{ "op": "cond_insert", "rule": rule_json("cf_1", "#ff0000"), "at": 0 }]),
        )
        .await;
    assert_eq!(s, 200, "{v}");
    let (s, v) = me
        .write_on(
            "s2",
            v["rev"].as_i64().unwrap(),
            json!([{ "op": "cond_update", "rule": rule_json("cf_1", "#00ff00") }]),
        )
        .await;
    assert_eq!(s, 200, "{v}");

    let (s, v) = me
        .try_undo(mine["rev"].as_i64().unwrap(), &mine["inverse"])
        .await;
    assert_eq!(s, 409, "{v}");
    assert_eq!(v["code"], "op_rejected", "{v}");
    assert_eq!(v["details"]["reason"], "changed", "{v}");
    assert_eq!(v["details"]["by"]["id"], json!(b.f.editor), "{v}");
    let doc = b.doc().await;
    assert!(
        doc["tabs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["key"] == "s2"),
        "{doc}"
    );
    let lay = b.layout("s2").await;
    assert_eq!(lay["cond_formats"][0]["style"]["fill"], "#00ff00", "{lay}");
}

/// QA R20-3: another person's chart moved onto my inserted rows: the line stays and is
/// counted, the undo is not refused.
#[tokio::test]
async fn undo_of_inserted_rows_keeps_the_line_another_persons_moved_chart_sits_on() {
    let b = Bench::new().await;
    let me = b.writer();
    let lan = b.writer_as(&b.f.editor_tok);
    let first = lan
        .ok(
            1,
            json!([{ "op": "object_insert", "object": chart_json("c1", 0, 0) }]),
        )
        .await;
    let mine = me
        .ok(
            first["rev"].as_i64().unwrap(),
            json!([lines("insert_rows", 1, 3)]),
        )
        .await;
    let (s, v) = lan
        .write(
            mine["rev"].as_i64().unwrap(),
            json!([{ "op": "object_move", "id": "c1", "anchor": { "r": 2, "c": 0 } }]),
        )
        .await;
    assert_eq!(s, 200, "{v}");

    let v = me.undo(&mine).await;
    let drops = dropped(&v);
    assert!(drops.iter().any(|(_, r)| r == "changed_by_other"), "{v}");
    assert_eq!(v["dropped"][0]["by"]["id"], json!(b.f.editor), "{v}");
    let doc = b.doc().await;
    assert!(chart_in_doc(&doc, "c1").is_some(), "{doc}");
}

#[tokio::test]
async fn undo_of_inserted_rows_spares_the_ones_another_person_styled_and_banded() {
    let b = Bench::new().await;
    let me = b.writer();
    let lan = b.writer_as(&b.f.editor_tok);
    me.ok(1, json!([put(1, 0, "below")])).await;
    let mine = me.ok(2, json!([lines("insert_rows", 1, 2)])).await;
    let (s, v) = lan
        .write(
            mine["rev"].as_i64().unwrap(),
            json!([
                bold(1, 0),
                { "op": "band_set", "band": band_json("b1", 1, 0, 2, 1) }
            ]),
        )
        .await;
    assert_eq!(s, 200, "{v}");

    let v = me.undo(&mine).await;
    let dropped = dropped(&v);
    assert!(dropped.iter().any(|(_, r)| r == "changed_by_other"), "{v}");
    assert_eq!(v["dropped"][0]["by"]["id"], json!(b.f.editor), "{v}");
    assert_ne!(b.style(1, 0).await, 0, "the bold row stayed");
    assert_eq!(
        b.cells().await.get(&(3, 0)).map(String::as_str),
        Some("below"),
        "both inserted rows stayed"
    );
    let lay = b.layout("s1").await;
    assert_eq!(lay["banding"].as_array().map(Vec::len), Some(1), "{lay}");
}
