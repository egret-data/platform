//! S3 B2: the viz plan turns a `SheetViz` into Explore SQL over the source tab's compiled relation.
//! Golden SQL and params; validation; edge cases (spec §4.3, §6.3).

use std::collections::BTreeMap;

use egret_query_api::Param;
use egret_sheets::calc::{CalcOut, CalcPlan};
use egret_sheets::dto::{ColumnMeta, ColumnType, FilterOp, FilterSpec};
use egret_sheets::viz::plan::{plan, VizInput, VizPlan};
use egret_sheets::viz::{
    parse_metric, Agg, Labels, MetricRef, SheetViz, VizError, VizOrderBy, VizParams, VizSource,
    VizSpec, CHART_TYPES,
};

fn col(id: &str, title: &str, ty: ColumnType) -> ColumnMeta {
    ColumnMeta {
        id: id.into(),
        title: title.into(),
        ty,
        key: false,
        masked: Some(false),
        calc: false,
        formula: None,
        error: None,
    }
}

fn calc_col(id: &str, title: &str, ty: ColumnType) -> ColumnMeta {
    ColumnMeta {
        calc: true,
        formula: Some("=1".into()),
        ..col(id, title, ty)
    }
}

fn cols() -> Vec<ColumnMeta> {
    vec![
        col("region", "Region", ColumnType::S),
        col("status", "Status", ColumnType::S),
        col("revenue", "Revenue", ColumnType::N),
        col("order_date", "Order date", ColumnType::D),
        col("order_ts", "Order ts", ColumnType::Ts),
    ]
}

fn bare() -> CalcPlan {
    CalcPlan::bare("\"sales\".\"orders\"", &[])
}

fn with_calc() -> (CalcPlan, Vec<ColumnMeta>) {
    let mut p = CalcPlan::bare("\"sales\".\"orders\"", &[]);
    p.relation = "(SELECT *, (?) AS \"c_net__v\", (y) AS \"c_net__e\" FROM \"sales\".\"orders\") AS \"__calc\"".into();
    p.params = vec![Param::Str("formula-param".into())];
    p.calcs = vec![CalcOut {
        id: "c_net".into(),
        name: "Net".into(),
        formula: "=revenue*0.9".into(),
        engine_ty: "double".into(),
        error: None,
        shadowed: false,
    }];
    let mut c = cols();
    c.push(calc_col("c_net", "Net", ColumnType::N));
    (p, c)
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
        row_limit: 10_000,
        ..VizSpec::default()
    }
}

fn run(calc: &CalcPlan, columns: &[ColumnMeta], v: &SheetViz) -> Result<VizPlan, VizError> {
    plan(&VizInput {
        calc,
        columns,
        viz: v,
        max_rows: 10_000,
    })
}

#[test]
fn rows_by_month_columns_sum_uses_grouping_sets() {
    let mut s = spec(&["region", "order_date"], &["sum:revenue"]);
    s.temporal_units = BTreeMap::from([("order_date".into(), "month".into())]);
    let p = run(&bare(), &cols(), &viz(s, vec![])).unwrap();
    assert!(p.sql.contains("GROUPING SETS"), "{}", p.sql);
    assert!(
        p.sql.contains("__grp_0") && p.sql.contains("__grp_1"),
        "{}",
        p.sql
    );
    assert!(
        p.sql.contains("date_trunc('month', \"order_date\")"),
        "{}",
        p.sql
    );
    assert!(p.sql.contains("sum(\"revenue\")"), "{}", p.sql);
    assert!(p.sql.contains("\"sales\".\"orders\""), "{}", p.sql);
    assert!(p.params.is_empty());
    assert!(p.error_probes.is_empty());
}

#[test]
fn calc_value_is_guarded_by_its_error_column_and_probed() {
    let (calc, columns) = with_calc();
    let p = run(
        &calc,
        &columns,
        &viz(spec(&["region"], &["sum:c_net"]), vec![]),
    )
    .unwrap();
    assert!(
        p.sql
            .contains("sum(CASE WHEN \"c_net__e\" IS NULL THEN \"c_net__v\" END)"),
        "{}",
        p.sql
    );
    assert!(
        p.sql.contains("count_if(\"c_net__e\" IS NOT NULL)"),
        "{}",
        p.sql
    );
    assert!(p.sql.contains("\"__err:c_net\""), "{}", p.sql);
    assert_eq!(
        p.error_probes,
        vec![("c_net".to_string(), "__err:c_net".to_string())]
    );
    // The relation's own placeholder value comes first and is the only param.
    assert_eq!(p.params, vec![Param::Str("formula-param".into())]);
}

