//! The resolved view of one data tab that count, summary and edge run against
//! (spec §6), independent of how the session that produced it was opened.
//!
//! B4's session resolves a tab into a [`ResolvedTab`] (pinned source relation,
//! column types, total sort order, compiled filters) and implements
//! [`TabQuery`] by running the statement **as the viewer** through
//! `QueryExecPort::execute_as_with_params`, so engine row filters and column
//! masks apply to every statement built here. Nothing in this module talks to
//! the engine directly or computes a value the engine did not return.

use std::collections::HashMap;
use std::fmt;

use egret_query_api::Param;
use serde_json::Value;

use crate::dto::{ColumnType, ValidationError};
use crate::filters::FilterClause;
use crate::index::BoundaryIndex;
use crate::seek::{window_sql, Literal, SeekError, SortKey};

/// One tab, resolved for one viewer's session.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedTab {
    /// The `FROM` relation, pinned form included (e.g. a table with
    /// `FOR VERSION AS OF`, or a parenthesised, aliased SQL source).
    pub source_sql: String,
    /// Source column id → type.
    pub columns: HashMap<String, ColumnType>,
    /// Total sort order (requested sort + tie-breaker), as `crate::index::sort_keys`
    /// builds it; the same order the boundary index was built over.
    pub keys: Vec<SortKey>,
    /// The tab's compiled filters; values are bound parameters.
    pub filters: FilterClause,
}

impl ResolvedTab {
    /// `" WHERE (<filters>)"`, or empty when the tab has no filters.
    pub fn where_clause(&self) -> String {
        if self.filters.is_empty() {
            String::new()
        } else {
            format!(" WHERE ({})", self.filters.sql)
        }
    }

    /// The filter fragment for the seek builders, `None` when empty.
    pub fn filter_sql(&self) -> Option<&str> {
        (!self.filters.is_empty()).then_some(self.filters.sql.as_str())
    }

    /// The type of `column`, or 400 `invalid_input` naming `field`.
    pub fn column_type(&self, field: &str, column: &str) -> Result<ColumnType, ValidationError> {
        self.columns
            .get(column)
            .copied()
            .ok_or_else(|| ValidationError::new(field, format!("unknown column {column:?}")))
    }
}

/// Runs one statement for the session's viewer and returns its rows.
#[async_trait::async_trait]
pub trait TabQuery: Send + Sync {
    async fn query(
        &self,
        sql: &str,
        params: &[Param],
    ) -> Result<Vec<Vec<Value>>, egret_core::Error>;
}

/// Why a count, summary or edge request failed.
#[derive(Debug)]
pub enum TabQueryError {
    /// 400 `invalid_input`.
    Invalid(ValidationError),
    /// A boundary from the index could not be rendered (engine produced it, so
    /// this is a server fault).
    Seek(SeekError),
    /// The engine refused or failed the statement.
    Engine(egret_core::Error),
    /// The engine answered with a shape this module did not ask for.
    Result(String),
    /// A row-range request reached here without a ready boundary index; the
    /// caller must `ensure_boundary_index` first (and answer `202` while it
    /// builds).
    IndexRequired,
}

impl fmt::Display for TabQueryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TabQueryError::Invalid(err) => write!(f, "{err}"),
            TabQueryError::Seek(err) => write!(f, "{err}"),
            TabQueryError::Engine(err) => write!(f, "{err}"),
            TabQueryError::Result(message) => write!(f, "unexpected engine result: {message}"),
            TabQueryError::IndexRequired => write!(f, "the boundary index is not ready"),
        }
    }
}

impl std::error::Error for TabQueryError {}

impl From<ValidationError> for TabQueryError {
    fn from(err: ValidationError) -> Self {
        TabQueryError::Invalid(err)
    }
}

impl From<SeekError> for TabQueryError {
    fn from(err: SeekError) -> Self {
        TabQueryError::Seek(err)
    }
}

impl From<egret_core::Error> for TabQueryError {
    fn from(err: egret_core::Error) -> Self {
        TabQueryError::Engine(err)
    }
}

/// The bounded seek for a half-open row range `[from, to)` of the sorted,
/// filtered rows: an **inclusive** lower boundary (the whole tie run of the
/// boundary row), an inclusive upper boundary, the rows to skip from the start
/// of that run, and the row count.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowSpan {
    pub from_key: Option<Vec<Literal>>,
    pub before: Option<Vec<Literal>>,
    pub skip: u64,
    pub limit: u64,
}

