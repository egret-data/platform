//! G7b B2 — what a rule and alternating colours may hold: every limit at its edge and one past
//! it, and what a viewer refused a table's source sees of its rules.

mod common;

use axum::http::StatusCode;
use common::*;
use egret_core::{ColumnMeta, Error, TabularResult, UserId};
use egret_query_api::{Limits, QueryExecPort};
use egret_sheets::sheet::cond_rules::{
    check_band, check_counts, check_rule, Issue, Place, TABLE_RULE_REASON,
};
use egret_sheets::{Banding, CondRule};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

fn names() -> Vec<String> {
    vec!["Plan".into(), "Rates".into()]
}

fn check(rule: Value, table: bool) -> Result<(), Issue> {
    let rule: CondRule = serde_json::from_value(rule).expect("a rule");
    let sheets = names();
    let sheet = Place::Sheet {
        sheets: &sheets,
        sheet: 0,
    };
    check_rule(&rule, if table { &Place::Table } else { &sheet })
}

fn cells() -> Value {
    json!({ "kind": "cells", "ranges": [{ "r0": 0, "c0": 0, "r1": 9, "c1": 0 }] })
}

fn columns() -> Value {
    json!({ "kind": "columns", "columns": ["amount"] })
}

fn rule(target: Value, when: Value) -> Value {
    let mut r = json!({ "id": "a", "target": target, "when": when });
    if when["kind"] != "scale" {
        r["style"] = json!({ "b": true });
    }
    r
}

#[track_caller]
fn ok(r: Value) {
    check(r.clone(), false).unwrap_or_else(|e| panic!("{e:?}: {r}"));
}

#[track_caller]
fn bad(r: Value, field: &str) -> String {
    let (at, reason) = check(r.clone(), false).expect_err(&r.to_string());
    assert_eq!(at, field, "{reason}: {r}");
    reason
}

fn with(mut r: Value, path: &str, v: Value) -> Value {
    *r.pointer_mut(path).unwrap_or_else(|| panic!("{path}")) = v;
    r
}

fn number(op: &str, a: &str, b: Option<&str>) -> Value {
    rule(
        cells(),
        json!({ "kind": "number", "op": op, "a": a, "b": b }),
    )
}

fn formula(f: &str) -> Value {
    rule(cells(), json!({ "kind": "formula", "formula": f }))
}

#[test]
fn ids() {
    let base = number("gt", "1", None);
    for id in ["a", "cf_1a2b3c4d", &"x".repeat(32)] {
        ok(with(base.clone(), "/id", json!(id)));
    }
    for id in ["", "A", "a-b", "a b", "é", "a\n", &"x".repeat(33)] {
        bad(with(base.clone(), "/id", json!(id)), "id");
    }
}

#[test]
fn ranges_and_columns() {
    let base = number("gt", "1", None);
    let one = json!({ "r0": 0, "c0": 0, "r1": 0, "c1": 0 });
    let many = |n: usize| json!(vec![one.clone(); n]);
    // Ranges of one rule may share cells.
    ok(with(base.clone(), "/target/ranges", many(20)));
    bad(
        with(base.clone(), "/target/ranges", many(21)),
        "target.ranges",
    );
    bad(
        with(base.clone(), "/target/ranges", many(0)),
        "target.ranges",
    );
    ok(with(
        base.clone(),
        "/target/ranges/0",
        json!({ "r0": 0, "c0": 0, "r1": 99_999, "c1": 701 }),
    ));
    for (r1, c1) in [(100_000, 0), (0, 702)] {
        let r = json!({ "r0": 0, "c0": 0, "r1": r1, "c1": c1 });
        bad(
            with(base.clone(), "/target/ranges/0", r),
            "target.ranges[0]",
        );
    }
    let mut two = with(base.clone(), "/target/ranges", many(2));
    two["target"]["ranges"][1] = json!({ "r0": 3, "c0": 0, "r1": 2, "c1": 0 });
    bad(two, "target.ranges[1]");

    let table = rule(columns(), json!({ "kind": "empty" }));
    let col = |v: Value| check(with(table.clone(), "/target/columns", v), true);
    assert!(col(json!(vec!["x"; 20])).is_ok() && col(json!(["é".repeat(255)])).is_ok());
    assert_eq!(col(json!(vec!["x"; 21])).unwrap_err().0, "target.columns");
    assert_eq!(col(json!([])).unwrap_err().0, "target.columns");
    assert_eq!(col(json!(["x", ""])).unwrap_err().0, "target.columns[1]");
    assert_eq!(
        col(json!(["x".repeat(256)])).unwrap_err().0,
        "target.columns[0]"
    );
}

