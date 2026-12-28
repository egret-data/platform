//! `QueryExecPort` — the only thing the Data API seam knows about query
//! execution.
//!
//! `egret-dataapi` holds an `Arc<dyn QueryExecPort>` and never depends on
//! `egret-query`, so the Data API can move to its own binary by swapping the
//! implementation. This mirrors `DataApiEndpointPort` in `egret-dataapi-api`.
//!
//! Deliberately minimal, and it grows only alongside its callers: P3 carried
//! `describe_as` alone because validate-before-publish was the only consumer,
//! and P4 added `execute_as` with the serving path that calls it. A trait method
//! with no consumer is untested surface — do not add one ahead of its caller.
//!
//! Both methods carry the SAME scoping obligation (`database_id` must belong to
//! `ws`, refused as `NotFound`) and the same by-variant error mapping. An
//! implementation should share one prelude between them rather than keep two
//! copies of the delegation resolution.

use uuid::Uuid;

use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use futures_util::Stream;

use crate::{quote_ident, ColumnMeta, Engine, Limits, Param, TabularResult};

/// Batches of row-major cells aligned to [`StreamStart::columns`], in result order.
/// An `Err` item ends the stream: the caller stops writing and reports it.
pub type RowStream =
    Pin<Box<dyn Stream<Item = Result<Vec<Vec<serde_json::Value>>, egret_core::Error>> + Send>>;

/// Whether a streamed result was cut at `limits.max_rows`: the source had more rows
/// than the stream yielded.
///
/// Explicit on purpose (QA S4 on B1): a stream that simply ends looks the same whether
/// the result was complete or capped, and an export that reported a prefix as the whole
/// table would be wrong without anyone noticing. The producer marks it before it ends
/// the stream; the consumer reads it **after** the stream returned `None` (before that
/// it can still turn true). An `Err` item ends the stream with the flag meaningless.
#[derive(Clone, Debug, Default)]
pub struct Truncation(Arc<AtomicBool>);

impl Truncation {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record that rows beyond the cap were dropped.
    pub fn mark(&self) {
        self.0.store(true, Ordering::Release);
    }

