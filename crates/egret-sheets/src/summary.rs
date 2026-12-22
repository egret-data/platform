//! `POST …/tabs/{tab}/summary` (spec §6, status-bar selection summary):
//! `count, sum, avg, min, max` of one column over a row range or `all` rows,
//! computed **by the engine**, as the viewer, with the tab's filters.
//!
//! - Decimal results stay strings exactly as the engine returned them (no
//!   float round trip, so `-0.10` stays `-0.10`).
//! - A non-numeric column asks only for `count(column)`; `sum/avg/min/max` are
//!   null.
//! - A masked column is aggregated by the engine under the viewer's mask; this
//!   module passes through whatever the engine answers and never computes a
//!   value itself, so it cannot reveal a clear value.
//! - `count` is the number of non-null cells in the range (`count(column)`).
//! - A `{from, to}` range spans at most [`SUMMARY_MAX_ROWS`] rows; a wider one
//!   is `400 invalid_input` on `rows` (a status-bar selection, not an export).

use egret_query_api::Param;
use serde_json::Value;

use crate::dto::{ColumnType, RowsRange, SummaryResponse, SummaryRows, ValidationError};
use crate::index::BoundaryIndex;
use crate::resolved::{cell_u64, rows_window_sql, ResolvedTab, TabQuery, TabQueryError};
use crate::seek::quote_ident;

/// Widest `{from, to}` range one summary aggregates (`to - from`).
pub const SUMMARY_MAX_ROWS: u64 = 100_000;

/// Validate a `{from, to}` range before any engine work: ordered, and at most
/// [`SUMMARY_MAX_ROWS`] rows wide.
pub fn check_range(range: &RowsRange) -> Result<(), ValidationError> {
    if range.to < range.from {
        return Err(ValidationError::new(
            "rows",
            "rows.to must not be less than rows.from",
        ));
    }
    if range.to - range.from > SUMMARY_MAX_ROWS {
        return Err(ValidationError::new(
            "rows",
            format!("a summary range spans at most {SUMMARY_MAX_ROWS} rows"),
        ));
    }
    Ok(())
}

/// The summary statement and its bound params.
#[derive(Debug, Clone, PartialEq)]
pub struct SummaryPlan {
    pub sql: String,
    pub params: Vec<Param>,
    pub numeric: bool,
}

/// Build the summary statement. A `{from, to}` range is half-open and needs
/// the boundary index (bounded seek); `all` does not. `Ok(None)` when the
/// range is empty (or starts past the filtered total) and nothing needs to run.
pub fn summary_plan(
    tab: &ResolvedTab,
    column: &str,
    rows: &SummaryRows,
    index: Option<&BoundaryIndex>,
) -> Result<Option<SummaryPlan>, TabQueryError> {
    let ty = tab.column_type("column", column)?;
    let numeric = ty == ColumnType::N;
    let relation = match rows {
        SummaryRows::All(_) => format!("{}{}", tab.source_sql, tab.where_clause()),
        SummaryRows::Range(range) => {
            check_range(range)?;
            let index = index.ok_or(TabQueryError::IndexRequired)?;
            let to = range.to.min(index.total);
            if range.from >= to {
                return Ok(None);
            }
            format!(
                "({}) AS w",
                rows_window_sql(tab, index, range.from, to, "rows")?
            )
        }
    };
    let quoted = quote_ident(column);
    let select = if numeric {
        format!("count({quoted}), sum({quoted}), avg({quoted}), min({quoted}), max({quoted})")
    } else {
        format!("count({quoted})")
    };
    Ok(Some(SummaryPlan {
        sql: format!("SELECT {select} FROM {relation}"),
        params: tab.filters.params.clone(),
        numeric,
    }))
}

/// Run the summary for the session's viewer.
pub async fn summary(
    tab: &ResolvedTab,
    engine: &dyn TabQuery,
    column: &str,
    rows: &SummaryRows,
    index: Option<&BoundaryIndex>,
) -> Result<SummaryResponse, TabQueryError> {
    let Some(plan) = summary_plan(tab, column, rows, index)? else {
        return Ok(SummaryResponse {
            count: 0,
            sum: None,
            avg: None,
            min: None,
            max: None,
        });
    };
    let result = engine.query(&plan.sql, &plan.params).await?;
    let row = result
        .first()
        .ok_or_else(|| TabQueryError::Result("summary returned no row".into()))?;
    let count = cell_u64(row.first(), "count")?;
    if !plan.numeric {
        return Ok(SummaryResponse {
            count,
            sum: None,
            avg: None,
            min: None,
            max: None,
        });
    }
    let text = |position: usize, what: &str| aggregate_text(row.get(position), what);
    Ok(SummaryResponse {
        count,
        sum: text(1, "sum")?,
        avg: text(2, "avg")?,
        min: text(3, "min")?,
        max: text(4, "max")?,
    })
}