#[test]
fn each_list_takes_its_own_target() {
    bad(rule(columns(), json!({ "kind": "empty" })), "target.kind");
    let e = check(rule(cells(), json!({ "kind": "empty" })), true).unwrap_err();
    assert_eq!(e.0, "target.kind");
}

#[test]
fn numbers() {
    let long = "9".repeat(128);
    for n in [
        "0",
        "-1.5",
        "+3",
        ".5",
        "5.",
        "1e300",
        "1.5E-3",
        "12345678901234567890.123",
        &long,
    ] {
        ok(number("gt", n, None));
    }
    for n in [
        "",
        " 1",
        "1,5",
        "abc",
        "NaN",
        "inf",
        "-",
        ".",
        "1e",
        "0x10",
        "٣",
        &format!("{long}9"),
    ] {
        bad(number("gt", n, None), "when.a");
    }
    for op in ["between", "not_between"] {
        ok(number(op, "10", Some("1")));
        bad(number(op, "1", None), "when.b");
        bad(number(op, "1", Some("x")), "when.b");
    }
    for op in ["gt", "gte", "lt", "lte", "eq", "ne"] {
        bad(number(op, "1", Some("2")), "when.b");
    }
}

#[test]
fn texts() {
    let text = |v: &str| {
        rule(
            cells(),
            json!({ "kind": "text", "op": "contains", "value": v }),
        )
    };
    ok(text(" "));
    ok(text(&"ộ".repeat(255)));
    bad(text(&"ộ".repeat(256)), "when.value");
    bad(text(""), "when.value");
}

#[test]
fn styles_and_colours() {
    let base = number("gt", "1", None);
    ok(with(base.clone(), "/style", json!({ "b": false })));
    bad(with(base.clone(), "/style", json!({})), "style");
    bad(with(base.clone(), "/style", Value::Null), "style");
    ok(with(
        base.clone(),
        "/style",
        json!({ "fill": "#FDE2E1", "color": "#000000" }),
    ));
    for c in [
        "", "red", "#fff", "#fffffff", "#gggggg", "ffffff", "#fffff", "#ffffé", "#ff ff f",
    ] {
        bad(
            with(base.clone(), "/style", json!({ "fill": c })),
            "style.fill",
        );
        bad(
            with(base.clone(), "/style", json!({ "color": c })),
            "style.color",
        );
    }
}

fn scale(min: Value, mid: Value, max: Value) -> Value {
    rule(
        cells(),
        json!({ "kind": "scale", "min": min, "mid": mid, "max": max }),
    )
}

fn point(kind: &str, value: Option<&str>) -> Value {
    json!({ "kind": kind, "value": value, "color": "#63be7b" })
}

