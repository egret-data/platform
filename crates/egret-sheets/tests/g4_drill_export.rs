//! G4 T7 over HTTP: the rows behind a cell of a pivot on a sheet, and what a file of that sheet
//! holds of its pivots. DB-gated; the engine is a fake whose rows depend on who asks and on the
//! snapshot read.

mod common;
mod g4_common;

use std::io::Cursor;
use std::sync::atomic::Ordering;
use std::time::Duration;

use axum::http::StatusCode;
use calamine::{Data, Reader, Xlsx};
use g4_common::*;
use serde_json::{json, Value};

const MINUTE: Duration = Duration::from_secs(61);

async fn drill(t: &T, tok: &str, session: &str, at: (u32, u32)) -> Reply {
    let body = json!({ "session": session, "at": { "r": at.0, "c": at.1 } });
    t.post(tok, "p1", "viz/drill", body).await
}

async fn drill_keys(t: &T, tok: &str, cell: Value) -> Value {
    let (_, session) = t.open(tok, "t1").await;
    let body = json!({ "session": session, "cell": cell });
    t.post(tok, "p1", "viz/drill", body).await.ok()
}

/// A pivot of the amounts by month.
fn by_month(id: &str, r: u32, c: u32) -> Value {
    let mut p = pivot(id, r, c);
    let params = &mut p["viz"]["params"];
    params["settings"]["pivot.rows"] = json!(["day"]);
    params["spec"]["dimensions"] = json!(["day"]);
    params["spec"]["rollup_groups"] = json!([["day"]]);
    params["spec"]["temporal_units"] = json!({ "day": "month" });
    p
}

fn by_column(id: &str, r: u32, c: u32) -> Value {
    let mut p = pivot(id, r, c);
    let params = &mut p["viz"]["params"];
    params["settings"]["pivot.rows"] = json!([]);
    params["settings"]["pivot.cols"] = json!(["region"]);
    p
}

// ── drill ───────────────────────────────────────────────────────────────────

#[tokio::test]
async fn a_drill_by_place_is_the_drill_by_the_keys_of_the_cell() {
    let t = T::new(vec![two_level_pivot("p1", 4, 3)], vec![]).await;
    let tok = t.f.viewer_tok.clone();
    let rows = [("a/<null>", 1), ("a/(blank)", 2), ("a/x", 4), ("b/y", 8)];
    t.sees(t.f.viewer, &rows);
    let (_, s) = t.open(&tok, "s1").await;
    let v = t.run(&tok, "s1", &s, &[]).await.ok();
    // Header, a's cities (blank first), a's subtotal, b's city, b's subtotal, the grand total.
    let want = [
        ("1", json!({ "region": "a", "city": null })),
        ("2", json!({ "region": "a", "city": "(blank)" })),
        ("4", json!({ "region": "a", "city": "x" })),
        ("7", json!({ "region": "a" })),
        ("8", json!({ "region": "b", "city": "y" })),
        ("8", json!({ "region": "b" })),
        ("15", json!({})),
    ];
    for (i, (shown, keys)) in (1u32..).zip(want) {
        assert_eq!(at(&v["sheet"]["cells"], 4 + i, 5), shown, "row {i}: {v}");
        let by_place = drill(&t, &tok, &s, (i, 2)).await.ok();
        assert_eq!(by_place, drill_keys(&t, &tok, keys.clone()).await, "{keys}");
    }
    let by_place = drill(&t, &tok, &s, (1, 2)).await.ok();
    let filters = by_place["tab"]["objects"][0]["filters"].to_string();
    assert!(
        filters.contains("is_null"),
        "blank is not a text: {filters}"
    );
}