    pub fn is_truncated(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

/// The start of a streamed result: the column schema, then the rows as they arrive.
pub struct StreamStart {
    pub columns: Vec<ColumnMeta>,
    pub rows: RowStream,
    /// The engine's query id when it has one, so the caller can cancel the query
    /// (Sheets `cancel.rs`) when the stream is dropped early.
    pub query_id: Option<String>,
    /// Set when the stream stopped at the row cap with rows left over. Read it once
    /// `rows` has ended; see [`Truncation`].
    pub truncated: Truncation,
}

impl std::fmt::Debug for StreamStart {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StreamStart")
            .field("columns", &self.columns)
            .field("query_id", &self.query_id)
            .field("truncated", &self.truncated.is_truncated())
            .finish_non_exhaustive()
    }
}

/// A whole [`TabularResult`] read with `max_rows = cap`, as a one-batch stream: the
/// defaulted [`QueryExecPort::execute_stream_as`], and an implementation's path for an
/// engine without paged reads. Rows past `cap` are cut, and the result counts as
/// truncated when the delegate said so or returned more than `cap`.
pub fn stream_from_result(result: TabularResult, cap: usize) -> StreamStart {
    let truncated = Truncation::new();
    let mut rows = result.rows;
    if result.truncated || rows.len() > cap {
        truncated.mark();
    }
    rows.truncate(cap);
    let rows: RowStream = if rows.is_empty() {
        Box::pin(futures_util::stream::empty())
    } else {
        Box::pin(futures_util::stream::once(async move { Ok(rows) }))
    };
    StreamStart {
        columns: result.columns,
        rows,
        query_id: None,
        truncated,
    }
}

/// The most rows the defaulted [`QueryExecPort::execute_stream_as`] reads: it holds the
/// whole result in memory as one batch, so it is capped well below an export's limit.
pub const STREAM_DEFAULT_MAX_ROWS: usize = 100_000;

/// The one statement [`QueryExecPort::current_snapshot_as_service`] runs: the
/// current Iceberg snapshot id of `catalog.schema.table`, read from Trino's
/// `$history` metadata table. Public so a test fake can recognise it.
pub fn iceberg_snapshot_sql(catalog: &str, schema: &str, table: &str) -> String {
    let [selected, filter, order] = egret_core::engine_delegation::ICEBERG_HISTORY_PIN_COLUMNS;
    format!(
        "SELECT {selected} FROM {}.{}.{} WHERE {filter} ORDER BY {order} DESC LIMIT 1",
        quote_ident(Engine::Trino, catalog),
        quote_ident(Engine::Trino, schema),
        quote_ident(Engine::Trino, &format!("{table}$history")),
    )
}

/// The one statement [`QueryExecPort::schema_log_as_service`] runs: how often each snapshot and
/// schema of `catalog.schema.table` stands in the table's metadata log, newest first. Metadata
/// only: ids, no column name and no value. Public so a test fake can recognise it.
pub fn iceberg_schema_log_sql(catalog: &str, schema: &str, table: &str) -> String {
    format!(
        "SELECT latest_snapshot_id, latest_schema_id, count(*) AS entries FROM {}.{}.{} \
         GROUP BY latest_snapshot_id, latest_schema_id ORDER BY max(\"timestamp\") DESC LIMIT {}",
        quote_ident(Engine::Trino, catalog),
        quote_ident(Engine::Trino, schema),
        quote_ident(Engine::Trino, &format!("{table}$metadata_log_entries")),
        SCHEMA_LOG_MAX,
    )
}

/// The two statements whose columns [`QueryExecPort::schema_log_as_service`] compares, described
/// and never run: the table at `snapshot`, and as it is.
pub fn iceberg_columns_sql(
    catalog: &str,
    schema: &str,
    table: &str,
    snapshot: i64,
) -> (String, String) {
    let now = format!(
        "SELECT * FROM {}.{}.{}",
        quote_ident(Engine::Trino, catalog),
        quote_ident(Engine::Trino, schema),
        quote_ident(Engine::Trino, table),
    );
    (format!("{now} FOR VERSION AS OF {snapshot}"), now)
}

/// The most lines [`QueryExecPort::schema_log_as_service`] reads: Iceberg keeps 100 by default.
pub const SCHEMA_LOG_MAX: usize = 1_000;

/// One line of [`QueryExecPort::schema_log_as_service`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SchemaLogLine {
    /// The table's current snapshot when the metadata was written; `None` for a table never
    /// written to.
    pub snapshot: Option<i64>,
    /// The schema of that snapshot, not the table's: a change of the columns alone writes a line
    /// with the same snapshot and the same schema.
    pub schema: Option<i64>,
    /// How often they stand in the log. One more for the newest snapshot when the table's columns
    /// are not those it was written with: a commit can add rows and change the columns at once,
    /// which leaves one entry.
    pub entries: i64,
}

