//! Co-editing T1b — the write: `base_rev`, `client` and `undo`, the ops on sheets, and the answers
//! a write can get (plan 2026-12-28-r5-sheets-coedit-plan.md, "T1b"). Nothing of it is built, so
//! the server says 501; with one editor at a time everything else is as before (`ce_off_same.rs`).

mod common;
mod s5_common;

use axum::http::StatusCode;
use axum::response::IntoResponse;
use common::{fixture_with, Fixture};
use egret_sheets::{
    ApplyOpsRequest, ApplyOpsResponse, DropReason, Dropped, OpRejected, Person, RejectReason,
    SheetsHttpError, CELL_OP_TAGS,
};
use s5_common::*;
use serde_json::{json, Value};
use uuid::Uuid;

const CLIENT: &str = "0b7e3c1d-52a4-4f0e-9d3b-6a1f2c8e7d90";
const WRITE_ID: &str = "6f0c0000-0000-0000-0000-000000000001";

// ── requests ────────────────────────────────────────────────────────────────

/// One valid op of each new kind.
fn sheet_ops() -> Vec<Value> {
    vec![
        json!({ "op": "tab_insert", "key": "s3", "name": "Sheet 3", "index": 2 }),
        json!({ "op": "tab_duplicate", "from": "s1", "key": "s4", "name": "Copy", "ids": { "o1": "o9" } }),
        json!({ "op": "tab_rename", "key": "s1", "name": "Costs" }),
        json!({ "op": "tab_move", "key": "s1", "index": 0 }),
        json!({ "op": "tab_delete", "key": "s1" }),
        json!({ "op": "tab_restore", "key": "s1", "seq": 4182 }),
        json!({ "op": "chart_own_sheet", "id": "o3", "key": "s5", "name": "Chart 1" }),
        json!({ "op": "chart_move_back", "id": "o3", "to_tab": "s1", "anchor": { "r": 1, "c": 7 } }),
    ]
}

fn set() -> Value {
    json!({ "op": "set", "r": 0, "c": 0, "input": "1" })
}

#[test]
fn there_are_44_ops_and_8_of_them_are_on_sheets() {
    assert_eq!(CELL_OP_TAGS.len(), 44);
    let ops = sheet_ops();
    let tags: Vec<&str> = ops.iter().map(|o| o["op"].as_str().unwrap()).collect();
    assert_eq!(tags, CELL_OP_TAGS[36..]);
    let req = ApplyOpsRequest::parse(json!({ "ops": ops })).unwrap();
    assert!(req.ops.iter().all(|op| op.is_sheet_op()));
    let req = ApplyOpsRequest::parse(json!({ "ops": [set()] })).unwrap();
    assert!(!req.ops[0].is_sheet_op());
}

#[test]
fn a_new_op_takes_its_fields_and_no_other() {
    let refused = |op: &Value| {
        let e = ApplyOpsRequest::parse(json!({ "ops": [set(), op] })).expect_err("refused");
        (e.field, e.message)
    };
    for op in sheet_ops() {
        let mut more = op.clone();
        more["colour"] = json!("red");
        let want = ("ops[1].colour".into(), "unknown field `colour`".into());
        assert_eq!(refused(&more), want, "{op}");
        for field in op.as_object().unwrap().keys().filter(|k| *k != "op") {
            let mut less = op.clone();
            less.as_object_mut().unwrap().remove(field);
            assert_eq!(refused(&less).0, format!("ops[1].{field}"), "{op}");
        }
        assert_eq!(op.get("tab"), None, "it is not on a sheet");
    }
    let key = |key: &str| {
        let op = json!({ "op": "tab_insert", "key": key, "name": "x", "index": 0 });
        ApplyOpsRequest::parse(json!({ "ops": [op] })).map_err(|e| e.field)
    };
    key("a").unwrap();
    key("abcdefgh12345678").unwrap();
    for bad in ["", "S1", "s-1", "abcdefgh123456789"] {
        assert_eq!(key(bad).unwrap_err(), "ops[0].key", "{bad}");
    }
    let mut copy = sheet_ops()[1].clone();
    copy["ids"] = json!({ "o1": "O 9" });
    assert_eq!(refused(&copy).0, "ops[1].ids.o1");
    let mut own = sheet_ops()[6].clone();
    own["key"] = json!("Own");
    assert_eq!(refused(&own).0, "ops[1].key");
}

