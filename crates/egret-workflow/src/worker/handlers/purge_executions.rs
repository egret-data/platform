//! `core.execution.PurgeExecutions` (package #14a, Task 1): delete executions
//! in bulk by a filter, `batchSize` at a time.
//!
//! The four toggles map onto the primitives egret already has; the only SQL
//! of its own is the read-only `task_runs` count and, in the files-only
//! branch, the execution's file-index rows (the table `storage::prune`
//! clears the same way).
//!
//! - `purgeExecution: true`: [`delete_execution`], the row and its cascade
//!   (runs, logs, index rows); `purgeStorage` also deletes the objects.
//! - `purgeExecution: false, purgeLog: true`: [`LogRepo::delete_for_execution`],
//!   logs only, row kept.
//! - `purgeExecution: false, purgeStorage: true`: the objects under the
//!   execution's own prefix and its index rows; row kept.
//!
//! `storagesCount` counts `execution_files` index rows, not raw objects, on
//! both paths.
//!
//! With `purgeExecution` the logs go with the row (the cascade), so
//! `purgeLog: false` cannot keep them.
//!
//! # Where egret differs, on purpose
//!
//! - **The window is over `created_at`**, as [`ExecutionFilter`]'s is. Kestra
//!   matches on the execution's end date. `endDate` is inclusive in Kestra
//!   and [`ExecutionFilter::until`] is exclusive, so `until` is `endDate`
//!   plus one microsecond (Postgres' resolution): an execution created at
//!   exactly `endDate` is purged.
//! - **Only roots are purged** (`root_only`): a loop iteration or a retry
//!   replacement goes with its root's family.
//! - **An execution `delete_execution` refuses is skipped, not failed**: one
//!   that is not terminated (`NotIdle`, which includes the purging execution
//!   itself when a future `endDate` matches it), one with a pending
//!   flow-trigger event, or one a subflow child or replay still points at.
//!   None is counted; the run logs how many it skipped.
//! - **`executionsCount` counts executions deleted, a family counting every
//!   member.** `taskOutputsCount` is the `task_runs` removed with them (egret
//!   has no separate task-outputs store).
//! - **`metricsCount` counts `workflow.metrics` rows removed.** With
//!   `purgeExecution` the row's cascade always deletes a family's metrics, so
//!   `purgeMetric: false` there only suppresses the count. With
//!   `purgeExecution: false`, `purgeMetric` deletes (and counts) the matched
//!   executions' metrics, the row kept.
//! - **`flowId` is the flow's key and needs a `namespace`** (Kestra's rule);
//!   the namespace matches exactly.

use egret_core::Result;
use egret_metastore::Db;
use serde::Deserialize;
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

use super::super::delete::{delete_execution, DeleteRefused, DeleteRequest};
use super::super::{Handlers, Outcome, TaskHandler, TaskInput};
use crate::logs::{LogFilter, LogRepo};
use crate::models::Property;
use crate::repo::{ExecutionFilter, ExecutionRepo, Page};
use crate::runners::RenderContext;
use crate::storage::prune::own_prefix;
use crate::storage::FileStore;

/// `io.kestra.plugin.core.execution.PurgeExecutions`.
pub const TYPE_ID: &str = "io.kestra.plugin.core.execution.PurgeExecutions";

/// Kestra's default `batchSize`.
const DEFAULT_BATCH: i64 = 100;

/// `PurgeExecutions.java:70-120`, every property a `Property<…>`.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Spec {
    namespace: Option<Property<String>>,
    #[serde(rename = "flowId")]
    flow_id: Option<Property<String>>,
    #[serde(rename = "startDate")]
    start_date: Option<Property<String>>,
    #[serde(rename = "endDate")]
    end_date: Option<Property<String>>,
    states: Option<Property<Vec<String>>>,
    #[serde(rename = "purgeExecution")]
    purge_execution: Option<Property<bool>>,
    #[serde(rename = "purgeLog")]
    purge_log: Option<Property<bool>>,
    #[serde(rename = "purgeMetric")]
    purge_metric: Option<Property<bool>>,
    #[serde(rename = "purgeStorage")]
    purge_storage: Option<Property<bool>>,
    #[serde(rename = "batchSize")]
    batch_size: Option<Property<i64>>,
}

/// Register `PurgeExecutions`, which needs the pool and the file store.
pub fn register(handlers: &mut Handlers, pool: PgPool, files: Option<Arc<FileStore>>) {
    handlers.add_publishable(Arc::new(PurgeExecutions::new(pool, files)));
}