#[async_trait::async_trait]
pub trait QueryExecPort: Send + Sync {
    /// Resolve the output column schema of `sql` without fetching rows, running
    /// as `principal` so a delegated connection resolves under that identity's
    /// Ranger policy rather than the service account's.
    ///
    /// Used by validate-before-publish to freeze the output shape into the
    /// snapshot, so the published contract cannot drift when the underlying
    /// table changes.
    ///
    /// # Scoping — an implementation MUST honour this
    ///
    /// `database_id` typically arrives from a request body, so it is
    /// attacker-controlled. Every implementation **must** verify that
    /// `database_id` belongs to `ws` before connecting, and report a
    /// non-belonging or absent id as [`egret_core::Error::NotFound`] — absence
    /// and denial look identical, so the call cannot be used to probe which
    /// connections exist in other workspaces. `ws` is a scoping argument, not a
    /// hint. The port is fail-closed on this by design: a caller that forgets its
    /// own check is still safe.
    ///
    /// The *permission* half is the caller's: the port has no `WorkspaceContext`
    /// and does not evaluate `query:run`.
    ///
    /// # Errors
    ///
    /// The distinction matters to the endpoint author and must be preserved:
    ///
    /// * [`Error::Forbidden`] — the caller's policy denies the table. This is the
    ///   reason `principal` exists; never flatten it into `InvalidInput`.
    /// * [`Error::NotFound`] — the database is not in `ws`, or the relation the
    ///   SQL names does not exist.
    /// * [`Error::InvalidInput`] — the SQL is the problem, with the engine's
    ///   message attached so the author can fix it.
    /// * [`Error::Internal`] — infrastructure. Never carries engine addresses to
    ///   the client.
    ///
    /// [`Error::Forbidden`]: egret_core::Error::Forbidden
    /// [`Error::NotFound`]: egret_core::Error::NotFound
    /// [`Error::InvalidInput`]: egret_core::Error::InvalidInput
    /// [`Error::Internal`]: egret_core::Error::Internal
    async fn describe_as(
        &self,
        ws: Uuid,
        database_id: Uuid,
        principal: egret_core::UserId,
        sql: &str,
    ) -> Result<Vec<ColumnMeta>, egret_core::Error>;

    /// [`Self::describe_as`], for a statement that carries `param_count` bind
    /// markers and no values.
    ///
    /// The Data API's publish path renders an endpoint's template before it
    /// describes it, so the statement handed to the engine is the one that will
    /// actually be served — `?` markers and all. That statement cannot go through
    /// [`Self::describe_as`]: **on StarRocks the text path given SQL containing
    /// `?` returns zero columns and NO error** (measured, P4.5 §3.4), so publish
    /// would freeze an empty schema instead of failing. Both engines can type a
    /// parameterised statement without values — Trino via `DESCRIBE OUTPUT`,
    /// StarRocks via `prep()` — which is what this routes to.
    ///
    /// Every obligation on [`Self::describe_as`] holds unchanged: the workspace
    /// scope check, running as `principal`, and the by-variant error mapping.
    ///
    /// # Why it is defaulted, and why the default REFUSES
    ///
    /// The same reasoning as [`Self::execute_as_with_params`], which see: the
    /// trait has 17 implementation sites, 16 of them hand-written test fakes
    /// (`execution::port_impl`'s `EngineState` is the only production one —
    /// counted with `grep -rn "QueryExecPort for" crates/`, W4 Task 3 fix round
    /// 1; the previous "ten … nine" was stale and had been copied outward), and a
    /// default that quietly ignored `param_count` would let every fake answer a
    /// parameterised describe with its canned columns while nothing exercised the
    /// parameter-aware path at all. So it delegates only where delegating is
    /// exactly equivalent — `param_count == 0` — and otherwise refuses.
    async fn describe_as_with_params(
        &self,
        ws: Uuid,
        database_id: Uuid,
        principal: egret_core::UserId,
        sql: &str,
        param_count: usize,
    ) -> Result<Vec<ColumnMeta>, egret_core::Error> {
        if param_count == 0 {
            self.describe_as(ws, database_id, principal, sql).await
        } else {
            Err(egret_core::Error::Internal(anyhow::anyhow!(
                "this QueryExecPort implementation cannot describe a parameterised statement"
            )))
        }
    }