#[test]
fn a_base_needs_its_client_and_an_undo_its_base() {
    let parse = |more: Value| {
        let mut body = json!({ "ops": [set()] });
        body.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        ApplyOpsRequest::parse(body).map_err(|e| e.field)
    };
    for more in [
        json!({}),
        json!({ "client": CLIENT }),
        json!({ "undo": false }),
        json!({ "base_rev": null, "client": null }),
        json!({ "base_rev": 1, "client": CLIENT }),
        json!({ "base_rev": 4182, "client": CLIENT, "undo": true }),
    ] {
        parse(more.clone()).unwrap_or_else(|e| panic!("{more}: {e}"));
    }
    for (more, field) in [
        (json!({ "base_rev": 1 }), "client"),
        (json!({ "base_rev": 0, "client": CLIENT }), "base_rev"),
        (json!({ "base_rev": "1", "client": CLIENT }), "base_rev"),
        (json!({ "base_rev": 1, "client": "me" }), "client"),
        (json!({ "undo": true }), "base_rev"),
        (json!({ "undo": true, "client": CLIENT }), "base_rev"),
        (json!({ "undo": null }), "undo"),
    ] {
        assert_eq!(parse(more.clone()).unwrap_err(), field, "{more}");
    }
}

#[test]
fn a_request_of_before_is_written_as_before() {
    let old = json!({ "session": null, "ops": [set()] });
    let req = ApplyOpsRequest::parse(old.clone()).unwrap();
    assert_eq!((req.base_rev, req.client, req.undo), (None, None, false));
    assert_eq!(serde_json::to_value(&req).unwrap(), old);
}

// ── answers ─────────────────────────────────────────────────────────────────

/// The answers the server gave before, read into today's type and written again.
#[test]
fn answers_of_before_keep_their_bytes() {
    let recorded = include_str!("fixtures/coedit/off.txt");
    let mut tags = std::collections::BTreeSet::new();
    for answer in recorded.split("### op ").skip(1) {
        let mut lines = answer.lines();
        let (tag, status) = (lines.next().unwrap(), lines.next().unwrap());
        if !status.starts_with("200 ") {
            continue;
        }
        // The ids the recording took out.
        let body = lines.next().unwrap();
        let body = (1..10).fold(body.to_string(), |b, i| {
            b.replace(&format!("<id {i}>"), &Uuid::from_u128(i).to_string())
        });
        let read: ApplyOpsResponse = serde_json::from_str(&body).expect(tag);
        assert_eq!(serde_json::to_string(&read).unwrap(), body, "{tag}");
        tags.insert(tag);
    }
    assert!(tags.len() >= 20, "{} op tags", tags.len());
}

fn lan() -> Person {
    Person {
        id: Uuid::from_u128(9),
        name: "Lan".into(),
    }
}

#[test]
fn what_was_dropped_names_the_person_when_known() {
    let mut d = Dropped {
        index: 1,
        cells: 4,
        reason: DropReason::ChangedByOther,
        by: Some(lan()),
    };
    let by = json!({ "id": Uuid::from_u128(9), "name": "Lan" });
    let want = json!({ "index": 1, "cells": 4, "reason": "changed_by_other", "by": by });
    assert_eq!(serde_json::to_value(&d).unwrap(), want);
    d.by = None;
    let want = json!({ "index": 1, "cells": 4, "reason": "changed_by_other" });
    assert_eq!(serde_json::to_value(&d).unwrap(), want);
    assert_eq!(serde_json::from_value::<Dropped>(want).unwrap(), d);
    for (reason, word) in [
        (DropReason::Deleted, "deleted"),
        (DropReason::Merged, "merged"),
    ] {
        assert_eq!(json!(reason), word);
    }
}

async fn answer(e: SheetsHttpError) -> (u16, Value) {
    let r = e.into_response();
    let status = r.status().as_u16();
    let body = axum::body::to_bytes(r.into_body(), 1 << 16).await.unwrap();
    (status, serde_json::from_slice(&body).unwrap())
}

fn rejected(reason: RejectReason, by: Option<Person>) -> SheetsHttpError {
    SheetsHttpError::OpRejected(OpRejected {
        index: 2,
        reason,
        by,
    })
}