#[test]
fn no_probe_for_a_source_column_metric() {
    let (calc, columns) = with_calc();
    let p = run(
        &calc,
        &columns,
        &viz(spec(&["region"], &["sum:revenue"]), vec![]),
    )
    .unwrap();
    assert!(p.error_probes.is_empty());
    assert!(!p.sql.contains("__err"), "{}", p.sql);
}

#[test]
fn a_calc_column_as_a_dimension_reads_the_guarded_value() {
    let (calc, columns) = with_calc();
    let p = run(
        &calc,
        &columns,
        &viz(spec(&["c_net"], &["count:*"]), vec![]),
    )
    .unwrap();
    assert!(
        p.sql
            .contains("CASE WHEN \"c_net__e\" IS NULL THEN \"c_net__v\" END AS \"c_net\""),
        "{}",
        p.sql
    );
}

#[test]
fn count_of_rows() {
    let p = run(
        &bare(),
        &cols(),
        &viz(spec(&["region"], &["count:*"]), vec![]),
    )
    .unwrap();
    assert!(p.sql.contains("count(*)"), "{}", p.sql);
    assert!(p.sql.contains("AS \"count:*\""), "{}", p.sql);
}

#[test]
fn count_distinct() {
    let p = run(
        &bare(),
        &cols(),
        &viz(spec(&["status"], &["count_distinct:region"]), vec![]),
    )
    .unwrap();
    assert!(p.sql.contains("count(DISTINCT \"region\")"), "{}", p.sql);
}

#[test]
fn viz_filters_are_bound_params_in_where() {
    let f = FilterSpec {
        column: "status".into(),
        op: FilterOp::Eq,
        values: Some(vec!["paid".into()]),
    };
    let p = run(
        &bare(),
        &cols(),
        &viz(spec(&["region"], &["sum:revenue"]), vec![f]),
    )
    .unwrap();
    assert!(p.sql.contains("WHERE"), "{}", p.sql);
    assert!(p.sql.contains('?'), "{}", p.sql);
    assert!(
        !p.sql.contains("paid"),
        "filter value must not be in SQL: {}",
        p.sql
    );
    assert_eq!(p.params, vec![Param::Str("paid".into())]);
}

#[test]
fn filter_params_follow_the_relations_params() {
    let (calc, columns) = with_calc();
    let f = FilterSpec {
        column: "status".into(),
        op: FilterOp::Eq,
        values: Some(vec!["paid".into()]),
    };
    let p = run(
        &calc,
        &columns,
        &viz(spec(&["region"], &["sum:revenue"]), vec![f]),
    )
    .unwrap();
    assert_eq!(
        p.params,
        vec![
            Param::Str("formula-param".into()),
            Param::Str("paid".into())
        ]
    );
    assert_eq!(p.sql.matches('?').count(), p.params.len(), "{}", p.sql);
}

#[test]
fn iso_week_unit() {
    let mut s = spec(&["order_date"], &["count:*"]);
    s.temporal_units = BTreeMap::from([("order_date".into(), "week".into())]);
    let p = run(&bare(), &cols(), &viz(s, vec![])).unwrap();
    assert!(
        p.sql.contains("date_trunc('week', \"order_date\")"),
        "{}",
        p.sql
    );
}

#[test]
fn min_on_a_timestamp_is_allowed() {
    let p = run(
        &bare(),
        &cols(),
        &viz(
            spec(&["region"], &["min:order_ts", "max:order_date"]),
            vec![],
        ),
    )
    .unwrap();
    assert!(
        p.sql.contains("min(\"order_ts\")") && p.sql.contains("max(\"order_date\")"),
        "{}",
        p.sql
    );
}

