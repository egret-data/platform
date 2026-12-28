//! G7b B4 over HTTP — the colours of a sheet's cells are each viewer's own, and none reaches a
//! viewer for a value they are not shown. DB-gated; the engine is a fake whose rows depend on who
//! asks (`g4_common`), the masks are real rules (`mask_common`).

mod common;
mod g4_common;
mod mask_common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::StatusCode;
use g4_common::*;
use serde_json::{json, Value};

fn range(r0: u32, c0: u32, r1: u32, c1: u32) -> Value {
    json!({ "r0": r0, "c0": c0, "r1": r1, "c1": c1 })
}

fn rule(id: &str, on: Value, when: Value, fill: &str) -> Value {
    json!({ "id": id, "target": { "kind": "cells", "ranges": [on] }, "when": when,
            "style": { "fill": fill } })
}

fn gt(a: &str) -> Value {
    json!({ "kind": "number", "op": "gt", "a": a })
}

fn formula(f: &str) -> Value {
    json!({ "kind": "formula", "formula": f })
}

fn scale(id: &str, on: Value) -> Value {
    let end = |kind: &str, color: &str| json!({ "kind": kind, "color": color });
    json!({ "id": id, "target": { "kind": "cells", "ranges": [on] },
            "when": { "kind": "scale", "min": end("min", "#000000"), "max": end("max", "#ffffff") } })
}

async fn add(t: &T, tab: &str, rules: Vec<Value>) {
    let ops = rules.into_iter().enumerate();
    let ops: Vec<Value> = ops
        .map(|(at, rule)| json!({ "op": "cond_insert", "rule": rule, "at": at }))
        .collect();
    t.ops(&t.f.owner_tok, tab, None, json!(ops)).await.ok();
}

async fn ask(t: &T, tok: &str, tab: &str, session: Option<&str>, area: Value) -> Reply {
    let body = json!({ "session": session, "range": area });
    t.post(tok, tab, "cells/format-view", body).await
}

async fn view(t: &T, tok: &str, tab: &str) -> Value {
    ask(t, tok, tab, None, range(0, 0, 99, 25)).await.ok()
}

/// The fill of a cell; `null` without one.
fn fill(v: &Value, r: u32, c: u32) -> Value {
    let cells = v["cells"].as_array().unwrap();
    let hit = cells.iter().find(|x| x[0] == r && x[1] == c);
    hit.map_or(Value::Null, |x| {
        v["styles"][x[2].as_u64().unwrap() as usize]["fill"].clone()
    })
}

fn skipped(v: &Value) -> Vec<(String, String)> {
    let text = |x: &Value| x.as_str().unwrap().to_string();
    let list = v["skipped"].as_array().unwrap().iter();
    list.map(|s| (text(&s["rule"]), text(&s["reason"])))
        .collect()
}

fn all(ids: &[&str], reason: &str) -> Vec<(String, String)> {
    ids.iter().map(|i| (i.to_string(), reason.into())).collect()
}

/// Sheet `s2` gets the table `Pay` (amount, and `Twice` calculated from it), `amount` masked for
/// the editor. `s1` reads it every way there is.
async fn payroll(objects: Vec<Value>, calculated: bool) -> T {
    let t = T::new(objects, vec![]).await;
    let (f, db) = (&t.f, &t.f.db);
    let catalog =
        mask_common::mask_column(db, &f.slug, f.database, "amount", f.editor, f.owner).await;
    let mut source = f.table_source("orders");
    source["catalog"] = json!(catalog);
    let mut pay = table("pay", "Pay", 20, 0, source);
    if calculated {
        pay["calculated"] = json!([{ "id": "c_twice", "name": "Twice", "formula": "=[amount]*2" }]);
    }
    let add = json!([{ "op": "object_insert", "object": pay }]);
    t.ops(&f.owner_tok, "s2", None, add).await.ok();
    t.set(&f.owner_tok, "s2", None, json!([[0, 3, "=One!A1"]]))
        .await;
    let cells = json!([
        [0, 0, "=SUM(Pay[amount])"],
        [1, 0, "=IFERROR(A1,0)"],
        [2, 0, "=IF(A2>-1,1,0)"],
        [3, 0, "=SUM(Pay[Twice])"],
        [0, 1, "5"],
        [1, 1, "=SUM(B1)"],
        [2, 1, "=COUNTA(Pay[region])"],
        [5, 10, "=SUM(Pay[amount])"],
    ]);
    t.set(&f.owner_tok, "s1", None, cells).await;
    t
}

