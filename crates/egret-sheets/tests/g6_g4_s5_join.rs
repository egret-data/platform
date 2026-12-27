//! Where extracts (G6), pivots in cells (G4) and comments (S5) meet, over the real routes.
//! DB-gated on `egret_test`.

mod g6_common;

use g6_common::*;
use serde_json::{json, Value};

/// A workbook with `orders` at A1:C4 and its pivot at `at`, calculated for A, and A's session of
/// the sheet.
async fn book(f: &F, at: (u32, u32)) -> (Case, Value) {
    let objects = vec![f.table("orders", "Orders"), f.pivot(at.0, at.1)];
    let c = f.case(objects).await;
    let s = sheet_session(f, &c, &f.a_tok).await;
    let v = run(f, &c, &s, &f.a_tok).await;
    assert_eq!(state(&v["objects"]), "ok", "{v}");
    (c, s)
}

async fn sheet_session(f: &F, c: &Case, tok: &str) -> Value {
    let path = format!("/{}/tabs/s1/open", c.wb);
    f.call("POST", &path, tok, None).await.ok()["session"].clone()
}

async fn run(f: &F, c: &Case, session: &Value, tok: &str) -> Value {
    let path = format!("/{}/tabs/s1/pivots/run", c.wb);
    let body = json!({ "session": session, "pivots": [] });
    f.call("POST", &path, tok, Some(body)).await.ok()
}

fn header(objects: &Value) -> Value {
    let all = objects.as_array().expect("headers");
    let p = all.iter().find(|o| o["id"] == "p1");
    p.expect("the pivot's header").clone()
}

/// How the pivot stands: `ok`, `pending`, `blocked`, …
fn state(objects: &Value) -> Value {
    header(objects)["pivot"]["state"].clone()
}

/// Ops by A in the sheet's session, as the app sends them.
async fn send(f: &F, c: &Case, session: &Value, ops: Value) -> Value {
    let rev = f.rev(c.wb).await.to_string();
    let path = format!("/{}/tabs/s1/cells", c.wb);
    let body = json!({ "session": session, "ops": ops });
    f.call_with("POST", &path, &f.a_tok, &[("if-match", &rev)], Some(body))
        .await
        .ok()
}

async fn linked_op(f: &F, c: &Case) -> Value {
    let session = f.session(c, &f.a_tok).await;
    let p = f.preview(c, &session, &f.a_tok).await.ok();
    let mut op = f.accepted(c, &session, &p);
    op["link"] = json!(true);
    op
}

/// The stored inputs, without what a pivot shows.
async fn stored(f: &F, c: &Case) -> Value {
    f.get(c.wb).await["tabs"][0]["content"].clone()
}

/// A pivot takes the cells the person sees it take, not its first cell alone: the preview says so
/// and the write is refused.
#[tokio::test]
async fn an_extract_over_the_output_of_a_pivot_is_refused() {
    let f = fixture().await;
    // The pivot shows in F21:G24.
    let (c, _) = book(&f, (20, 5)).await;
    let before = f.state(c.wb).await;
    let takes = json!({ "r0": 20, "c0": 5, "r1": 23, "c1": 6 });
    // Over its first cell, and only over the last cell it shows.
    for (r, col) in [(18, 4), (23, 6)] {
        let c = c.clone().at(r, col);
        let session = f.session(&c, &f.a_tok).await;
        let p = f.preview(&c, &session, &f.a_tok).await.ok();
        assert_eq!(
            p["blocked_by"],
            json!({ "kind": "object", "range": takes, "name": "Pivot" }),
            "at {r}, {col}"
        );
        let op = f.accepted(&c, &session, &p);
        let r = f.ops(c.wb, "s1", &f.a_tok, json!([op])).await;
        r.is(409, "extract_target_not_empty");
        assert_eq!(r.body["details"]["range"], takes);
    }
    assert_eq!(f.state(c.wb).await, before);
}

