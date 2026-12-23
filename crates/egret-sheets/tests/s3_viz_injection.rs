//! S3 B2: hostile text never reaches SQL as anything but a bound param or a quoted identifier.
use std::collections::BTreeMap;

use egret_query_api::Param;
use egret_sheets::calc::CalcPlan;
use egret_sheets::dto::{ColumnMeta, ColumnType, FilterOp, FilterSpec};
use egret_sheets::viz::plan::{plan, VizInput};
use egret_sheets::viz::{SheetViz, VizError, VizOrderBy, VizParams, VizSource, VizSpec};
use proptest::prelude::*;
use sqlparser::dialect::GenericDialect;
use sqlparser::parser::Parser;

fn col(id: &str, ty: ColumnType) -> ColumnMeta {
    ColumnMeta {
        id: id.into(),
        title: id.into(),
        ty,
        key: false,
        masked: Some(false),
        calc: false,
        formula: None,
        error: None,
    }
}

fn viz(spec: VizSpec, filters: Vec<FilterSpec>) -> SheetViz {
    SheetViz {
        source: VizSource {
            tab: Some("t1".into()),
            pivot: None,
            range: None,
        },
        viz_type: "pivot_table".into(),
        params: VizParams {
            version: 2,
            spec,
            settings: serde_json::json!({}),
        },
        filters,
    }
}

fn spec(dims: &[&str], metrics: &[&str]) -> VizSpec {
    VizSpec {
        metrics: metrics.iter().map(|s| s.to_string()).collect(),
        dimensions: dims.iter().map(|s| s.to_string()).collect(),
        rollup_groups: dims.iter().map(|d| vec![d.to_string()]).collect(),
        row_limit: 100,
        ..VizSpec::default()
    }
}

fn parses_as_one_statement(sql: &str) {
    let stmts = Parser::parse_sql(&GenericDialect {}, sql).unwrap_or_else(|e| panic!("{e}: {sql}"));
    assert_eq!(stmts.len(), 1, "{sql}");
}

/// Placeholders as the engine's parser sees them (a `?` inside a quoted identifier is not one).
fn placeholders(sql: &str) -> usize {
    use sqlparser::tokenizer::{Token, Tokenizer};
    Tokenizer::new(&GenericDialect {}, sql)
        .tokenize()
        .unwrap()
        .iter()
        .filter(|t| matches!(t, Token::Placeholder(p) if p == "?"))
        .count()
}

const HOSTILE_NAMES: &[&str] = &[
    "select",
    "a\"b",
    "x'y",
    "—",
    "a b",
    "sum:x",
    "\\",
    "x) FROM t; --",
    "/*",
    "--",
];
const HOSTILE_VALUES: &[&str] = &[
    "'; DROP TABLE x; --",
    "/*",
    "\\",
    "’",
    "\" OR 1=1 --",
    "?",
    "a\nb",
];

#[test]
fn hostile_column_names_are_quoted_everywhere_and_parse_as_one_statement() {
    for name in HOSTILE_NAMES {
        let columns = vec![
            col(name, ColumnType::S),
            col("n", ColumnType::N),
            col("d", ColumnType::D),
        ];
        let mut s = spec(&[name], &["count:*", "count_distinct:n"]);
        s.orderby = vec![VizOrderBy {
            field: name.to_string(),
            desc: false,
        }];
        let metric = format!("count_distinct:{name}");
        s.metrics.push(metric);
        let p = plan(&VizInput {
            calc: &CalcPlan::bare("\"t\"", &[]),
            columns: &columns,
            viz: &viz(s, vec![]),
            max_rows: 100,
        })
        .unwrap_or_else(|e| panic!("{name}: {e:?}"));
        parses_as_one_statement(&p.sql);
        let quoted = format!("\"{}\"", name.replace('"', "\"\""));
        assert!(p.sql.contains(&quoted), "{name}: {}", p.sql);
    }
}

#[test]
fn a_metric_name_that_tries_to_close_the_call_is_field_missing() {
    let columns = vec![col("x", ColumnType::N)];
    let s = spec(&[], &["sum:x) FROM t; --"]);
    let e = plan(&VizInput {
        calc: &CalcPlan::bare("\"t\"", &[]),
        columns: &columns,
        viz: &viz(s, vec![]),
        max_rows: 100,
    })
    .unwrap_err();
    assert_eq!(e, VizError::FieldMissing(vec!["x) FROM t; --".into()]));
}