#[test]
fn scales() {
    let (min, max) = (point("min", None), point("max", None));
    ok(scale(min.clone(), Value::Null, max.clone()));
    for kind in ["number", "percent", "percentile"] {
        let p = point(kind, Some("50"));
        ok(scale(p.clone(), p.clone(), p.clone()));
        bad(
            scale(point(kind, None), Value::Null, max.clone()),
            "when.min.value",
        );
        bad(
            scale(min.clone(), point(kind, Some("x")), max.clone()),
            "when.mid.value",
        );
    }
    for kind in ["percent", "percentile"] {
        for v in ["0", "100", "99.9"] {
            ok(scale(min.clone(), point(kind, Some(v)), max.clone()));
        }
        for v in ["-0.1", "100.1", "1e999"] {
            bad(
                scale(min.clone(), point(kind, Some(v)), max.clone()),
                "when.mid.value",
            );
        }
    }
    ok(scale(
        point("number", Some("-1e308")),
        Value::Null,
        max.clone(),
    ));
    bad(
        scale(min.clone(), Value::Null, point("number", Some("1e309"))),
        "when.max.value",
    );
    bad(
        scale(point("min", Some("1")), Value::Null, max.clone()),
        "when.min.value",
    );
    // Each end has its own word; the middle has neither.
    bad(
        scale(max.clone(), Value::Null, max.clone()),
        "when.min.kind",
    );
    bad(
        scale(min.clone(), Value::Null, min.clone()),
        "when.max.kind",
    );
    bad(
        scale(min.clone(), min.clone(), max.clone()),
        "when.mid.kind",
    );
    let mut wrong = min.clone();
    wrong["color"] = json!("green");
    bad(scale(wrong, Value::Null, max.clone()), "when.min.color");
    // Its colours are its own.
    let mut styled = scale(min.clone(), Value::Null, max.clone());
    styled["style"] = json!({ "b": true });
    bad(styled, "style");
}

#[test]
fn a_table_takes_no_percentile_and_no_formula() {
    let on_table = |when: Value| check(rule(columns(), when), true);
    let s = |k: &str| json!({ "kind": "scale", "min": point("min", None), "max": point(k, Some("90")) });
    assert!(on_table(s("percent")).is_ok() && on_table(s("number")).is_ok());
    let says = |field: &str| Err((field.to_string(), TABLE_RULE_REASON.to_string()));
    assert_eq!(on_table(s("percentile")), says("when.max.kind"));
    let f = json!({ "kind": "formula", "formula": "=A1>1" });
    assert_eq!(on_table(f), says("when.kind"));
    assert_eq!(
        TABLE_RULE_REASON,
        "Use a calculated column, then colour that column"
    );
}

#[test]
fn formulas() {
    for f in [
        "=A1>1",
        "=$A1>B$1",
        "=Rates!A1>1",
        "=COUNTIF(A:A,A1)>1",
        "=TODAY()>A1",
        "=A1=\"[x]\"",
        "=#REF!>1",
        "=rates!A1>1",
        "='Rates'!A1>1",
        "=A1=\"Gone!A1\"",
    ] {
        ok(formula(f));
    }
    for f in ["", "=", "= ", "A1>1", "TRUE", "+A1"] {
        let says = "A custom formula starts with =, such as =$A1>100";
        assert_eq!(bad(formula(f), "when.formula"), says);
    }
    for f in [
        "=RAND()>0.5",
        "=INDIRECT(\"A1\")",
        "=OFFSET(A1,1,1)>1",
        "=IF(A1>1,RANDBETWEEN(1,2),0)",
    ] {
        let reason = bad(formula(f), "when.formula");
        assert!(reason.starts_with("Egret does not support "), "{reason}");
    }
    for f in [
        "=SUM(Orders[Amount])>1",
        "='My table'[Amount]=A1",
        "=[@Amount]>1",
    ] {
        let says = "A rule's formula can't read a table. Point it at a cell that does";
        assert_eq!(bad(formula(f), "when.formula"), says);
    }
    for f in [
        "=__x!A1>1",
        "=__cf!A1",
        "='__x'!A1:B2=1",
        "=__X!$A$1",
        "=SUM(__cf!A:A)>1",
        "=Gone!A1>1",
        "=A1>SUM('Not here'!A:A)",
        "=AND(Rates!A1>1,Gone!$A$1:$B$2>1)",
    ] {
        let says = "This formula refers to a sheet that does not exist";
        assert_eq!(bad(formula(f), "when.formula"), says, "{f}");
    }
    for f in [
        "=A1>",
        "=)",
        "=Rates!INDIRECT(\"A1\")",
        "=SUM(A1:INDEX(B:B,3))>1",
    ] {
        bad(formula(f), "when.formula");
    }
}