#[test]
fn row_limit_is_one_past_max_rows_so_truncation_can_be_seen() {
    let p = plan(&VizInput {
        calc: &bare(),
        columns: &cols(),
        viz: &viz(spec(&["region"], &["count:*"]), vec![]),
        max_rows: 500,
    })
    .unwrap();
    assert!(p.sql.contains("LIMIT 501"), "{}", p.sql);
    assert_eq!(p.row_limit, 501);
}

#[test]
fn same_input_same_fingerprint_and_a_param_change_changes_it() {
    let f = |v: &str| FilterSpec {
        column: "status".into(),
        op: FilterOp::Eq,
        values: Some(vec![v.into()]),
    };
    let a = run(
        &bare(),
        &cols(),
        &viz(spec(&["region"], &["count:*"]), vec![f("paid")]),
    )
    .unwrap();
    let b = run(
        &bare(),
        &cols(),
        &viz(spec(&["region"], &["count:*"]), vec![f("paid")]),
    )
    .unwrap();
    let c = run(
        &bare(),
        &cols(),
        &viz(spec(&["region"], &["count:*"]), vec![f("open")]),
    )
    .unwrap();
    assert_eq!(a.fingerprint, b.fingerprint);
    assert_ne!(a.fingerprint, c.fingerprint);
    assert_eq!(a.fingerprint.len(), 64);
}

#[test]
fn orderby_may_name_a_metric_or_a_dimension() {
    let mut s = spec(&["region"], &["sum:revenue"]);
    s.orderby = vec![VizOrderBy {
        field: "sum:revenue".into(),
        desc: true,
    }];
    let p = run(&bare(), &cols(), &viz(s, vec![])).unwrap();
    assert!(p.sql.contains("ORDER BY \"sum:revenue\" DESC"), "{}", p.sql);
}

// ── validation ──────────────────────────────────────────────────────────────

#[test]
fn sum_on_text_is_not_allowed_with_the_spec_sentence() {
    let e = run(
        &bare(),
        &cols(),
        &viz(spec(&["status"], &["sum:region"]), vec![]),
    )
    .unwrap_err();
    assert!(
        matches!(&e, VizError::AggregateNotAllowed { agg: Agg::Sum, field, ty: ColumnType::S } if field == "region"),
        "{e:?}"
    );
    assert_eq!(e.code(), "viz_aggregate_not_allowed");
    let labels = Labels::new("pivot", "Sales", &cols());
    assert_eq!(
        e.message(&labels),
        "Sum works on numbers; Region is text. Use Count or Count distinct."
    );
}

#[test]
fn avg_on_a_date_and_min_on_a_bool_are_not_allowed() {
    let e = run(
        &bare(),
        &cols(),
        &viz(spec(&["region"], &["avg:order_date"]), vec![]),
    )
    .unwrap_err();
    assert!(
        matches!(e, VizError::AggregateNotAllowed { agg: Agg::Avg, .. }),
        "{e:?}"
    );
    let mut c = cols();
    c.push(col("paid", "Paid", ColumnType::B));
    let e = run(&bare(), &c, &viz(spec(&["region"], &["min:paid"]), vec![])).unwrap_err();
    assert!(
        matches!(e, VizError::AggregateNotAllowed { agg: Agg::Min, .. }),
        "{e:?}"
    );
}

#[test]
fn unknown_field_is_field_missing_and_names_it() {
    let e = run(
        &bare(),
        &cols(),
        &viz(spec(&["regoin"], &["count:*"]), vec![]),
    )
    .unwrap_err();
    assert_eq!(e, VizError::FieldMissing(vec!["regoin".into()]));
    assert_eq!(e.code(), "viz_field_missing");
    let labels = Labels::new("pivot", "Sales", &cols());
    assert_eq!(
        e.message(&labels),
        "This pivot uses regoin, which is no longer in Sales. Remove it or pick another field."
    );
}

#[test]
fn a_missing_metric_field_and_dimension_are_both_named_once() {
    let e = run(
        &bare(),
        &cols(),
        &viz(spec(&["gone", "gone"], &["sum:gone2"]), vec![]),
    )
    .unwrap_err();
    assert_eq!(
        e,
        VizError::FieldMissing(vec!["gone".into(), "gone2".into()])
    );
}

#[test]
fn the_message_uses_the_label_not_the_id() {
    let e = VizError::FieldMissing(vec!["region".into()]);
    let labels = Labels::new("pivot", "Sales", &cols());
    assert_eq!(
        e.message(&labels),
        "This pivot uses Region, which is no longer in Sales. Remove it or pick another field."
    );
}

