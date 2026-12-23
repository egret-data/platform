//! Trino result pages as a stream (S4 B7): the Sheets export reads a result of up to
//! 1,048,575 rows one `nextUri` page at a time instead of collecting it.
//!
//! Same wire as [`TrinoConnector::execute_with_params`]: the same POST (plain body, or
//! the prepared-statement header and an `EXECUTE … USING` body), the same identity on
//! every request ([`TrinoConnector::auth`]), the same `nextUri` rebase and 503 policy
//! ([`send`]). What differs is only who holds the rows: one page at a time, yielded as
//! soon as it arrives.
//!
//! # Cancel
//!
//! The query is cancelled with a `DELETE` on its current `nextUri` when the read stops
//! early: when the cap is reached, and from [`Drop`] when the consumer drops the stream
//! before its end (a cancelled export, a writer failure, an outer timeout). Both run on
//! their own task. A stream read to its end sends nothing. A `nextUri` the connector
//! refuses ([`TrinoConnector::rebase`]) is never followed nor DELETEd: the query is
//! stopped through `/v1/query/{id}` on the connection's own base instead.

use std::time::Duration;

use futures_util::stream::BoxStream;
use futures_util::StreamExt;

use egret_core::ColumnMeta;
use egret_query_api::port::Truncation;
use egret_query_api::Param;

use super::{
    is_read_statement, send, with_location, Retryable, TrinoConnector, TrinoError, TrinoResp,
    QUERY_CONTROL_TIMEOUT,
};
use crate::execution::error::EngineError;
use crate::execution::model::Limits;

type Row = Vec<serde_json::Value>;

/// The bound on one `nextUri` page. The whole read is bounded by its caller.
pub(crate) const PAGE_TIMEOUT: Duration = Duration::from_secs(60);

/// A started Trino read: the columns, then one batch per non-empty page.
pub(crate) struct TrinoStream {
    pub columns: Vec<ColumnMeta>,
    pub query_id: Option<String>,
    pub rows: BoxStream<'static, Result<Vec<Row>, EngineError>>,
    pub truncated: Truncation,
}

fn engine_error(err: TrinoError) -> EngineError {
    let TrinoError {
        message,
        error_name,
        error_location,
    } = err;
    let message = with_location(message, error_location);
    match error_name.filter(|n| !n.is_empty()) {
        Some(code) => EngineError::EngineCode { code, message },
        None => EngineError::Engine(message),
    }
}

/// The paging state the stream owns. Dropping it with a `nextUri` still pending
/// cancels the query.
struct Pager {
    conn: TrinoConnector,
    client: reqwest::Client,
    /// The next page to read; `None` once the query has nothing more to say.
    next: Option<String>,
    /// Rows that arrived before the columns were known, yielded first.
    buffered: Vec<Row>,
    cap: usize,
    emitted: usize,
    page_timeout: Duration,
    truncated: Truncation,
    done: bool,
    /// The engine query id, for a cancel that can't use the `nextUri`.
    query_id: Option<String>,
}

/// Send a best-effort request on its own task, so a consumer that drops the stream
/// meanwhile can't lose it.
fn spawn_send(req: reqwest::RequestBuilder) {
    if let Ok(rt) = tokio::runtime::Handle::try_current() {
        rt.spawn(async move {
            let _ = req.send().await;
        });
    }
}

impl Pager {
    fn delete(&self, uri: &str) -> reqwest::RequestBuilder {
        TrinoConnector::timed(
            self.conn.auth(self.client.delete(uri)),
            QUERY_CONTROL_TIMEOUT,
        )
    }

    /// A refused `nextUri` is never followed nor DELETEd: stop the query through
    /// `/v1/query/{id}` on our own base instead, on its own task.
    fn cancel_by_id(&mut self) {
        self.next = None;
        if let Some(req) = self
            .conn
            .cancel_by_id(&self.client, self.query_id.as_deref())
        {
            spawn_send(req);
        }
    }