/// Refused on save is only what no part of a sheet could ever show: the rest depends on how much
/// of it is asked for.
#[test]
fn only_a_formula_that_can_never_run_is_too_slow_to_save() {
    for f in [
        "=FACT(1E12)>1",
        "=FACT(A1+1)>1",
        "=A1>WORKDAY(1,1E9)+COMBIN(1E9,5E8)",
    ] {
        let says = bad(formula(f), "when.formula");
        assert!(says.contains(" would take too long in a rule"), "{says}");
    }
    for f in [
        "=A1>AVERAGE(A:A)",
        "=FACT(A1)>100",
        "=VLOOKUP(A1,$A:$B,2,FALSE)>1",
        "=SUMPRODUCT($A$1:$A$1000*1)>1",
    ] {
        ok(formula(f));
    }
}

#[test]
fn a_formula_counts_a_reference_as_two() {
    let text = |n: usize, r: &str| format!("={r}=\"{}\"", "x".repeat(n));
    // `=`, a reference, `=`, two quotes: 6 with a reference of any length.
    for r in ["A1", "$ZZ$99999", "'Rates'!$ZZ$99999", "Rates!A1", "#REF!"] {
        ok(formula(&text(249, r)));
        let says = "A rule's formula can have up to 255 characters";
        assert_eq!(bad(formula(&text(250, r)), "when.formula"), says, "{r}");
    }
    // Far too long is refused without being parsed: the tail names a sheet that does not exist,
    // which a parsed formula would be refused for with another sentence. No wall clock: a loaded
    // machine can only make this slower, never wrong.
    let too_long = format!("=Gone!A1&\"{}\"", "x".repeat(40_000));
    assert!(too_long.len() > 32 * 1024);
    let says = "A rule's formula can have up to 255 characters";
    assert_eq!(bad(formula(&too_long), "when.formula"), says);
}

#[test]
fn counts_of_a_list() {
    let sheets = names();
    let sheet = Place::Sheet {
        sheets: &sheets,
        sheet: 0,
    };
    let list =
        |n: usize, r: Value| -> Vec<CondRule> { vec![serde_json::from_value(r).unwrap(); n] };
    let plain = number("gt", "1", None);
    assert!(check_counts(&list(100, plain.clone()), &sheet).is_ok());
    assert_eq!(
        check_counts(&list(101, plain.clone()), &sheet).unwrap_err(),
        "A sheet can have up to 100 rules"
    );
    assert!(check_counts(&list(100, plain.clone()), &Place::Table).is_ok());
    assert_eq!(
        check_counts(&list(101, plain), &Place::Table).unwrap_err(),
        "A table can have up to 100 rules"
    );
    assert!(check_counts(&list(10, formula("=A1")), &sheet).is_ok());
    assert_eq!(
        check_counts(&list(11, formula("=A1")), &sheet).unwrap_err(),
        "A sheet can have up to 10 custom formula rules"
    );
}

#[test]
fn bands() {
    let base = json!({ "id": "b", "range": { "r0": 0, "c0": 0, "r1": 99_999, "c1": 701 },
        "header": "#111827", "first": "#ffffff", "second": "#F3F4F6" });
    let run = |v: Value| check_band(&serde_json::from_value::<Banding>(v).unwrap());
    assert!(run(base.clone()).is_ok());
    for (path, v, field) in [
        ("/id", json!("B"), "id"),
        ("/range/r1", json!(100_000), "range"),
        ("/range/c1", json!(702), "range"),
        ("/range/r0", json!(100_000), "range"),
        ("/header", json!("x"), "header"),
        ("/first", json!("#fff"), "first"),
        ("/second", json!(""), "second"),
    ] {
        assert_eq!(
            run(with(base.clone(), path, v)).unwrap_err().0,
            field,
            "{path}"
        );
    }
}