#[test]
fn spec_filters_must_be_empty() {
    let mut s = spec(&["region"], &["count:*"]);
    s.filters = vec![serde_json::json!({"col": "region", "op": "eq", "value": "x"})];
    let e = run(&bare(), &cols(), &viz(s, vec![])).unwrap_err();
    assert_eq!(e, VizError::FiltersInSpec);
}

fn wide_cols(n: usize) -> Vec<ColumnMeta> {
    let mut c = cols();
    for i in 0..n {
        c.push(col(&format!("x{i}"), "X", ColumnType::S));
    }
    c
}

fn strings(xs: &[&str]) -> Vec<String> {
    xs.iter().map(|s| s.to_string()).collect()
}

/// A pivot as the editor saves it: `dimensions = rows ++ cols`, `rollup_groups = [rows, cols]`.
fn pivot_spec(rows: &[&str], cols_: &[&str]) -> VizSpec {
    let mut dims = strings(rows);
    dims.extend(strings(cols_));
    VizSpec {
        metrics: vec!["count:*".into()],
        dimensions: dims,
        rollup_groups: [strings(rows), strings(cols_)]
            .into_iter()
            .filter(|g| !g.is_empty())
            .collect(),
        row_limit: 10_000,
        ..VizSpec::default()
    }
}

fn too_many(zone: &'static str, max: usize) -> VizError {
    VizError::TooManyFields { zone, max }
}

#[test]
fn five_row_dimensions_is_too_many() {
    let v = viz(
        pivot_spec(&["region", "status", "x0", "x1", "x2"], &[]),
        vec![],
    );
    assert_eq!(
        run(&bare(), &wide_cols(3), &v).unwrap_err(),
        too_many("rows", 4)
    );
}

#[test]
fn four_rows_and_three_columns_are_fine() {
    let v = viz(
        pivot_spec(&["region", "status", "x0", "x1"], &["x2", "x3", "x4"]),
        vec![],
    );
    assert!(run(&bare(), &wide_cols(5), &v).is_ok());
}

#[test]
fn four_column_dimensions_are_too_many() {
    let v = viz(pivot_spec(&["region"], &["x0", "x1", "x2", "x3"]), vec![]);
    assert_eq!(
        run(&bare(), &wide_cols(4), &v).unwrap_err(),
        too_many("columns", 3)
    );
}

// QA S3 on B2: the caps were read from the client's `settings`, so these passed.

#[test]
fn empty_zone_settings_do_not_lift_the_rows_cap() {
    let mut v = viz(
        pivot_spec(&["region", "status", "x0", "x1", "x2"], &[]),
        vec![],
    );
    v.params.settings = serde_json::json!({ "pivot.rows": [], "pivot.cols": [] });
    assert_eq!(
        run(&bare(), &wide_cols(3), &v).unwrap_err(),
        too_many("rows", 4)
    );
}

#[test]
fn settings_cannot_move_a_fifth_row_into_columns() {
    let mut v = viz(
        pivot_spec(&["region", "status", "x0", "x1", "x2"], &[]),
        vec![],
    );
    v.params.settings =
        serde_json::json!({ "pivot.rows": ["region", "status"], "pivot.cols": ["x0", "x1", "x2"] });
    assert_eq!(
        run(&bare(), &wide_cols(3), &v).unwrap_err(),
        too_many("rows", 4)
    );
}

#[test]
fn a_chart_with_sixty_dimensions_is_refused() {
    let c = wide_cols(60);
    let ids: Vec<String> = (0..60).map(|i| format!("x{i}")).collect();
    let refs: Vec<&str> = ids.iter().map(|s| s.as_str()).collect();
    let mut s = spec(&refs, &["count:*"]);
    s.rollup_groups = Vec::new();
    let mut v = viz(s, vec![]);
    v.viz_type = "bar".into();
    assert_eq!(run(&bare(), &c, &v).unwrap_err(), too_many("rows", 4));
}