/// Beside the pivot an extract fits, the pivot stays as it is, and undo leaves the sheet as it
/// was. The table the pivot reads cannot explode, which the preview tells.
#[tokio::test]
async fn an_extract_beside_a_pivot_and_its_undo_leave_the_pivot() {
    let f = fixture().await;
    let (c, s) = book(&f, (20, 5)).await;
    let c = c.at(18, 7);
    let before = stored(&f, &c).await;
    let op = linked_op(&f, &c).await;
    let done = send(&f, &c, &s, json!([op])).await;
    assert_eq!(done["extracts"][0]["range"]["c0"], 7);
    assert_eq!(state(&done["headers"]), "ok");
    let undone = send(&f, &c, &s, done["inverse"].clone()).await;
    assert_eq!(state(&undone["headers"]), "ok");
    let empty = stored(&f, &c).await;
    send(&f, &c, &s, undone["inverse"].clone()).await;
    let r = send(&f, &c, &s, done["inverse"].clone()).await;
    assert_eq!(r["extracts"], Value::Null);
    assert_eq!(stored(&f, &c).await, empty);
    assert!(before.is_null() || before == empty);

    let explode = c.clone().explode();
    let session = f.session(&explode, &f.a_tok).await;
    let p = f.preview(&explode, &session, &f.a_tok).await.ok();
    assert_eq!(p["used_by"], json!(["Pivot"]));
    let op = f.accepted(&explode, &session, &p);
    let before = f.state(c.wb).await;
    let r = f.ops(c.wb, "s1", &f.a_tok, json!([op])).await;
    r.is(400, "invalid_input");
    assert_eq!(r.body["error"], "invalid input: Pivot uses this tab");
    assert_eq!(f.state(c.wb).await, before);
}

/// A pivot goes, an extract takes its place, and undo of both, one by one or in one request,
/// brings the same sheet back.
#[tokio::test]
async fn undo_across_a_deleted_pivot_and_an_extract_in_its_place() {
    let f = fixture().await;
    let (c, s) = book(&f, (20, 5)).await;
    let c = c.at(20, 5);
    let before = f.state(c.wb).await.1;
    let delete = json!([{ "op": "object_delete", "id": "p1" }]);
    let gone = send(&f, &c, &s, delete.clone()).await;
    let op = linked_op(&f, &c).await;
    let done = send(&f, &c, &s, json!([op])).await;
    assert_eq!(done["extracts"].as_array().unwrap().len(), 1);
    // The pivot cannot come back over the block.
    let rev = f.rev(c.wb).await;
    let r = f.ops(c.wb, "s1", &f.a_tok, gone["inverse"].clone()).await;
    r.is(409, "object_overlap");
    assert_eq!(f.rev(c.wb).await, rev);
    let mut both = done["inverse"].as_array().unwrap().clone();
    both.extend(gone["inverse"].as_array().unwrap().iter().cloned());
    let undone = send(&f, &c, &s, json!(both)).await;
    // A pivot that comes back is calculated by the next run, as after any undo of a delete.
    assert_eq!(state(&run(&f, &c, &s, &f.a_tok).await["objects"]), "ok");
    assert_eq!(undone["extracts"], Value::Null);
    let after = f.state(c.wb).await.1;
    assert_eq!(after["tabs"][0]["objects"], before["tabs"][0]["objects"]);
    // And back again: the link returns with the block.
    let redone = send(&f, &c, &s, undone["inverse"].clone()).await;
    assert_eq!(redone["extracts"], done["extracts"]);
}

/// Values copied out of a pivot into a linked block are cells like any other: the block keeps its
/// link, undo puts the extract's values back, and an update replaces them.
#[tokio::test]
async fn a_copy_from_a_pivot_into_an_extract_block() {
    let f = fixture().await;
    let (c, s) = book(&f, (20, 5)).await;
    let op = linked_op(&f, &c).await;
    let link = send(&f, &c, &s, json!([op])).await["extracts"][0].clone();
    let full = stored(&f, &c).await;
    f.audited().await;
    let src = json!({ "tab": "s1", "range": { "r0": 21, "c0": 5, "r1": 22, "c1": 6 } });
    let copy = json!([{ "op": "copy", "src": src, "mode": "values",
                        "dst": { "r0": 1, "c0": 5, "r1": 2, "c1": 6 } }]);
    let done = send(&f, &c, &s, copy).await;
    assert_eq!(done["extracts"], json!([link]));
    let cells = f.inputs(c.wb, "s1").await;
    let input = |r: u64, col: u64| {
        let x = cells.iter().find(|x| x.0 == r && x.1 == col);
        x.map(|x| x.2.clone()).unwrap_or_default()
    };
    // North is 1 + 2, south the rest of 21.
    assert_eq!((input(1, 5), input(1, 6)), ("north".into(), "3".into()));
    assert_eq!((input(2, 5), input(2, 6)), ("south".into(), "18".into()));
    let audit = f.audited().await;
    let paste = audit.iter().find(|a| a.0 == "sheet.paste");
    let paste = paste.unwrap_or_else(|| panic!("no paste in {audit:?}"));
    assert_eq!(paste.1["from_data_tab"], "p1");
    send(&f, &c, &s, done["inverse"].clone()).await;
    assert_eq!(stored(&f, &c).await, full);

    send(&f, &c, &s, done["inverse"].clone()).await;
    let session = f.session(&c, &f.a_tok).await;
    let body = json!({ "object": "", "source_session": session, "mode": "update", "at": null,
                       "header": false, "extract_id": link["id"] });
    let path = format!("/{}/tabs/s1/extract/preview", c.wb);
    let p = f.call("POST", &path, &f.a_tok, Some(body)).await.ok();
    assert_eq!(p["blocked_by"], Value::Null, "the pivot is not in its way");
    let op = json!({ "op": "extract_update", "id": link["id"], "source_session": session,
                     "review": p["review"], "skip_columns": p["masked"],
                     "accept_unknown": p["unknown"] });
    let r = send(&f, &c, &s, json!([op])).await;
    assert_eq!(state(&r["headers"]), "ok");
    assert_eq!(
        f.inputs(c.wb, "s1")
            .await
            .iter()
            .filter(|x| x.0 < 7)
            .count(),
        21
    );
}