#[tokio::test]
async fn a_drill_by_place_takes_column_groups_and_months() {
    let t = T::new(vec![by_column("p1", 0, 0)], vec![]).await;
    let tok = t.f.viewer_tok.clone();
    let (_, s) = t.open(&tok, "s1").await;
    let v = t.run(&tok, "s1", &s, &[]).await.ok();
    let p = header(&v["objects"], "p1");
    let (rows, cols) = extent_of(p);
    let first = p["label_cols"].as_u64().unwrap() as u32;
    let place = |c: u32| (rows as u32 - 1, c);
    let south = drill(&t, &tok, &s, place(first + 1)).await.ok();
    assert_eq!(
        south,
        drill_keys(&t, &tok, json!({ "region": "south" })).await
    );
    let total = drill(&t, &tok, &s, place(cols as u32 - 1)).await.ok();
    assert_eq!(total, drill_keys(&t, &tok, json!({})).await);

    let t = T::new(vec![by_month("p1", 0, 0)], vec![]).await;
    t.e.dated.store(true, Ordering::SeqCst);
    let tok = t.f.viewer_tok.clone();
    t.sees(t.f.viewer, &[("2026-02-01", 3), ("2026-03-01", 5)]);
    let (_, s) = t.open(&tok, "s1").await;
    let march = drill(&t, &tok, &s, (2, 1)).await.ok();
    assert_eq!(
        march,
        drill_keys(&t, &tok, json!({ "day": "2026-03-01" })).await
    );
    let filters = march["tab"]["objects"][0]["filters"].to_string();
    assert!(filters.contains("2026-04-01"), "to April: {filters}");
}

#[tokio::test]
async fn a_cell_without_rows_of_its_own_is_refused_on_at() {
    let t = T::new(vec![two_level_pivot("p1", 0, 0)], vec![]).await;
    let tok = t.f.viewer_tok.clone();
    t.sees(t.f.viewer, &[("a/x", 4), ("b/y", 8)]);
    let (_, s) = t.open(&tok, "s1").await;
    let (label, outside) = ("a heading or a label", "outside the pivot");
    for (place, why) in [
        ((0, 0), label),
        ((0, 2), label),
        ((1, 0), label),
        ((1, 1), label),
        ((5, 0), label),
        ((6, 2), outside),
        ((1, 3), outside),
        ((u32::MAX, u32::MAX), outside),
    ] {
        let r = drill(&t, &tok, &s, place).await;
        assert_eq!(r.0, StatusCode::BAD_REQUEST, "{place:?}: {}", r.1);
        assert_eq!(r.1["details"]["field"], "at", "{place:?}: {}", r.1);
        let text = r.1["error"].as_str().unwrap();
        assert!(text.contains(why), "{place:?}: {text}");
    }
}

#[tokio::test]
async fn a_pivot_without_a_result_answers_409_with_its_sentence() {
    let list = ["a", "b", "p1"].iter().zip([0, 4, 8]).map(|(id, c)| {
        let mut p = pivot(id, 0, c);
        p["viz"]["filters"] = json!([{ "column": "region", "op": "ne", "values": [id] }]);
        p
    });
    let t = T::with(list.collect(), vec![], |st| {
        st.sheets.viz.pivot_budget = Duration::from_secs(3);
    })
    .await;
    let tok = t.f.viewer_tok.clone();
    let (_, s) = t.open(&tok, "s1").await;
    let refused = |r: Reply, state: &str, says: &str| {
        assert_eq!(r.0, StatusCode::CONFLICT, "{state}: {}", r.1);
        assert_eq!(r.1["code"], "pivot_unavailable");
        assert_eq!(r.1["details"]["pivot"]["state"], state, "{}", r.1);
        let text = r.1["error"].as_str().unwrap();
        assert!(
            text.contains("\"Pivot p1\"") && text.contains(says),
            "{text}"
        );
    };
    // The two before it take the time.
    *t.e.delay.lock().unwrap() = Duration::from_millis(1700);
    let r = drill(&t, &tok, &s, (1, 1)).await;
    refused(r, "pending", "not calculated yet");
    *t.e.delay.lock().unwrap() = Duration::ZERO;

    *t.e.failing.lock().unwrap() = Some("Cannot cast 'alphaville'".into());
    let r = drill(&t, &tok, &s, (1, 1)).await;
    refused(r, "error", "could not be calculated");
    *t.e.failing.lock().unwrap() = None;

    t.ops_unseen(
        "s1",
        json!([{ "op": "set", "r": 2, "c": 9, "input": "typed" }]),
    )
    .await;
    let r = drill(&t, &tok, &s, (1, 1)).await;
    refused(r, "blocked", "but J3 is not empty");

    // The right to the source goes: 403, as for the table itself.
    t.e.forbidden.lock().unwrap().insert(t.f.viewer);
    t.pass(MINUTE);
    let r = drill(&t, &tok, &s, (1, 1)).await;
    assert_eq!(
        (r.0, &r.1["code"]),
        (StatusCode::FORBIDDEN, &json!("source_forbidden"))
    );
}