#[test]
fn a_chart_with_four_raw_columns_is_refused() {
    let mut v = viz(
        VizSpec {
            columns: strings(&["region", "status", "revenue", "order_date"]),
            row_limit: 100,
            ..VizSpec::default()
        },
        vec![],
    );
    v.viz_type = "boxplot".into();
    assert_eq!(
        run(&bare(), &cols(), &v).unwrap_err(),
        too_many("columns", 3)
    );
}

#[test]
fn a_long_rollup_group_is_capped() {
    // Two dimensions selected, but a rollup group naming five fields.
    let mut s = pivot_spec(&["region"], &["status"]);
    s.rollup_groups = vec![
        strings(&["region", "x0", "x1", "x2", "x3"]),
        strings(&["status"]),
    ];
    let v = viz(s, vec![]);
    assert_eq!(
        run(&bare(), &wide_cols(4), &v).unwrap_err(),
        too_many("rows", 4)
    );

    let mut s = pivot_spec(&["region"], &["status"]);
    s.rollup_groups = vec![strings(&["region"]), strings(&["status", "x0", "x1", "x2"])];
    let v = viz(s, vec![]);
    assert_eq!(
        run(&bare(), &wide_cols(3), &v).unwrap_err(),
        too_many("columns", 3)
    );
}

#[test]
fn more_than_two_rollup_groups_are_refused() {
    let mut s = pivot_spec(&["region", "status", "x0"], &[]);
    s.rollup_groups = vec![strings(&["region"]), strings(&["status"]), strings(&["x0"])];
    let v = viz(s, vec![]);
    assert!(matches!(
        run(&bare(), &wide_cols(1), &v).unwrap_err(),
        VizError::Unsupported(_)
    ));
}

#[test]
fn eleven_values_eleven_filters_are_too_many() {
    let metrics: Vec<String> = (0..11).map(|_| "count:*".to_string()).collect();
    let refs: Vec<&str> = metrics.iter().map(|s| s.as_str()).collect();
    let e = run(&bare(), &cols(), &viz(spec(&["region"], &refs), vec![])).unwrap_err();
    assert_eq!(
        e,
        VizError::TooManyFields {
            zone: "values",
            max: 10
        }
    );

    let f = FilterSpec {
        column: "status".into(),
        op: FilterOp::IsNull,
        values: None,
    };
    let e = run(
        &bare(),
        &cols(),
        &viz(spec(&["region"], &["count:*"]), vec![f; 11]),
    )
    .unwrap_err();
    assert_eq!(
        e,
        VizError::TooManyFields {
            zone: "filters",
            max: 10
        }
    );
}

#[test]
fn ten_values_are_fine() {
    let m = [
        "count:*",
        "count:region",
        "count:status",
        "count_distinct:region",
        "count_distinct:status",
        "sum:revenue",
        "avg:revenue",
        "min:revenue",
        "max:revenue",
        "count_distinct:order_date",
    ];
    assert!(run(&bare(), &cols(), &viz(spec(&["region"], &m), vec![])).is_ok());
}

#[test]
fn map_is_not_a_viz_type() {
    let mut v = viz(spec(&["region"], &["count:*"]), vec![]);
    v.viz_type = "map".into();
    assert_eq!(
        run(&bare(), &cols(), &v).unwrap_err(),
        VizError::BadVizType("map".into())
    );
    assert!(
        !CHART_TYPES.contains(&"map")
            && !CHART_TYPES.contains(&"table")
            && !CHART_TYPES.contains(&"pivot_table")
    );
    assert_eq!(CHART_TYPES.len(), 15);
}

#[test]
fn every_chart_type_plans() {
    for t in CHART_TYPES {
        let mut v = viz(spec(&["region"], &["count:*"]), vec![]);
        v.viz_type = (*t).into();
        assert!(run(&bare(), &cols(), &v).is_ok(), "{t}");
    }
}