// ── who sees a table's rules ─────────────────────────────────────────────────

/// Describes every table, but refuses `refused` and is down for `down`.
#[derive(Default)]
struct Gate {
    refused: Mutex<Option<Uuid>>,
    down: Mutex<Option<Uuid>>,
}

#[async_trait::async_trait]
impl QueryExecPort for Gate {
    async fn describe_as(
        &self,
        _ws: Uuid,
        _db: Uuid,
        who: UserId,
        _sql: &str,
    ) -> Result<Vec<ColumnMeta>, Error> {
        if *self.refused.lock().unwrap() == Some(who.0) {
            return Err(Error::Forbidden);
        }
        if *self.down.lock().unwrap() == Some(who.0) {
            return Err(Error::DependencyUnavailable("engine".into()));
        }
        Ok(vec![ColumnMeta {
            name: "salary".into(),
            ty: "bigint".into(),
        }])
    }

    async fn execute_as(
        &self,
        _ws: Uuid,
        _db: Uuid,
        _who: UserId,
        _sql: &str,
        _limits: Limits,
    ) -> Result<TabularResult, Error> {
        Err(Error::DependencyUnavailable("engine".into()))
    }

    /// The columns never change here.
    async fn schema_log_as_service(
        &self,
        _: Uuid,
        _: Uuid,
        _: &str,
        _: &str,
        _: &str,
        _: std::time::Duration,
    ) -> Result<Vec<egret_query_api::SchemaLogLine>, Error> {
        let line = |id| egret_query_api::SchemaLogLine {
            snapshot: Some(id),
            schema: Some(0),
            entries: 1,
        };
        Ok((0..1_000).map(line).collect())
    }
}

#[tokio::test]
async fn a_viewer_refused_the_source_gets_no_rule_in_the_header() {
    let gate = Arc::new(Gate::default());
    let exec = gate.clone();
    let f = fixture_with(|st| {
        st.exec = exec;
        st.sheets.doc_schema = 2;
    })
    .await;
    let mut table = json!({ "type": "table", "id": "t1", "name": "People",
        "anchor": { "r": 0, "c": 0 }, "size": { "rows": 5, "cols": 1 },
        "source": f.table_source("people") });
    let r = json!({ "id": "cf_pay", "target": { "kind": "columns", "columns": ["salary"] },
        "when": { "kind": "number", "op": "gt", "a": "48151623" }, "style": { "fill": "#fde2e1" } });
    table["cond_formats"] = json!([r]);
    let doc = json!({ "schema": 2, "active_tab": "s1", "tabs": [
        { "key": "s1", "name": "Sheet 1", "kind": "sheet", "objects": [table] }] });
    let body = json!({ "name": "wb", "doc": doc });
    let (s, v) = f.call("POST", "", &f.owner_tok, Some(body)).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    let wb: Uuid = v["id"].as_str().unwrap().parse().unwrap();

    // Someone who may read the source gets the rules, as the author; while the engine is down
    // nobody can tell who may, so nobody gets them.
    for down in [Some(f.viewer), None] {
        *gate.down.lock().unwrap() = down;
        let (s, v) = f.open(wb, "s1", &f.viewer_tok).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        let want = if down.is_some() {
            Value::Null
        } else {
            json!([r])
        };
        assert_eq!(v["objects"][0]["cond_formats"], want, "{v}");
    }
    *gate.refused.lock().unwrap() = Some(f.viewer);
    let (s, v) = f.open(wb, "s1", &f.viewer_tok).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["objects"][0]["error"], "source_forbidden", "{v}");
    let text = v.to_string();
    for secret in ["cond_formats", "salary", "48151623", "cf_pay"] {
        assert!(!text.contains(secret), "{secret}: {text}");
    }
}