#[derive(Debug)]
pub struct PurgeExecutions {
    pool: PgPool,
    files: Option<Arc<FileStore>>,
}

impl PurgeExecutions {
    pub fn new(pool: PgPool, files: Option<Arc<FileStore>>) -> Self {
        Self { pool, files }
    }
}

/// What a purge removed, in the task's output shape.
#[derive(Debug, Default)]
struct Counts {
    executions: u64,
    task_outputs: u64,
    logs: u64,
    storages: u64,
    metrics: u64,
}

impl Counts {
    fn output(&self) -> serde_json::Value {
        serde_json::json!({
            "executionsCount": self.executions,
            "taskOutputsCount": self.task_outputs,
            "logsCount": self.logs,
            "storagesCount": self.storages,
            "metricsCount": self.metrics,
            // Declared by the schema's `x-egret-outputs`; egret has no separate
            // execution-outputs store, so this is a parity-shaped zero.
            "executionOutputsCount": 0,
        })
    }
}

/// A rendered, validated spec.
#[derive(Debug)]
pub(crate) struct Plan {
    filter: ExecutionFilter,
    purge_execution: bool,
    purge_log: bool,
    purge_metric: bool,
    purge_storage: bool,
    batch: i64,
}

fn render<T: serde::de::DeserializeOwned>(
    p: &Option<Property<T>>,
    name: &str,
    cx: &RenderContext,
) -> std::result::Result<Option<T>, String> {
    p.as_ref()
        .map(|p| p.render(cx).map_err(|e| format!("`{name}`: {e}")))
        .transpose()
}

/// Java's `ZonedDateTime.parse`, as `TypeConverter.toZonedDateTime` reads a
/// rendered date: RFC 3339, with an optional trailing `[Region/City]`.
fn parse_date(s: &str, name: &str) -> std::result::Result<chrono::DateTime<chrono::Utc>, String> {
    let t = s.trim();
    let t = match (t.ends_with(']'), t.rfind('[')) {
        (true, Some(i)) => &t[..i],
        _ => t,
    };
    chrono::DateTime::parse_from_rfc3339(t)
        .map(|d| d.with_timezone(&chrono::Utc))
        .map_err(|e| {
            format!(
                "`{name}` must be an ISO 8601 date-time such as 2025-01-01T00:00:00Z, and it is \
                 {s:?}: {e}"
            )
        })
}

/// Every property rendered and validated, without a database. `Err` is the
/// message of a FAILED run.
pub(crate) fn plan(spec: &Spec, cx: &RenderContext) -> std::result::Result<Plan, String> {
    let namespace = render(&spec.namespace, "namespace", cx)?;
    let flow_key = render(&spec.flow_id, "flowId", cx)?;
    if flow_key.is_some() && namespace.is_none() {
        return Err("`flowId` needs a `namespace`".to_string());
    }
    let since = render(&spec.start_date, "startDate", cx)?
        .map(|s| parse_date(&s, "startDate"))
        .transpose()?;
    let end = match render(&spec.end_date, "endDate", cx)? {
        Some(s) => parse_date(&s, "endDate")?,
        None => return Err("`endDate` must not be null".to_string()),
    };
    let states = render(&spec.states, "states", cx)?
        .filter(|s| !s.is_empty())
        .map(|s| s.into_iter().map(|s| s.to_uppercase()).collect());
    let purge_execution = render(&spec.purge_execution, "purgeExecution", cx)?.unwrap_or(true);
    let purge_log = render(&spec.purge_log, "purgeLog", cx)?.unwrap_or(true);
    let purge_metric = render(&spec.purge_metric, "purgeMetric", cx)?.unwrap_or(true);
    let purge_storage = render(&spec.purge_storage, "purgeStorage", cx)?.unwrap_or(true);
    let batch = render(&spec.batch_size, "batchSize", cx)?.unwrap_or(DEFAULT_BATCH);
    if batch < 1 {
        return Err(format!("`batchSize` must be 1 or more, and it is {batch}"));
    }
    Ok(Plan {
        filter: ExecutionFilter {
            namespace,
            flow_key,
            states,
            since,
            // `endDate` is inclusive, `until` exclusive: one microsecond on.
            until: Some(end + chrono::Duration::microseconds(1)),
            root_only: true,
            ..ExecutionFilter::default()
        },
        purge_execution,
        purge_log,
        purge_metric,
        purge_storage,
        batch,
    })
}