#[test]
fn decade_is_not_a_unit_and_a_unit_on_text_is_refused() {
    let mut s = spec(&["order_date"], &["count:*"]);
    s.temporal_units = BTreeMap::from([("order_date".into(), "decade".into())]);
    assert_eq!(
        run(&bare(), &cols(), &viz(s, vec![])).unwrap_err(),
        VizError::BadTemporalUnit("decade".into())
    );
    let mut s = spec(&["region"], &["count:*"]);
    s.temporal_units = BTreeMap::from([("region".into(), "month".into())]);
    assert!(matches!(
        run(&bare(), &cols(), &viz(s, vec![])).unwrap_err(),
        VizError::BadTemporalUnit(_)
    ));
    // Units outside the spec §4.1 list (hour, day_of_week) are not offered in S3.
    let mut s = spec(&["order_ts"], &["count:*"]);
    s.temporal_units = BTreeMap::from([("order_ts".into(), "hour".into())]);
    assert_eq!(
        run(&bare(), &cols(), &viz(s, vec![])).unwrap_err(),
        VizError::BadTemporalUnit("hour".into())
    );
}

#[test]
fn orderby_field_not_in_spec_is_field_missing() {
    let mut s = spec(&["region"], &["sum:revenue"]);
    s.orderby = vec![VizOrderBy {
        field: "status".into(),
        desc: false,
    }];
    assert_eq!(
        run(&bare(), &cols(), &viz(s, vec![])).unwrap_err(),
        VizError::FieldMissing(vec!["status".into()])
    );
}

#[test]
fn a_filter_on_an_unknown_column_is_field_missing() {
    let f = FilterSpec {
        column: "nope".into(),
        op: FilterOp::Eq,
        values: Some(vec!["x".into()]),
    };
    assert_eq!(
        run(
            &bare(),
            &cols(),
            &viz(spec(&["region"], &["count:*"]), vec![f])
        )
        .unwrap_err(),
        VizError::FieldMissing(vec!["nope".into()])
    );
}

#[test]
fn a_broken_calc_column_is_field_missing_with_the_s2_message() {
    let (calc, mut columns) = with_calc();
    let last = columns.last_mut().unwrap();
    last.error = Some(egret_sheets::dto::ColumnError {
        code: "circular".into(),
        message: "Net refers to itself.".into(),
    });
    let e = run(
        &calc,
        &columns,
        &viz(spec(&["region"], &["sum:c_net"]), vec![]),
    )
    .unwrap_err();
    assert_eq!(e, VizError::FieldMissing(vec!["c_net".into()]));
    let labels = Labels::new("pivot", "Sales", &columns);
    let m = e.message(&labels);
    assert!(
        m.contains("Net") && m.contains("Net refers to itself."),
        "{m}"
    );
}

#[test]
fn a_calc_shadowing_a_source_column_reads_the_source() {
    let (mut calc, mut columns) = with_calc();
    calc.calcs[0].id = "revenue".into();
    calc.calcs[0].shadowed = true;
    columns.pop();
    let p = run(
        &calc,
        &columns,
        &viz(spec(&["region"], &["sum:revenue"]), vec![]),
    )
    .unwrap();
    assert!(
        p.sql.contains("sum(\"revenue\")") && !p.sql.contains("revenue__e"),
        "{}",
        p.sql
    );
}

// ── metric names ────────────────────────────────────────────────────────────

#[test]
fn parse_metric_names() {
    assert_eq!(parse_metric("count:*").unwrap(), MetricRef::Rows);
    assert_eq!(
        parse_metric("sum:revenue").unwrap(),
        MetricRef::Field {
            agg: Agg::Sum,
            field: "revenue".into()
        }
    );
    assert_eq!(
        parse_metric("count_distinct:a:b").unwrap(),
        MetricRef::Field {
            agg: Agg::CountDistinct,
            field: "a:b".into()
        }
    );
    for bad in [
        "", "sum", "sum:", "median:x", "sum:*", "count:", ":x", "SUM:x",
    ] {
        assert!(
            matches!(parse_metric(bad), Err(VizError::Unsupported(_))),
            "{bad}"
        );
    }
}

#[test]
fn raw_records_chart_needs_columns() {
    let mut s = VizSpec {
        row_limit: 100,
        ..VizSpec::default()
    };
    assert!(matches!(
        run(&bare(), &cols(), &viz(s.clone(), vec![])).unwrap_err(),
        VizError::Unsupported(_)
    ));
    s.columns = vec!["region".into(), "revenue".into()];
    let p = run(&bare(), &cols(), &viz(s, vec![])).unwrap();
    assert!(
        p.sql.contains("\"region\"") && !p.sql.contains("GROUP BY"),
        "{}",
        p.sql
    );
}