/// A pivot in front of it on the same sheet takes the room: a drill sees it as the sheet does.
#[tokio::test]
async fn a_drill_knows_the_pivots_before_it() {
    let t = T::new(vec![pivot("p0", 0, 0), pivot("p1", 2, 1)], vec![]).await;
    let tok = t.f.viewer_tok.clone();
    let (_, s) = t.open(&tok, "s1").await;
    let r = drill(&t, &tok, &s, (1, 1)).await;
    assert_eq!(r.0, StatusCode::CONFLICT, "{}", r.1);
    assert_eq!(r.1["details"]["pivot"]["state"], "blocked", "{}", r.1);
}

#[tokio::test]
async fn a_drill_by_place_needs_the_callers_session_of_the_sheet() {
    let t = T::new(vec![pivot("p1", 0, 0)], vec![pivot("p2", 0, 0)]).await;
    let tok = t.f.viewer_tok.clone();
    let (_, sheet) = t.open(&tok, "s1").await;
    let (_, table) = t.open(&tok, "t1").await;
    let (_, other_sheet) = t.open(&tok, "s2").await;
    let (_, owners) = t.open(&t.f.owner_tok, "s1").await;
    for s in [&table, &other_sheet] {
        let r = drill(&t, &tok, s, (1, 1)).await;
        assert_eq!(
            (r.0, &r.1["code"]),
            (StatusCode::BAD_REQUEST, &json!("invalid_session"))
        );
    }
    let r = drill(&t, &tok, &owners, (1, 1)).await;
    assert_eq!(
        (r.0, &r.1["code"]),
        (StatusCode::FORBIDDEN, &json!("session_forbidden"))
    );
    drill(&t, &tok, &sheet, (1, 1)).await.ok();
    let body = json!({ "session": sheet, "at": { "r": 1, "c": 1 } });
    let r = t.post(&tok, "t1", "viz/drill", body).await;
    assert_eq!(r.0, StatusCode::BAD_REQUEST, "a table is no pivot: {}", r.1);
}

/// The columns of the drill are those of the sheet's session: a table its calculated column looks
/// up is read at that session's snapshot, not at the latest.
#[tokio::test]
async fn a_drill_by_place_looks_up_at_the_sessions_snapshot() {
    let t = T::new(vec![two_level_pivot("p1", 0, 0)], vec![]).await;
    let owner = t.f.owner_tok.clone();
    let rates = table("t2", "Rates", 0, 6, t.f.table_source("rates"));
    let mut orders = table("t1", "Orders", 0, 0, t.f.table_source("orders"));
    orders["calculated"] = json!([{ "id": "c_rate", "name": "Rate",
        "formula": "=XLOOKUP([region],Rates[region],Rates[amount])" }]);
    for op in [
        json!({ "op": "object_insert", "object": rates }),
        json!({ "op": "object_update", "object": orders }),
    ] {
        t.ops(&owner, "data", None, json!([op])).await.ok();
    }
    let tok = t.f.viewer_tok.clone();
    t.sees(t.f.viewer, &[("a/x", 4), ("b/y", 8)]);
    let (_, s) = t.open(&tok, "s1").await;
    t.e.live.store(2, Ordering::SeqCst);
    t.e.log.lock().unwrap().clear();
    drill(&t, &tok, &s, (1, 2)).await.ok();
    let log = t.e.log.lock().unwrap();
    let read: Vec<&String> = log
        .iter()
        .map(|(_, sql)| sql)
        .filter(|sql| sql.contains("rates"))
        .collect();
    assert!(!read.is_empty(), "{log:?}");
    for sql in read {
        assert!(!sql.contains("AS OF 2"), "{sql}");
        assert!(sql.contains("AS OF 1"), "{sql}");
    }
}