#[tokio::test]
async fn a_masked_column_gives_no_colour_however_a_rule_reads_it() {
    let t = payroll(vec![], true).await;
    let one = |r, c| range(r, c, r, c);
    // Written for I31, so its copy in row 1 points above the sheet.
    let mut two_ranges = rule(
        "off_the_sheet",
        one(30, 8),
        formula("=ISBLANK(B2)=FALSE"),
        "#000009",
    );
    two_ranges["target"]["ranges"] = json!([one(30, 8), one(0, 9)]);
    add(
        &t,
        "s1",
        vec![
            rule(
                "direct",
                one(0, 0),
                json!({ "kind": "not_empty" }),
                "#000001",
            ),
            rule("through_a_cell", one(2, 0), gt("-5"), "#000002"),
            rule(
                "iferror",
                one(1, 0),
                json!({ "kind": "number", "op": "eq", "a": "0" }),
                "#000003",
            ),
            rule(
                "calculated",
                one(3, 0),
                json!({ "kind": "not_empty" }),
                "#000004",
            ),
            rule("by_formula", one(0, 1), formula("=$A$3>=0"), "#000005"),
            rule(
                "by_other_sheet",
                one(1, 1),
                formula("=ISERROR(Two!$D$1)=FALSE"),
                "#000006",
            ),
            rule(
                "by_moving_formula",
                range(5, 5, 9, 5),
                formula("=ISBLANK(A1)=FALSE"),
                "#000007",
            ),
            scale("scale", range(0, 0, 3, 1)),
            // Only the copy in the last row reads K6, and the first range is below the second.
            rule(
                "last_copy",
                range(0, 8, 5, 8),
                formula("=ISBLANK(K1)=FALSE"),
                "#000008",
            ),
            two_ranges,
            rule("own_number", one(0, 1), gt("1"), "#0000aa"),
            rule("other_column", one(2, 1), gt("0"), "#0000bb"),
        ],
    )
    .await;
    // The owner is exempt from the mask: everything runs.
    let v = view(&t, &t.f.owner_tok, "s1").await;
    assert_eq!(skipped(&v), [], "{v}");
    assert_eq!(fill(&v, 0, 0), "#000001");
    assert_eq!(fill(&v, 2, 0), "#000002");
    assert_eq!(fill(&v, 3, 0), "#000004");
    assert_eq!(fill(&v, 0, 1), "#000005");

    let v = view(&t, &t.f.editor_tok, "s1").await;
    let masked = [
        "direct",
        "through_a_cell",
        "iferror",
        "calculated",
        "by_formula",
        "by_other_sheet",
        "by_moving_formula",
        "scale",
        "last_copy",
        "off_the_sheet",
    ];
    assert_eq!(skipped(&v), all(&masked, "masked"), "{v}");
    // Only the two rules over what the editor does see.
    assert_eq!(v["cells"], json!([[0, 1, 0], [2, 1, 1]]), "{v}");
    assert_eq!(
        v["styles"],
        json!([{ "fill": "#0000aa" }, { "fill": "#0000bb" }])
    );
}

#[tokio::test]
async fn a_rule_is_masked_wherever_the_viewer_looks() {
    let t = payroll(vec![], true).await;
    add(
        &t,
        "s1",
        vec![rule(
            "r",
            range(0, 0, 60, 1),
            json!({ "kind": "empty" }),
            "#000001",
        )],
    )
    .await;
    // Rows 40 to 60 are blank for everybody, and the rule reads A1 too.
    let far = range(40, 0, 60, 1);
    let v = ask(&t, &t.f.editor_tok, "s1", None, far.clone()).await.ok();
    assert_eq!(
        (v["cells"].clone(), skipped(&v)),
        (json!([]), all(&["r"], "masked"))
    );
    let v = ask(&t, &t.f.owner_tok, "s1", None, far).await.ok();
    assert_eq!(v["cells"].as_array().unwrap().len(), 42);
}