/// A block with the paste of table data turned off takes no values of a pivot either.
#[tokio::test]
async fn a_copy_from_a_pivot_into_a_block_obeys_the_paste_setting() {
    let f = fixture().await;
    let (c, _) = book(&f, (20, 5)).await;
    f.setting("paste_from_data", json!("block")).await;
    let before = f.state(c.wb).await;
    let src = json!({ "tab": "s1", "range": { "r0": 21, "c0": 5, "r1": 22, "c1": 6 } });
    let copy = json!([{ "op": "copy", "src": src, "mode": "values",
                        "dst": { "r0": 1, "c0": 5, "r1": 2, "c1": 6 } }]);
    let r = f.ops(c.wb, "s1", &f.a_tok, copy).await;
    r.is(403, "paste_blocked");
    assert_eq!(f.state(c.wb).await, before);
}

/// The place of a thread: its tab, row, column and why it is off the sheet.
type Place = (String, Option<i32>, Option<i32>, Option<String>);

async fn thread(f: &F, c: &Case, r: u32, col: u32) -> uuid::Uuid {
    let rev = f.rev(c.wb).await;
    let body = json!({ "rev": rev, "body": "hm", "mentions": [],
                       "anchor": { "kind": "cell", "tab": "s1", "r": r, "c": col } });
    let path = format!("/{}/comments", c.wb);
    let v = f.call("POST", &path, &f.a_tok, Some(body)).await;
    assert_eq!(v.status, 201, "{}", v.body);
    v.body["id"].as_str().unwrap().parse().unwrap()
}

async fn place(f: &F, thread: uuid::Uuid) -> Place {
    sqlx::query_as("SELECT tab, r, c, detached FROM sheets.comment_threads WHERE id = $1")
        .bind(thread)
        .fetch_one(&f.db.pool)
        .await
        .unwrap()
}

/// Comments on cells that an extract or a pivot covers stay on their cells through the write,
/// lines inserted above, and the undo of all of it.
#[tokio::test]
async fn comments_under_an_extract_and_under_a_pivot_stay_on_their_cells() {
    let f = fixture().await;
    let (c, s) = book(&f, (20, 5)).await;
    let in_block = thread(&f, &c, 2, 6).await;
    let in_pivot = thread(&f, &c, 22, 6).await;
    let at = |r: i32, c: i32| -> Place { ("s1".into(), Some(r), Some(c), None) };
    let op = linked_op(&f, &c).await;
    let done = send(&f, &c, &s, json!([op])).await;
    assert_eq!(place(&f, in_block).await, at(2, 6));
    assert_eq!(place(&f, in_pivot).await, at(22, 6));
    let insert = json!([{ "op": "insert_rows", "at": 10, "count": 2 }]);
    let moved = send(&f, &c, &s, insert).await;
    assert_eq!(place(&f, in_block).await, at(2, 6));
    assert_eq!(place(&f, in_pivot).await, at(24, 6));
    assert_eq!(
        header(&moved["headers"])["anchor"],
        json!({ "r": 22, "c": 5 })
    );
    send(&f, &c, &s, moved["inverse"].clone()).await;
    send(&f, &c, &s, done["inverse"].clone()).await;
    assert_eq!(place(&f, in_block).await, at(2, 6));
    assert_eq!(place(&f, in_pivot).await, at(22, 6));
}