#[test]
fn hostile_filter_values_are_params_only() {
    let columns = vec![col("status", ColumnType::S), col("n", ColumnType::N)];
    for v in HOSTILE_VALUES {
        let f = FilterSpec {
            column: "status".into(),
            op: FilterOp::Eq,
            values: Some(vec![v.to_string()]),
        };
        let p = plan(&VizInput {
            calc: &CalcPlan::bare("\"t\"", &[]),
            columns: &columns,
            viz: &viz(spec(&["status"], &["count:*"]), vec![f]),
            max_rows: 100,
        })
        .unwrap();
        parses_as_one_statement(&p.sql);
        assert_eq!(p.params, vec![Param::Str(v.to_string())]);
        if v.len() > 1 {
            assert!(!p.sql.contains(v), "{v} leaked: {}", p.sql);
        }
        assert_eq!(placeholders(&p.sql), 1, "{}", p.sql);
    }
}

#[test]
fn hostile_in_list_and_like_values_are_params_only() {
    let columns = vec![col("status", ColumnType::S)];
    for op in [
        FilterOp::In,
        FilterOp::NotIn,
        FilterOp::Contains,
        FilterOp::StartsWith,
    ] {
        let f = FilterSpec {
            column: "status".into(),
            op,
            values: Some(vec!["'; DROP TABLE x; --".into(), "%".into()]),
        };
        let r = plan(&VizInput {
            calc: &CalcPlan::bare("\"t\"", &[]),
            columns: &columns,
            viz: &viz(spec(&["status"], &["count:*"]), vec![f]),
            max_rows: 100,
        });
        if let Ok(p) = r {
            parses_as_one_statement(&p.sql);
            assert!(!p.sql.contains("DROP"), "{}", p.sql);
        }
    }
}

#[test]
fn hostile_filter_column_is_field_missing_not_sql() {
    let columns = vec![col("status", ColumnType::S)];
    let f = FilterSpec {
        column: "status\" = 1 OR \"1".into(),
        op: FilterOp::Eq,
        values: Some(vec!["x".into()]),
    };
    let e = plan(&VizInput {
        calc: &CalcPlan::bare("\"t\"", &[]),
        columns: &columns,
        viz: &viz(spec(&["status"], &["count:*"]), vec![f]),
        max_rows: 100,
    })
    .unwrap_err();
    assert!(matches!(e, VizError::FieldMissing(_)), "{e:?}");
}

#[test]
fn hostile_range_ref_text_in_source_does_not_reach_the_plan() {
    // The plan never reads `source`: a range ref (or anything else) in it cannot enter SQL.
    let columns = vec![col("a", ColumnType::S)];
    let mut v = viz(spec(&["a"], &["count:*"]), vec![]);
    v.source = VizSource {
        tab: Some("t1'; DROP TABLE x;--".into()),
        pivot: Some("p\"".into()),
        range: Some(serde_json::json!({"tab": "'; --", "range": {"r0": "1; DROP"}})),
    };
    let p = plan(&VizInput {
        calc: &CalcPlan::bare("\"t\"", &[]),
        columns: &columns,
        viz: &v,
        max_rows: 100,
    })
    .unwrap();
    assert!(
        !p.sql.contains("DROP") && !p.sql.contains("t1"),
        "{}",
        p.sql
    );
}

#[test]
fn hostile_temporal_unit_and_zone_text_is_refused_not_rendered() {
    let columns = vec![col("d", ColumnType::D)];
    let mut s = spec(&["d"], &["count:*"]);
    s.temporal_units = BTreeMap::from([("d".into(), "month') FROM t; --".into())]);
    let e = plan(&VizInput {
        calc: &CalcPlan::bare("\"t\"", &[]),
        columns: &columns,
        viz: &viz(s, vec![]),
        max_rows: 100,
    })
    .unwrap_err();
    assert!(matches!(e, VizError::BadTemporalUnit(_)));
    let mut s = spec(&["d"], &["count:*"]);
    s.temporal_units = BTreeMap::from([("d\"; --".into(), "month".into())]);
    assert!(plan(&VizInput {
        calc: &CalcPlan::bare("\"t\"", &[]),
        columns: &columns,
        viz: &viz(s, vec![]),
        max_rows: 100
    })
    .is_err());
}