#[tokio::test]
async fn a_pivot_over_a_masked_column_gives_no_colour() {
    let mut p = pivot("p1", 0, 5);
    p["viz"]["source"] = json!({ "tab": "t1" });
    let t = payroll(vec![p.clone()], false).await;
    p["viz"]["source"] = json!({ "tab": "pay" });
    let ops = json!([{ "op": "object_update", "object": p }]);
    t.ops(&t.f.owner_tok, "s1", None, ops).await.ok();
    t.set(&t.f.owner_tok, "s1", None, json!([[9, 0, "=G2"]]))
        .await;
    add(
        &t,
        "s1",
        vec![
            rule(
                "values",
                range(1, 6, 2, 6),
                json!({ "kind": "not_empty" }),
                "#000001",
            ),
            rule(
                "reader",
                range(9, 0, 9, 0),
                json!({ "kind": "not_empty" }),
                "#000002",
            ),
        ],
    )
    .await;
    let v = view(&t, &t.f.owner_tok, "s1").await;
    assert_eq!(
        (fill(&v, 1, 6), fill(&v, 9, 0)),
        (json!("#000001"), json!("#000002")),
        "{v}"
    );
    let v = view(&t, &t.f.editor_tok, "s1").await;
    assert_eq!(v["cells"], json!([]), "{v}");
    assert_eq!(skipped(&v), all(&["values", "reader"], "masked"));
}

#[tokio::test]
async fn a_refused_source_gives_no_colour_and_no_name() {
    let t = T::new(vec![], vec![]).await;
    let cells = json!([
        [0, 0, "=SUM(Orders[amount])"],
        [1, 0, "=IFERROR(A1,7)"],
        [2, 0, "7"]
    ]);
    t.set(&t.f.owner_tok, "s1", None, cells).await;
    add(
        &t,
        "s1",
        vec![
            rule(
                "a",
                range(0, 0, 0, 0),
                json!({ "kind": "not_empty" }),
                "#000001",
            ),
            rule("b", range(1, 0, 1, 0), gt("6"), "#000002"),
            rule("c", range(2, 0, 2, 0), formula("=A1=7"), "#000003"),
            rule("d", range(2, 0, 2, 0), gt("6"), "#000004"),
        ],
    )
    .await;
    t.e.forbidden.lock().unwrap().insert(t.f.viewer);
    let v = view(&t, &t.f.viewer_tok, "s1").await;
    assert_eq!(v["cells"], json!([[2, 0, 0]]), "{v}");
    assert_eq!(v["styles"], json!([{ "fill": "#000004" }]));
    // `c` is written for A3 and reads A1.
    assert_eq!(skipped(&v), all(&["a", "b", "c"], "source_unavailable"));
    assert!(!v.to_string().contains("amount"), "{v}");
}

#[tokio::test]
async fn rules_over_a_pivot_use_each_viewers_own_values() {
    let t = T::new(vec![pivot("p1", 0, 0)], vec![]).await;
    t.sees(t.f.owner, &[("a", 100), ("b", 1000)]);
    t.sees(t.f.viewer, &[("a", 10), ("b", 100)]);
    let values = range(1, 1, 2, 1);
    add(
        &t,
        "s1",
        vec![
            rule("big", values.clone(), gt("50"), "#000001"),
            scale("s", values),
        ],
    )
    .await;
    let v = view(&t, &t.f.owner_tok, "s1").await;
    assert_eq!(
        (fill(&v, 1, 1), fill(&v, 2, 1)),
        (json!("#000001"), json!("#000001")),
        "{v}"
    );
    let v = view(&t, &t.f.viewer_tok, "s1").await;
    // 10 is the viewer's lowest: black. 100 is over 50; for the owner it was the lowest.
    assert_eq!(
        (fill(&v, 1, 1), fill(&v, 2, 1)),
        (json!("#000000"), json!("#000001")),
        "{v}"
    );
    assert_eq!(skipped(&v), []);
}