/// A colleague changes the pivot between the look and the double-click: the place holds another
/// group now.
#[tokio::test]
async fn a_drill_by_place_is_refused_when_the_screen_is_old() {
    let t = T::new(vec![pivot("p1", 0, 0)], vec![]).await;
    let tok = t.f.viewer_tok.clone();
    let (_, s) = t.open(&tok, "s1").await;
    let seen = t.rev().await;
    let at = |rev: i64| {
        let body = json!({ "session": s, "at": { "r": 1, "c": 1 }, "rev": rev });
        t.post(&tok, "p1", "viz/drill", body)
    };
    at(seen).await.ok();
    let mut other = pivot("p1", 0, 0);
    other["viz"]["filters"] = json!([{ "column": "region", "op": "ne", "values": ["a"] }]);
    let change = json!([{ "op": "object_update", "object": other }]);
    t.ops(&t.f.owner_tok, "s1", None, change).await.ok();
    let r = at(seen).await;
    assert_eq!(
        (r.0, &r.1["code"], &r.1["details"]["current_version"]),
        (
            StatusCode::CONFLICT,
            &json!("version_conflict"),
            &json!(t.rev().await)
        )
    );
    at(t.rev().await).await.ok();
    // Today's client sends none.
    drill(&t, &tok, &s, (1, 1)).await.ok();
}

/// The result is gone when the user double-clicks: it is read again at the session's snapshot.
#[tokio::test]
async fn an_expired_result_is_read_again_at_the_same_snapshot() {
    let t = T::new(vec![pivot("p1", 0, 0)], vec![]).await;
    let tok = t.f.viewer_tok.clone();
    let (_, s) = t.open(&tok, "s1").await;
    t.run(&tok, "s1", &s, &[]).await.ok();
    let before = t.e.pivots_of(t.f.viewer);
    drill(&t, &tok, &s, (1, 1)).await.ok();
    assert_eq!(t.e.pivots_of(t.f.viewer), before, "from the cache");
    t.e.live.store(2, Ordering::SeqCst);
    t.pass(Duration::from_secs(3_700));
    drill(&t, &tok, &s, (1, 1)).await.ok();
    assert!(t.e.pivots_of(t.f.viewer) > before);
    assert!(
        t.e.pivot_pins().iter().all(|p| *p == 1),
        "{:?}",
        t.e.pivot_pins()
    );
}

/// The sheet of the reply goes into the document as it is, and is read as whoever opens it.
#[tokio::test]
async fn the_rows_of_a_drill_are_the_readers_own() {
    let t = T::new(vec![pivot("p1", 0, 0)], vec![]).await;
    let tok = t.f.owner_tok.clone();
    t.sees(t.f.owner, &[("secretville", 4321)]);
    let (_, s) = t.open(&tok, "s1").await;
    let tab = drill(&t, &tok, &s, (1, 1)).await.ok()["tab"].clone();
    let (_, wb) = t.f.call("GET", &format!("/{}", t.wb), &tok, None).await;
    let (mut doc, version) = (wb["doc"].clone(), wb["version"].to_string());
    doc["tabs"].as_array_mut().unwrap().push(tab.clone());
    let body = json!({ "name": wb["name"], "doc": doc });
    let etag = [("If-Match", version.as_str())];
    let path = format!("/{}", t.wb);
    let (st, _, v) = t.f.call_with("PUT", &path, &tok, &etag, Some(body)).await;
    assert_eq!(st, StatusCode::OK, "{v}");

    t.e.log.lock().unwrap().clear();
    let table = tab["objects"][0]["id"].as_str().unwrap().to_string();
    let (_, s) = t.open(&t.f.viewer_tok, &table).await;
    let body = json!({ "session": s, "offset": 0, "limit": 50 });
    t.post(&t.f.viewer_tok, &table, "window", body).await.ok();
    let log = t.e.log.lock().unwrap().clone();
    assert!(!log.is_empty());
    assert!(log.iter().all(|(who, _)| *who == t.f.viewer), "{log:?}");
}