/// Map `[from, to)` onto the boundary index. `index.keys[i]` is the sort key
/// of 0-based row `i * step`, and `index.dups[i]` counts the rows tying it that
/// come before that row. The lower boundary is the last indexed row at or before
/// `from`; reading `>= key` starts `dups[i]` rows before that row, so the skip is
/// `from - i * step + dups[i]` whatever ties straddle the boundary. The upper
/// boundary is the first indexed row at or after `to - 1`. Requires `from < to`.
pub fn span_for_rows(index: &BoundaryIndex, from: u64, to: u64) -> RowSpan {
    debug_assert!(from < to, "span_for_rows needs a non-empty range");
    let step = index.step.max(1);
    let (from_key, skip) = if from == 0 || index.keys.is_empty() {
        (None, from)
    } else {
        let slot = (from / step).min(index.keys.len() as u64 - 1);
        (
            Some(index.keys[slot as usize].clone()),
            from - slot * step + index.dups.get(slot as usize).copied().unwrap_or(0),
        )
    };
    let last = to - 1;
    let upper_slot = last.div_ceil(step);
    let before = index.keys.get(upper_slot as usize).cloned();
    RowSpan {
        from_key,
        before,
        skip,
        limit: to - from,
    }
}

/// `SELECT * …` for rows `[from, to)` of `tab`, filters included, bounded by
/// the index. `field` names the request field for an oversized range.
pub fn rows_window_sql(
    tab: &ResolvedTab,
    index: &BoundaryIndex,
    from: u64,
    to: u64,
    field: &str,
) -> Result<String, TabQueryError> {
    let span = span_for_rows(index, from, to);
    let limit = u32::try_from(span.limit)
        .map_err(|_| ValidationError::new(field, "row range is too large"))?;
    Ok(window_sql(
        &tab.source_sql,
        &tab.keys,
        span.from_key.as_deref(),
        span.before.as_deref(),
        span.skip,
        limit,
        tab.filter_sql(),
    )?)
}