#[tokio::test]
async fn a_pivot_without_a_result_gives_no_colour() {
    let t = T::new(vec![pivot("p1", 0, 0)], vec![]).await;
    t.set(
        &t.f.owner_tok,
        "s1",
        None,
        json!([[0, 9, "1"], [30, 9, "=B2"]]),
    )
    .await;
    let blank = json!({ "kind": "empty" });
    add(
        &t,
        "s1",
        vec![
            rule("blank", range(1, 1, 2, 1), blank.clone(), "#000001"),
            rule(
                "error",
                range(0, 0, 0, 0),
                json!({ "kind": "not_empty" }),
                "#000002",
            ),
            rule(
                "reader",
                range(30, 9, 30, 9),
                json!({ "kind": "not_empty" }),
                "#000003",
            ),
            rule("typed", range(0, 9, 0, 9), gt("0"), "#000004"),
        ],
    )
    .await;
    *t.e.failing.lock().unwrap() = Some("Cannot cast 'alphaville'".into());
    let v = view(&t, &t.f.viewer_tok, "s1").await;
    assert_eq!(v["cells"], json!([[0, 9, 0]]), "{v}");
    assert_eq!(
        skipped(&v),
        all(&["blank", "error", "reader"], "source_unavailable")
    );
    assert!(!v.to_string().contains("alphaville"));
}

// ── whose it is, and for how long ───────────────────────────────────────────

#[tokio::test]
async fn format_view_is_never_shared_and_ends_with_the_access() {
    let t = T::new(vec![], vec![]).await;
    t.sees(t.f.owner, &[("a", 100)]);
    t.sees(t.f.viewer, &[("a", 1)]);
    t.set(
        &t.f.owner_tok,
        "s1",
        None,
        json!([[0, 0, "=SUM(Orders[amount])"]]),
    )
    .await;
    add(
        &t,
        "s1",
        vec![rule("r", range(0, 0, 0, 0), gt("50"), "#000001")],
    )
    .await;
    let (_, a) = t.open(&t.f.owner_tok, "s1").await;
    let (_, b) = t.open(&t.f.viewer_tok, "s1").await;
    let area = || range(0, 0, 9, 9);
    // A warms the cache, then B asks, with and without a session, twice.
    for (sa, sb) in [
        (None, None),
        (Some(&a), Some(&b)),
        (Some(&a), Some(&b)),
        (None, None),
    ] {
        let v = ask(&t, &t.f.owner_tok, "s1", sa.map(|s| s.as_str()), area())
            .await
            .ok();
        assert_eq!(v["cells"], json!([[0, 0, 0]]));
        let v = ask(&t, &t.f.viewer_tok, "s1", sb.map(|s| s.as_str()), area())
            .await
            .ok();
        assert_eq!((&v["cells"], skipped(&v)), (&json!([]), vec![]), "{v}");
    }
    let r = ask(&t, &t.f.viewer_tok, "s1", Some(&a), area()).await;
    assert_eq!(
        (r.0, &r.1["code"]),
        (StatusCode::FORBIDDEN, &json!("session_forbidden"))
    );

    // A loses the source: at the latest 60 s after the engine's answer the colour is gone.
    t.e.forbidden.lock().unwrap().insert(t.f.owner);
    t.pass(Duration::from_secs(61));
    let v = ask(&t, &t.f.owner_tok, "s1", Some(&a), area()).await.ok();
    assert_eq!(
        (&v["cells"], skipped(&v)),
        (&json!([]), all(&["r"], "source_unavailable")),
        "{v}"
    );
}

#[tokio::test]
async fn an_edit_changes_the_ends_of_a_scale() {
    let t = T::new(vec![], vec![]).await;
    t.set(
        &t.f.owner_tok,
        "s1",
        None,
        json!([[0, 0, "0"], [1, 0, "10"], [50, 0, "20"]]),
    )
    .await;
    add(&t, "s1", vec![scale("s", range(0, 0, 60, 0))]).await;
    let (_, s) = t.open(&t.f.owner_tok, "s1").await;
    let top = || range(0, 0, 1, 0);
    let v = ask(&t, &t.f.owner_tok, "s1", Some(&s), top()).await.ok();
    // 20 is out of the area and still the highest: 10 is halfway.
    assert_eq!(fill(&v, 1, 0), "#808080", "{v}");
    let v = t
        .set(&t.f.owner_tok, "s1", Some(&s), json!([[50, 0, "10"]]))
        .await;
    let rev = v["rev"].clone();
    let v = ask(&t, &t.f.owner_tok, "s1", Some(&s), top()).await.ok();
    assert_eq!((fill(&v, 1, 0), &v["rev"]), (json!("#ffffff"), &rev), "{v}");
}

// ── what a request may ask, and what it gets ────────────────────────────────

