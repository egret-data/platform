//! Engine-gated chart-builder smoke tests against live Trino. Self-skip unless EGRET_TEST_TRINO_URL is set.

use egret_bi::chartquery::{build, QuerySpec};
use egret_bi::{DatasetColumn, Metric, SourceSpec};
use egret_query::execution::connector::{build_connector, ConnSpec};
use egret_query::execution::model::Limits;
use egret_query_api::{ConnOptions, Engine};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

fn trino_spec() -> Option<ConnSpec> {
    let base = std::env::var("EGRET_TEST_TRINO_URL").ok()?;
    let url = url::Url::parse(&base).ok()?;
    Some(ConnSpec {
        engine: Engine::Trino,
        host: url.host_str()?.to_string(),
        port: url.port().unwrap_or(8080) as i32,
        options: ConnOptions {
            user: Some("admin".into()),
            http_scheme: Some(url.scheme().to_string()),
            ..Default::default()
        },
        secret: None,
        session_user: None,
        bearer_token: None,
    })
}

fn dim(name: &str) -> DatasetColumn {
    DatasetColumn {
        column_name: name.into(),
        data_type: "varchar".into(),
        type_generic: "string".into(),
        is_temporal: false,
        ordinal: 0,
        expression: None,
        verbose_name: String::new(),
        description: String::new(),
        groupby: true,
        filterable: true,
        format: String::new(),
        semantic_type: String::new(),
    }
}

fn revenue() -> Metric {
    Metric {
        id: uuid::Uuid::nil(),
        metric_name: "revenue".into(),
        expression: "sum(totalprice)".into(),
        data_type: "double".into(),
        type_generic: "numeric".into(),
        verbose_name: String::new(),
        description: String::new(),
        ordinal: 0,
        format: String::new(),
        certified: false,
        certified_by: String::new(),
        certification_details: String::new(),
    }
}

fn orders() -> SourceSpec {
    SourceSpec::Physical {
        catalog: Some("tpch".into()),
        schema: "tiny".into(),
        table: "orders".into(),
    }
}

async fn run(spec: &ConnSpec, sql: &str) -> egret_core::TabularResult {
    build_connector(spec)
        .execute(
            sql,
            &Limits {
                max_rows: 1000,
                timeout: Duration::from_secs(30),
            },
            CancellationToken::new(),
        )
        .await
        .expect("query executes")
}

#[tokio::test]
async fn table_chart_runs_on_trino() {
    let Some(spec) = trino_spec() else {
        eprintln!("skip: EGRET_TEST_TRINO_URL not set");
        return;
    };
    let cols = vec![dim("orderpriority")];
    let metrics = vec![revenue()];
    let qs = QuerySpec {
        metrics: vec!["revenue".into()],
        dimensions: vec!["orderpriority".into()],
        columns: vec![],
        filters: vec![],
        orderby: vec![],
        row_limit: 100,
        rollup_groups: vec![],
        temporal_units: std::collections::HashMap::new(),
    };
    let sql = build(spec.engine, &orders(), &cols, &metrics, &qs).unwrap();
    let r = run(&spec, &sql).await;
    assert!(!r.truncated, "unexpected truncation");
    assert!(
        r.columns.iter().any(|c| c.name == "orderpriority"),
        "missing orderpriority column, cols={:?}",
        r.columns.iter().map(|c| &c.name).collect::<Vec<_>>()
    );
    assert!(
        r.columns.iter().any(|c| c.name == "revenue"),
        "missing revenue metric column, cols={:?}",
        r.columns.iter().map(|c| &c.name).collect::<Vec<_>>()
    );
    // tpch tiny.orders has exactly 5 distinct order priorities.
    assert_eq!(r.rows.len(), 5, "expected 5 priority rows, sql=\n{sql}");
}

#[tokio::test]
async fn pivot_rollup_x_rollup_runs_on_trino() {
    let Some(spec) = trino_spec() else {
        eprintln!("skip: EGRET_TEST_TRINO_URL not set");
        return;
    };
    let cols = vec![dim("orderpriority"), dim("orderstatus")];
    let metrics = vec![revenue()];
    let qs = QuerySpec {
        metrics: vec!["revenue".into()],
        dimensions: vec!["orderpriority".into(), "orderstatus".into()],
        columns: vec![],
        filters: vec![],
        orderby: vec![],
        row_limit: 1000,
        rollup_groups: vec![vec!["orderpriority".into()], vec!["orderstatus".into()]],
        temporal_units: std::collections::HashMap::new(),
    };
    let sql = build(spec.engine, &orders(), &cols, &metrics, &qs).unwrap();
    let r = run(&spec, &sql).await;
    assert!(!r.truncated, "unexpected truncation");
    let g0 = r
        .columns
        .iter()
        .position(|c| c.name == "__grp_0")
        .expect("__grp_0");
    let g1 = r
        .columns
        .iter()
        .position(|c| c.name == "__grp_1")
        .expect("__grp_1");
    // grand total row: both dims rolled up.
    let grand = r
        .rows
        .iter()
        .filter(|row| row[g0].as_i64() == Some(1) && row[g1].as_i64() == Some(1))
        .count();
    assert_eq!(grand, 1, "expected one grand-total row, sql=\n{sql}");
    // row subtotals (priority kept, status rolled up): g0=0, g1=1; tpch has 5 priorities.
    let row_subtotals = r
        .rows
        .iter()
        .filter(|row| row[g0].as_i64() == Some(0) && row[g1].as_i64() == Some(1))
        .count();
    assert!(
        row_subtotals >= 5,
        "expected per-priority subtotals, sql=\n{sql}"
    );
}

