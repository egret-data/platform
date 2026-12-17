//! Engine-gated chart-builder smoke tests against live Trino. Self-skip unless EGRET_TEST_TRINO_URL is set.

use egret_bi::chartquery::{build, BoxplotSpec, QuerySpec};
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

fn starrocks_spec() -> Option<ConnSpec> {
    let base = std::env::var("EGRET_TEST_STARROCKS_URL").ok()?;
    let url = url::Url::parse(&base).ok()?;
    Some(ConnSpec {
        engine: Engine::StarRocks,
        host: url.host_str()?.to_string(),
        port: url.port().unwrap_or(9030) as i32,
        options: ConnOptions {
            user: Some(if url.username().is_empty() { "root" } else { url.username() }.into()),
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

fn num(name: &str) -> DatasetColumn {
    DatasetColumn {
        data_type: "double".into(),
        type_generic: "numeric".into(),
        ..dim(name)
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
        boxplot: None,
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
        boxplot: None,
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
        boxplot: None,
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

/// KI-048 live check on Trino: the generated box plot SQL aggregates each category over the
/// whole filtered table (not a row-capped sample) and exercises the edge cases the plan lists:
/// single row, all-NULL group, NULL category, ties, mixed-sign decimals and >10k rows.
#[tokio::test]
async fn boxplot_query_aggregates_edge_cases_and_more_than_10k_rows_on_trino() {
    let Some(spec) = trino_spec() else {
        eprintln!("skip: EGRET_TEST_TRINO_URL not set");
        return;
    };
    let src = SourceSpec::Virtual {
        sql: "SELECT 'A' AS g, 1.0 AS v \
              UNION ALL SELECT 'A', 2.0 UNION ALL SELECT 'A', 3.0 \
              UNION ALL SELECT 'A', 4.0 UNION ALL SELECT 'A', 5.0 UNION ALL SELECT 'A', 100.0 \
              UNION ALL SELECT 'B', -20.0 UNION ALL SELECT 'B', 10.0 \
              UNION ALL SELECT 'B', 20.0 UNION ALL SELECT 'B', 20.0 UNION ALL SELECT 'B', 30.0 \
              UNION ALL SELECT 'S', 7.0 \
              UNION ALL SELECT 'T', 5.0 UNION ALL SELECT 'T', 5.0 \
              UNION ALL SELECT 'T', 5.0 UNION ALL SELECT 'T', 5.0 \
              UNION ALL SELECT 'M', -10.5 UNION ALL SELECT 'M', -2.25 UNION ALL SELECT 'M', 5.5 \
              UNION ALL SELECT 'E', NULL \
              UNION ALL SELECT NULL, 7.0 \
              UNION ALL SELECT 'BIG', CAST(x AS DOUBLE) FROM UNNEST(SEQUENCE(1, 10000)) AS t(x) \
              UNION ALL SELECT 'BIG', 10001.0"
            .into(),
    };
    let cols = vec![dim("g"), num("v")];
    let qs = QuerySpec {
        metrics: vec![],
        dimensions: vec![],
        columns: vec!["g".into(), "v".into()],
        filters: vec![],
        orderby: vec![],
        row_limit: 100,
        rollup_groups: vec![],
        temporal_units: std::collections::HashMap::new(),
        boxplot: Some(BoxplotSpec {
            category: "g".into(),
            value: "v".into(),
        }),
    };
    let sql = build(spec.engine, &src, &cols, &[], &qs).unwrap();
    let r = run(&spec, &sql).await;
    assert_eq!(
        r.columns.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
        vec!["g", "min", "q1", "median", "q3", "max", "mean", "outlier"]
    );
    let summary = |g: Option<&str>| {
        r.rows
            .iter()
            .find(|row| row[0].as_str() == g && row[7].is_null())
            .unwrap_or_else(|| panic!("missing summary for {g:?}, sql=\n{sql}"))
    };
    let outlier = |g: &str| -> Vec<f64> {
        r.rows
            .iter()
            .filter(|row| row[0].as_str() == Some(g) && !row[7].is_null())
            .filter_map(|row| row[7].as_f64())
            .collect()
    };
    let n = |v: &serde_json::Value| v.as_f64().expect("number");
    assert!(
        r.rows.iter().all(|row| row[0].as_str() != Some("E")),
        "all-NULL group must be absent, sql=\n{sql}"
    );

    let a = summary(Some("A"));
    assert_eq!(n(&a[1]), 1.0, "A whisker min");
    assert_eq!(n(&a[5]), 5.0, "A whisker max");
    assert!((n(&a[6]) - 115.0 / 6.0).abs() < 1e-6, "A mean {}", n(&a[6]));
    assert!((n(&a[2]) - 2.25).abs() <= 0.5, "A q1 {}", n(&a[2]));
    assert!((n(&a[3]) - 3.5).abs() <= 0.5, "A median {}", n(&a[3]));
    assert!((n(&a[4]) - 4.75).abs() <= 0.5, "A q3 {}", n(&a[4]));
    assert_eq!(outlier("A"), vec![100.0]);

    let b = summary(Some("B"));
    assert_eq!(n(&b[1]), 10.0, "B whisker min");
    assert_eq!(n(&b[2]), 10.0, "B q1 with a tie at 20");
    assert_eq!(n(&b[3]), 20.0, "B median");
    assert_eq!(n(&b[4]), 20.0, "B q3");
    assert_eq!(n(&b[5]), 30.0, "B whisker max");
    assert!((n(&b[6]) - 12.0).abs() < 1e-6, "B mean {}", n(&b[6]));
    assert_eq!(outlier("B"), vec![-20.0], "mixed-sign outlier");

    let s = summary(Some("S"));
    for i in 1..=6 {
        assert_eq!(n(&s[i]), 7.0, "single-row group column {i}");
    }
    assert!(outlier("S").is_empty());

    let t = summary(Some("T"));
    for i in 1..=6 {
        assert_eq!(n(&t[i]), 5.0, "all-ties group column {i}");
    }

    let m = summary(Some("M"));
    assert_eq!(n(&m[1]), -10.5, "mixed-sign min");
    assert_eq!(n(&m[5]), 5.5, "mixed-sign max");
    assert!((n(&m[6]) - (-10.5 - 2.25 + 5.5) / 3.0).abs() < 1e-6, "mixed-sign mean");
    assert!(n(&m[1]) <= n(&m[2]) && n(&m[2]) <= n(&m[3]) && n(&m[3]) <= n(&m[4]) && n(&m[4]) <= n(&m[5]));

    let null_cat = summary(None);
    assert_eq!(n(&null_cat[3]), 7.0, "NULL category kept");

    let big = summary(Some("BIG"));
    // With only the first 100 rows these would be ~25 / 51 / 76 / 51; the whole 10,001-row group
    // must count. Approximate percentiles, so allow ~1%.
    assert!((n(&big[2]) - 2501.0).abs() < 100.0, "BIG q1 {}", n(&big[2]));
    assert!((n(&big[3]) - 5001.0).abs() < 100.0, "BIG median {}", n(&big[3]));
    assert!((n(&big[4]) - 7501.0).abs() < 100.0, "BIG q3 {}", n(&big[4]));
    assert!((n(&big[6]) - 5001.0).abs() < 1e-3, "BIG mean {}", n(&big[6]));
}

/// KI-048 live check on StarRocks: `percentile_approx` dialect SQL, same edge cases minus the
/// Trino-only >10k row generator (that one is covered by the unit golden and the Trino test).
#[tokio::test]
async fn boxplot_query_aggregates_edge_cases_on_starrocks() {
    let Some(spec) = starrocks_spec() else {
        eprintln!("skip: EGRET_TEST_STARROCKS_URL not set");
        return;
    };
    let src = SourceSpec::Virtual {
        sql: "SELECT 'A' AS g, 1.0 AS v \
              UNION ALL SELECT 'A', 2.0 UNION ALL SELECT 'A', 3.0 \
              UNION ALL SELECT 'A', 4.0 UNION ALL SELECT 'A', 5.0 UNION ALL SELECT 'A', 100.0 \
              UNION ALL SELECT 'B', -20.0 UNION ALL SELECT 'B', 10.0 \
              UNION ALL SELECT 'B', 20.0 UNION ALL SELECT 'B', 20.0 UNION ALL SELECT 'B', 30.0 \
              UNION ALL SELECT 'S', 7.0 \
              UNION ALL SELECT 'T', 5.0 UNION ALL SELECT 'T', 5.0 \
              UNION ALL SELECT 'T', 5.0 UNION ALL SELECT 'T', 5.0 \
              UNION ALL SELECT 'M', -10.5 UNION ALL SELECT 'M', -2.25 UNION ALL SELECT 'M', 5.5 \
              UNION ALL SELECT 'E', NULL \
              UNION ALL SELECT NULL, 7.0"
            .into(),
    };
    let cols = vec![dim("g"), num("v")];
    let qs = QuerySpec {
        metrics: vec![],
        dimensions: vec![],
        columns: vec!["g".into(), "v".into()],
        filters: vec![],
        orderby: vec![],
        row_limit: 100,
        rollup_groups: vec![],
        temporal_units: std::collections::HashMap::new(),
        boxplot: Some(BoxplotSpec {
            category: "g".into(),
            value: "v".into(),
        }),
    };
    let sql = build(spec.engine, &src, &cols, &[], &qs).unwrap();
    assert!(sql.contains("percentile_approx("), "{sql}");
    let r = run(&spec, &sql).await;
    assert_eq!(
        r.columns.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
        vec!["g", "min", "q1", "median", "q3", "max", "mean", "outlier"]
    );
    let summary = |g: Option<&str>| {
        r.rows
            .iter()
            .find(|row| row[0].as_str() == g && row[7].is_null())
            .unwrap_or_else(|| panic!("missing summary for {g:?}, sql=\n{sql}"))
    };
    let n = |v: &serde_json::Value| v.as_f64().expect("number");
    assert!(
        r.rows.iter().all(|row| row[0].as_str() != Some("E")),
        "all-NULL group must be absent, sql=\n{sql}"
    );

    let a = summary(Some("A"));
    assert!((n(&a[6]) - 115.0 / 6.0).abs() < 1e-6, "A mean {}", n(&a[6]));
    assert!(n(&a[1]) <= n(&a[2]) && n(&a[2]) <= n(&a[3]) && n(&a[3]) <= n(&a[4]) && n(&a[4]) <= n(&a[5]));
    assert!(r.rows.iter().any(|row| row[0].as_str() == Some("A") && row[7].as_f64() == Some(100.0)));

    let b = summary(Some("B"));
    assert!((n(&b[6]) - 12.0).abs() < 1e-6, "B mean {}", n(&b[6]));
    assert!(n(&b[1]) <= n(&b[2]) && n(&b[2]) <= n(&b[3]) && n(&b[3]) <= n(&b[4]) && n(&b[4]) <= n(&b[5]));

    let s = summary(Some("S"));
    for i in 1..=6 {
        assert_eq!(n(&s[i]), 7.0, "single-row group column {i}");
    }
    let t = summary(Some("T"));
    for i in 1..=6 {
        assert_eq!(n(&t[i]), 5.0, "all-ties group column {i}");
    }
    let m = summary(Some("M"));
    assert_eq!(n(&m[1]), -10.5, "mixed-sign min");
    assert_eq!(n(&m[5]), 5.5, "mixed-sign max");
    assert!((n(&m[6]) - (-10.5 - 2.25 + 5.5) / 3.0).abs() < 1e-6, "mixed-sign mean");
    assert!(n(&m[1]) <= n(&m[2]) && n(&m[2]) <= n(&m[3]) && n(&m[3]) <= n(&m[4]) && n(&m[4]) <= n(&m[5]));

    let null_cat = summary(None);
    assert_eq!(n(&null_cat[3]), 7.0, "NULL category kept");
}