    /// Run `sql` as `principal` and return the rows, honouring `limits`.
    ///
    /// The serving half of the port: the Data API's request path calls this
    /// after resolving an endpoint snapshot, so the rows come back under the
    /// caller's identity and therefore under *their* engine policy.
    ///
    /// # Scoping — an implementation MUST honour this
    ///
    /// Identical to [`Self::describe_as`], and for the same reason: this refuses
    /// a `database_id` not granted to `ws` with [`egret_core::Error::NotFound`],
    /// **before** resolving the principal and before any network call, so
    /// absence and denial are indistinguishable and the call cannot be used to
    /// probe another workspace's connections. Executing is strictly more
    /// dangerous than describing — a missed check here returns another
    /// workspace's *data*, not just its column names.
    ///
    /// The caller still owes the PERMISSION half: the port has no
    /// `WorkspaceContext` and does not evaluate `query:run`.
    ///
    /// # Truncation
    ///
    /// `limits.max_rows` is reported, not silently applied: a result that hit
    /// the cap comes back with [`TabularResult::truncated`] set, so the caller
    /// can distinguish a complete answer from a prefix of one.
    ///
    /// # Errors
    ///
    /// Engine failures are mapped by variant, not flattened — the same table
    /// [`Self::describe_as`] uses:
    ///
    /// * [`Error::Forbidden`] — the caller's policy denies the data. This is why
    ///   `principal` exists; never flatten it into `InvalidInput`, or an author
    ///   whose grant is missing is sent to debug SQL that is already correct.
    /// * [`Error::NotFound`] — the database is not in `ws`, or the relation the
    ///   SQL names does not exist.
    /// * [`Error::InvalidInput`] — the SQL is the problem, with the engine's
    ///   message attached.
    /// * [`Error::Internal`] — infrastructure. Never carries engine addresses to
    ///   the client.
    ///
    /// [`Error::Forbidden`]: egret_core::Error::Forbidden
    /// [`Error::NotFound`]: egret_core::Error::NotFound
    /// [`Error::InvalidInput`]: egret_core::Error::InvalidInput
    /// [`Error::Internal`]: egret_core::Error::Internal
    async fn execute_as(
        &self,
        ws: Uuid,
        database_id: Uuid,
        principal: egret_core::UserId,
        sql: &str,
        limits: Limits,
    ) -> Result<TabularResult, egret_core::Error>;

    /// [`Self::execute_as`], with `params` bound by the engine's own parameter
    /// mechanism rather than interpolated into `sql`.
    ///
    /// The Data API serving path calls this for every request once spec §6.2
    /// step 7 has rendered the endpoint's definition: the rendered statement
    /// carries one `?` per value and `params` carries the values, in the order
    /// their markers appear. Caller text never reaches the SQL.
    ///
    /// Every obligation on [`Self::execute_as`] — the workspace scope check, the
    /// by-variant error mapping, reporting truncation rather than applying it —
    /// holds here unchanged.
    ///
    /// # Why it is defaulted, and why the default REFUSES
    ///
    /// Defaulted so the nine hand-written test fakes implementing this trait
    /// keep compiling. But a default that quietly *ignored* `params` and
    /// executed the statement anyway would be the worst of both: a fake would
    /// return its canned rows, every parameterised assertion written against it
    /// would pass, and nothing would have exercised binding at all. So the
    /// default delegates only in the case where delegating is exactly
    /// equivalent — `params.is_empty()` — and otherwise refuses.
    ///
    /// This mirrors `egret_query::execution::connector::Connector::execute_with_params`
    /// deliberately, including its reasoning: this codebase already lost a SEV-0
    /// to a defaulted inherited behaviour in `describe`. A fake that wants to
    /// take part in a parameterised test has to say so by overriding, and one
    /// that does not says so by failing the request loudly.
    ///
    /// # Errors
    ///
    /// The table from [`Self::execute_as`], plus [`egret_core::Error::Internal`]
    /// from the default when `params` is non-empty.
    async fn execute_as_with_params(
        &self,
        ws: Uuid,
        database_id: Uuid,
        principal: egret_core::UserId,
        sql: &str,
        params: &[Param],
        limits: Limits,
    ) -> Result<TabularResult, egret_core::Error> {
        if params.is_empty() {
            self.execute_as(ws, database_id, principal, sql, limits)
                .await
        } else {
            Err(egret_core::Error::Internal(anyhow::anyhow!(
                "this QueryExecPort implementation does not support bound parameters"
            )))
        }
    }