/// KI-100: a metric must be an aggregate. `totalprice` is a valid expression on its own and used
/// to be stored, then failed inside every chart with "must be an aggregate expression or appear
/// in GROUP BY clause". The aggregate probe refuses it on save; an aggregate and a constant pass.
#[tokio::test]
async fn a_non_aggregate_metric_is_refused_on_save() {
    let Some(spec) = trino_spec() else {
        eprintln!("skip: EGRET_TEST_TRINO_URL unset");
        return;
    };
    let err = egret_bi::validate_metric_expression(&spec, &orders(), "totalprice")
        .await
        .unwrap_err();
    match err {
        egret_bi::BiError::BadRequest(m) => {
            assert!(
                m.starts_with("metric expression must be an aggregate"),
                "{m}"
            )
        }
        other => panic!("expected a 400, got {other:?}"),
    }
    for ok in [
        "sum(totalprice)",
        "count(*)",
        "sum(totalprice) / count(*)",
        "1",
    ] {
        egret_bi::validate_metric_expression(&spec, &orders(), ok)
            .await
            .unwrap_or_else(|e| panic!("{ok}: {e:?}"));
    }
    // A typo is still the engine's own error, not the aggregate message.
    let err = egret_bi::validate_metric_expression(&spec, &orders(), "sum(nope)")
        .await
        .unwrap_err();
    assert!(
        !matches!(err, egret_bi::BiError::BadRequest(ref m) if m.contains("aggregate")),
        "{err:?}"
    );
}

fn num_col(name: &str) -> DatasetColumn {
    let mut c = dim(name);
    c.data_type = "double".into();
    c.type_generic = "numeric".into();
    c
}

fn calc_col(name: &str, expr: &str) -> DatasetColumn {
    let mut c = num_col(name);
    c.expression = Some(expr.into());
    c
}

/// KI-104: a calculated column may reference another calculated column; the SQL sent to Trino
/// is the expanded expression, parenthesised so precedence survives (`(totalprice * 2) + 1`).
#[tokio::test]
async fn calculated_column_chain_compiles_and_runs_on_trino() {
    let Some(spec) = trino_spec() else {
        eprintln!("skip: EGRET_TEST_TRINO_URL not set");
        return;
    };
    let cols = vec![
        dim("orderpriority"),
        num_col("totalprice"),
        calc_col("double_price", "totalprice * 2"),
        calc_col("plus_one", "double_price + 1"),
    ];
    let metrics = vec![Metric {
        expression: "SUM(plus_one)".into(),
        ..revenue()
    }];
    let qs = QuerySpec {
        metrics: vec!["revenue".into()],
        dimensions: vec!["orderpriority".into()],
        columns: vec![],
        filters: vec![],
        orderby: vec![],
        row_limit: 100,
        rollup_groups: vec![],
        temporal_units: std::collections::HashMap::new(),
    };
    let sql = build(spec.engine, &orders(), &cols, &metrics, &qs).unwrap();
    assert!(sql.contains("SUM((\n(\ntotalprice * 2\n) + 1\n))"), "{sql}");
    let r = run(&spec, &sql).await;
    assert!(!r.truncated, "unexpected truncation");
    assert!(r.columns.iter().any(|c| c.name == "revenue"), "sql=\n{sql}");
    assert!(!r.rows.is_empty(), "sql=\n{sql}");
}

/// KI-106: the dataset preview SQL projects calculated columns alongside physical ones.
#[tokio::test]
async fn dataset_preview_with_calculated_columns_runs_on_trino() {
    let Some(spec) = trino_spec() else {
        eprintln!("skip: EGRET_TEST_TRINO_URL not set");
        return;
    };
    let cols = vec![
        dim("orderpriority"),
        num_col("totalprice"),
        calc_col("double_price", "totalprice * 2"),
        calc_col("plus_one", "double_price + 1"),
    ];
    let sql = egret_bi::chartquery::build_preview(spec.engine, &orders(), &cols, 5).unwrap();
    let r = run(&spec, &sql).await;
    for name in ["orderpriority", "totalprice", "double_price", "plus_one"] {
        assert!(
            r.columns.iter().any(|c| c.name == name),
            "preview missing {name}: {:?}\n{sql}",
            r.columns.iter().map(|c| &c.name).collect::<Vec<_>>()
        );
    }
    assert_eq!(r.rows.len(), 5, "sql=\n{sql}");
}