#[tokio::test]
async fn an_area_is_checked() {
    let t = T::new(vec![pivot("p1", 0, 0)], vec![]).await;
    for (area, ok) in [
        (range(0, 0, 4_999, 0), true),
        (range(0, 0, 5_000, 0), false),
        (range(0, 0, u32::MAX, u32::MAX), false),
        (range(5, 0, 4, 0), false),
        (range(0, 0, 0, 99_999), false),
    ] {
        let r = ask(&t, &t.f.viewer_tok, "s1", None, area.clone()).await;
        let want = if ok {
            StatusCode::OK
        } else {
            StatusCode::BAD_REQUEST
        };
        assert_eq!(r.0, want, "{area}: {}", r.1);
        if !ok {
            assert_eq!(
                (&r.1["code"], &r.1["details"]["field"]),
                (&json!("invalid_input"), &json!("range"))
            );
        }
    }
    for tab in ["t1", "p1"] {
        let r = ask(&t, &t.f.viewer_tok, tab, None, range(0, 0, 1, 1)).await;
        assert_eq!(
            (r.0, &r.1["code"]),
            (StatusCode::BAD_REQUEST, &json!("invalid_input")),
            "{tab}"
        );
    }
    let r = ask(&t, &t.f.viewer_tok, "gone", None, range(0, 0, 1, 1)).await;
    assert_eq!(r.0, StatusCode::NOT_FOUND);
    let v = view(&t, &t.f.viewer_tok, "s1").await;
    assert_eq!(
        (&v["cells"], &v["styles"], &v["skipped"]),
        (&json!([]), &json!([]), &json!([]))
    );
}

#[tokio::test]
async fn rules_merge_in_order_and_leave_cells_under_a_table_alone() {
    let t = T::new(vec![], vec![]).await;
    let near = table("near", "Near", 5, 0, t.f.table_source("orders"));
    let ops = json!([{ "op": "object_insert", "object": near }]);
    t.ops(&t.f.owner_tok, "s1", None, ops).await.ok();
    t.set(
        &t.f.owner_tok,
        "s1",
        None,
        json!([[0, 0, "5"], [1, 0, "50"], [2, 0, "2026-12-27"]]),
    )
    .await;
    let on = range(0, 0, 12, 0);
    let mut first = rule("stop", on.clone(), gt("100"), "#000001");
    first["stop"] = json!(true);
    let mut bold = rule("bold", on.clone(), gt("10"), "#000002");
    bold["style"] = json!({ "b": true });
    add(
        &t,
        "s1",
        vec![
            first,
            bold,
            rule("fill", on.clone(), gt("1"), "#000003"),
            rule("late", on.clone(), gt("1"), "#000004"),
            rule("blank", on, json!({ "kind": "empty" }), "#000005"),
            rule("tops", range(3, 0, 12, 0), formula("=ROW()>1"), "#000006"),
        ],
    )
    .await;
    let v = view(&t, &t.f.owner_tok, "s1").await;
    let styles = &v["styles"];
    let style = |r: u32| {
        let cells = v["cells"].as_array().unwrap();
        let hit = cells.iter().find(|x| x[0] == r).unwrap_or(&Value::Null);
        hit.get(2).map_or(Value::Null, |i| {
            styles[i.as_u64().unwrap() as usize].clone()
        })
    };
    assert_eq!(style(0), json!({ "fill": "#000003" }));
    assert_eq!(style(1), json!({ "b": true, "fill": "#000003" }));
    assert_eq!(
        style(2),
        json!({ "fill": "#000001" }),
        "a date is its serial, and the rule stops"
    );
    assert_eq!(style(3), json!({ "fill": "#000005" }), "a blank cell");
    // The table takes A6:A10.
    assert_eq!((style(5), style(9)), (Value::Null, Value::Null), "{v}");
    assert_eq!(style(10), json!({ "fill": "#000005" }));
}