fn db_err(e: sqlx::Error) -> egret_core::Error {
    egret_core::Error::Internal(anyhow::anyhow!(
        "{TYPE_ID}: the database is unavailable: {e}"
    ))
}

/// The `(task_runs, task_logs)` of `root` and every execution under it, read
/// before the delete cascades them away.
async fn family_counts(pool: &PgPool, ws: Uuid, root: Uuid) -> Result<(u64, u64)> {
    let (runs, logs): (i64, i64) = sqlx::query_as(
        "WITH RECURSIVE family(id) AS ( \
           SELECT id FROM workflow.executions WHERE id = $1 AND workspace_id = $2 \
           UNION \
           SELECT e.id FROM workflow.executions e \
             JOIN family f ON e.parent_execution_id = f.id WHERE e.workspace_id = $2 \
         ) \
         SELECT (SELECT count(*) FROM workflow.task_runs \
                  WHERE execution_id IN (SELECT id FROM family)), \
                (SELECT count(*) FROM workflow.task_logs \
                  WHERE workspace_id = $2 AND execution_id IN (SELECT id FROM family))",
    )
    .bind(root)
    .bind(ws)
    .fetch_one(pool)
    .await
    .map_err(db_err)?;
    Ok((runs as u64, logs as u64))
}

/// `purgeExecution: false, purgeStorage: true`: the objects under one
/// execution's own prefix and its `_wd/` root, then its index rows. The
/// execution row stays. Returns the index rows removed.
async fn purge_files_only(
    pool: &PgPool,
    fs: &FileStore,
    ws: Uuid,
    id: Uuid,
    namespace: &str,
    flow_key: &str,
) -> Result<u64> {
    let Some((store_prefix, _)) = own_prefix(fs, ws, namespace, flow_key, id) else {
        tracing::warn!(
            workspace = %ws, execution = %id,
            "PurgeExecutions: this execution's prefix is not provably its own; its files are kept"
        );
        return Ok(0);
    };
    for prefix in [store_prefix, fs.working_dir_root(ws, id)] {
        fs.store.delete_prefix(&prefix).await.map_err(|e| {
            egret_core::Error::Internal(anyhow::anyhow!(
                "{TYPE_ID}: deleting the stored files of execution {id} failed: {e}"
            ))
        })?;
    }
    let n = sqlx::query(
        "DELETE FROM workflow.execution_files WHERE workspace_id = $1 AND execution_id = $2",
    )
    .bind(ws)
    .bind(id)
    .execute(pool)
    .await
    .map_err(db_err)?
    .rows_affected();
    Ok(n)
}

