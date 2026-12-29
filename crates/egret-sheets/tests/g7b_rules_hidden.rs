//! G7b B4 — a table's rules name its columns and hold typed values. A workbook is readable by
//! people who are refused the table's source, so no document sent to anybody has them; the table's
//! header does, for those who can read the source.

mod common;
mod g4_common;

use axum::http::StatusCode;
use g4_common::*;
use serde_json::{json, Value};
use uuid::Uuid;

const SECRETS: [&str; 3] = ["cond_formats", "48151623", "cf_pay"];

fn on_amount(id: &str, a: &str) -> Value {
    json!({ "id": id, "target": { "kind": "columns", "columns": ["amount"] },
            "when": { "kind": "number", "op": "gt", "a": a }, "style": { "fill": "#fde2e1" } })
}

fn cond(op: &str, more: Value) -> Value {
    let mut op = json!({ "op": op, "object": "t1" });
    op.as_object_mut()
        .unwrap()
        .extend(more.as_object().unwrap().clone());
    op
}

/// `t1` on sheet `data` has the rule `cf_pay`.
async fn ruled() -> T {
    let t = T::new(vec![], vec![]).await;
    let add = json!([cond(
        "cond_insert",
        json!({ "rule": on_amount("cf_pay", "48151623"), "at": 0 })
    )]);
    let v = t.ops(&t.f.owner_tok, "data", None, add).await.ok();
    assert_eq!(
        v["objects"][0]["objects"][0]["cond_formats"][0]["id"], "cf_pay",
        "the author's answer"
    );
    t
}

async fn call(
    t: &T,
    method: &str,
    path: &str,
    tok: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    t.f.call(method, &format!("/{}{path}", t.wb), tok, body)
        .await
}