/// The engine's aggregate as text, unchanged: a decimal string as-is, a JSON
/// number in its JSON form, NULL as `None`. No parsing, so no rounding.
fn aggregate_text(cell: Option<&Value>, what: &str) -> Result<Option<String>, TabQueryError> {
    match cell {
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(Value::Number(number)) => Ok(Some(number.to_string())),
        Some(Value::Null) => Ok(None),
        Some(other) => Err(TabQueryError::Result(format!(
            "{what} is not a number: {other}"
        ))),
        None => Err(TabQueryError::Result(format!("{what} is missing"))),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::dto::SummaryAll;
    use crate::filters::FilterClause;
    use crate::resolved::test_support::*;

    fn all() -> SummaryRows {
        SummaryRows::All(SummaryAll::All)
    }

    fn range(from: u64, to: u64) -> SummaryRows {
        SummaryRows::Range(RowsRange { from, to })
    }

    #[test]
    fn all_rows_numeric_aggregates_with_filters() {
        let plan = summary_plan(&tab(status_filter()), "amount", &all(), None)
            .unwrap()
            .unwrap();
        assert_eq!(
            plan.sql,
            "SELECT count(\"amount\"), sum(\"amount\"), avg(\"amount\"), min(\"amount\"), \
             max(\"amount\") FROM \"t\" WHERE (\"name\" = ?)"
        );
        assert_eq!(plan.params, status_filter().params);
        assert!(plan.numeric);
    }

    #[test]
    fn all_rows_without_filters_has_no_where() {
        let plan = summary_plan(&tab(FilterClause::default()), "amount", &all(), None)
            .unwrap()
            .unwrap();
        assert!(plan.sql.ends_with("FROM \"t\""), "{}", plan.sql);
        assert!(plan.params.is_empty());
    }

    #[test]
    fn a_row_range_aggregates_over_the_bounded_window_with_filters() {
        let plan = summary_plan(
            &tab(status_filter()),
            "amount",
            &range(15, 18),
            Some(&index(100, 10)),
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            plan.sql,
            "SELECT count(\"amount\"), sum(\"amount\"), avg(\"amount\"), min(\"amount\"), \
             max(\"amount\") FROM (SELECT * FROM \"t\" WHERE (\"name\" = ?) AND (\"id\" >= 10) \
             AND (\"id\" <= 20) AND (\"id\" >= 10 AND \"id\" <= 20) ORDER BY \"id\" ASC NULLS LAST \
             OFFSET 5 LIMIT 3) AS w"
        );
        assert_eq!(plan.params, status_filter().params);
        assert!(!plan.sql.contains("DROP"));
    }

    #[test]
    fn a_range_wider_than_the_cap_is_invalid_rows() {
        let idx = index(1_000_000, 10);
        let at_cap = summary_plan(
            &tab(FilterClause::default()),
            "amount",
            &range(5, 5 + SUMMARY_MAX_ROWS),
            Some(&idx),
        );
        assert!(at_cap.is_ok(), "{at_cap:?}");
        let over = summary_plan(
            &tab(FilterClause::default()),
            "amount",
            &range(5, 6 + SUMMARY_MAX_ROWS),
            Some(&idx),
        )
        .unwrap_err();
        assert!(
            matches!(&over, TabQueryError::Invalid(v) if v.field == "rows"),
            "{over:?}"
        );
        // Checked before the index is needed, so the route answers 400 without
        // building one.
        let early = check_range(&RowsRange {
            from: 0,
            to: SUMMARY_MAX_ROWS + 1,
        })
        .unwrap_err();
        assert_eq!(early.field, "rows");
        assert!(check_range(&RowsRange { from: 3, to: 2 }).is_err());
        assert!(check_range(&RowsRange {
            from: 0,
            to: SUMMARY_MAX_ROWS
        })
        .is_ok());
    }

    #[test]
    fn a_non_numeric_column_asks_only_for_count() {
        for column in ["name", "day"] {
            let plan = summary_plan(&tab(FilterClause::default()), column, &all(), None)
                .unwrap()
                .unwrap();
            assert_eq!(plan.sql, format!("SELECT count(\"{column}\") FROM \"t\""));
            assert!(!plan.numeric);
        }
    }

    #[tokio::test]
    async fn decimal_results_stay_strings_with_their_scale() {
        let engine = FakeEngine::answering(vec![vec![
            json!(3),
            json!("12.50"),
            json!("4.1666666667"),
            json!("-0.10"),
            json!("12345678901234567890.12"),
        ]]);
        let response = summary(
            &tab(FilterClause::default()),
            &engine,
            "amount",
            &all(),
            None,
        )
        .await
        .unwrap();
        assert_eq!(
            response,
            SummaryResponse {
                count: 3,
                sum: Some("12.50".into()),
                avg: Some("4.1666666667".into()),
                min: Some("-0.10".into()),
                max: Some("12345678901234567890.12".into()),
            }
        );
    }

    #[tokio::test]
    async fn json_numbers_become_strings_and_nulls_stay_null() {
        let engine = FakeEngine::answering(vec![vec![
            json!(0),
            json!(null),
            json!(null),
            json!(7),
            json!(1.5),
        ]]);
        let response = summary(
            &tab(FilterClause::default()),
            &engine,
            "amount",
            &all(),
            None,
        )
        .await
        .unwrap();
        assert_eq!(response.count, 0);
        assert_eq!(response.sum, None);
        assert_eq!(response.avg, None);
        assert_eq!(response.min, Some("7".into()));
        assert_eq!(response.max, Some("1.5".into()));
    }

    #[tokio::test]
    async fn a_non_numeric_column_returns_count_and_nulls() {
        let engine = FakeEngine::answering(vec![vec![json!(5)]]);
        let response = summary(
            &tab(FilterClause::default()),
            &engine,
            "name",
            &range(0, 9),
            Some(&index(100, 10)),
        )
        .await
        .unwrap();
        assert_eq!(
            response,
            SummaryResponse {
                count: 5,
                sum: None,
                avg: None,
                min: None,
                max: None,
            }
        );
    }

    #[tokio::test]
    async fn a_masked_column_returns_the_engine_aggregate_unchanged() {
        // The viewer's mask makes the engine aggregate over masked values; the
        // summary must pass that through and never derive a clear value.
        let engine = FakeEngine::answering(vec![vec![
            json!(4),
            json!(null),
            json!(null),
            json!("0"),
            json!("0"),
        ]]);
        let response = summary(
            &tab(FilterClause::default()),
            &engine,
            "amount",
            &all(),
            None,
        )
        .await
        .unwrap();
        assert_eq!(
            response,
            SummaryResponse {
                count: 4,
                sum: None,
                avg: None,
                min: Some("0".into()),
                max: Some("0".into()),
            }
        );
        let calls = engine.calls();
        assert_eq!(calls.len(), 1, "one aggregate statement, no raw-row read");
        assert!(calls[0]
            .0
            .starts_with("SELECT count(\"amount\"), sum(\"amount\")"));
        assert!(calls[0].0.contains("FROM \"t\""));
    }

    #[tokio::test]
    async fn an_empty_or_past_the_end_range_runs_nothing() {
        let engine = FakeEngine::answering(vec![]);
        for rows in [range(5, 5), range(100, 120), range(150, 151)] {
            let response = summary(
                &tab(FilterClause::default()),
                &engine,
                "amount",
                &rows,
                Some(&index(100, 10)),
            )
            .await
            .unwrap();
            assert_eq!(
                response,
                SummaryResponse {
                    count: 0,
                    sum: None,
                    avg: None,
                    min: None,
                    max: None,
                },
                "{rows:?}"
            );
        }
        assert!(engine.calls().is_empty());
    }

    #[test]
    fn a_range_past_the_total_is_clamped() {
        let plan = summary_plan(
            &tab(FilterClause::default()),
            "amount",
            &range(95, 500),
            Some(&index(100, 10)),
        )
        .unwrap()
        .unwrap();
        assert!(plan.sql.contains("OFFSET 5 LIMIT 5"), "{}", plan.sql);
    }

    #[test]
    fn a_reversed_range_is_invalid_input() {
        let err = summary_plan(
            &tab(FilterClause::default()),
            "amount",
            &range(9, 3),
            Some(&index(100, 10)),
        )
        .unwrap_err();
        match err {
            TabQueryError::Invalid(err) => assert_eq!(err.field, "rows"),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn an_unknown_column_is_invalid_input() {
        let err = summary_plan(&tab(FilterClause::default()), "nope", &all(), None).unwrap_err();
        match err {
            TabQueryError::Invalid(err) => {
                assert_eq!(err.field, "column");
                assert_eq!(err.code(), "invalid_input");
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn a_quoted_column_name_is_escaped() {
        let mut t = tab(FilterClause::default());
        t.columns.insert("a\"b".into(), ColumnType::S);
        let plan = summary_plan(&t, "a\"b", &all(), None).unwrap().unwrap();
        assert_eq!(plan.sql, "SELECT count(\"a\"\"b\") FROM \"t\"");
    }

    #[test]
    fn a_range_without_an_index_is_an_error() {
        let err =
            summary_plan(&tab(FilterClause::default()), "amount", &range(0, 3), None).unwrap_err();
        assert!(matches!(err, TabQueryError::IndexRequired), "{err:?}");
    }

    #[tokio::test]
    async fn a_malformed_engine_row_is_a_result_error() {
        let engine = FakeEngine::answering(vec![vec![json!(1), json!(true)]]);
        let err = summary(
            &tab(FilterClause::default()),
            &engine,
            "amount",
            &all(),
            None,
        )
        .await
        .unwrap_err();
        assert!(matches!(err, TabQueryError::Result(_)), "{err:?}");
    }
}
