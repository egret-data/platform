//! The metrics read repository. Every query is scoped by `workspace_id` and
//! every filter is a bound parameter.

use chrono::{DateTime, Utc};
use egret_core::{Error, Result};
use serde::Serialize;
use sqlx::PgPool;
use uuid::Uuid;

use crate::repo::Page;

fn db_err(e: sqlx::Error) -> Error {
    Error::Internal(anyhow::anyhow!("{e}"))
}

/// One stored metric.
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct MetricRow {
    pub id: Uuid,
    pub execution_id: Uuid,
    pub task_run_id: Uuid,
    pub task_id: String,
    pub namespace: String,
    pub flow_key: String,
    /// `counter` | `gauge` | `timer` (a timer's value is seconds).
    #[sqlx(rename = "type")]
    pub kind: String,
    pub name: String,
    pub value: f64,
    pub tags: serde_json::Value,
    pub timestamp: DateTime<Utc>,
}

/// One page of metrics plus the size of the whole match behind it.
#[derive(Debug, Clone, Serialize)]
pub struct MetricPage {
    pub rows: Vec<MetricRow>,
    pub total: i64,
}

macro_rules! execution_where {
    () => {
        " FROM workflow.metrics \
          WHERE workspace_id = $1 AND execution_id = $2 \
            AND ($3::text IS NULL OR task_id = $3) \
            AND ($4::uuid IS NULL OR task_run_id = $4)"
    };
}

/// An execution's metrics, newest first, optionally narrowed to one task
/// and/or one task run. A foreign execution id yields an empty page.
pub async fn find_by_execution(
    pool: &PgPool,
    ws: Uuid,
    execution: Uuid,
    task_id: Option<&str>,
    task_run_id: Option<Uuid>,
    page: Page,
) -> Result<MetricPage> {
    let (limit, offset) = page.clamped();
    let rows = sqlx::query_as::<_, MetricRow>(concat!(
        "SELECT id, execution_id, task_run_id, task_id, namespace, flow_key, type, name, \
                value, tags, timestamp",
        execution_where!(),
        " ORDER BY timestamp DESC, id LIMIT $5 OFFSET $6"
    ))
    .bind(ws)
    .bind(execution)
    .bind(task_id)
    .bind(task_run_id)
    .bind(limit)
    .bind(offset)
    .fetch_all(pool)
    .await
    .map_err(db_err)?;
    let total = sqlx::query_scalar(concat!("SELECT count(*)", execution_where!()))
        .bind(ws)
        .bind(execution)
        .bind(task_id)
        .bind(task_run_id)
        .fetch_one(pool)
        .await
        .map_err(db_err)?;
    Ok(MetricPage { rows, total })
}

/// Every metric name recorded for a flow, sorted and deduplicated.
pub async fn flow_metric_names(
    pool: &PgPool,
    ws: Uuid,
    namespace: &str,
    flow_key: &str,
) -> Result<Vec<String>> {
    sqlx::query_scalar(
        "SELECT DISTINCT name FROM workflow.metrics \
         WHERE workspace_id = $1 AND namespace = $2 AND flow_key = $3 ORDER BY name",
    )
    .bind(ws)
    .bind(namespace)
    .bind(flow_key)
    .fetch_all(pool)
    .await
    .map_err(db_err)
}

/// Every metric name recorded for one task of a flow.
pub async fn task_metric_names(
    pool: &PgPool,
    ws: Uuid,
    namespace: &str,
    flow_key: &str,
    task_id: &str,
) -> Result<Vec<String>> {
    sqlx::query_scalar(
        "SELECT DISTINCT name FROM workflow.metrics \
         WHERE workspace_id = $1 AND namespace = $2 AND flow_key = $3 AND task_id = $4 \
         ORDER BY name",
    )
    .bind(ws)
    .bind(namespace)
    .bind(flow_key)
    .bind(task_id)
    .fetch_all(pool)
    .await
    .map_err(db_err)
}

/// Every task id of a flow that recorded a metric.
pub async fn tasks_with_metrics(
    pool: &PgPool,
    ws: Uuid,
    namespace: &str,
    flow_key: &str,
) -> Result<Vec<String>> {
    sqlx::query_scalar(
        "SELECT DISTINCT task_id FROM workflow.metrics \
         WHERE workspace_id = $1 AND namespace = $2 AND flow_key = $3 ORDER BY task_id",
    )
    .bind(ws)
    .bind(namespace)
    .bind(flow_key)
    .fetch_all(pool)
    .await
    .map_err(db_err)
}