#[tokio::test]
async fn a_formula_that_costs_too_much_or_fails_leaves_the_others() {
    let t = T::new(vec![], vec![]).await;
    t.set(
        &t.f.owner_tok,
        "s1",
        None,
        json!([[0, 0, "5"], [99_000, 0, "1"]]),
    )
    .await;
    let on = range(0, 0, 4_999, 0);
    add(
        &t,
        "s1",
        vec![
            rule("slow", on.clone(), formula("=SUM($A:$A)>A1"), "#000001"),
            rule("broken", on.clone(), formula("=1/0>1"), "#000002"),
            rule("fine", on.clone(), gt("1"), "#000003"),
        ],
    )
    .await;
    let v = ask(&t, &t.f.viewer_tok, "s1", None, on).await.ok();
    assert_eq!(v["cells"], json!([[0, 0, 0]]));
    assert_eq!(v["styles"], json!([{ "fill": "#000003" }]));
    let want = [("slow", "too_slow"), ("broken", "formula_error")];
    let want: Vec<_> = want
        .iter()
        .map(|x| (x.0.to_string(), x.1.to_string()))
        .collect();
    assert_eq!(skipped(&v), want);
}

/// Rules out of time cost the viewer their model. They are not tried again for a minute, so the
/// next reads find it.
#[tokio::test]
async fn formula_rules_out_of_time_are_not_started_again_at_once() {
    let none = |st: &mut egret_sheets::SheetsApiState| {
        st.sheets.limits.rule_timeout = Duration::ZERO;
    };
    let t = T::with(vec![], vec![], none).await;
    t.set(&t.f.owner_tok, "s1", None, json!([[0, 0, "5"]]))
        .await;
    let on = range(0, 0, 9, 0);
    add(
        &t,
        "s1",
        vec![
            rule("slow", on.clone(), formula("=A1>1"), "#000001"),
            rule("fine", on.clone(), gt("1"), "#000003"),
        ],
    )
    .await;
    let cache = &t.f.state.sheets.cache;
    let ask = || async {
        let v = ask(&t, &t.f.viewer_tok, "s1", None, on.clone()).await.ok();
        assert_eq!(skipped(&v), all(&["slow"], "too_slow"));
        assert_eq!(fill(&v, 0, 0), "#000003", "the other rule answers");
        cache.len()
    };
    let before = cache.len();
    assert_eq!(ask().await, before, "the rules ran, the model is gone");
    assert_eq!(ask().await, before + 1, "they did not run");
    assert_eq!(ask().await, before + 1);
    t.pass(Duration::from_secs(61));
    assert_eq!(ask().await, before, "a minute later they get another try");
    // An edit gives them one at once.
    assert_eq!(ask().await, before + 1);
    t.set(&t.f.owner_tok, "s1", None, json!([[1, 0, "7"]]))
        .await;
    let before = cache.len();
    assert_eq!(ask().await, before);
}

#[derive(Clone, Default)]
struct Lines(Arc<Mutex<Vec<u8>>>);
impl std::io::Write for Lines {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn no_rule_text_or_value_in_logs() {
    let lines = Lines::default();
    let to = lines.clone();
    let sub = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::DEBUG)
        .with_ansi(false)
        .without_time()
        .with_writer(move || to.clone())
        .finish();
    let _ = tracing::subscriber::set_global_default(sub);
    tracing::warn!("the log is read");
    let t = T::new(vec![], vec![]).await;
    t.set(
        &t.f.owner_tok,
        "s1",
        None,
        json!([[0, 0, "88008135481"], [0, 1, "tiger-lily"]]),
    )
    .await;
    let text = json!({ "kind": "text", "op": "equals", "value": "tiger-lily" });
    add(
        &t,
        "s1",
        vec![
            rule("a", range(0, 0, 0, 0), gt("88008135480"), "#000001"),
            rule("b", range(0, 1, 0, 1), text, "#000002"),
            rule(
                "c",
                range(0, 0, 0, 1),
                formula("=1/0>99313377770"),
                "#000003",
            ),
        ],
    )
    .await;
    let before = lines.0.lock().unwrap().len();
    let v = view(&t, &t.f.viewer_tok, "s1").await;
    assert_eq!(v["cells"].as_array().unwrap().len(), 2);
    let log = String::from_utf8_lossy(&lines.0.lock().unwrap()[before.min(1)..]).into_owned();
    assert!(log.contains("the log is read") || before > 0);
    let log = &log[before.saturating_sub(1)..];
    // SQL text of the metadata store is logged by sqlx; bound values are not.
    // Ten digits and more: how long a statement took has as many as it likes, but not these.
    for secret in ["8800813548", "tiger-lily", "99313377770"] {
        assert!(!log.contains(secret), "{secret} is logged");
    }
}
