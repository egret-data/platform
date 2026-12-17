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
            user: Some(
                if url.username().is_empty() {
                    "root"
                } else {
                    url.username()
                }
                .into(),
            ),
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
    assert!(msg.contains("the engine rejected the formula"), "{msg}");
    assert!(!msg.contains("check the formula"), "{msg}");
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
        r.columns
            .iter()
            .map(|c| c.name.as_str())
            .collect::<Vec<_>>(),
        vec![
            "g",
            "__box_min",
            "__box_q1",
            "__box_median",
            "__box_q3",
            "__box_max",
            "__box_mean",
            "__box_raw_min",
            "__box_raw_max",
            "__box_outlier",
            "__box_outliers_dropped",
        ]
    );
    let ix = |name: &str| {
        r.columns
            .iter()
            .position(|c| c.name == name)
            .unwrap_or_else(|| panic!("missing column {name}"))
    };
    let (i_min, i_q1, i_med, i_q3, i_max) = (
        ix("__box_min"),
        ix("__box_q1"),
        ix("__box_median"),
        ix("__box_q3"),
        ix("__box_max"),
    );
    let (i_mean, i_raw_min, i_raw_max, i_outlier, i_dropped) = (
        ix("__box_mean"),
        ix("__box_raw_min"),
        ix("__box_raw_max"),
        ix("__box_outlier"),
        ix("__box_outliers_dropped"),
    );
    assert!(
        r.rows.iter().all(|row| row[i_dropped].as_i64() == Some(0)),
        "nothing dropped under a generous row limit, sql=\n{sql}"
    );
    let summary = |g: Option<&str>| {
        r.rows
            .iter()
            .find(|row| row[0].as_str() == g && row[i_outlier].is_null())
            .unwrap_or_else(|| panic!("missing summary for {g:?}, sql=\n{sql}"))
    };
    let outlier = |g: &str| -> Vec<f64> {
        r.rows
            .iter()
            .filter(|row| row[0].as_str() == Some(g) && !row[i_outlier].is_null())
            .filter_map(|row| row[i_outlier].as_f64())
            .collect()
    };
    let n = |v: &serde_json::Value| v.as_f64().expect("number");
    assert!(
        r.rows.iter().all(|row| row[0].as_str() != Some("E")),
        "all-NULL group must be absent, sql=\n{sql}"
    );

    let a = summary(Some("A"));
    assert_eq!(n(&a[i_min]), 1.0, "A whisker min");
    assert_eq!(n(&a[i_max]), 5.0, "A whisker max");
    assert_eq!(n(&a[i_raw_min]), 1.0, "A raw min");
    assert_eq!(n(&a[i_raw_max]), 100.0, "A raw max");
    assert!(
        (n(&a[i_mean]) - 115.0 / 6.0).abs() < 1e-6,
        "A mean {}",
        n(&a[i_mean])
    );
    assert!((n(&a[i_q1]) - 2.25).abs() <= 0.5, "A q1 {}", n(&a[i_q1]));
    assert!(
        (n(&a[i_med]) - 3.5).abs() <= 0.5,
        "A median {}",
        n(&a[i_med])
    );
    assert!((n(&a[i_q3]) - 4.75).abs() <= 0.5, "A q3 {}", n(&a[i_q3]));
    assert_eq!(outlier("A"), vec![100.0]);

    let b = summary(Some("B"));
    assert_eq!(n(&b[i_min]), 10.0, "B whisker min");
    assert_eq!(n(&b[i_q1]), 10.0, "B q1 with a tie at 20");
    assert_eq!(n(&b[i_med]), 20.0, "B median");
    assert_eq!(n(&b[i_q3]), 20.0, "B q3");
    assert_eq!(n(&b[i_max]), 30.0, "B whisker max");
    assert_eq!(n(&b[i_raw_min]), -20.0, "B raw min");
    assert_eq!(n(&b[i_raw_max]), 30.0, "B raw max");
    assert!(
        (n(&b[i_mean]) - 12.0).abs() < 1e-6,
        "B mean {}",
        n(&b[i_mean])
    );
    assert_eq!(outlier("B"), vec![-20.0], "mixed-sign outlier");

    let s = summary(Some("S"));
    for i in [
        i_min, i_q1, i_med, i_q3, i_max, i_mean, i_raw_min, i_raw_max,
    ] {
        assert_eq!(n(&s[i]), 7.0, "single-row group column {i}");
    }
    assert!(outlier("S").is_empty());

    let t = summary(Some("T"));
    for i in [
        i_min, i_q1, i_med, i_q3, i_max, i_mean, i_raw_min, i_raw_max,
    ] {
        assert_eq!(n(&t[i]), 5.0, "all-ties group column {i}");
    }

    let m = summary(Some("M"));
    assert_eq!(n(&m[i_min]), -10.5, "mixed-sign min");
    assert_eq!(n(&m[i_max]), 5.5, "mixed-sign max");
    assert!(
        (n(&m[i_mean]) - (-10.5 - 2.25 + 5.5) / 3.0).abs() < 1e-6,
        "mixed-sign mean"
    );
    assert!(
        n(&m[i_min]) <= n(&m[i_q1])
            && n(&m[i_q1]) <= n(&m[i_med])
            && n(&m[i_med]) <= n(&m[i_q3])
            && n(&m[i_q3]) <= n(&m[i_max])
    );

    let null_cat = summary(None);
    assert_eq!(n(&null_cat[i_med]), 7.0, "NULL category kept");

    let big = summary(Some("BIG"));
    // With only the first 100 rows these would be ~25 / 51 / 76 / 51; the whole 10,001-row group
    // must count. Approximate percentiles, so allow ~1%.
    assert!(
        (n(&big[i_q1]) - 2501.0).abs() < 100.0,
        "BIG q1 {}",
        n(&big[i_q1])
    );
    assert!(
        (n(&big[i_med]) - 5001.0).abs() < 100.0,
        "BIG median {}",
        n(&big[i_med])
    );
    assert!(
        (n(&big[i_q3]) - 7501.0).abs() < 100.0,
        "BIG q3 {}",
        n(&big[i_q3])
    );
    assert!(
        (n(&big[i_mean]) - 5001.0).abs() < 1e-3,
        "BIG mean {}",
        n(&big[i_mean])
    );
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
        r.columns
            .iter()
            .map(|c| c.name.as_str())
            .collect::<Vec<_>>(),
        vec![
            "g",
            "__box_min",
            "__box_q1",
            "__box_median",
            "__box_q3",
            "__box_max",
            "__box_mean",
            "__box_raw_min",
            "__box_raw_max",
            "__box_outlier",
            "__box_outliers_dropped",
        ]
    );
    let ix = |name: &str| {
        r.columns
            .iter()
            .position(|c| c.name == name)
            .unwrap_or_else(|| panic!("missing column {name}"))
    };
    let (i_min, i_q1, i_med, i_q3, i_max) = (
        ix("__box_min"),
        ix("__box_q1"),
        ix("__box_median"),
        ix("__box_q3"),
        ix("__box_max"),
    );
    let (i_mean, i_raw_min, i_raw_max, i_outlier) = (
        ix("__box_mean"),
        ix("__box_raw_min"),
        ix("__box_raw_max"),
        ix("__box_outlier"),
    );
    let summary = |g: Option<&str>| {
        r.rows
            .iter()
            .find(|row| row[0].as_str() == g && row[i_outlier].is_null())
            .unwrap_or_else(|| panic!("missing summary for {g:?}, sql=\n{sql}"))
    };
    let n = |v: &serde_json::Value| v.as_f64().expect("number");
    assert!(
        r.rows.iter().all(|row| row[0].as_str() != Some("E")),
        "all-NULL group must be absent, sql=\n{sql}"
    );

    let a = summary(Some("A"));
    assert!(
        (n(&a[i_mean]) - 115.0 / 6.0).abs() < 1e-6,
        "A mean {}",
        n(&a[i_mean])
    );
    assert_eq!(n(&a[i_raw_max]), 100.0, "A raw max");
    assert!(
        n(&a[i_min]) <= n(&a[i_q1])
            && n(&a[i_q1]) <= n(&a[i_med])
            && n(&a[i_med]) <= n(&a[i_q3])
            && n(&a[i_q3]) <= n(&a[i_max])
    );
    assert!(r
        .rows
        .iter()
        .any(|row| row[0].as_str() == Some("A") && row[i_outlier].as_f64() == Some(100.0)));

    let b = summary(Some("B"));
    assert!(
        (n(&b[i_mean]) - 12.0).abs() < 1e-6,
        "B mean {}",
        n(&b[i_mean])
    );
    assert_eq!(n(&b[i_raw_min]), -20.0, "B raw min");
    assert!(
        n(&b[i_min]) <= n(&b[i_q1])
            && n(&b[i_q1]) <= n(&b[i_med])
            && n(&b[i_med]) <= n(&b[i_q3])
            && n(&b[i_q3]) <= n(&b[i_max])
    );

    let s = summary(Some("S"));
    for i in [
        i_min, i_q1, i_med, i_q3, i_max, i_mean, i_raw_min, i_raw_max,
    ] {
        assert_eq!(n(&s[i]), 7.0, "single-row group column {i}");
    }
    let t = summary(Some("T"));
    for i in [
        i_min, i_q1, i_med, i_q3, i_max, i_mean, i_raw_min, i_raw_max,
    ] {
        assert_eq!(n(&t[i]), 5.0, "all-ties group column {i}");
    }
    let m = summary(Some("M"));
    assert_eq!(n(&m[i_min]), -10.5, "mixed-sign min");
    assert_eq!(n(&m[i_max]), 5.5, "mixed-sign max");
    assert!(
        (n(&m[i_mean]) - (-10.5 - 2.25 + 5.5) / 3.0).abs() < 1e-6,
        "mixed-sign mean"
    );
    assert!(
        n(&m[i_min]) <= n(&m[i_q1])
            && n(&m[i_q1]) <= n(&m[i_med])
            && n(&m[i_med]) <= n(&m[i_q3])
            && n(&m[i_q3]) <= n(&m[i_max])
    );

    let null_cat = summary(None);
    assert_eq!(n(&null_cat[i_med]), 7.0, "NULL category kept");
}