    async fn next_batch(&mut self) -> Option<Result<Vec<Row>, EngineError>> {
        loop {
            if self.done {
                return None;
            }
            let data = if self.buffered.is_empty() {
                let uri = match &self.next {
                    Some(u) => u.clone(),
                    None => {
                        self.done = true;
                        return None;
                    }
                };
                let req =
                    TrinoConnector::timed(self.conn.auth(self.client.get(&uri)), self.page_timeout);
                // A poll, never an execution: always retryable. On a transport error
                // `next` stays set, so dropping the stream cancels the query.
                let mut resp = match send(req, Retryable::Yes).await {
                    Ok(r) => r,
                    Err(e) => {
                        self.done = true;
                        return Some(Err(e));
                    }
                };
                if let Some(err) = resp.error.take() {
                    // The query failed: nothing left to cancel.
                    self.next = None;
                    self.done = true;
                    return Some(Err(engine_error(err)));
                }
                self.next = match resp.next_uri.take().map(|u| self.conn.rebase(&u)) {
                    None => None,
                    Some(Ok(uri)) => Some(uri),
                    Some(Err(e)) => {
                        self.done = true;
                        self.cancel_by_id();
                        return Some(Err(e));
                    }
                };
                resp.data.take().unwrap_or_default()
            } else {
                std::mem::take(&mut self.buffered)
            };
            if data.is_empty() {
                // Trino answers with empty pages while the query runs; never yield one.
                continue;
            }
            let room = self.cap - self.emitted;
            if data.len() > room {
                // A row past the cap exists: stop here, say so, and stop the engine.
                let mut data = data;
                data.truncate(room);
                self.emitted += room;
                self.truncated.mark();
                self.done = true;
                if let Some(uri) = self.next.take() {
                    // On its own task: a consumer that drops the stream while it is
                    // in flight can't lose the cancel (QA S4-2 on B7).
                    spawn_send(self.delete(&uri));
                }
                return (!data.is_empty()).then_some(Ok(data));
            }
            self.emitted += data.len();
            return Some(Ok(data));
        }
    }
}

impl Drop for Pager {
    fn drop(&mut self) {
        let Some(uri) = self.next.take() else {
            return;
        };
        // Best effort, like the connector's other DELETEs: the consumer has stopped
        // waiting, so the cancel runs on its own task.
        spawn_send(self.delete(&uri));
    }
}

impl TrinoConnector {
    /// POST the statement and read pages until the columns are known, then hand the
    /// rest over as a stream of at most `limits.max_rows` rows.
    ///
    /// `limits.timeout` is the engine's `query_max_run_time` and bounds the POST; each
    /// later page is bounded by [`PAGE_TIMEOUT`] (or the caller's budget if smaller).
    /// The caller bounds the start and the whole read.
    pub(crate) async fn execute_stream(
        self,
        sql: &str,
        params: &[Param],
        limits: &Limits,
    ) -> Result<TrinoStream, EngineError> {
        if let Some(reason) = &self.insecure_bearer {
            return Err(EngineError::Connect(reason.clone()));
        }
        let client = self.client()?;
        let req = if params.is_empty() {
            let session = format!("query_max_run_time={}s", limits.timeout.as_secs().max(1));
            Self::timed(
                self.auth(
                    client
                        .post(format!("{}/v1/statement", self.base_url))
                        .header("X-Trino-Session", session)
                        .body(sql.to_string()),
                ),
                limits.timeout,
            )
        } else {
            self.prepared_request(&client, sql, params, limits)
        };
        let retryable = if is_read_statement(sql) {
            Retryable::Yes
        } else {
            Retryable::No
        };
        let page_timeout = limits.timeout.min(PAGE_TIMEOUT);

        let mut resp: TrinoResp = send(req, retryable).await?;
        let query_id = resp.id.clone();
        let mut pager = Pager {
            conn: self,
            client,
            next: None,
            buffered: Vec::new(),
            cap: limits.max_rows,
            emitted: 0,
            page_timeout,
            truncated: Truncation::new(),
            done: false,
            query_id: query_id.clone(),
        };
        let mut columns = Vec::new();
        // Until the columns are known: Trino may name them only on a later page.
        // An early return drops `pager`, which cancels a query left running.
        loop {
            if let Some(err) = resp.error.take() {
                pager.next = None;
                return Err(engine_error(err));
            }
            pager.next = match resp.next_uri.take().map(|u| pager.conn.rebase(&u)) {
                None => None,
                Some(Ok(uri)) => Some(uri),
                Some(Err(e)) => {
                    pager.cancel_by_id();
                    return Err(e);
                }
            };
            if let Some(data) = resp.data.take() {
                pager.buffered.extend(data);
            }
            if let Some(cols) = resp.columns.take() {
                columns = cols
                    .into_iter()
                    .map(|c| ColumnMeta {
                        name: c.name,
                        ty: c.ty,
                    })
                    .collect();
                break;
            }
            let Some(uri) = pager.next.clone() else {
                break;
            };
            resp = send(
                Self::timed(pager.conn.auth(pager.client.get(&uri)), page_timeout),
                Retryable::Yes,
            )
            .await?;
        }

        let truncated = pager.truncated.clone();
        let rows = futures_util::stream::unfold(pager, |mut p| async move {
            p.next_batch().await.map(|item| (item, p))
        })
        .boxed();
        Ok(TrinoStream {
            columns,
            query_id,
            rows,
            truncated,
        })
    }
}
