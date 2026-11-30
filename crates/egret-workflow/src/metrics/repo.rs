//! The metrics read repository. Every query is scoped by `workspace_id` and
//! every filter is a bound parameter.

use chrono::{DateTime, Datelike, Duration, Months, TimeZone, Utc};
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

/// The aggregate function applied per bucket. Chosen from this closed set, so
/// the SQL function name never comes from request text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Aggregation {
    #[default]
    Sum,
    Avg,
    Min,
    Max,
}

impl Aggregation {
    pub fn sql(&self) -> &'static str {
        match self {
            Self::Sum => "sum",
            Self::Avg => "avg",
            Self::Min => "min",
            Self::Max => "max",
        }
    }

    /// Parse the `aggregation` query value; anything else is invalid input.
    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "sum" => Ok(Self::Sum),
            "avg" => Ok(Self::Avg),
            "min" => Ok(Self::Min),
            "max" => Ok(Self::Max),
            other => Err(Error::InvalidInput(format!(
                "invalid aggregation `{other}` (expected sum, avg, min or max)"
            ))),
        }
    }
}

/// One bucket of an aggregated series.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct MetricAggregation {
    /// The metric name for a bucket that has data; `None` for a gap-filled one.
    pub name: Option<String>,
    pub value: f64,
    pub date: DateTime<Utc>,
}

/// A dense, date-bucketed series.
#[derive(Debug, Clone, Serialize)]
pub struct MetricAggregations {
    pub group_by: String,
    pub aggregations: Vec<MetricAggregation>,
}

/// Kestra's `DateUtils.groupByType`: the bucket unit from the window span.
/// The returned string is both the `date_trunc` unit and `group_by`.
fn bucket_unit(span: Duration) -> &'static str {
    if span.num_days() > 365 {
        "month"
    } else if span.num_days() > 180 {
        "week"
    } else if span.num_days() > 1 {
        "day"
    } else if span.num_hours() > 6 {
        "hour"
    } else {
        "minute"
    }
}

/// Floor `t` to the start of its bucket (UTC; weeks start on Monday, as
/// Postgres `date_trunc` does).
fn floor_to(unit: &str, t: DateTime<Utc>) -> DateTime<Utc> {
    let d = t.date_naive();
    let midnight = |d: chrono::NaiveDate| Utc.from_utc_datetime(&d.and_hms_opt(0, 0, 0).unwrap());
    match unit {
        "month" => midnight(d.with_day(1).unwrap()),
        "week" => midnight(d - Duration::days(i64::from(d.weekday().num_days_from_monday()))),
        "day" => midnight(d),
        "hour" => Utc
            .timestamp_opt(t.timestamp().div_euclid(3600) * 3600, 0)
            .unwrap(),
        _ => Utc
            .timestamp_opt(t.timestamp().div_euclid(60) * 60, 0)
            .unwrap(),
    }
}

fn step(unit: &str, t: DateTime<Utc>) -> DateTime<Utc> {
    match unit {
        "month" => t.checked_add_months(Months::new(1)).unwrap_or(t),
        "week" => t + Duration::days(7),
        "day" => t + Duration::days(1),
        "hour" => t + Duration::hours(1),
        _ => t + Duration::minutes(1),
    }
}

/// A flow (or one of its tasks) metric aggregated per date bucket over
/// `start..=end`. The unit is derived from the span; the series is dense:
/// buckets without data carry `0.0` (Kestra `fillDate`).
#[allow(clippy::too_many_arguments)]
pub async fn aggregate(
    pool: &PgPool,
    ws: Uuid,
    namespace: &str,
    flow_key: &str,
    task_id: Option<&str>,
    metric: &str,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    agg: Aggregation,
) -> Result<MetricAggregations> {
    if start > end {
        return Err(Error::InvalidInput(
            "startDate must not be after endDate".into(),
        ));
    }
    let unit = bucket_unit(end - start);
    // `unit` and `agg.sql()` come from closed code allow-lists; everything
    // else is bound, so `AssertSqlSafe` holds.
    let sql = format!(
        "SELECT date_trunc('{unit}', timestamp AT TIME ZONE 'UTC') AT TIME ZONE 'UTC' AS date, \
                {}(value)::float8 AS value \
         FROM workflow.metrics \
         WHERE workspace_id = $1 AND namespace = $2 AND flow_key = $3 \
           AND ($4::text IS NULL OR task_id = $4) AND name = $5 \
           AND timestamp >= $6 AND timestamp <= $7 \
         GROUP BY 1 ORDER BY 1",
        agg.sql()
    );
    let rows: Vec<(DateTime<Utc>, f64)> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(ws)
        .bind(namespace)
        .bind(flow_key)
        .bind(task_id)
        .bind(metric)
        .bind(start)
        .bind(end)
        .fetch_all(pool)
        .await
        .map_err(db_err)?;
    let found: std::collections::HashMap<DateTime<Utc>, f64> = rows.into_iter().collect();
    let mut aggregations = Vec::new();
    let mut cur = floor_to(unit, start);
    while cur <= end {
        aggregations.push(match found.get(&cur) {
            Some(v) => MetricAggregation {
                name: Some(metric.to_owned()),
                value: *v,
                date: cur,
            },
            None => MetricAggregation {
                name: None,
                value: 0.0,
                date: cur,
            },
        });
        let next = step(unit, cur);
        if next <= cur {
            break;
        }
        cur = next;
    }
    Ok(MetricAggregations {
        group_by: unit.to_owned(),
        aggregations,
    })
}