/// The rules of `t1` as they are stored: what is sent leaves them out.
async fn stored_rules(t: &T) -> Vec<Value> {
    let doc: Value = sqlx::query_scalar(
        "SELECT doc FROM sheets.workbook_versions WHERE workbook_id = $1 ORDER BY version DESC LIMIT 1",
    )
    .bind(t.wb)
    .fetch_one(&t.f.db.pool)
    .await
    .unwrap();
    let sheet = doc["tabs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["key"] == "data");
    let rules = &sheet.unwrap()["objects"][0]["cond_formats"];
    rules.as_array().cloned().unwrap_or_default()
}

async fn stored(t: &T) -> Vec<String> {
    let ids = stored_rules(t).await;
    ids.iter()
        .map(|r| r["id"].as_str().unwrap().to_string())
        .collect()
}

fn clean(what: &str, v: &Value) {
    let text = v.to_string();
    for s in SECRETS {
        assert!(!text.contains(s), "{what} holds {s}: {text}");
    }
}

#[tokio::test]
async fn no_document_that_is_sent_holds_a_tables_rules() {
    let t = ruled().await;
    t.e.forbidden.lock().unwrap().insert(t.f.viewer);
    for tok in [&t.f.viewer_tok, &t.f.owner_tok] {
        let (s, v) = call(&t, "GET", "", tok, None).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        clean("the workbook", &v);
        let version = v["version"].as_i64().unwrap();
        let (s, v) = call(&t, "GET", &format!("/versions/{version}"), tok, None).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        clean("a version", &v);
    }
    let copy = json!({ "name": "copy" });
    let (s, v) = call(&t, "POST", "/duplicate", &t.f.owner_tok, Some(copy)).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    clean("a copy", &v);
    // The headers: the author's has the rule, the refused viewer's has nothing of it.
    let (v, _) = t.open(&t.f.owner_tok, "data").await;
    assert_eq!(v["objects"][0]["cond_formats"][0]["id"], "cf_pay");
    let (v, _) = t.open(&t.f.viewer_tok, "data").await;
    assert_eq!(v["objects"][0]["error"], "source_forbidden");
    clean("a refused header", &v);
}

#[tokio::test]
async fn a_save_without_the_rules_keeps_them() {
    let t = ruled().await;
    let (_, v) = call(&t, "GET", "", &t.f.owner_tok, None).await;
    let rev = t.rev().await.to_string();
    let mut doc = v["doc"].clone();
    let sheet = doc["tabs"]
        .as_array()
        .unwrap()
        .iter()
        .position(|s| s["key"] == "data");
    let object = &mut doc["tabs"][sheet.unwrap()]["objects"][0];
    object["name"] = json!("Renamed");
    let mut object = object.clone();
    let path = format!("/{}", t.wb);
    let headers = [("If-Match", rev.as_str())];
    let body = json!({ "doc": doc });
    let (s, _, v) =
        t.f.call_with("PUT", &path, &t.f.owner_tok, &headers, Some(body))
            .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    clean("a saved workbook", &v);
    assert_eq!(stored(&t).await, ["cf_pay"]);

    // The same for the table as an op, and for undoing that.
    object["name"] = json!("Again");
    let ops = json!([{ "op": "object_update", "object": object }]);
    let v = t.ops(&t.f.owner_tok, "data", None, ops).await.ok();
    clean("the answer to an op", &v);
    assert_eq!(stored(&t).await, ["cf_pay"]);
    t.ops(&t.f.owner_tok, "data", None, v["inverse"].clone())
        .await
        .ok();
    assert_eq!(stored(&t).await, ["cf_pay"]);

    // Rules sent on purpose replace them, and undo brings the old ones back.
    object["cond_formats"] = json!([on_amount("other", "1")]);
    let ops = json!([{ "op": "object_update", "object": object }]);
    let v = t.ops(&t.f.owner_tok, "data", None, ops).await.ok();
    assert_eq!(stored(&t).await, ["other"]);
    t.ops(&t.f.owner_tok, "data", None, v["inverse"].clone())
        .await
        .ok();
    assert_eq!(stored(&t).await, ["cf_pay"]);
}

#[tokio::test]
async fn an_editor_refused_the_source_neither_changes_nor_learns_a_rule() {
    let t = ruled().await;
    let tok = &t.f.editor_tok;
    t.e.forbidden.lock().unwrap().insert(t.f.editor);
    let mut whole = table("t1", "Orders", 0, 0, t.f.table_source("orders"));
    whole["cond_formats"] = json!([on_amount("x", "1")]);
    for op in [
        cond(
            "cond_insert",
            json!({ "rule": on_amount("x", "1"), "at": 0 }),
        ),
        cond("cond_update", json!({ "rule": on_amount("cf_pay", "1") })),
        cond("cond_delete", json!({ "id": "cf_pay" })),
        cond("cond_move", json!({ "id": "cf_pay", "to": 0 })),
        json!({ "op": "object_update", "object": whole }),
    ] {
        let r = t.ops(tok, "data", None, json!([op])).await;
        assert_eq!(
            (r.0, &r.1["code"]),
            (StatusCode::FORBIDDEN, &json!("source_forbidden")),
            "{op}"
        );
        clean("a refusal", &r.1);
    }
    assert_eq!(stored(&t).await, ["cf_pay"]);
    // They may still move or delete the table; the undo step does not tell them the rule.
    let v = t
        .ops(
            tok,
            "data",
            None,
            json!([{ "op": "object_move", "id": "t1", "anchor": { "r": 2, "c": 0 } }]),
        )
        .await;
    clean("a move", &v.ok());
    let v = t
        .ops(
            tok,
            "data",
            None,
            json!([{ "op": "object_delete", "id": "t1" }]),
        )
        .await
        .ok();
    assert_eq!(v["inverse"][0]["op"], "object_insert");
    clean("the undo of a delete", &v);
}

#[tokio::test]
async fn deleting_a_table_and_undoing_it_keeps_the_rules_for_who_can_read_it() {
    let t = ruled().await;
    let del = json!([{ "op": "object_delete", "id": "t1" }]);
    let v = t.ops(&t.f.owner_tok, "data", None, del).await.ok();
    let v = t
        .ops(&t.f.owner_tok, "data", None, v["inverse"].clone())
        .await;
    v.ok();
    assert_eq!(stored(&t).await, ["cf_pay"]);
}

#[tokio::test]
async fn a_tables_rules_live_in_the_table_and_undo_exactly() {
    let t = ruled().await;
    let start = stored_rules(&t).await;
    t.f.drain_audit().await;
    let mut wide = on_amount("b", "1");
    wide["target"]["columns"] = json!(["region", "amount"]);
    let ops = json!([
        cond("cond_insert", json!({ "rule": wide, "at": 1 })),
        cond("cond_move", json!({ "id": "b", "to": 0 })),
        cond("cond_update", json!({ "rule": on_amount("cf_pay", "2") })),
    ]);
    let v = t.ops(&t.f.owner_tok, "data", None, ops).await.ok();
    assert!(
        v.get("cond_formats").is_none(),
        "the sheet's own list did not change"
    );
    let rules = &v["objects"][0]["objects"][0]["cond_formats"];
    assert_eq!(
        (&rules[0]["id"], &rules[1]["when"]["a"]),
        (&json!("b"), &json!("2"))
    );
    let events = t.f.drain_audit().await;
    let detail = common::sheet_mutation(&events, "sheet.update", t.wb).expect("audited");
    assert_eq!(detail["cond_rules"], 3);
    assert!(!detail.to_string().contains("amount"), "{detail}");
    t.ops(&t.f.owner_tok, "data", None, v["inverse"].clone())
        .await
        .ok();
    assert_eq!(stored_rules(&t).await, start);

    // A table sent as a whole has its rules checked.
    let mut whole = table("t1", "Orders", 0, 0, t.f.table_source("orders"));
    let mut wrong = on_amount("a", "1");
    wrong["when"] = json!({ "kind": "formula", "formula": "=A1>1" });
    whole["cond_formats"] = json!([wrong]);
    let ops = json!([{ "op": "object_update", "object": whole }]);
    let r = t.ops(&t.f.owner_tok, "data", None, ops).await;
    assert_eq!(r.0, StatusCode::BAD_REQUEST, "{}", r.1);
    assert_eq!(stored_rules(&t).await, start);
}

/// The document as it is sent, with `t1` changed by `f`, saved by `tok` in workbook `id`.
async fn put_table(t: &T, id: &str, tok: &str, f: impl Fn(&mut Value)) -> (StatusCode, Value) {
    let path = format!("/{id}");
    let (s, v) = t.f.call("GET", &path, tok, None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let mut doc = v["doc"].clone();
    let sheets = doc["tabs"].as_array_mut().unwrap();
    let sheet = sheets.iter_mut().find(|s| s["key"] == "data").unwrap();
    f(&mut sheet["objects"][0]);
    let rev: i64 = sqlx::query_scalar("SELECT rev FROM sheets.workbooks WHERE id = $1::uuid")
        .bind(id)
        .fetch_one(&t.f.db.pool)
        .await
        .unwrap();
    let rev = rev.to_string();
    let headers = [("If-Match", rev.as_str())];
    let body = json!({ "doc": doc });
    let (s, _, v) = t.f.call_with("PUT", &path, tok, &headers, Some(body)).await;
    (s, v)
}

/// Every way to point a table at a source one can read, from one that is refused.
#[tokio::test]
async fn a_table_pointed_elsewhere_does_not_take_its_rules_to_who_was_refused_them() {
    for way in ["put", "op", "copy"] {
        let t = ruled().await;
        let tok = &t.f.editor_tok;
        let refuse = (t.f.editor, "orders".to_string());
        t.e.refused.lock().unwrap().insert(refuse);
        let mine = |o: &mut Value| o["source"]["table"] = json!("mine");
        let mut id = t.wb.to_string();
        if way == "copy" {
            let (s, v) = call(&t, "POST", "/duplicate", tok, Some(json!({ "name": "c" }))).await;
            assert_eq!(s, StatusCode::CREATED, "{v}");
            id = v["id"].as_str().unwrap().into();
        }
        let v = if way == "op" {
            let mut o = table("t1", "Orders", 0, 0, t.f.table_source("orders"));
            mine(&mut o);
            let ops = json!([{ "op": "object_update", "object": o }]);
            t.ops(tok, "data", None, ops).await.ok()
        } else {
            let (s, v) = put_table(&t, &id, tok, mine).await;
            assert_eq!(s, StatusCode::OK, "{way}: {v}");
            v
        };
        clean(way, &v);
        let open = format!("/{id}/tabs/data/open");
        let (s, v) = t.f.call("POST", &open, tok, Some(json!({}))).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert!(v["objects"][0]["error"].is_null(), "{way}: {v}");
        clean(way, &v);
        if way != "copy" {
            assert!(stored(&t).await.is_empty(), "{way}");
        }
    }
    // Who can read the old source keeps the rules.
    let t = ruled().await;
    let mine = |o: &mut Value| o["source"]["table"] = json!("mine");
    let (s, v) = put_table(&t, &t.wb.to_string(), &t.f.owner_tok, mine).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(stored(&t).await, ["cf_pay"]);
}

#[tokio::test]
async fn a_refused_editor_cannot_replace_rules_by_saving_the_document() {
    let t = ruled().await;
    let id = t.wb.to_string();
    t.e.forbidden.lock().unwrap().insert(t.f.editor);
    // Not even with a right guess, which the answer would confirm.
    for rule in [on_amount("x", "1"), on_amount("cf_pay", "48151623")] {
        let set = |o: &mut Value| o["cond_formats"] = json!([rule]);
        let (s, v) = put_table(&t, &id, &t.f.editor_tok, set).await;
        assert_eq!(
            (s, &v["code"]),
            (StatusCode::FORBIDDEN, &json!("source_forbidden"))
        );
        clean("a refusal", &v);
    }
    assert_eq!(stored(&t).await, ["cf_pay"]);
    // Anything else of the table is still theirs to change.
    let rename = |o: &mut Value| o["name"] = json!("Renamed");
    let (s, v) = put_table(&t, &id, &t.f.editor_tok, rename).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(stored(&t).await, ["cf_pay"]);
    let set = |o: &mut Value| o["cond_formats"] = json!([on_amount("x", "1")]);
    let (s, v) = put_table(&t, &id, &t.f.owner_tok, set).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(stored(&t).await, ["x"]);
}

/// Plan "Security": where people edit together too, a writer refused the source is told so before
/// anything about what others changed since their base.
#[tokio::test]
async fn a_refused_source_answers_before_the_transform() {
    let t = T::with(vec![], vec![], |st| st.sheets.coedit_ready = true).await;
    let on = Some(json!({ "coedit": "on" }));
    let (s, v) = t.f.call("PUT", "/settings", &t.f.admin_tok, on).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let path = format!("/{}/tabs/data/cells", t.wb);
    let write = |tok: &str, base: i64, op: Value| {
        let (f, path, tok) = (&t.f, path.clone(), tok.to_string());
        async move {
            let id = Uuid::new_v4().to_string();
            let body = json!({ "ops": [op], "base_rev": base, "client": Uuid::new_v4() });
            let headers = [("x-egret-sheet-write", id.as_str())];
            let (s, _, v) = f.call_with("POST", &path, &tok, &headers, Some(body)).await;
            (s, v)
        }
    };
    let base = t.rev().await;
    let add = cond(
        "cond_insert",
        json!({ "rule": on_amount("cf_pay", "48151623"), "at": 0 }),
    );
    let (s, v) = write(&t.f.owner_tok, base, add).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let change = |a: &str| cond("cond_update", json!({ "rule": on_amount("cf_pay", a) }));
    let (s, v) = write(&t.f.owner_tok, base + 1, change("2")).await;
    assert_eq!(s, StatusCode::OK, "{v}");

    // On the old rev the rule was changed since: the owner is told that, a refused editor is not.
    t.e.forbidden.lock().unwrap().insert(t.f.editor);
    let (s, v) = write(&t.f.editor_tok, base + 1, change("3")).await;
    assert_eq!(
        (s, &v["code"]),
        (StatusCode::FORBIDDEN, &json!("source_forbidden")),
        "{v}"
    );
    clean("a refusal", &v);
    let (s, v) = write(&t.f.owner_tok, base + 1, change("3")).await;
    assert_eq!(
        (s, &v["code"]),
        (StatusCode::CONFLICT, &json!("op_rejected")),
        "{v}"
    );
}