    /// [`Self::execute_as_with_params`] read as a stream of row batches, for a Sheets
    /// export (S4 spec §6.2) that may run to `limits.max_rows` (up to 1,048,575 rows)
    /// without holding the result in memory.
    ///
    /// Every obligation of [`Self::execute_as_with_params`] holds unchanged: the
    /// workspace scope check, running as `principal`, and the error table — for the
    /// call itself. The stream ends after at most `limits.max_rows` rows, and
    /// [`StreamStart::truncated`] says whether rows were left over: a capped read is
    /// never silent. `limits.timeout` bounds the start (up to the column schema) and is
    /// the engine's run-time limit; the caller bounds the whole read.
    ///
    /// An `Err` item mid-stream ends it. Its user-facing text never carries the
    /// engine's words (the viewer of an export did not write its SQL): a policy denial
    /// is `Forbidden`, a timeout or unreachable engine is typed as for
    /// [`Self::execute_as`], anything else is a redacted `Internal`.
    ///
    /// # The default
    ///
    /// Defaulted so the hand-written test fakes keep compiling: it runs
    /// [`Self::execute_as_with_params`] once with `max_rows` capped at
    /// [`STREAM_DEFAULT_MAX_ROWS`] and yields the rows as exactly one batch (cut to that
    /// cap if the implementation returned more), with no query id
    /// ([`stream_from_result`]). Hitting that lower cap marks the stream truncated. The production
    /// implementation (Trino, S4 task B7) overrides it with a real paged stream.
    async fn execute_stream_as(
        &self,
        ws: Uuid,
        database_id: Uuid,
        principal: egret_core::UserId,
        sql: &str,
        params: &[Param],
        limits: Limits,
    ) -> Result<StreamStart, egret_core::Error> {
        let cap = limits.max_rows.min(STREAM_DEFAULT_MAX_ROWS);
        let capped = Limits {
            max_rows: cap,
            ..limits
        };
        let result = self
            .execute_as_with_params(ws, database_id, principal, sql, params, capped)
            .await?;
        Ok(stream_from_result(result, cap))
    }

    /// [`Self::execute_as_with_params`] for a Sheets pivot or chart run: every
    /// obligation is the same (workspace scope, running as `principal`, the
    /// error table), except that an engine **resource refusal** comes back as
    /// [`crate::ExecFailureKind::ResourceExhausted`] instead of `InvalidInput`
    /// carrying the engine's words.
    ///
    /// A separate verb, not a change of the shared table: SQL Lab, the Data API
    /// and workflows show those words to the author who wrote the SQL, and
    /// would lose them (a typed failure is an `Internal`, a redacted 500) if
    /// the shared table changed. A pivot's viewer did not write its SQL; Sheets
    /// answers the refusal with a fixed `422 viz_too_heavy`.
    ///
    /// Defaulted to [`Self::execute_as_with_params`] for the test fakes, which
    /// return a typed failure themselves when they mean one; the production
    /// implementation overrides it.
    async fn execute_viz_as(
        &self,
        ws: Uuid,
        database_id: Uuid,
        principal: egret_core::UserId,
        sql: &str,
        params: &[Param],
        limits: Limits,
    ) -> Result<TabularResult, egret_core::Error> {
        self.execute_as_with_params(ws, database_id, principal, sql, params, limits)
            .await
    }

