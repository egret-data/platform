//! `POST …/tabs/{tab}/count` (spec §6): the row count of the tab's source with
//! the tab's filters, as the viewer sees it (engine row filters apply), so it
//! matches `SELECT count(*)` with the same filter (spec §8).

use crate::dto::CountResponse;
use crate::resolved::{cell_u64, ResolvedTab, TabQuery, TabQueryError};

/// `SELECT count(*) FROM <source> [WHERE (<filters>)]`; filter values stay `?`.
pub fn count_sql(tab: &ResolvedTab) -> String {
    format!(
        "SELECT count(*) FROM {}{}",
        tab.source_sql,
        tab.where_clause()
    )
}

/// Run the count for the session's viewer. The count is exact: it is a full
/// `count(*)`, not an estimate from the boundary index.
pub async fn count(
    tab: &ResolvedTab,
    engine: &dyn TabQuery,
) -> Result<CountResponse, TabQueryError> {
    let rows = engine.query(&count_sql(tab), &tab.filters.params).await?;
    let total = cell_u64(rows.first().and_then(|row| row.first()), "count")?;
    Ok(CountResponse { total, exact: true })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::filters::FilterClause;
    use crate::resolved::test_support::*;
    use egret_query_api::Param;

    #[test]
    fn count_without_filters_has_no_where() {
        assert_eq!(
            count_sql(&tab(FilterClause::default())),
            "SELECT count(*) FROM \"t\""
        );
    }

    #[tokio::test]
    async fn count_follows_filters_with_bound_params() {
        let engine = FakeEngine::answering(vec![vec![json!(42)]]);
        let response = count(&tab(status_filter()), &engine).await.unwrap();
        assert_eq!(
            response,
            CountResponse {
                total: 42,
                exact: true
            }
        );
        let calls = engine.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(
            calls[0].0,
            "SELECT count(*) FROM \"t\" WHERE (\"name\" = ?)"
        );
        assert!(!calls[0].0.contains("DROP"), "value leaked: {}", calls[0].0);
        assert_eq!(calls[0].1, vec![Param::Str("'; DROP TABLE t; --".into())]);
    }

    #[tokio::test]
    async fn count_accepts_a_count_returned_as_text() {
        let engine = FakeEngine::answering(vec![vec![json!("1000000")]]);
        let response = count(&tab(FilterClause::default()), &engine).await.unwrap();
        assert_eq!(response.total, 1_000_000);
    }

    #[tokio::test]
    async fn a_malformed_count_is_a_result_error() {
        for answer in [vec![], vec![vec![json!(-1)]], vec![vec![json!("x")]]] {
            let engine = FakeEngine::answering(answer.clone());
            let err = count(&tab(FilterClause::default()), &engine)
                .await
                .unwrap_err();
            assert!(
                matches!(err, TabQueryError::Result(_)),
                "{answer:?}: {err:?}"
            );
        }
    }
}