/// Read a non-negative integer the engine returned as a JSON number or text.
pub(crate) fn cell_u64(cell: Option<&Value>, what: &str) -> Result<u64, TabQueryError> {
    match cell {
        Some(Value::Number(number)) => number
            .as_u64()
            .ok_or_else(|| TabQueryError::Result(format!("{what} is not a non-negative integer"))),
        Some(Value::String(text)) => text
            .parse::<u64>()
            .map_err(|_| TabQueryError::Result(format!("{what} is not a non-negative integer"))),
        _ => Err(TabQueryError::Result(format!("{what} is missing"))),
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    use std::sync::Mutex;

    use super::*;
    use crate::filters::FilterClause;

    /// Fake engine: records every statement and answers with one fixed row set.
    pub struct FakeEngine {
        pub answer: Vec<Vec<Value>>,
        pub log: Mutex<Vec<(String, Vec<Param>)>>,
    }

    impl FakeEngine {
        pub fn answering(answer: Vec<Vec<Value>>) -> Self {
            Self {
                answer,
                log: Mutex::new(Vec::new()),
            }
        }

        pub fn calls(&self) -> Vec<(String, Vec<Param>)> {
            self.log.lock().unwrap().clone()
        }
    }

    #[async_trait::async_trait]
    impl TabQuery for FakeEngine {
        async fn query(
            &self,
            sql: &str,
            params: &[Param],
        ) -> Result<Vec<Vec<Value>>, egret_core::Error> {
            self.log
                .lock()
                .unwrap()
                .push((sql.to_string(), params.to_vec()));
            Ok(self.answer.clone())
        }
    }

    pub fn id_key() -> SortKey {
        SortKey {
            column: "id".into(),
            desc: false,
            nullable: false,
        }
    }

    /// A tab over `"t"` with an `id` key, an `amount` decimal, a `name` text
    /// column and the given filters.
    pub fn tab(filters: FilterClause) -> ResolvedTab {
        ResolvedTab {
            source_sql: "\"t\"".into(),
            columns: [
                ("id".to_string(), ColumnType::N),
                ("amount".to_string(), ColumnType::N),
                ("name".to_string(), ColumnType::S),
                ("day".to_string(), ColumnType::D),
            ]
            .into_iter()
            .collect(),
            keys: vec![id_key()],
            filters,
        }
    }

    /// An index over ids `0..total` (id == row ordinal) with the given step.
    pub fn index(total: u64, step: u64) -> BoundaryIndex {
        let keys = (0..total)
            .step_by(step as usize)
            .map(|row| vec![Literal::Int(row as i64)])
            .collect();
        BoundaryIndex::new(keys, Vec::new(), total, step)
    }

    pub fn status_filter() -> FilterClause {
        FilterClause {
            sql: "\"name\" = ?".into(),
            params: vec![Param::Str("'; DROP TABLE t; --".into())],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::*;
    use super::*;

    #[test]
    fn span_from_zero_has_no_lower_bound() {
        let span = span_for_rows(&index(100, 10), 0, 5);
        assert_eq!(span.from_key, None);
        assert_eq!(span.skip, 0);
        assert_eq!(span.before, Some(vec![Literal::Int(10)]));
        assert_eq!(span.limit, 5);
    }

    #[test]
    fn span_reads_from_the_boundary_row_at_or_before_the_offset() {
        for from in 1..60u64 {
            let span = span_for_rows(&index(100, 10), from, from + 3);
            let key = match span.from_key.as_deref() {
                Some([Literal::Int(id)]) => *id as u64,
                other => panic!("from {from}: unexpected bound {other:?}"),
            };
            // The bound is inclusive: reading starts at the boundary row itself.
            assert_eq!(key + span.skip, from, "from {from}");
            assert!(span.skip < 10, "from {from}: skip {}", span.skip);
        }
    }

    #[test]
    fn span_skips_the_tie_run_rows_before_the_boundary_row() {
        // Rows 0..: 5 equal rows then ... the boundary row at ordinal 20 has 3
        // equal rows before it (ordinals 17..=19), so reading `>= key` starts at 17.
        let mut ix = index(100, 10);
        ix.dups[2] = 3;
        let span = span_for_rows(&ix, 25, 28);
        assert_eq!(span.from_key, Some(vec![Literal::Int(20)]));
        assert_eq!(span.skip, 25 - 20 + 3);
        // A boundary entry with no ties is unchanged.
        let span = span_for_rows(&ix, 15, 18);
        assert_eq!(span.skip, 5);
    }

    #[test]
    fn span_upper_bound_is_the_first_indexed_row_at_or_after_the_last_row() {
        let span = span_for_rows(&index(100, 10), 12, 20);
        assert_eq!(span.before, Some(vec![Literal::Int(20)]));
        let span = span_for_rows(&index(100, 10), 12, 21);
        assert_eq!(span.before, Some(vec![Literal::Int(20)]));
        let span = span_for_rows(&index(100, 10), 12, 22);
        assert_eq!(span.before, Some(vec![Literal::Int(30)]));
    }

    #[test]
    fn span_at_the_tail_has_no_upper_bound() {
        let span = span_for_rows(&index(100, 10), 95, 100);
        assert_eq!(span.before, None);
        assert_eq!(span.from_key, Some(vec![Literal::Int(90)]));
        assert_eq!(span.skip, 5);
    }

    #[test]
    fn rows_window_carries_filters_bounds_and_limit() {
        let sql = rows_window_sql(&tab(status_filter()), &index(100, 10), 15, 18, "rows").unwrap();
        assert_eq!(
            sql,
            "SELECT * FROM \"t\" WHERE (\"name\" = ?) AND (\"id\" >= 10) AND (\"id\" <= 20) \
             AND (\"id\" >= 10 AND \"id\" <= 20) ORDER BY \"id\" ASC NULLS LAST OFFSET 5 LIMIT 3"
        );
        assert!(!sql.contains("DROP"));
    }

    #[test]
    fn an_oversized_range_is_invalid_input() {
        let big = index(u64::from(u32::MAX) + 10, 1 << 30);
        let err = rows_window_sql(
            &tab(FilterClause::default()),
            &big,
            0,
            u64::from(u32::MAX) + 1,
            "rows",
        )
        .unwrap_err();
        match err {
            TabQueryError::Invalid(err) => assert_eq!(err.field, "rows"),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn unknown_column_names_the_field() {
        let err = tab(FilterClause::default())
            .column_type("column", "nope")
            .unwrap_err();
        assert_eq!(err.field, "column");
        assert_eq!(err.code(), "invalid_input");
    }
}