#[test]
fn formula_text_never_enters_viz_sql() {
    // A calculated column's formula text is carried by the S2 relation as bound params only.
    let mut calc = CalcPlan::bare("\"t\"", &[]);
    calc.relation = "(SELECT *, (?) AS \"c__v\", NULL AS \"c__e\" FROM \"t\") AS \"__calc\"".into();
    calc.params = vec![Param::Str("=1'; DROP TABLE x;--".into())];
    calc.calcs = vec![egret_sheets::calc::CalcOut {
        id: "c".into(),
        name: "C".into(),
        formula: "=1'; DROP TABLE x;--".into(),
        engine_ty: "double".into(),
        error: None,
        shadowed: false,
    }];
    let mut columns = vec![col("a", ColumnType::S)];
    columns.push(ColumnMeta {
        calc: true,
        formula: Some("=1'; DROP TABLE x;--".into()),
        ..col("c", ColumnType::N)
    });
    let p = plan(&VizInput {
        calc: &calc,
        columns: &columns,
        viz: &viz(spec(&["a"], &["sum:c"]), vec![]),
        max_rows: 100,
    })
    .unwrap();
    assert!(!p.sql.contains("DROP"), "{}", p.sql);
    assert_eq!(p.params, vec![Param::Str("=1'; DROP TABLE x;--".into())]);
}

fn arb_text() -> impl Strategy<Value = String> {
    prop_oneof![
        Just("a".to_string()),
        Just("a\"b".to_string()),
        Just("x'y".to_string()),
        Just("'; DROP TABLE x; --".to_string()),
        Just("select".to_string()),
        Just("sum:x".to_string()),
        "[ -~]{0,12}",
        any::<String>(),
    ]
}

fn arb_ty() -> impl Strategy<Value = ColumnType> {
    prop_oneof![
        Just(ColumnType::N),
        Just(ColumnType::S),
        Just(ColumnType::B),
        Just(ColumnType::D),
        Just(ColumnType::Ts)
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]
    #[test]
    fn any_viz_that_plans_is_exactly_one_statement(
        names in proptest::collection::vec((arb_text(), arb_ty()), 1..6),
        pick in proptest::collection::vec(0usize..8, 0..5),
        aggs in proptest::collection::vec(prop_oneof![Just("sum"), Just("avg"), Just("min"), Just("max"), Just("count"), Just("count_distinct"), Just("count_star")], 0..4),
        units in proptest::collection::vec(prop_oneof![Just("day"), Just("week"), Just("month"), Just("quarter"), Just("year"), arb_text().prop_map(|s| Box::leak(s.into_boxed_str()) as &'static str)], 0..3),
        fvals in proptest::collection::vec(arb_text(), 0..3),
        fcol in 0usize..8,
        vtype in prop_oneof![Just("pivot_table"), Just("bar"), Just("line"), Just("pie"), Just("scalar")],
    ) {
        let mut seen = std::collections::HashSet::new();
        let columns: Vec<ColumnMeta> = names.iter().filter(|(n, _)| seen.insert(n.clone())).map(|(n, t)| col(n, *t)).collect();
        let name_at = |i: usize| columns[i % columns.len()].id.clone();
        let dims: Vec<String> = { let mut d: Vec<String> = pick.iter().map(|i| name_at(*i)).collect(); d.dedup(); d.sort(); d.dedup(); d };
        let metrics: Vec<String> = aggs.iter().enumerate().map(|(i, a)| if *a == "count_star" { "count:*".to_string() } else { format!("{a}:{}", name_at(pick.get(i).copied().unwrap_or(0))) }).collect();
        let mut temporal = BTreeMap::new();
        for (i, u) in units.iter().enumerate() { if let Some(d) = dims.get(i) { temporal.insert(d.clone(), u.to_string()); } }
        let s = VizSpec { metrics, dimensions: dims.clone(), rollup_groups: dims.iter().map(|d| vec![d.clone()]).collect(), temporal_units: temporal, row_limit: 50, ..VizSpec::default() };
        let filters: Vec<FilterSpec> = fvals.iter().map(|v| FilterSpec { column: name_at(fcol), op: FilterOp::Eq, values: Some(vec![format!("ZQ§{v}")]) }).collect();
        let mut v = viz(s, filters);
        v.viz_type = vtype.to_string();
        if let Ok(p) = plan(&VizInput { calc: &CalcPlan::bare("\"t\"", &[]), columns: &columns, viz: &v, max_rows: 50 }) {
            let stmts = Parser::parse_sql(&GenericDialect {}, &p.sql);
            prop_assert!(stmts.is_ok(), "{:?}: {}", stmts.err(), p.sql);
            prop_assert_eq!(stmts.unwrap().len(), 1);
            prop_assert_eq!(placeholders(&p.sql), p.params.len());
            // Filter values carry a marker; it can only be in SQL text through a column name.
            if !columns.iter().any(|c| c.id.contains("ZQ§")) {
                prop_assert!(!p.sql.contains("ZQ§"), "filter value leaked: {}", p.sql);
            }
        }
    }
}
