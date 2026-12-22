//! `POST …/tabs/{tab}/edge` (spec §6, Ctrl+Arrow): from `from_row`, find the
//! row a spreadsheet would jump to in `dir` within one column of the sorted,
//! filtered rows.
//!
//! Rule (spreadsheet convention): if the start cell and the next cell are both
//! non-empty, stop at the last non-empty cell of that block; otherwise stop at
//! the next non-empty cell. With nothing more to find, stop at the first or
//! last row. Empty means SQL NULL or the empty string.
//!
//! **Bounded probes only.** The column is read in probes of at most
//! [`EdgeLimits::probe_rows`] rows, each a bounded keyset window from the
//! boundary index (`crate::resolved::rows_window_sql`), never an unbounded scan
//! of the source. At most [`EdgeLimits::max_probes`] probes run per request; if
//! the boundary is not found within that horizon the answer is the farthest row
//! probed, and pressing Ctrl+Arrow again continues from there.
//!
//! **Short reads.** If the data shrank under the index, a probe returns fewer
//! rows than asked: they are mapped to the rows they really are, Down stops at
//! the last row actually read, and Up keeps probing below, so the answer is
//! always a row that exists (or `from_row` itself when nothing could be read).

use serde_json::Value;

use crate::dto::{EdgeDir, EdgeResponse, ValidationError};
use crate::index::BoundaryIndex;
use crate::resolved::{rows_window_sql, ResolvedTab, TabQuery, TabQueryError};
use crate::seek::{order_by_clause, quote_ident};

/// Per-request probe bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EdgeLimits {
    /// Rows read per probe statement.
    pub probe_rows: u32,
    /// Probe statements per request.
    pub max_probes: u32,
}

impl Default for EdgeLimits {
    fn default() -> Self {
        Self {
            probe_rows: 2_000,
            max_probes: 16,
        }
    }
}

/// One probe: `SELECT <column>` over rows `[from, to)`, in sort order.
pub fn probe_sql(
    tab: &ResolvedTab,
    index: &BoundaryIndex,
    column: &str,
    from: u64,
    to: u64,
) -> Result<String, TabQueryError> {
    let window = rows_window_sql(tab, index, from, to, "from_row")?;
    Ok(format!(
        "SELECT {} FROM ({window}) AS w ORDER BY {}",
        quote_ident(column),
        order_by_clause(&tab.keys)
    ))
}

/// Find the Ctrl+Arrow target row for the session's viewer.
pub async fn edge(
    tab: &ResolvedTab,
    engine: &dyn TabQuery,
    index: &BoundaryIndex,
    column: &str,
    from_row: u64,
    dir: EdgeDir,
    limits: EdgeLimits,
) -> Result<EdgeResponse, TabQueryError> {
    tab.column_type("column", column)?;
    let total = index.total;
    if from_row >= total {
        return Err(ValidationError::new("from_row", "from_row is past the last row").into());
    }
    let probe = u64::from(limits.probe_rows.max(1));
    let mut scan = Scan::new(from_row);
    // `cursor` is the next row to read in `dir`; `None` once the edge of the
    // data is reached.
    let mut cursor = Some(from_row);
    for _ in 0..limits.max_probes.max(1) {
        let Some(start) = cursor else { break };
        let (from, to) = match dir {
            EdgeDir::Down => (start, (start + probe).min(total)),
            EdgeDir::Up => (start.saturating_sub(probe - 1), start + 1),
        };
        let sql = probe_sql(tab, index, column, from, to)?;
        let mut cells = engine
            .query(&sql, &tab.filters.params)
            .await?
            .into_iter()
            .map(|row| row.into_iter().next().unwrap_or(Value::Null))
            .collect::<Vec<_>>();
        // A short read means the data ends before `to` (it shrank under the
        // index): the cells are rows `from..from + read`, never `..to`.
        let read = (cells.len() as u64).min(to - from);
        cells.truncate(read as usize);
        let top = from + read;
        if dir == EdgeDir::Up {
            cells.reverse();
        }
        for (offset, cell) in cells.iter().enumerate() {
            let row = match dir {
                EdgeDir::Down => from + offset as u64,
                EdgeDir::Up => (top - 1) - offset as u64,
            };
            if let Some(target) = scan.feed(row, !is_empty(cell)) {
                return Ok(EdgeResponse { row: target });
            }
        }
        cursor = match dir {
            EdgeDir::Down if read == to - from && to < total => Some(to),
            // Rows below `from` still exist whatever the top of the probe held.
            EdgeDir::Up if from > 0 => Some(from - 1),
            _ => None,
        };
        if cursor.is_none() {
            // Reached the first/last row: nothing further to find.
            return Ok(EdgeResponse {
                row: scan.at_data_edge(),
            });
        }
    }
    // Probe horizon reached without a boundary: the farthest row probed.
    Ok(EdgeResponse { row: scan.last_row })
}