#[tokio::test]
async fn every_new_refusal_has_its_status_details_and_sentence() {
    let by = json!({ "id": Uuid::from_u128(9), "name": "Lan" });
    for (e, code, details, sentence) in [
        (
            rejected(RejectReason::Changed, Some(lan())),
            "op_rejected",
            json!({ "index": 2, "reason": "changed", "by": by }),
            "Lan changed this at the same time. Your change was not made.",
        ),
        (
            rejected(RejectReason::Cut, None),
            "op_rejected",
            json!({ "index": 2, "reason": "cut" }),
            "Someone changed this at the same time. Your change was not made.",
        ),
        (
            SheetsHttpError::VersionTooOld { current_rev: 9120 },
            "version_too_old",
            json!({ "current_rev": 9120 }),
            "This change is based on an old state of the workbook. Reload and enter it again.",
        ),
        (
            SheetsHttpError::CoeditFull,
            "coedit_full",
            json!({ "limit": 20 }),
            "20 people are editing. You can read along; editing opens when someone stops.",
        ),
        (
            SheetsHttpError::CoeditActive,
            "coedit_active",
            json!({}),
            "This workbook is edited together. Reload the page to continue.",
        ),
        (
            SheetsHttpError::CoeditOff,
            "coedit_off",
            json!({}),
            "Editing together is off. Reload the page to continue.",
        ),
    ] {
        let want = json!({ "error": sentence, "code": code, "details": details });
        assert_eq!(answer(e).await, (409, want));
    }
    for (reason, word) in [
        (RejectReason::SourceGone, "source_gone"),
        (RejectReason::NameTaken, "name_taken"),
        (RejectReason::TextWouldBeHidden, "text_would_be_hidden"),
        (RejectReason::SheetInUse, "sheet_in_use"),
    ] {
        assert_eq!(
            answer(rejected(reason, None)).await.1["details"]["reason"],
            word
        );
    }
}

// ── the route ───────────────────────────────────────────────────────────────

struct Bench {
    f: Fixture,
    wb: Uuid,
}

impl Bench {
    async fn new(together: bool) -> Self {
        let f = fixture_with(|st| {
            st.sheets.coedit_ready = true;
            st.sheets.doc_schema = 2;
        })
        .await;
        if together {
            let on = json!({ "coedit": "on" });
            let (s, v) = f.call("PUT", "/settings", &f.admin_tok, Some(on)).await;
            assert_eq!(s, StatusCode::OK, "{v}");
        }
        let wb = sheet_workbook(&f).await;
        Self { f, wb }
    }

    async fn write(&self, heads: &[(&str, &str)], body: Value) -> (u16, Value) {
        let path = format!("/{}/tabs/s1/cells", self.wb);
        let tok = &self.f.owner_tok;
        let (s, _, v) = self
            .f
            .call_with("POST", &path, tok, heads, Some(body))
            .await;
        (s.as_u16(), v)
    }

    async fn rev(&self) -> i64 {
        revs(&self.f, self.wb).await.0
    }
}

fn based(rev: i64) -> Value {
    json!({ "ops": [set()], "base_rev": rev, "client": CLIENT })
}

#[tokio::test]
async fn with_one_editor_at_a_time_a_base_without_if_match_is_coedit_off() {
    let b = Bench::new(false).await;
    let id = [(WRITE, WRITE_ID)];
    let (s, v) = b.write(&id, based(1)).await;
    assert_eq!((s, v["code"].as_str()), (409, Some("coedit_off")), "{v}");
    let (s, v) = b.write(&id, json!({ "ops": [set()] })).await;
    assert_eq!(s, 428, "no base either: {v}");
    let mut null = based(1);
    null["base_rev"] = Value::Null;
    assert_eq!(b.write(&id, null).await.0, 428);
    assert_eq!(b.rev().await, 1, "nothing was written");
    // With If-Match nothing can have changed in between, so it is written.
    let (s, v) = b
        .write(&[(WRITE, WRITE_ID), ("if-match", "1")], based(1))
        .await;
    assert_eq!((s, v["rev"].as_i64()), (200, Some(2)), "{v}");
    assert_eq!((v.get("rebased"), v.get("dropped")), (None, None));
}

#[tokio::test]
async fn a_base_that_makes_no_sense_names_its_field_in_both_modes() {
    for together in [false, true] {
        let b = Bench::new(together).await;
        let id = (WRITE, WRITE_ID);
        let mut lost = based(1);
        lost.as_object_mut().unwrap().remove("client");
        for (heads, body, field) in [
            (vec![id], lost, "client"),
            (vec![], based(1), "X-Egret-Sheet-Write"),
            (vec![("if-match", "1")], based(1), "X-Egret-Sheet-Write"),
            (vec![(WRITE, "x")], based(1), "X-Egret-Sheet-Write"),
            (vec![id, ("if-match", "2")], based(1), "base_rev"),
            (vec![id], based(2), "base_rev"),
            (vec![id, ("if-match", "2")], based(2), "base_rev"),
            (vec![id, ("if-match", "x")], based(1), "If-Match"),
        ] {
            let (s, v) = b.write(&heads, body.clone()).await;
            let case = format!("together {together}, {heads:?}, {body}: {v}");
            assert_eq!(
                (s, v["code"].as_str()),
                (400, Some("invalid_input")),
                "{case}"
            );
            assert_eq!(v["details"]["field"], field, "{case}");
        }
        assert_eq!(b.rev().await, 1);
    }
}

