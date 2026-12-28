//! G5 T2 over the real routes: a chart that sizes with its lines beside a table, a pivot, a
//! linked extract and comments, all in one request, undone and done again (plan
//! 2026-12-25-r5-sheets-g5-floating-charts-plan.md). DB-gated on `egret_test`.

mod g6_common;

use g6_common::*;
use serde_json::{json, Value};
use uuid::Uuid;

/// The chart `a` at E3, 480 × 300: over the columns E to H and the rows 3 to 17.
fn chart() -> Value {
    json!({ "type": "chart", "id": "a", "name": "Revenue", "anchor": { "r": 2, "c": 4 },
        "px": { "w": 480, "h": 300 },
        "viz": { "source": { "tab": "orders" }, "viz_type": "bar", "filters": [],
                 "params": { "version": 2, "settings": {}, "spec": {
                     "metrics": [], "dimensions": [], "columns": [], "filters": [], "orderby": [],
                     "row_limit": 1000, "rollup_groups": [], "temporal_units": {} } } } })
}

/// `orders` at A1:C4, its pivot shown in F21:G24, a linked extract of it from F2, the chart over
/// part of that, and the session A has the sheet open with.
async fn book(f: &F) -> (Case, Value) {
    let objects = vec![f.table("orders", "Orders"), f.pivot(20, 5), chart()];
    let c = f.case(objects).await.at(1, 5);
    let path = |what: &str| format!("/{}/tabs/s1/{what}", c.wb);
    let (open, run) = (path("open"), path("pivots/run"));
    let opened = f.call("POST", &open, &f.a_tok, None).await.ok();
    let s = opened["session"].clone();
    let body = json!({ "session": s, "pivots": [] });
    f.call("POST", &run, &f.a_tok, Some(body)).await.ok();
    let session = f.session(&c, &f.a_tok).await;
    let p = f.preview(&c, &session, &f.a_tok).await.ok();
    let mut op = f.accepted(&c, &session, &p);
    op["link"] = json!(true);
    send(f, &c, &s, json!([op])).await;
    (c, s)
}

async fn try_send(f: &F, c: &Case, session: &Value, ops: Value) -> R {
    let rev = f.rev(c.wb).await.to_string();
    let path = format!("/{}/tabs/s1/cells", c.wb);
    let body = json!({ "session": session, "ops": ops });
    f.call_with("POST", &path, &f.a_tok, &[("if-match", &rev)], Some(body))
        .await
}

async fn send(f: &F, c: &Case, session: &Value, ops: Value) -> Value {
    try_send(f, c, session, ops).await.ok()
}

async fn thread(f: &F, c: &Case, r: u32, col: u32) -> Uuid {
    let rev = f.rev(c.wb).await;
    let body = json!({ "rev": rev, "body": "hm", "mentions": [],
                       "anchor": { "kind": "cell", "tab": "s1", "r": r, "c": col } });
    let path = format!("/{}/comments", c.wb);
    let v = f.call("POST", &path, &f.a_tok, Some(body)).await;
    assert_eq!(v.status, 201, "{}", v.body);
    v.body["id"].as_str().unwrap().parse().unwrap()
}

type Place = (Option<i32>, Option<i32>, Option<String>);

async fn place(f: &F, thread: Uuid) -> Place {
    sqlx::query_as("SELECT r, c, detached FROM sheets.comment_threads WHERE id = $1")
        .bind(thread)
        .fetch_one(&f.db.pool)
        .await
        .unwrap()
}

/// [r, c, w, h] of the chart and [r, c] of the pivot and the table, as stored.
async fn places(f: &F, c: &Case) -> Value {
    let doc = f.get(c.wb).await;
    let list = doc["tabs"][0]["objects"].as_array().unwrap().clone();
    let o = |id: &str| list.iter().find(|o| o["id"] == id).unwrap();
    let at = |id: &str| json!([o(id)["anchor"]["r"], o(id)["anchor"]["c"]]);
    let px = &o("a")["px"];
    json!({ "chart": [at("a"), px["w"], px["h"]], "pivot": at("p1"), "table": at("orders") })
}