#[async_trait::async_trait]
impl TaskHandler for PurgeExecutions {
    fn type_id(&self) -> &'static str {
        TYPE_ID
    }

    async fn run(&self, task: &TaskInput) -> Result<Outcome> {
        let spec: Spec = match serde_json::from_value(task.spec.clone()) {
            Ok(s) => s,
            Err(e) => return Ok(Outcome::failed_with(format!("{TYPE_ID}: {e}"))),
        };
        let p = match plan(&spec, &task.render) {
            Ok(p) => p,
            Err(e) => return Ok(Outcome::failed_with(e)),
        };
        let ws = task.workspace_id;
        let executions = ExecutionRepo::new(Db {
            pool: self.pool.clone(),
        });
        let logs = LogRepo::new(self.pool.clone());
        let fs = self.files.as_deref();
        if p.purge_storage && fs.is_none() {
            tracing::warn!(
                "PurgeExecutions: purgeStorage is on but no file store is configured, \
                 so no stored file is deleted"
            );
        }
        let mut counts = Counts::default();
        let (mut skipped, mut offset) = (0u64, 0i64);
        // One page per `batchSize`. Deleted rows leave the result set, so the
        // next page starts after the rows that stayed (newest first, a stable
        // order); a page that deletes nothing still advances, so the loop
        // ends. A database failure is infrastructure (`Err`, re-claimed); a
        // re-run deletes what is still there, idempotently.
        loop {
            let page = executions
                .list(
                    ws,
                    &p.filter,
                    Page {
                        limit: p.batch,
                        offset,
                    },
                )
                .await?;
            if page.rows.is_empty() {
                break;
            }
            let mut stayed = 0i64;
            for row in &page.rows {
                if p.purge_execution {
                    let (runs, log_lines) = family_counts(&self.pool, ws, row.id).await?;
                    let req = DeleteRequest {
                        workspace: ws,
                        id: row.id,
                        delete_storage: p.purge_storage,
                    };
                    match delete_execution(&self.pool, fs, req).await? {
                        Ok(d) => {
                            counts.executions += d.executions;
                            counts.task_outputs += runs;
                            counts.logs += log_lines;
                            counts.storages += d.files.max(0) as u64;
                            if p.purge_metric {
                                counts.metrics += d.metrics.max(0) as u64;
                            }
                        }
                        Err(refused) => {
                            skipped += 1;
                            stayed += 1;
                            // NotIdle is the expected skip; any other is a
                            // policy refusal. Neither fails the run.
                            if !matches!(refused, DeleteRefused::NotIdle { .. }) {
                                tracing::info!(execution = %row.id, ?refused, "PurgeExecutions: skipped");
                            }
                        }
                    }
                } else {
                    stayed += 1;
                    if p.purge_log {
                        counts.logs += logs
                            .delete_for_execution(ws, row.id, &LogFilter::default())
                            .await?;
                    }
                    if p.purge_metric {
                        counts.metrics += sqlx::query(
                            "DELETE FROM workflow.metrics \
                              WHERE workspace_id = $1 AND execution_id = $2",
                        )
                        .bind(ws)
                        .bind(row.id)
                        .execute(&self.pool)
                        .await
                        .map_err(db_err)?
                        .rows_affected();
                    }
                    if let (true, Some(fs)) = (p.purge_storage, fs) {
                        counts.storages += purge_files_only(
                            &self.pool,
                            fs,
                            ws,
                            row.id,
                            &row.namespace,
                            &row.flow_key,
                        )
                        .await?;
                    }
                }
            }
            offset += stayed;
        }
        task.log
            .info(&format!(
                "purged {} executions, {} task runs, {} log lines and {} files; skipped {skipped}",
                counts.executions, counts.task_outputs, counts.logs, counts.storages
            ))
            .await;
        Ok(Outcome::succeeded_with(counts.output()))
    }

    /// Nothing to cancel: each batch is short and a re-run is idempotent.
    async fn cancel(&self, _task: &TaskInput) -> Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(v: serde_json::Value) -> Spec {
        serde_json::from_value(v).unwrap()
    }

    fn planned(v: serde_json::Value) -> std::result::Result<Plan, String> {
        plan(&spec(v), &RenderContext::new())
    }

    const END: &str = "2026-10-18T10:00:00Z";

    #[test]
    fn end_date_is_required_and_dates_must_parse() {
        assert!(planned(serde_json::json!({}))
            .unwrap_err()
            .contains("endDate"));
        let e = planned(serde_json::json!({"endDate": "tomorrow"})).unwrap_err();
        assert!(e.contains("`endDate`"), "{e}");
        let e = planned(serde_json::json!({"endDate": END, "startDate": "x"})).unwrap_err();
        assert!(e.contains("`startDate`"), "{e}");
    }

    #[test]
    fn defaults_and_the_inclusive_end() {
        let p = planned(serde_json::json!({"endDate": END})).unwrap();
        assert!(p.purge_execution && p.purge_log && p.purge_storage);
        assert_eq!(p.batch, 100);
        assert!(p.filter.root_only);
        assert_eq!(
            p.filter.until,
            Some(parse_date(END, "endDate").unwrap() + chrono::Duration::microseconds(1))
        );
    }

    #[test]
    fn flow_id_needs_a_namespace_and_batch_must_be_positive() {
        let e = planned(serde_json::json!({"endDate": END, "flowId": "f"})).unwrap_err();
        assert!(e.contains("namespace"), "{e}");
        let p =
            planned(serde_json::json!({"endDate": END, "namespace": "a", "flowId": "f"})).unwrap();
        assert_eq!(p.filter.flow_key.as_deref(), Some("f"));
        let e = planned(serde_json::json!({"endDate": END, "batchSize": 0})).unwrap_err();
        assert!(e.contains("batchSize"), "{e}");
    }

    #[test]
    fn states_are_upper_cased_and_empty_is_no_filter() {
        let p =
            planned(serde_json::json!({"endDate": END, "states": ["success", "FAILED"]})).unwrap();
        assert_eq!(
            p.filter.states,
            Some(vec!["SUCCESS".to_string(), "FAILED".to_string()])
        );
        let p = planned(serde_json::json!({"endDate": END, "states": []})).unwrap();
        assert_eq!(p.filter.states, None);
    }
}