/// KI-104: formula validation expands calculated columns before probing Trino, and a metric
/// may reference a calculated column over another calculated column.
#[tokio::test]
async fn validating_calc_and_metric_references_runs_on_trino() {
    let Some(spec) = trino_spec() else {
        eprintln!("skip: EGRET_TEST_TRINO_URL not set");
        return;
    };
    let cols = vec![
        dim("orderpriority"),
        num_col("totalprice"),
        calc_col("double_price", "totalprice * 2"),
    ];
    let d = egret_bi::validate_calculated_column(
        &spec,
        &orders(),
        &cols,
        "plus_one",
        "double_price + 1",
    )
    .await
    .expect("calc referencing calc validates");
    assert_eq!(d.type_generic, "numeric");
    let m = egret_bi::validate_metric_expression_on_dataset(
        &spec,
        &orders(),
        &cols,
        "revenue",
        "SUM(double_price) + 1",
    )
    .await
    .expect("metric over calc validates");
    assert_eq!(m.type_generic, "numeric");
    // Unknown column is refused up front with a named sentence, not an engine 502.
    let err =
        egret_bi::validate_calculated_column(&spec, &orders(), &cols, "bad", "no_such_col + 1")
            .await
            .unwrap_err();
    assert_eq!(err.code(), Some("calculated_column_invalid"), "{err:?}");
}

/// Finding 5: a formula that parses in the expander but is syntactically wrong for Trino fails
/// validation with the coded 422 sentence naming the column, and never leaks the raw engine fault.
#[tokio::test]
async fn finding_5_syntactically_wrong_formula_is_a_422_sentence_on_trino() {
    let Some(spec) = trino_spec() else {
        eprintln!("skip: EGRET_TEST_TRINO_URL not set");
        return;
    };
    let cols = vec![dim("orderpriority"), num_col("totalprice")];
    let err =
        egret_bi::validate_calculated_column(&spec, &orders(), &cols, "broken", "totalprice *")
            .await
            .unwrap_err();
    assert_eq!(err.code(), Some("calculated_column_invalid"), "{err:?}");
    assert!(
        !matches!(err, egret_bi::BiError::Engine(_)),
        "raw engine fault leaked: {err:?}"
    );
    let msg = err.to_string();
    assert!(
        msg.contains("calculated column \"broken\" is invalid"),
        "{msg}"
    );
    assert!(msg.contains("check the formula"), "{msg}");
    assert!(!msg.starts_with("engine:"), "{msg}");
}

/// Finding 1: a trailing `--` comment in a nested calculated column (and in preview) does not
/// swallow the closing paren or later columns; Trino runs the resulting SQL.
#[tokio::test]
async fn finding_1_trailing_comment_formulas_run_on_trino() {
    let Some(spec) = trino_spec() else {
        eprintln!("skip: EGRET_TEST_TRINO_URL not set");
        return;
    };
    let cols = vec![
        dim("orderpriority"),
        num_col("totalprice"),
        calc_col("commented", "totalprice * 2 -- note"),
        calc_col("plus_one", "commented + 1"),
    ];
    let sql = egret_bi::chartquery::build_preview(spec.engine, &orders(), &cols, 5).unwrap();
    let r = run(&spec, &sql).await;
    for name in ["orderpriority", "totalprice", "commented", "plus_one"] {
        assert!(
            r.columns.iter().any(|c| c.name == name),
            "preview missing {name}: {:?}\n{sql}",
            r.columns.iter().map(|c| &c.name).collect::<Vec<_>>()
        );
    }
    assert_eq!(r.rows.len(), 5, "sql=\n{sql}");
}

/// Finding 3: keyword-named calculated columns do not rewrite typed literals or interval units.
#[tokio::test]
async fn finding_3_keyword_named_calc_columns_keep_typed_literals_valid_on_trino() {
    let Some(spec) = trino_spec() else {
        eprintln!("skip: EGRET_TEST_TRINO_URL not set");
        return;
    };
    let cols = vec![
        num_col("totalprice"),
        calc_col("date", "totalprice * 2"),
        calc_col("day", "totalprice + 1"),
    ];
    let d = egret_bi::validate_calculated_column(
        &spec,
        &orders(),
        &cols,
        "typed",
        "CASE WHEN DATE '2020-01-01' < current_date THEN INTERVAL '1' DAY ELSE INTERVAL '2' HOUR END",
    )
    .await
    .expect("typed literals validate unchanged");
    assert!(!d.data_type.is_empty());
    let _ = d;
}

/// Finding 2: Trino lambdas validate on save with bound parameters in scope.
#[tokio::test]
async fn finding_2_lambda_formula_validates_on_trino() {
    let Some(spec) = trino_spec() else {
        eprintln!("skip: EGRET_TEST_TRINO_URL not set");
        return;
    };
    let cols = vec![
        dim("orderpriority"),
        num_col("totalprice"),
        calc_col("x", "orderpriority"),
    ];
    // A calculated column named `x` must not replace the lambda parameter inside its body.
    let d = egret_bi::validate_calculated_column(
        &spec,
        &orders(),
        &cols,
        "lambda_calc",
        "transform(ARRAY[1, 2, 3], x -> x + 1)",
    )
    .await
    .expect("Trino lambda validates with its bound parameter in scope");
    assert!(
        d.data_type.to_ascii_lowercase().starts_with("array"),
        "{d:?}"
    );
}