#[tokio::test]
async fn lines_through_a_chart_a_link_and_comments_in_one_request() {
    let f = fixture().await;
    let (c, s) = book(&f).await;
    let under = thread(&f, &c, 10, 6).await;
    let deleted = thread(&f, &c, 11, 1).await;
    let in_pivot = thread(&f, &c, 22, 6).await;
    let all = async || {
        (
            f.get(c.wb).await,
            place(&f, under).await,
            place(&f, deleted).await,
            place(&f, in_pivot).await,
        )
    };
    let start = all().await;
    let ops = json!([
        // Under the chart, below the block: it grows by 42; the pivot and the comments go down.
        { "op": "insert_rows", "at": 8, "count": 2 },
        // The row of one comment, under the chart.
        { "op": "delete_rows", "at": 13, "count": 1 },
        // Before the corner, and gone again.
        { "op": "insert_cols", "at": 4, "count": 2 },
        { "op": "delete_cols", "at": 3, "count": 1 },
        // Inside the block and the chart, before the pivot.
        { "op": "insert_cols", "at": 6, "count": 1 },
        { "op": "resize", "cols": { "7": 0 }, "rows": { "3": 50 } },
    ]);
    let done = send(&f, &c, &s, ops).await;
    // 300 + 42 − 21 + 29 high; 480 + 120 − 120 wide.
    assert_eq!(
        places(&f, &c).await,
        json!({ "chart": [[2, 5], 480, 350], "pivot": [21, 7], "table": [0, 0] })
    );
    assert_eq!(place(&f, under).await, (Some(12), Some(8), None));
    assert_eq!(place(&f, deleted).await.2.as_deref(), Some("line_deleted"));
    assert_eq!(place(&f, in_pivot).await, (Some(23), Some(8), None));
    let after = all().await;
    // The answer has what the client draws from.
    let list = done["objects"][0]["objects"].as_array().unwrap();
    let sent = list.iter().find(|o| o["id"] == "a").unwrap();
    assert_eq!(sent["px"], json!({ "w": 480, "h": 350 }));

    let undone = send(&f, &c, &s, done["inverse"].clone()).await;
    assert_eq!(all().await, start, "undo");
    let again = send(&f, &c, &s, undone["inverse"].clone()).await;
    assert_eq!(all().await, after, "redo");
    send(&f, &c, &s, again["inverse"].clone()).await;
    assert_eq!(all().await, start, "second undo");
}

#[tokio::test]
async fn a_request_that_cuts_the_table_or_the_pivot_leaves_the_chart_too() {
    let f = fixture().await;
    let (c, s) = book(&f).await;
    let start = f.state(c.wb).await;
    for (op, name) in [
        (
            json!({ "op": "insert_rows", "at": 2, "count": 1 }),
            "Orders",
        ),
        (json!({ "op": "delete_cols", "at": 6, "count": 1 }), "Pivot"),
        (
            json!({ "op": "delete_rows", "at": 24, "count": 1 }),
            "Pivot",
        ),
    ] {
        let ops = json!([{ "op": "insert_rows", "at": 8, "count": 2 }, op]);
        let r = try_send(&f, &c, &s, ops).await;
        r.is(409, "object_overlap");
        assert_eq!(r.body["details"]["index"], 1, "{}", r.body);
        assert_eq!(r.body["details"]["object"], name, "{}", r.body);
        assert_eq!(f.state(c.wb).await, start, "{op}");
    }
}

#[tokio::test]
async fn a_resized_column_answers_with_the_charts_new_size() {
    let f = fixture().await;
    let (c, s) = book(&f).await;
    let start = f.get(c.wb).await;
    let wide = |col: &str| json!([{ "op": "resize", "cols": { col: 200 } }]);
    let done = send(&f, &c, &s, wide("4")).await;
    let list = done["objects"][0]["objects"].as_array().unwrap();
    assert_eq!(list[2]["px"], json!({ "w": 560, "h": 300 }));
    let undone = send(&f, &c, &s, done["inverse"].clone()).await;
    assert_eq!(undone["objects"][0]["objects"][2]["px"]["w"], 480);
    assert_eq!(f.get(c.wb).await, start);
    // A column no chart is over changes no object.
    let done = send(&f, &c, &s, wide("30")).await;
    assert_eq!(done["objects"].as_array().map_or(0, Vec::len), 0, "{done}");
}