fn is_empty(cell: &Value) -> bool {
    match cell {
        Value::Null => true,
        Value::String(text) => text.is_empty(),
        _ => false,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Start and next cell are non-empty: stop at the block's last cell.
    EndOfBlock,
    /// Otherwise: stop at the next non-empty cell.
    NextNonEmpty,
}

/// Streaming Ctrl+Arrow state over rows in travel order.
struct Scan {
    origin: u64,
    origin_non_empty: bool,
    mode: Option<Mode>,
    last_row: u64,
}

impl Scan {
    fn new(origin: u64) -> Self {
        Self {
            origin,
            origin_non_empty: false,
            mode: None,
            last_row: origin,
        }
    }

    /// Feed the next row in travel order; `Some(row)` once the target is known.
    fn feed(&mut self, row: u64, non_empty: bool) -> Option<u64> {
        if row == self.origin {
            self.origin_non_empty = non_empty;
            self.last_row = row;
            return None;
        }
        let mode = *self
            .mode
            .get_or_insert(if self.origin_non_empty && non_empty {
                Mode::EndOfBlock
            } else {
                Mode::NextNonEmpty
            });
        let found = match mode {
            Mode::EndOfBlock if !non_empty => Some(self.last_row),
            Mode::NextNonEmpty if non_empty => Some(row),
            _ => None,
        };
        self.last_row = row;
        found
    }

    /// The data ran out in the travel direction: the block reaches the edge,
    /// or there is no further non-empty cell; either way the last row read.
    fn at_data_edge(&self) -> u64 {
        self.last_row
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use egret_query_api::Param;
    use serde_json::json;

    use super::*;
    use crate::filters::FilterClause;
    use crate::resolved::test_support::*;

    /// Fake engine holding one column's values (row ordinal == id). It answers
    /// only statements that are exactly a `probe_sql` for some row range, so an
    /// unbounded or differently shaped read fails the test.
    struct ColumnEngine {
        tab: ResolvedTab,
        index: BoundaryIndex,
        column: String,
        values: Vec<Value>,
        /// Rows the engine still returns; fewer than the index total when the
        /// data shrank under the index (a probe then reads short).
        visible: usize,
        log: Mutex<Vec<(String, Vec<Param>)>>,
    }

    impl ColumnEngine {
        fn new(tab: ResolvedTab, step: u64, column: &str, cells: &[Option<&str>]) -> Self {
            let values = cells
                .iter()
                .map(|cell| cell.map_or(Value::Null, |text| json!(text)))
                .collect::<Vec<_>>();
            Self {
                index: index(values.len() as u64, step),
                tab,
                column: column.to_string(),
                visible: values.len(),
                values,
                log: Mutex::new(Vec::new()),
            }
        }

        fn calls(&self) -> Vec<(String, Vec<Param>)> {
            self.log.lock().unwrap().clone()
        }

        async fn run(&self, from_row: u64, dir: EdgeDir, limits: EdgeLimits) -> u64 {
            edge(
                &self.tab,
                self,
                &self.index,
                &self.column,
                from_row,
                dir,
                limits,
            )
            .await
            .unwrap()
            .row
        }
    }

    #[async_trait::async_trait]
    impl TabQuery for ColumnEngine {
        async fn query(
            &self,
            sql: &str,
            params: &[Param],
        ) -> Result<Vec<Vec<Value>>, egret_core::Error> {
            self.log
                .lock()
                .unwrap()
                .push((sql.to_string(), params.to_vec()));
            let total = self.values.len() as u64;
            for from in 0..total {
                for to in from + 1..=total {
                    let expected =
                        probe_sql(&self.tab, &self.index, &self.column, from, to).unwrap();
                    if expected == sql {
                        let to = (to as usize).min(self.visible);
                        let from = (from as usize).min(to);
                        return Ok(self.values[from..to]
                            .iter()
                            .map(|value| vec![value.clone()])
                            .collect());
                    }
                }
            }
            Err(egret_core::Error::InvalidInput(format!(
                "unexpected statement: {sql}"
            )))
        }
    }

    fn small() -> EdgeLimits {
        EdgeLimits {
            probe_rows: 3,
            max_probes: 100,
        }
    }

    //            0         1         2         3     4     5         6     7     8         9
    const CELLS: [Option<&str>; 10] = [
        Some("a"),
        Some("b"),
        Some("c"),
        None,
        None,
        Some("d"),
        None,
        Some(""),
        Some("e"),
        Some("f"),
    ];

    fn engine() -> ColumnEngine {
        ColumnEngine::new(tab(FilterClause::default()), 2, "name", &CELLS)
    }

    /// The index says 10 rows but only rows `0..visible` come back.
    fn shrunk(visible: usize) -> ColumnEngine {
        let mut engine = engine();
        engine.visible = visible;
        engine
    }

    #[tokio::test]
    async fn a_short_read_answers_a_real_row_in_both_directions() {
        // Rows 0..5 exist: a b c _ _ d. Up from a missing row finds `d`, not
        // the missing start row.
        assert_eq!(shrunk(6).run(8, EdgeDir::Up, small()).await, 5);
        // Up probe [4,7) reads only row 4 (empty): it is row 4, not row 6,
        // and the next non-empty above is `c`.
        assert_eq!(shrunk(5).run(6, EdgeDir::Up, small()).await, 2);
        // Up probe [5,8) reads only row 5 (`d`): that is the next non-empty
        // row, not the start row.
        assert_eq!(shrunk(6).run(7, EdgeDir::Up, small()).await, 5);
        // Down runs out of data at row 5: the last real row.
        assert_eq!(shrunk(6).run(3, EdgeDir::Down, small()).await, 5);
        assert_eq!(shrunk(6).run(5, EdgeDir::Down, small()).await, 5);
        // Down from a missing row cannot move.
        assert_eq!(shrunk(6).run(7, EdgeDir::Down, small()).await, 7);
    }

    #[test]
    fn a_probe_is_a_bounded_window_projected_to_the_column() {
        let sql = probe_sql(&tab(status_filter()), &index(100, 10), "name", 15, 18).unwrap();
        assert_eq!(
            sql,
            "SELECT \"name\" FROM (SELECT * FROM \"t\" WHERE (\"name\" = ?) AND (\"id\" >= 10) \
             AND (\"id\" <= 20) AND (\"id\" >= 10 AND \"id\" <= 20) ORDER BY \"id\" ASC NULLS LAST \
             OFFSET 5 LIMIT 3) AS w ORDER BY \"id\" ASC NULLS LAST"
        );
    }

    #[tokio::test]
    async fn down_inside_a_block_stops_at_the_blocks_last_cell() {
        assert_eq!(engine().run(0, EdgeDir::Down, small()).await, 2);
        assert_eq!(engine().run(1, EdgeDir::Down, small()).await, 2);
        assert_eq!(engine().run(8, EdgeDir::Down, small()).await, 9);
    }

    #[tokio::test]
    async fn down_from_a_blocks_end_or_an_empty_cell_finds_the_next_non_empty() {
        assert_eq!(engine().run(2, EdgeDir::Down, small()).await, 5);
        assert_eq!(engine().run(3, EdgeDir::Down, small()).await, 5);
        // Empty string counts as empty.
        assert_eq!(engine().run(5, EdgeDir::Down, small()).await, 8);
    }

    #[tokio::test]
    async fn up_mirrors_down() {
        assert_eq!(engine().run(9, EdgeDir::Up, small()).await, 8);
        assert_eq!(engine().run(8, EdgeDir::Up, small()).await, 5);
        assert_eq!(engine().run(5, EdgeDir::Up, small()).await, 2);
        assert_eq!(engine().run(2, EdgeDir::Up, small()).await, 0);
        assert_eq!(engine().run(4, EdgeDir::Up, small()).await, 2);
    }

    #[tokio::test]
    async fn with_nothing_further_it_stops_at_the_first_or_last_row() {
        let cells = [Some("a"), None, None, None, None, None, None];
        let e = ColumnEngine::new(tab(FilterClause::default()), 2, "name", &cells);
        assert_eq!(e.run(0, EdgeDir::Down, small()).await, 6);
        assert_eq!(e.run(6, EdgeDir::Up, small()).await, 0);
        assert_eq!(e.run(3, EdgeDir::Up, small()).await, 0);
    }

    #[tokio::test]
    async fn at_the_first_or_last_row_it_stays() {
        assert_eq!(engine().run(9, EdgeDir::Down, small()).await, 9);
        assert_eq!(engine().run(0, EdgeDir::Up, small()).await, 0);
    }

    #[tokio::test]
    async fn every_probe_is_bounded_and_carries_filter_params() {
        let e = ColumnEngine::new(tab(status_filter()), 2, "name", &CELLS);
        assert_eq!(e.run(3, EdgeDir::Down, small()).await, 5);
        let calls = e.calls();
        assert!(!calls.is_empty());
        for (sql, params) in &calls {
            let limit: u64 = sql
                .split(" LIMIT ")
                .nth(1)
                .and_then(|rest| rest.split(')').next())
                .and_then(|n| n.trim().parse().ok())
                .unwrap_or_else(|| panic!("probe without LIMIT: {sql}"));
            assert!(limit <= 3, "probe reads {limit} rows: {sql}");
            assert_eq!(params, &status_filter().params);
            assert!(!sql.contains("DROP"));
        }
    }

    #[tokio::test]
    async fn a_long_run_crosses_probes_but_stops_at_the_probe_horizon() {
        let mut cells = vec![Some("x"); 40];
        cells.push(None);
        let e = ColumnEngine::new(tab(FilterClause::default()), 4, "name", &cells);
        // Enough probes: the end of the block at row 39.
        assert_eq!(e.run(0, EdgeDir::Down, small()).await, 39);
        // Two probes of 3 rows: rows 0..6 read, farthest probed row is 5.
        let capped = EdgeLimits {
            probe_rows: 3,
            max_probes: 2,
        };
        let e = ColumnEngine::new(tab(FilterClause::default()), 4, "name", &cells);
        assert_eq!(e.run(0, EdgeDir::Down, capped).await, 5);
        assert_eq!(e.calls().len(), 2);
        let e = ColumnEngine::new(tab(FilterClause::default()), 4, "name", &cells);
        assert_eq!(e.run(39, EdgeDir::Up, capped).await, 34);
        assert_eq!(e.calls().len(), 2);
    }

    #[tokio::test]
    async fn from_row_past_the_total_is_invalid_input() {
        let err = edge(
            &engine().tab,
            &engine(),
            &engine().index,
            "name",
            10,
            EdgeDir::Down,
            small(),
        )
        .await
        .unwrap_err();
        match err {
            TabQueryError::Invalid(err) => assert_eq!(err.field, "from_row"),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[tokio::test]
    async fn an_unknown_column_is_invalid_input() {
        let e = engine();
        let err = edge(&e.tab, &e, &e.index, "nope", 0, EdgeDir::Down, small())
            .await
            .unwrap_err();
        match err {
            TabQueryError::Invalid(err) => assert_eq!(err.field, "column"),
            other => panic!("unexpected {other:?}"),
        }
        assert!(e.calls().is_empty());
    }

    #[tokio::test]
    async fn a_zero_probe_limit_is_clamped_to_one_row() {
        let limits = EdgeLimits {
            probe_rows: 0,
            max_probes: 100,
        };
        assert_eq!(engine().run(0, EdgeDir::Down, limits).await, 2);
    }
}