#[tokio::test]
async fn what_is_not_built_says_so_and_writes_nothing() {
    let b = Bench::new(true).await;
    let id = (WRITE, WRITE_ID);
    for heads in [vec![id], vec![id, ("if-match", "1")]] {
        let (s, v) = b.write(&heads, based(1)).await;
        assert_eq!(
            (s, v["code"].as_str()),
            (501, Some("not_implemented")),
            "{v}"
        );
    }
    assert_eq!(b.rev().await, 1);
    // T8 built the ops on sheets; only `base_rev` waits for T7.
    let one = Bench::new(false).await;
    for bench in [&b, &one] {
        for op in sheet_ops() {
            let body = json!({ "ops": [op] });
            let rev = bench.rev().await.to_string();
            let (s, v) = bench.write(&[("if-match", rev.as_str())], body).await;
            assert_ne!(
                (s, v["code"].as_str()),
                (501, Some("not_implemented")),
                "{op}: {v}"
            );
        }
    }
}

/// A page from before the setting was turned on still writes as it did.
#[tokio::test]
async fn an_old_page_writes_with_if_match_in_co_edit_mode() {
    let b = Bench::new(true).await;
    let body = json!({ "ops": [set()] });
    let (s, v) = b.write(&[("if-match", "1")], body.clone()).await;
    assert_eq!((s, v["rev"].as_i64()), (200, Some(2)), "{v}");
    let (s, v) = b.write(&[("if-match", "1")], body).await;
    assert_eq!((s, v["code"].as_str()), (409, Some("version_conflict")));
}

/// Who may not write learns nothing from a base.
#[tokio::test]
async fn a_base_asks_for_no_less_than_write_access() {
    for together in [false, true] {
        let b = Bench::new(together).await;
        let path = format!("/{}/tabs/s1/cells", b.wb);
        let heads = [(WRITE, WRITE_ID)];
        for body in [based(1), based(99)] {
            let tok = &b.f.viewer_tok;
            let (s, _, v) = b.f.call_with("POST", &path, tok, &heads, Some(body)).await;
            assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
        }
    }
}

// ── the document ────────────────────────────────────────────────────────────

#[tokio::test]
async fn the_openapi_fragment_has_the_write_with_examples() {
    let api = serde_json::to_value(egret_sheets::openapi()).unwrap();
    let schemas = &api["components"]["schemas"];
    for (schema, field) in [
        ("ApplyOpsRequest", "base_rev"),
        ("ApplyOpsRequest", "client"),
        ("ApplyOpsRequest", "undo"),
        ("ApplyOpsResponse", "dropped"),
        ("ApplyOpsResponse", "rebased"),
        ("Dropped", "by"),
        ("OpRejected", "by"),
    ] {
        assert!(
            schemas[schema]["properties"][field].is_object(),
            "{schema}.{field}"
        );
        let required = schemas[schema]["required"].as_array().unwrap();
        assert!(!required.contains(&json!(field)), "{schema}.{field}");
    }
    let base = "/api/v1/ws/{ws}/sheets/{id}";
    let post = &api["paths"][format!("{base}/tabs/{{tab}}/cells")]["post"];
    let sent = &post["requestBody"]["content"]["application/json"]["examples"];
    for name in ["coedit", "lease"] {
        let example = &sent[name]["value"];
        let req = ApplyOpsRequest::parse(example.clone()).expect(name);
        assert_eq!(&serde_json::to_value(req).unwrap(), example, "{name}");
    }
    let of = |op: &Value, status: &str, name: &str| {
        op["responses"][status]["content"]["application/json"]["examples"][name]["value"].clone()
    };
    let done = of(post, "200", "coedit");
    let read: ApplyOpsResponse = serde_json::from_value(done.clone()).unwrap();
    assert!(read.rebased && read.dropped[0].by.is_some());
    assert_eq!(serde_json::to_value(read).unwrap(), done);

    let details = of(post, "409", "op_rejected")["details"].clone();
    let why: OpRejected = serde_json::from_value(details).unwrap();
    let put = &api["paths"][base]["put"];
    for (op, status, name, e) in [
        (post, "409", "op_rejected", SheetsHttpError::OpRejected(why)),
        (
            post,
            "409",
            "version_too_old",
            SheetsHttpError::VersionTooOld { current_rev: 9120 },
        ),
        (post, "409", "coedit_full", SheetsHttpError::CoeditFull),
        (post, "409", "coedit_off", SheetsHttpError::CoeditOff),
        (put, "409", "coedit_active", SheetsHttpError::CoeditActive),
        (
            post,
            "501",
            "not_implemented",
            SheetsHttpError::NotImplemented,
        ),
    ] {
        let sent = answer(e).await;
        assert_eq!(
            sent,
            (status.parse().unwrap(), of(op, status, name)),
            "{name}"
        );
    }
}