    /// Current Iceberg snapshot id of `catalog.schema.table`, read with the
    /// connection's own **service** identity rather than any viewer's.
    ///
    /// Sheets pins a session to a snapshot so every window of one session reads
    /// the same data. The id is metadata, not row data, and a viewer must not
    /// need a grant on `$history` to get a consistent session — so the id is
    /// read as the service, and every data statement still runs as the viewer
    /// through [`Self::execute_as`] with `FOR VERSION AS OF <id>`.
    ///
    /// Deliberately narrow: the caller names a table, never SQL. The only
    /// statement this can run is [`iceberg_snapshot_sql`], so the service
    /// identity cannot be pointed at row data through this seam.
    ///
    /// The scoping obligation of [`Self::describe_as`] holds: `database_id` must
    /// belong to `ws`, else [`egret_core::Error::NotFound`].
    ///
    /// `Ok(None)` when the table cannot be pinned (an engine without Iceberg
    /// snapshots, a table without history). The default answers
    /// [`egret_core::Error::DependencyUnavailable`]: an implementation without a
    /// service read has not *decided* the table is unpinnable, so the caller
    /// falls back to the viewer's own read of `$history` (and opens unpinned
    /// only if that is refused too) instead of silently dropping the pin.
    async fn current_snapshot_as_service(
        &self,
        ws: Uuid,
        database_id: Uuid,
        catalog: &str,
        schema: &str,
        table: &str,
        timeout: Duration,
    ) -> Result<Option<i64>, egret_core::Error> {
        let _ = (ws, database_id, catalog, schema, table, timeout);
        Err(egret_core::Error::DependencyUnavailable(
            "this engine port has no service snapshot read".into(),
        ))
    }

    /// The table's metadata log ([`iceberg_schema_log_sql`]), newest first, read as the
    /// connection's **service** identity for the reason and with the limits of
    /// [`Self::current_snapshot_as_service`]: the caller names a table, never SQL.
    ///
    /// The default answers [`egret_core::Error::DependencyUnavailable`]: nothing is known of the
    /// table's columns then, and a caller must not take that for "they did not change".
    async fn schema_log_as_service(
        &self,
        ws: Uuid,
        database_id: Uuid,
        catalog: &str,
        schema: &str,
        table: &str,
        timeout: Duration,
    ) -> Result<Vec<SchemaLogLine>, egret_core::Error> {
        let _ = (ws, database_id, catalog, schema, table, timeout);
        Err(egret_core::Error::DependencyUnavailable(
            "this engine port has no service metadata read".into(),
        ))
    }
}

#[cfg(test)]
mod stream_tests {
    use super::*;
    use futures_util::StreamExt;

    /// A fake that ignores `limits` and always returns `rows` rows, the way a careless
    /// test port would.
    struct Fake {
        rows: usize,
        seen_max: std::sync::Mutex<Option<usize>>,
    }

    #[async_trait::async_trait]
    impl QueryExecPort for Fake {
        async fn describe_as(
            &self,
            _ws: Uuid,
            _database_id: Uuid,
            _principal: egret_core::UserId,
            _sql: &str,
        ) -> Result<Vec<ColumnMeta>, egret_core::Error> {
            Ok(vec![])
        }

        async fn execute_as(
            &self,
            _ws: Uuid,
            _database_id: Uuid,
            _principal: egret_core::UserId,
            _sql: &str,
            limits: Limits,
        ) -> Result<TabularResult, egret_core::Error> {
            *self.seen_max.lock().unwrap() = Some(limits.max_rows);
            Ok(TabularResult {
                columns: vec![ColumnMeta {
                    name: "n".into(),
                    ty: "integer".into(),
                }],
                rows: (0..self.rows).map(|i| vec![serde_json::json!(i)]).collect(),
                row_count: self.rows as u64,
                bytes_scanned: None,
                truncated: false,
            })
        }
    }

    fn limits(max_rows: usize) -> Limits {
        Limits {
            max_rows,
            timeout: Duration::from_secs(600),
        }
    }

    async fn drain(port: &Fake, max_rows: usize) -> (Vec<usize>, StreamStart) {
        let start = port
            .execute_stream_as(
                Uuid::nil(),
                Uuid::nil(),
                egret_core::UserId(Uuid::nil()),
                "SELECT n FROM t",
                &[],
                limits(max_rows),
            )
            .await
            .expect("stream starts");
        let mut start = start;
        let mut batches = Vec::new();
        while let Some(batch) = start.rows.next().await {
            batches.push(batch.expect("batch").len());
        }
        (batches, start)
    }

