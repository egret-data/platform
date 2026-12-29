//! Co-editing T7 — a write that reads a source (`extract`, `extract_update`, `explode`) reads it
//! before it takes the workbook's write lane, so nobody waits for the warehouse.

mod g6_common;

use std::sync::Arc;
use std::time::Duration;

use g6_common::*;
use serde_json::{json, Value};
use tokio::sync::Notify;
use uuid::Uuid;

const SOON: Duration = Duration::from_secs(8);

/// A co-edited workbook with a table on `s1` and an empty sheet `s2`.
async fn bench() -> (F, Case) {
    let mut f = fixture().await;
    f.st.sheets.coedit_ready = true;
    f.st.sheets.doc_schema = 2;
    f.app = egret_sheets::sheets_app(f.st.clone());
    f.engine.set(vec![col("n", "bigint")], vec![vec![json!(1)]]);
    let c = f.case(vec![f.table("orders", "Orders")]).await.at(20, 5);
    f.setting("coedit", json!("on")).await;
    let second = json!({ "op": "tab_insert", "key": "s7", "name": "Two", "index": 1 });
    let base = f.rev(c.wb).await;
    write(&f, &c, "s1", base, second).await.ok();
    (f, c)
}

async fn write_as(f: &F, c: &Case, id: Uuid, tab: &str, base: i64, ops: Value) -> R {
    let id = id.to_string();
    f.call_with(
        "POST",
        &format!("/{}/tabs/{tab}/cells", c.wb),
        &f.a_tok,
        &[("x-egret-sheet-write", id.as_str())],
        Some(json!({ "ops": ops, "base_rev": base, "client": Uuid::new_v4() })),
    )
    .await
}

async fn write(f: &F, c: &Case, tab: &str, base: i64, op: Value) -> R {
    write_as(f, c, Uuid::new_v4(), tab, base, json!([op])).await
}

async fn extract_op(f: &F, c: &Case) -> Value {
    let session = f.session(c, &f.a_tok).await;
    let p = f.preview(c, &session, &f.a_tok).await.ok();
    f.accepted(c, &session, &p)
}

fn typed() -> Value {
    json!({ "op": "set", "r": 40, "c": 0, "input": "x" })
}

fn hold(f: &F) -> (Arc<Notify>, Arc<Notify>) {
    let gates = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    *f.engine.hold.lock().unwrap() = Some(gates.clone());
    gates
}

/// Sends `op` and, while its source read is held, types on `tab`; the typing must not wait.
async fn typing_during(f: &F, c: &Case, op: Value, tab: &str) -> R {
    during(f, c, op, tab, typed()).await
}

/// Sends `op` and, while its source read is held, makes the write `other` on `tab`.
async fn during(f: &F, c: &Case, op: Value, tab: &str, other: Value) -> R {
    let base = f.rev(c.wb).await;
    let (entered, release) = hold(f);
    let (read, ()) = tokio::join!(write(f, c, "s1", base, op), async {
        entered.notified().await;
        tokio::time::timeout(SOON, write(f, c, tab, base, other))
            .await
            .expect("a one-cell write waits for the source read")
            .ok();
        release.notify_one();
    });
    read
}