// ── export ──────────────────────────────────────────────────────────────────

/// The finished job of an export of `tab` and its file.
async fn exported(t: &T, tok: &str, tab: &str, body: Value) -> (Value, Vec<u8>) {
    let job = t.post(tok, tab, "export", body).await;
    assert_eq!(job.0, StatusCode::ACCEPTED, "{}", job.1);
    let path = format!("/{}/exports/{}", t.wb, job.1["id"].as_str().unwrap());
    let mut done = Value::Null;
    for _ in 0..500 {
        done = t.f.call("GET", &path, tok, None).await.1;
        if done["state"] == "done" {
            break;
        }
        assert_ne!(done["state"], "failed", "{done}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let req = axum::http::Request::get(format!("/v1/ws/{}/sheets{path}/file", t.f.slug))
        .header("Cookie", format!("egret_session={tok}"))
        .body(axum::body::Body::empty())
        .unwrap();
    let app = t.f.app.clone();
    let resp = tower::ServiceExt::oneshot(app, req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK, "{done}");
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20).await;
    (done, bytes.unwrap().to_vec())
}

fn whole(format: &str) -> Value {
    json!({ "format": format, "scope": "tab", "session": null })
}

fn part(format: &str, (r0, c0, r1, c1): (u32, u32, u32, u32)) -> Value {
    json!({ "format": format, "scope": "selection", "session": null,
            "selection": { "r0": r0, "c0": c0, "r1": r1, "c1": c1 } })
}

fn csv(bytes: &[u8]) -> Vec<String> {
    let text = String::from_utf8_lossy(bytes);
    let text = text.trim_start_matches('\u{feff}');
    text.lines().map(str::to_string).collect()
}

/// The notices about pivots: each names one.
fn notices(job: &Value) -> Vec<String> {
    let list = job["warnings"].as_array().cloned().unwrap_or_default();
    let mine = list.iter().filter(|w| w["code"] == "pivot_without_result");
    mine.map(|w| w["message"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn a_csv_holds_the_pivot_as_the_exporter_sees_it() {
    let t = T::new(vec![pivot("p1", 1, 1)], vec![]).await;
    t.sees(t.f.owner, &[("mine", 77)]);
    t.sees(t.f.editor, &[("=1+1", 4), ("theirs", 33)]);
    let tok = t.f.editor_tok.clone();
    let (job, bytes) = exported(&t, &tok, "s1", whole("csv")).await;
    let lines = csv(&bytes);
    assert_eq!(lines[0], "A,B,C");
    assert!(lines.contains(&",'=1+1,4".to_string()), "text: {lines:?}");
    assert!(lines.contains(&",theirs,33".to_string()), "{lines:?}");
    assert!(lines.contains(&",Grand totals,37".to_string()), "{lines:?}");
    assert!(!lines.iter().any(|l| l.contains("mine")), "{lines:?}");
    assert_eq!(notices(&job), [""; 0]);
    // A selection that cuts the pivot.
    let (_, bytes) = exported(&t, &tok, "s1", part("csv", (3, 2, 4, 2))).await;
    assert_eq!(csv(&bytes), ["C", "33", "37"]);
}

#[tokio::test]
async fn excel_gets_dates_as_dates_and_numbers_as_numbers() {
    let t = T::new(vec![by_month("p1", 0, 0)], vec![]).await;
    t.e.dated.store(true, Ordering::SeqCst);
    t.sees(t.f.editor, &[("0001-01-01", 2), ("2026-03-01", 5)]);
    let (_, bytes) = exported(&t, &t.f.editor_tok, "s1", whole("xlsx")).await;
    let mut book: Xlsx<_> = Xlsx::new(Cursor::new(bytes)).unwrap();
    let sheet = book.worksheet_range_at(0).unwrap().unwrap();
    let cell = |r, c| sheet.get_value((r, c)).cloned().unwrap_or(Data::Empty);
    assert_eq!(cell(1, 0), Data::String("0001-01-01".into()), "no serial");
    match cell(2, 0) {
        Data::DateTime(d) => assert_eq!(d.as_f64(), 46_082.0),
        other => panic!("not a date: {other:?}"),
    }
    assert_eq!(cell(2, 1), Data::Float(5.0));
}

/// #1351: a file with a failed pivot in it was `done` without a word.
#[tokio::test]
async fn a_pivot_without_a_result_is_named_on_the_job() {
    let t = T::new(vec![pivot("p1", 0, 0), pivot("p2", 0, 5)], vec![]).await;
    let tok = t.f.editor_tok.clone();
    t.set(&t.f.owner_tok, "s1", None, json!([[9, 9, "typed"]]))
        .await;
    *t.e.failing.lock().unwrap() = Some("Cannot cast 'alphaville'".into());
    for format in ["csv", "xlsx"] {
        let (job, _) = exported(&t, &tok, "s1", whole(format)).await;
        let failed = |n: &str| {
            format!("The pivot \"Pivot {n}\" has no result in this file. This pivot could not be calculated. Try again later.")
        };
        assert_eq!(notices(&job), [failed("p1"), failed("p2")], "{format}");
        assert!(job["error"].is_null());
    }
    let (_, bytes) = exported(&t, &tok, "s1", whole("csv")).await;
    assert!(
        csv(&bytes)[1].starts_with("#N/A,,,,,#N/A"),
        "{:?}",
        csv(&bytes)
    );
    // Only the pivots the file has to do with.
    let (job, _) = exported(&t, &tok, "s1", part("csv", (0, 0, 3, 3))).await;
    let told = notices(&job);
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].contains("Pivot p1"), "{told:?}");
}

#[tokio::test]
async fn a_blocked_pivot_is_named_without_its_size() {
    let t = T::new(vec![pivot("p1", 0, 0)], vec![]).await;
    let tok = t.f.editor_tok.clone();
    t.sees(t.f.editor, &[("a", 1), ("b", 2), ("c", 3), ("d", 4)]);
    *t.e.delay.lock().unwrap() = Duration::from_secs(4);
    let ops = json!([{ "op": "set", "r": 4, "c": 1, "input": "typed" }]);
    t.ops(&t.f.owner_tok, "s1", None, ops).await.ok();
    *t.e.delay.lock().unwrap() = Duration::ZERO;
    let (job, bytes) = exported(&t, &tok, "s1", whole("csv")).await;
    assert!(csv(&bytes)[1].starts_with("#SPILL!"), "{:?}", csv(&bytes));
    assert_eq!(
        notices(&job),
        ["The pivot \"Pivot p1\" has no result in this file. It does not fit where it is. Open its sheet to see what is in the way."]
    );
    let stored: Value =
        sqlx::query_scalar("SELECT warnings FROM sheets.export_jobs WHERE workbook_id = $1")
            .bind(t.wb)
            .fetch_one(&t.f.db.pool)
            .await
            .unwrap();
    assert!(!stored.to_string().contains("A1:B6"), "{stored}");
}

#[tokio::test]
async fn a_pivot_not_calculated_in_time_is_named_too() {
    let t = T::with(
        vec![pivot("p1", 0, 0), pivot("p2", 0, 4), {
            let mut p = pivot("p3", 0, 8);
            p["viz"]["filters"] = json!([{ "column": "region", "op": "ne", "values": ["z"] }]);
            p
        }],
        vec![],
        |st| st.sheets.viz.pivot_budget = Duration::from_secs(1),
    )
    .await;
    *t.e.delay.lock().unwrap() = Duration::from_secs(5);
    let (job, _) = exported(&t, &t.f.editor_tok, "s1", whole("csv")).await;
    let told = notices(&job);
    assert_eq!(told.len(), 3, "{told:?}");
    let late = "It was not calculated in time. Try the export again.";
    assert!(told.iter().any(|m| m.ends_with(late)), "{told:?}");
}

/// A formula that reads a pivot of another sheet is `#N/A` in the file, so that pivot is named; one
/// nothing in the file reads is not.
#[tokio::test]
async fn a_pivot_of_another_sheet_is_named_when_the_file_reads_it() {
    let t = T::new(vec![], vec![pivot("p9", 0, 0)]).await;
    let tok = t.f.editor_tok.clone();
    let cells = json!([[0, 0, "=Two!B2+1"], [1, 0, "=A1"], [5, 5, "plain"]]);
    t.set(&t.f.owner_tok, "s1", None, cells).await;
    let (job, _) = exported(&t, &tok, "s1", whole("csv")).await;
    assert_eq!(notices(&job), [""; 0], "it has a result");
    t.pass(MINUTE);
    *t.e.failing.lock().unwrap() = Some("down".into());
    let (job, bytes) = exported(&t, &tok, "s1", part("csv", (1, 0, 1, 0))).await;
    assert_eq!(csv(&bytes), ["A", "#N/A"], "through another formula");
    assert_eq!(notices(&job).len(), 1, "{job}");
    let (job, _) = exported(&t, &tok, "s1", part("csv", (5, 5, 5, 5))).await;
    assert_eq!(notices(&job), [""; 0], "{job}");
}

#[tokio::test]
async fn without_the_export_right_no_pivot_runs() {
    let t = T::new(vec![pivot("p1", 0, 0)], vec![]).await;
    let r = t.post(&t.f.viewer_tok, "s1", "export", whole("csv")).await;
    assert_eq!(
        (r.0, &r.1["code"]),
        (StatusCode::FORBIDDEN, &json!("export_forbidden"))
    );
    assert_eq!(t.e.pivots_of(t.f.viewer), 0);
}

/// Exported by itself a pivot stays the flat result.
#[tokio::test]
async fn a_pivot_exported_alone_is_its_flat_result() {
    let t = T::new(vec![pivot("p1", 3, 3)], vec![]).await;
    let (_, bytes) = exported(&t, &t.f.editor_tok, "p1", whole("csv")).await;
    let lines = csv(&bytes);
    assert_eq!(lines[1..], ["north,1", "south,2", "Total,3"], "{lines:?}");
}

/// A CSV file of the sheet has nothing where a connected table stands.
#[tokio::test]
async fn a_csv_of_a_sheet_names_the_table_it_leaves_out() {
    let t = T::new(vec![], vec![]).await;
    let tok = t.f.owner_tok.clone();
    let codes = |job: &Value| -> Vec<String> {
        let list = job["warnings"].as_array().cloned().unwrap_or_default();
        list.iter()
            .map(|w| format!("{}: {}", w["code"].as_str().unwrap(), w["message"]))
            .collect()
    };
    for format in ["csv", "xlsx"] {
        for body in [whole(format), part(format, (4, 1, 9, 6))] {
            let (job, _) = exported(&t, &tok, "data", body.clone()).await;
            let said = codes(&job);
            if format == "xlsx" {
                assert!(said.is_empty(), "{job}");
                continue;
            }
            assert_eq!(said.len(), 1, "{body}: {job}");
            assert!(
                said[0].starts_with("table_not_exported") && said[0].contains("Orders"),
                "{body}: {said:?}"
            );
        }
        // Beside the table, and the table by its own id: nothing is left out.
        let (job, _) = exported(&t, &tok, "data", part(format, (0, 2, 9, 6))).await;
        assert!(codes(&job).is_empty(), "{job}");
        let (job, _) = exported(&t, &tok, "t1", whole(format)).await;
        assert!(codes(&job).is_empty(), "{job}");
    }
}