    #[tokio::test]
    async fn default_stream_yields_exactly_one_batch_and_stops_at_max_rows() {
        let port = Fake {
            rows: 25,
            seen_max: Default::default(),
        };
        let (batches, start) = drain(&port, 10).await;
        assert_eq!(batches, [10], "one batch, cut at max_rows");
        assert_eq!(start.columns[0].name, "n");
        assert_eq!(start.query_id, None);
        assert_eq!(*port.seen_max.lock().unwrap(), Some(10));
    }

    #[tokio::test]
    async fn default_stream_caps_the_engine_read_at_100_000_rows() {
        let port = Fake {
            rows: 3,
            seen_max: Default::default(),
        };
        let (batches, _) = drain(&port, 1_048_575).await;
        assert_eq!(batches, [3]);
        assert_eq!(
            *port.seen_max.lock().unwrap(),
            Some(STREAM_DEFAULT_MAX_ROWS)
        );
    }

    /// QA S4 on B1: a stream cut at its cap says so. B9 reads the flag after the
    /// stream ends and records `truncated: true` instead of calling the file complete.
    #[tokio::test]
    async fn default_stream_marks_truncated_when_rows_were_cut() {
        let port = Fake {
            rows: 25,
            seen_max: Default::default(),
        };
        let (_, start) = drain(&port, 10).await;
        assert!(start.truncated.is_truncated(), "25 rows cut to 10");
    }

    #[tokio::test]
    async fn default_stream_is_not_truncated_when_everything_fit() {
        let port = Fake {
            rows: 10,
            seen_max: Default::default(),
        };
        let (batches, start) = drain(&port, 10).await;
        assert_eq!(batches, [10]);
        assert!(
            !start.truncated.is_truncated(),
            "exactly max_rows is complete"
        );
    }

    /// The 100k default cap is below an export's limit: when the delegate reports
    /// it hit that lower cap, the stream is truncated even though `max_rows` was
    /// never reached.
    #[tokio::test]
    async fn default_stream_marks_truncated_when_the_delegate_hit_the_default_cap() {
        struct Capped;
        #[async_trait::async_trait]
        impl QueryExecPort for Capped {
            async fn describe_as(
                &self,
                _ws: Uuid,
                _database_id: Uuid,
                _principal: egret_core::UserId,
                _sql: &str,
            ) -> Result<Vec<ColumnMeta>, egret_core::Error> {
                Ok(vec![])
            }
            async fn execute_as(
                &self,
                _ws: Uuid,
                _database_id: Uuid,
                _principal: egret_core::UserId,
                _sql: &str,
                limits: Limits,
            ) -> Result<TabularResult, egret_core::Error> {
                Ok(TabularResult {
                    columns: vec![],
                    rows: vec![vec![]; 2],
                    row_count: 2,
                    bytes_scanned: None,
                    truncated: limits.max_rows == STREAM_DEFAULT_MAX_ROWS,
                })
            }
        }
        let mut start = Capped
            .execute_stream_as(
                Uuid::nil(),
                Uuid::nil(),
                egret_core::UserId(Uuid::nil()),
                "SELECT 1",
                &[],
                limits(1_048_575),
            )
            .await
            .expect("stream starts");
        while start.rows.next().await.is_some() {}
        assert!(start.truncated.is_truncated());
    }

    #[tokio::test]
    async fn default_stream_refuses_bound_parameters_like_its_delegate() {
        let port = Fake {
            rows: 1,
            seen_max: Default::default(),
        };
        let err = port
            .execute_stream_as(
                Uuid::nil(),
                Uuid::nil(),
                egret_core::UserId(Uuid::nil()),
                "SELECT ?",
                &[Param::I64(1)],
                limits(10),
            )
            .await
            .expect_err("params refused by the default delegate");
        assert!(matches!(err, egret_core::Error::Internal(_)), "{err:?}");
    }
}