fn target(op: &Value) -> (u64, u64) {
    (
        op["at"]["r"].as_u64().unwrap(),
        op["at"]["c"].as_u64().unwrap(),
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn typing_does_not_wait_for_an_extracts_source() {
    let (f, c) = bench().await;
    let op = extract_op(&f, &c).await;
    let reads = f.engine.reads().len();
    typing_during(&f, &c, op, "s7").await.ok();
    assert_eq!(f.engine.reads().len(), reads + 1);
    assert_eq!(f.inputs(c.wb, "s1").await.len(), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn typing_does_not_wait_for_an_explode() {
    let (f, c) = bench().await;
    let c = c.explode();
    let op = extract_op(&f, &c).await;
    typing_during(&f, &c, op, "s7").await.ok();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn typing_does_not_wait_for_an_extract_update() {
    let (f, c) = bench().await;
    let session = f.session(&c, &f.a_tok).await;
    let p = f.preview(&c, &session, &f.a_tok).await.ok();
    let mut op = f.accepted(&c, &session, &p);
    op["link"] = json!(true);
    let base = f.rev(c.wb).await;
    let made = write(&f, &c, "s1", base, op).await.ok();
    let id = made["extracts"][0]["id"].clone();
    let session = f.session(&c, &f.a_tok).await;
    let body = json!({ "object": "", "source_session": session, "mode": "update",
                       "at": null, "header": false, "extract_id": id });
    let path = format!("/{}/tabs/{}/extract/preview", c.wb, c.tab);
    let p = f.call("POST", &path, &f.a_tok, Some(body)).await.ok();
    let update = json!({ "op": "extract_update", "id": id, "source_session": session,
                         "review": p["review"], "skip_columns": p["masked"],
                         "accept_unknown": p["unknown"] });
    typing_during(&f, &c, update, "s7").await.ok();
}

/// What changes at the target while the source is read is found inside the lane.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_extract_whose_target_was_typed_in_while_it_read_is_reviewed_again() {
    let (f, c) = bench().await;
    let op = extract_op(&f, &c).await;
    let (r, col) = target(&op);
    let other = json!({ "op": "set", "r": r, "c": col, "input": "x" });
    let read = during(&f, &c, op, "s1", other).await;
    assert_eq!((read.status, read.code()), (409, "extract_review_changed"));
    assert_eq!(f.inputs(c.wb, "s1").await, [(r, col, "x".to_string())]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn typing_away_from_the_target_does_not_refuse_an_extract() {
    let (f, c) = bench().await;
    let op = extract_op(&f, &c).await;
    typing_during(&f, &c, op, "s1").await.ok();
    assert_eq!(f.inputs(c.wb, "s1").await.len(), 3);
}

/// The same for what was typed before the request arrived, after the rev it was made on.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn typing_away_from_the_target_before_the_extract_arrives_does_not_refuse_it() {
    let (f, c) = bench().await;
    let op = extract_op(&f, &c).await;
    let base = f.rev(c.wb).await;
    write(&f, &c, "s1", base, typed()).await.ok();
    write(&f, &c, "s1", base, op).await.ok();
    assert_eq!(f.inputs(c.wb, "s1").await.len(), 3);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rows_inserted_below_the_target_do_not_refuse_an_extract() {
    let (f, c) = bench().await;
    let op = extract_op(&f, &c).await;
    let below = json!({ "op": "insert_rows", "at": 40, "count": 1 });
    during(&f, &c, op, "s1", below).await.ok();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rows_inserted_above_the_target_refuse_an_extract() {
    let (f, c) = bench().await;
    let op = extract_op(&f, &c).await;
    let above = json!({ "op": "insert_rows", "at": 0, "count": 1 });
    let read = during(&f, &c, op, "s1", above).await;
    assert_eq!((read.status, read.code()), (409, "extract_review_changed"));
}

/// The test holds the lane itself: what answers now took no lane.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_or_refused_source_answers_before_the_lane() {
    let (f, c) = bench().await;
    let op = extract_op(&f, &c).await;
    let base = f.rev(c.wb).await;
    let _lane = f.st.sheets.lanes.enter(c.wb).await;
    f.engine.forbidden.lock().unwrap().insert(f.a);
    let refused = tokio::time::timeout(SOON, write(&f, &c, "s1", base, op))
        .await
        .expect("a refused source waits for the lane");
    assert_eq!(refused.status, 403, "{}", refused.code());
    assert_eq!(f.rev(c.wb).await, base);
}

/// The answer to a write made before is its log row: nothing is read again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_retried_extract_reads_nothing() {
    let (f, c) = bench().await;
    let op = extract_op(&f, &c).await;
    let base = f.rev(c.wb).await;
    let id = Uuid::new_v4();
    let first = write_as(&f, &c, id, "s1", base, json!([op])).await.ok();
    let calls = f.engine.calls();
    let again = write_as(&f, &c, id, "s1", base, json!([op])).await.ok();
    assert_eq!(again["rev"], first["rev"]);
    assert_eq!(f.engine.calls(), calls);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_read_is_alone_in_a_co_edited_write_too() {
    let (f, c) = bench().await;
    let op = extract_op(&f, &c).await;
    let base = f.rev(c.wb).await;
    let r = write_as(&f, &c, Uuid::new_v4(), "s1", base, json!([typed(), op])).await;
    assert_eq!((r.status, r.code()), (400, "extract_not_alone"));
    assert_eq!(f.rev(c.wb).await, base);
}

/// The right to write is asked again once the lane is theirs.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_writer_who_lost_the_right_while_waiting_for_the_lane_writes_nothing() {
    let (f, c) = bench().await;
    let base = f.rev(c.wb).await;
    let lane = f.st.sheets.lanes.enter(c.wb).await;
    let (refused, ()) = tokio::join!(write(&f, &c, "s1", base, typed()), async {
        tokio::time::sleep(Duration::from_millis(1500)).await;
        sqlx::query("DELETE FROM access_grants WHERE principal_id = $1")
            .bind(f.a)
            .execute(&f.db.pool)
            .await
            .unwrap();
        drop(lane);
    });
    assert_eq!(refused.status, 403, "{}", refused.code());
    assert_eq!(f.rev(c.wb).await, base);
}