/// Live behaviour check for the 1.5 × IQR fence itself: 49 sits just inside the high fence and 51
/// just outside it. A mutation widening the fence to 3.0 × IQR makes 51 a non-outlier, so
/// asserting the exact outlier list kills it through the query result, not a SQL string.
#[tokio::test]
async fn boxplot_outliers_respect_the_1_5_iqr_fence_on_trino() {
    let Some(spec) = trino_spec() else {
        eprintln!("skip: EGRET_TEST_TRINO_URL not set");
        return;
    };
    // 40% zeros, 20% tens, 40% twenties → Q1=0, median=10, Q3=20, IQR=20 → fences -30 and 50.
    let src = SourceSpec::Virtual {
        sql: "SELECT 'G' AS g, CAST(0.0 AS DOUBLE) AS v FROM UNNEST(SEQUENCE(1, 400)) AS s(x) \
              UNION ALL SELECT 'G', 10.0 FROM UNNEST(SEQUENCE(1, 200)) AS s(x) \
              UNION ALL SELECT 'G', 20.0 FROM UNNEST(SEQUENCE(1, 400)) AS s(x) \
              UNION ALL SELECT 'G', 49.0 UNION ALL SELECT 'G', 51.0"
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
    let ix = |name: &str| r.columns.iter().position(|c| c.name == name).expect(name);
    let (i_min, i_max, i_raw_max, i_outlier) = (
        ix("__box_min"),
        ix("__box_max"),
        ix("__box_raw_max"),
        ix("__box_outlier"),
    );
    let summary = r
        .rows
        .iter()
        .find(|row| row[i_outlier].is_null())
        .expect("summary row");
    assert_eq!(summary[i_min].as_f64(), Some(0.0), "whisker min");
    assert_eq!(
        summary[i_max].as_f64(),
        Some(49.0),
        "whisker max stays inside the 1.5×IQR fence"
    );
    assert_eq!(
        summary[i_raw_max].as_f64(),
        Some(51.0),
        "raw max is handed to Min/Max whiskers"
    );
    let outliers: Vec<f64> = r
        .rows
        .iter()
        .filter_map(|row| row[i_outlier].as_f64())
        .collect();
    assert_eq!(
        outliers,
        vec![51.0],
        "49 is inside the fence; only 51 is outside, sql=\n{sql}"
    );
}

/// Live behaviour check for the row budget: summary rows always come first, outliers are capped
/// separately to `row_limit - summary rows`, and the dropped count is returned to the UI.
#[tokio::test]
async fn boxplot_limits_outliers_without_cutting_summaries_on_trino() {
    let Some(spec) = trino_spec() else {
        eprintln!("skip: EGRET_TEST_TRINO_URL not set");
        return;
    };
    let src = SourceSpec::Virtual {
        sql: "SELECT 'A' AS g, CAST(0.0 AS DOUBLE) AS v FROM UNNEST(SEQUENCE(1, 100)) AS s(x) \
              UNION ALL SELECT 'A', 100.0 UNION ALL SELECT 'A', 101.0 UNION ALL SELECT 'A', 102.0 \
              UNION ALL SELECT 'B', 0.0 FROM UNNEST(SEQUENCE(1, 100)) AS s(x) \
              UNION ALL SELECT 'B', 200.0"
            .into(),
    };
    let cols = vec![dim("g"), num("v")];
    let qs = |row_limit: i64| QuerySpec {
        metrics: vec![],
        dimensions: vec![],
        columns: vec!["g".into(), "v".into()],
        filters: vec![],
        orderby: vec![],
        row_limit,
        rollup_groups: vec![],
        temporal_units: std::collections::HashMap::new(),
        boxplot: Some(BoxplotSpec {
            category: "g".into(),
            value: "v".into(),
        }),
    };

    // 2 categories, 4 outliers (A: 100, 101, 102; B: 200).
    let sql = build(spec.engine, &src, &cols, &[], &qs(3)).unwrap();
    let r = run(&spec, &sql).await;
    let ix = |name: &str| r.columns.iter().position(|c| c.name == name).expect(name);
    let (i_min, i_outlier, i_dropped) = (
        ix("__box_min"),
        ix("__box_outlier"),
        ix("__box_outliers_dropped"),
    );
    assert_eq!(r.rows.len(), 3, "2 summaries + 1 outlier, sql=\n{sql}");
    // Summary rows come before outlier rows (ORDER BY flip kills this).
    assert!(
        r.rows[0][i_outlier].is_null() && r.rows[0][i_min].is_f64(),
        "row 0 summary, sql=\n{sql}"
    );
    assert!(
        r.rows[1][i_outlier].is_null() && r.rows[1][i_min].is_f64(),
        "row 1 summary, sql=\n{sql}"
    );
    assert_eq!(
        r.rows.iter().map(|row| row[0].as_str()).collect::<Vec<_>>(),
        vec![Some("A"), Some("B"), Some("A")],
        "summaries sorted, then the first capped outlier, sql=\n{sql}"
    );
    assert_eq!(r.rows[2][i_outlier].as_f64(), Some(100.0));
    assert!(
        r.rows.iter().all(|row| row[i_dropped].as_i64() == Some(3)),
        "4 outliers, budget 1 → 3 dropped, sql=\n{sql}"
    );

    // Row limit 2 leaves no room for outliers, but both summary rows still come back.
    let sql = build(spec.engine, &src, &cols, &[], &qs(2)).unwrap();
    let r = run(&spec, &sql).await;
    let ix = |name: &str| r.columns.iter().position(|c| c.name == name).expect(name);
    let (i_outlier, i_dropped) = (ix("__box_outlier"), ix("__box_outliers_dropped"));
    assert_eq!(
        r.rows.iter().map(|row| row[0].as_str()).collect::<Vec<_>>(),
        vec![Some("A"), Some("B")],
        "summaries are never cut by outliers, sql=\n{sql}"
    );
    assert!(r.rows.iter().all(|row| row[i_outlier].is_null()));
    assert!(r.rows.iter().all(|row| row[i_dropped].as_i64() == Some(4)));
}

/// Live behaviour check for the whisker `COALESCE` fallback (mutation M5 removes it).
///
/// Trino inlines `__box_src` at each reference, so a volatile value expression is evaluated
/// independently for the percentiles and for the joined rows. With one row the quartiles are r1
/// and the joined value is r2 != r1 (continuous random): no joined value lies inside the
/// zero-width fences [r1, r1], so `MIN(CASE ...)` is NULL and only `COALESCE(MIN(...), s.__q1)`
/// keeps min/max non-null. Removing the COALESCE makes the summary row return NULL min/max.
#[tokio::test]
async fn boxplot_whisker_coalesce_falls_back_when_no_joined_value_is_in_range_on_trino() {
    let Some(spec) = trino_spec() else {
        eprintln!("skip: EGRET_TEST_TRINO_URL not set");
        return;
    };
    let src = SourceSpec::Virtual {
        sql: "SELECT 'G' AS g, 0.0 AS v".into(),
    };
    let mut value_col = num("v");
    value_col.expression = Some("random()".into());
    let cols = vec![dim("g"), value_col];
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
    let ix = |name: &str| r.columns.iter().position(|c| c.name == name).expect(name);
    let (i_min, i_q1, i_q3, i_max, i_outlier) = (
        ix("__box_min"),
        ix("__box_q1"),
        ix("__box_q3"),
        ix("__box_max"),
        ix("__box_outlier"),
    );
    let summary = r
        .rows
        .iter()
        .find(|row| row[i_outlier].is_null())
        .unwrap_or_else(|| panic!("missing summary row, sql=\n{sql}"));
    assert!(
        summary[i_min].as_f64().is_some(),
        "whisker min fell back to Q1, got null"
    );
    assert!(
        summary[i_max].as_f64().is_some(),
        "whisker max fell back to Q3, got null"
    );
    assert_eq!(summary[i_min].as_f64(), summary[i_q1].as_f64());
    assert_eq!(summary[i_max].as_f64(), summary[i_q3].as_f64());
}

/// Live behaviour check for collision-proof output aliases: a category column literally named
/// `min` must not overwrite the statistic column.
#[tokio::test]
async fn boxplot_category_named_like_a_statistic_keeps_distinct_columns_on_trino() {
    let Some(spec) = trino_spec() else {
        eprintln!("skip: EGRET_TEST_TRINO_URL not set");
        return;
    };
    let src = SourceSpec::Virtual {
        sql: "SELECT 'A' AS min, 1.0 AS v UNION ALL SELECT 'A', 2.0 \
              UNION ALL SELECT 'A', 3.0 UNION ALL SELECT 'A', 4.0 UNION ALL SELECT 'A', 5.0"
            .into(),
    };
    let cols = vec![dim("min"), num("v")];
    let qs = QuerySpec {
        metrics: vec![],
        dimensions: vec![],
        columns: vec!["min".into(), "v".into()],
        filters: vec![],
        orderby: vec![],
        row_limit: 100,
        rollup_groups: vec![],
        temporal_units: std::collections::HashMap::new(),
        boxplot: Some(BoxplotSpec {
            category: "min".into(),
            value: "v".into(),
        }),
    };
    let sql = build(spec.engine, &src, &cols, &[], &qs).unwrap();
    let r = run(&spec, &sql).await;
    let names: Vec<&str> = r.columns.iter().map(|c| c.name.as_str()).collect();
    let mut unique = names.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(
        unique.len(),
        names.len(),
        "duplicate output names: {names:?}"
    );
    assert!(
        names.contains(&"min") && names.contains(&"__box_min"),
        "{names:?}"
    );
    let ci = names.iter().position(|n| *n == "min").unwrap();
    let mi = names.iter().position(|n| *n == "__box_min").unwrap();
    let summary = r
        .rows
        .iter()
        .find(|row| row[ci].as_str() == Some("A"))
        .expect("summary");
    assert_eq!(
        summary[mi].as_f64(),
        Some(1.0),
        "min statistic not shadowed"
    );
}
