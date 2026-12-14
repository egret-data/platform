//! `GET /api/ws/{workspace}/dbt/runs`: one keyset page over pipeline and job runs, backfills and CI
//! runs of every project of the workspace (#1128).
//!
//! Every source joins `dbt.projects` on `workspace_id`, so a project of another workspace is not
//! there. CI rows need `dbt:cr:read` and are *left out* without it (`sources[ci] = forbidden`).
//! The environment access list narrows writes only and is not applied to this read.
//!
//! A run that has a `dbt.run_waits` row (a full pool, or an upstream asset) is `waiting`: the
//! status, the `status=waiting` filter and the `waiting` object (#1139).

use chrono::{DateTime, NaiveDate, Utc};
use egret_core::Error;
use egret_dbt_api::*;
use sqlx::FromRow;
use uuid::Uuid;

use crate::error::{DbtApiError, DbtHttpError, DbtResult};
use crate::routes::DbtState;
use crate::run_store::{parse_status, status_str};
use crate::DBT_CR_READ;

fn bad(msg: &str) -> DbtApiError {
    Error::InvalidInput(msg.into()).into()
}

fn internal(e: sqlx::Error) -> DbtApiError {
    Error::Internal(e.into()).into()
}

/// What the query string asked for.
#[derive(Debug, Default)]
pub struct Query {
    projects: Vec<Uuid>,
    envs: Vec<String>,
    kinds: Vec<DbtRunRowKind>,
    pipeline: Option<String>,
    model: Option<String>,
    statuses: Vec<DbtRunStatus>,
    triggered_by: Option<DbtRunRowTrigger>,
    partition: Option<String>,
    parent: Option<Uuid>,
    since: Option<DateTime<Utc>>,
    until: Option<DateTime<Utc>>,
    limit: i64,
    cursor: Option<(DateTime<Utc>, Uuid)>,
}

fn enum_of<T: serde::de::DeserializeOwned>(v: &str, what: &str) -> Result<T, DbtApiError> {
    serde_json::from_value(serde_json::Value::String(v.to_string()))
        .map_err(|_| bad(&format!("invalid {what}")))
}

fn encode_cursor(at: DateTime<Utc>, id: Uuid) -> String {
    format!("{}.{}", at.timestamp_micros(), id)
}

fn decode_cursor(c: &str) -> Result<(DateTime<Utc>, Uuid), DbtApiError> {
    let invalid = || DbtApiError::Domain(DbtHttpError::InvalidCursor);
    let (a, b) = c.split_once('.').ok_or_else(invalid)?;
    let micros: i64 = a.parse().map_err(|_| invalid())?;
    let at = DateTime::from_timestamp_micros(micros).ok_or_else(invalid)?;
    Ok((at, b.parse().map_err(|_| invalid())?))
}

impl Query {
    pub fn parse(raw: Option<&str>) -> Result<Self, DbtApiError> {
        let mut q = Query {
            limit: 25,
            ..Default::default()
        };
        for (k, v) in url::form_urlencoded::parse(raw.unwrap_or_default().as_bytes()) {
            let v = v.into_owned();
            match k.as_ref() {
                "project" => q
                    .projects
                    .push(v.parse().map_err(|_| bad("invalid project"))?),
                "env" => q.envs.push(v),
                "kind" => q.kinds.push(enum_of(&v, "kind")?),
                "pipeline" => q.pipeline = Some(v).filter(|s| !s.is_empty()),
                "model" => q.model = Some(v).filter(|s| !s.is_empty()),
                "status" => q.statuses.push(enum_of(&v, "status")?),
                "triggered_by" => q.triggered_by = Some(enum_of(&v, "triggered_by")?),
                "partition" => {
                    NaiveDate::parse_from_str(&v, "%Y-%m-%d")
                        .map_err(|_| bad("partition is YYYY-MM-DD"))?;
                    q.partition = Some(v);
                }
                "parent_id" => q.parent = Some(v.parse().map_err(|_| bad("invalid parent_id"))?),
                "since" => q.since = Some(v.parse().map_err(|_| bad("invalid since"))?),
                "until" => q.until = Some(v.parse().map_err(|_| bad("invalid until"))?),
                "limit" => {
                    q.limit = v
                        .parse::<i64>()
                        .map_err(|_| bad("invalid limit"))?
                        .clamp(1, 100)
                }
                "cursor" => q.cursor = Some(decode_cursor(&v)?),
                _ => {}
            }
        }
        if q.kinds.is_empty() {
            q.kinds = vec![
                DbtRunRowKind::Pipeline,
                DbtRunRowKind::Job,
                DbtRunRowKind::Backfill,
            ];
        }
        Ok(q)
    }
}

/// What `u.status` holds for a status filter: `waiting` is a queued (or engine-driven running)
/// run that has a stored reason it waits, and the SQL names it so.
fn filter_status(s: DbtRunStatus) -> &'static str {
    match s {
        DbtRunStatus::Waiting => "waiting",
        other => status_str(other),
    }
}

fn kind_str(k: DbtRunRowKind) -> &'static str {
    match k {
        DbtRunRowKind::Pipeline => "pipeline",
        DbtRunRowKind::Job => "job",
        DbtRunRowKind::Backfill => "backfill",
        DbtRunRowKind::Ci => "ci",
    }
}

fn trigger_str(t: DbtRunRowTrigger) -> &'static str {
    match t {
        DbtRunRowTrigger::User => "user",
        DbtRunRowTrigger::Schedule => "schedule",
        DbtRunRowTrigger::Asset => "asset",
        DbtRunRowTrigger::Backfill => "backfill",
        DbtRunRowTrigger::Api => "api",
        DbtRunRowTrigger::Webhook => "webhook",
    }
}

fn trigger_of(s: &str) -> DbtRunRowTrigger {
    match s {
        "schedule" => DbtRunRowTrigger::Schedule,
        "asset" => DbtRunRowTrigger::Asset,
        "backfill" => DbtRunRowTrigger::Backfill,
        "webhook" => DbtRunRowTrigger::Webhook,
        "api" => DbtRunRowTrigger::Api,
        _ => DbtRunRowTrigger::User,
    }
}

/// The three sources as one set of columns. `$1` is the workspace and `$13` the model name (a
/// source that cannot say which models it built answers `false` when one is asked for).
const UNION: &str = "\
SELECT CASE WHEN r.pipeline_name IS NOT NULL THEN 'pipeline' ELSE 'job' END AS kind, r.id, \
  r.project_id, p.name AS project_name, COALESCE(r.pipeline_name, j.name, '') AS name, \
  e.id AS env_id, e.name AS env_name, e.deployment_type, e.target_schema AS schema_name, \
  CASE WHEN r.status IN ('queued','running') \
    AND EXISTS (SELECT 1 FROM dbt.run_waits w WHERE w.run_id = r.id) \
    THEN 'waiting' ELSE r.status END AS status, NULL::text AS raw_status, r.models_done, r.models_total, \
  r.partition_key AS partition, NULL::date AS from_day, NULL::date AS to_day, \
  r.release_id, rel.number AS release_number, r.triggered_kind AS trig, r.triggered_user, \
  COALESCE(NULLIF(u.name, ''), u.email::text) AS user_name, r.triggered_asset AS asset, \
  r.backfill_id AS parent_id, NULL::int AS c_done, NULL::int AS c_total, NULL::int AS c_failed, \
  NULL::int AS c_running, r.error, r.queued_at, r.started_at, r.finished_at, \
  ($13::text IS NULL OR EXISTS (SELECT 1 FROM dbt.run_models m WHERE m.run_id = r.id \
     AND m.resource_type = 'model' AND m.name = $13)) AS model_hit \
FROM dbt.job_runs r JOIN dbt.projects p ON p.id = r.project_id \
JOIN dbt.environments e ON e.id = r.environment_id AND e.project_id = r.project_id \
LEFT JOIN dbt.jobs j ON j.id = r.job_id \
LEFT JOIN dbt.releases rel ON rel.id = r.release_id AND rel.project_id = r.project_id \
LEFT JOIN users u ON u.id = r.triggered_user \
WHERE p.workspace_id = $1 AND r.purpose = 'job' \
UNION ALL \
SELECT 'backfill', b.id, b.project_id, p.name, b.pipeline, e.id, e.name, e.deployment_type, \
  e.target_schema, \
  CASE b.status WHEN 'awaiting_approval' THEN 'queued' WHEN 'rejected' THEN 'error' \
    WHEN 'cancelled' THEN 'cancelled' \
    ELSE CASE WHEN c.running > 0 THEN 'running' \
      WHEN c.done < c.total THEN CASE WHEN c.done = 0 THEN 'queued' ELSE 'running' END \
      WHEN c.failed > 0 THEN 'error' ELSE 'success' END END, \
  b.status, 0, NULL, NULL, b.from_day, b.to_day, b.release_id, rel.number, 'user', b.created_by, \
  COALESCE(NULLIF(u.name, ''), u.email::text), NULL, NULL, c.done, c.total, c.failed, c.running, \
  b.rejected_reason, b.created_at, b.started_at, b.finished_at, \
  ($13::text IS NULL OR EXISTS (SELECT 1 FROM dbt.job_runs cr JOIN dbt.run_models m \
     ON m.run_id = cr.id WHERE cr.backfill_id = b.id AND m.resource_type = 'model' \
     AND m.name = $13)) \
FROM dbt.backfills b JOIN dbt.projects p ON p.id = b.project_id \
JOIN dbt.environments e ON e.id = b.environment_id AND e.project_id = b.project_id \
LEFT JOIN dbt.releases rel ON rel.id = b.release_id AND rel.project_id = b.project_id \
LEFT JOIN users u ON u.id = b.created_by \
LEFT JOIN LATERAL (SELECT count(*)::int AS total, \
    count(*) FILTER (WHERE jr.status IN ('success','error','cancelled','timed_out'))::int AS done, \
    count(*) FILTER (WHERE jr.status IN ('error','timed_out'))::int AS failed, \
    count(*) FILTER (WHERE jr.status = 'running')::int AS running \
  FROM dbt.backfill_partitions bp LEFT JOIN dbt.job_runs jr ON jr.id = bp.run_id \
  WHERE bp.backfill_id = b.id AND bp.status = 'queued') c ON true \
WHERE p.workspace_id = $1 \
UNION ALL \
SELECT 'ci', c.id, c.project_id, p.name, 'CR #' || cr.number, e.id, e.name, e.deployment_type, \
  c.schema_name, \
  CASE c.status WHEN 'passed' THEN 'success' WHEN 'failed' THEN 'error' \
    WHEN 'errored' THEN 'error' WHEN 'superseded' THEN 'cancelled' ELSE c.status END, \
  c.status, 0, NULL, NULL, NULL, NULL, NULL, NULL, \
  CASE c.trigger WHEN 'manual' THEN 'user' WHEN 'rerun' THEN 'user' \
    WHEN 'reconcile' THEN 'api' ELSE 'webhook' END, \
  NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, c.error, c.queued_at, c.started_at, \
  c.finished_at, $13::text IS NULL \
FROM dbt.ci_runs c JOIN dbt.projects p ON p.id = c.project_id \
JOIN dbt.change_requests cr ON cr.id = c.cr_id AND cr.project_id = c.project_id \
LEFT JOIN dbt.environments e ON e.id = c.environment_id AND e.project_id = c.project_id \
WHERE p.workspace_id = $1";

/// The filters, as the `WHERE` of the outer query. `$2` projects, `$3` environment names,
/// `$4` kinds, `$5` pipeline, `$6` statuses, `$7` trigger, `$8` partition, `$9` parent,
/// `$10` since, `$11` until, `$12` cursor `(at, id)` as two binds (`$12`, `$14`).
const FILTER: &str = "\
(cardinality($2::uuid[]) = 0 OR u.project_id = ANY($2)) \
AND (cardinality($3::text[]) = 0 OR u.env_name = ANY($3)) \
AND u.kind = ANY($4) \
AND ($5::text IS NULL OR (u.kind <> 'ci' AND u.name = $5)) \
AND (cardinality($6::text[]) = 0 OR u.status = ANY($6)) \
AND ($7::text IS NULL OR u.trig = $7) \
AND ($8::text IS NULL OR u.partition = $8) \
AND ($9::uuid IS NULL OR u.parent_id = $9) \
AND ($10::timestamptz IS NULL OR u.queued_at >= $10) \
AND ($11::timestamptz IS NULL OR u.queued_at < $11) \
AND u.model_hit \
AND ($12::timestamptz IS NULL OR (u.queued_at, u.id) < ($12, $14))";

#[derive(FromRow)]
struct Row {
    kind: String,
    id: Uuid,
    project_id: Uuid,
    project_name: String,
    name: String,
    env_id: Option<Uuid>,
    env_name: Option<String>,
    deployment_type: Option<String>,
    schema_name: Option<String>,
    status: String,
    raw_status: Option<String>,
    models_done: i32,
    models_total: Option<i32>,
    partition: Option<String>,
    from_day: Option<NaiveDate>,
    to_day: Option<NaiveDate>,
    release_id: Option<Uuid>,
    release_number: Option<i32>,
    trig: String,
    triggered_user: Option<Uuid>,
    user_name: Option<String>,
    asset: Option<String>,
    parent_id: Option<Uuid>,
    c_done: Option<i32>,
    c_total: Option<i32>,
    c_failed: Option<i32>,
    c_running: Option<i32>,
    error: Option<String>,
    queued_at: DateTime<Utc>,
    started_at: Option<DateTime<Utc>>,
    finished_at: Option<DateTime<Utc>>,
    failed_model: Option<String>,
    step_label: Option<String>,
}

impl Query {
    fn kinds(&self, only_ci: bool) -> Vec<String> {
        if only_ci {
            return vec!["ci".into()];
        }
        self.kinds
            .iter()
            .map(|k| kind_str(*k).to_string())
            .collect()
    }
}

macro_rules! bind_all {
    ($q:expr, $ws:expr, $f:expr, $kinds:expr) => {{
        let f = $f;
        let statuses: Vec<String> = f
            .statuses
            .iter()
            .map(|s| filter_status(*s).to_string())
            .collect();
        $q.bind($ws)
            .bind(f.projects.clone())
            .bind(f.envs.clone())
            .bind($kinds)
            .bind(f.pipeline.clone())
            .bind(statuses)
            .bind(f.triggered_by.map(|t| trigger_str(t).to_string()))
            .bind(f.partition.clone())
            .bind(f.parent)
            .bind(f.since)
            .bind(f.until)
            .bind(f.cursor.map(|c| c.0))
            .bind(f.model.clone())
            .bind(f.cursor.map(|c| c.1).unwrap_or_else(Uuid::nil))
    }};
}

pub async fn list(
    st: &DbtState,
    ctx: &egret_core::WorkspaceContext,
    raw: Option<&str>,
) -> DbtResult<DbtWorkspaceRunPage> {
    let q = Query::parse(raw)?;
    let ws = ctx.workspace_id.0;
    let may_ci = match egret_core::authz::require(&*st.pdp, ctx, DBT_CR_READ).await {
        Ok(()) => true,
        Err(Error::Forbidden) => false,
        Err(e) => return Err(e.into()),
    };
    let mut kinds = q.kinds(false);
    let ci_left_out = !may_ci && kinds.iter().any(|k| k == "ci");
    if !may_ci {
        kinds.retain(|k| k != "ci");
    }
    let pool = &st.projects.db().pool;
    let sql = format!(
        "SELECT page.*, \
           CASE WHEN page.kind IN ('pipeline','job') AND page.status = 'error' THEN \
             (SELECT m.name FROM dbt.run_models m WHERE m.run_id = page.id \
                AND m.status IN ('error','fail') ORDER BY m.finished_at, m.unique_id LIMIT 1) END \
             AS failed_model, \
           CASE WHEN page.kind IN ('pipeline','job') AND page.status = 'running' THEN \
             (SELECT COALESCE(s.label, s.command) FROM dbt.job_run_steps s \
                WHERE s.run_id = page.id AND s.status = 'running' ORDER BY s.idx LIMIT 1) END \
             AS step_label \
         FROM (SELECT u.* FROM ({UNION}) u WHERE {FILTER} \
               ORDER BY u.queued_at DESC, u.id DESC LIMIT $15) page \
         ORDER BY page.queued_at DESC, page.id DESC"
    );
    let rows: Vec<Row> = bind_all!(
        sqlx::query_as::<_, Row>(sqlx::AssertSqlSafe(sql)),
        ws,
        &q,
        kinds.clone()
    )
    .bind(q.limit + 1)
    .fetch_all(pool)
    .await
    .map_err(internal)?;
    let more = rows.len() as i64 > q.limit;
    let mut items: Vec<DbtRunRowDto> = rows
        .into_iter()
        .take(q.limit as usize)
        .map(to_dto)
        .collect();
    // Why a waiting run waits, and its place in the queue of the pool (#1139).
    let waiting_ids: Vec<Uuid> = items
        .iter()
        .filter(|i| i.status == DbtRunStatus::Waiting)
        .map(|i| i.id)
        .collect();
    if !waiting_ids.is_empty() {
        let mut why = crate::pool_store::PoolRepo::new(st.projects.db())
            .waits(&waiting_ids)
            .await?;
        for i in items
            .iter_mut()
            .filter(|i| i.status == DbtRunStatus::Waiting)
        {
            i.waiting = why.remove(&i.id);
        }
    }
    let next_cursor = if more {
        items.last().map(|d| encode_cursor(d.queued_at, d.id))
    } else {
        None
    };

    // CI runs the filters left out of `kind`, on the first page only.
    let hidden = if q.cursor.is_none() && !q.kinds.contains(&DbtRunRowKind::Ci) {
        let ci = if may_ci {
            let count = format!("SELECT count(*) FROM ({UNION}) u WHERE {FILTER}");
            let n: i64 = bind_all!(
                sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(count)),
                ws,
                &q,
                q.kinds(true)
            )
            .fetch_one(pool)
            .await
            .map_err(internal)?;
            Some(n.min(i32::MAX as i64) as i32)
        } else {
            None
        };
        Some(DbtHiddenRuns { ci })
    } else {
        None
    };

    let ci_status = if may_ci {
        DbtRunSourceStatus::Ok
    } else {
        DbtRunSourceStatus::Forbidden
    };
    let mut sources = vec![
        DbtRunSource {
            source: DbtRunSourceKind::Pipeline,
            status: DbtRunSourceStatus::Ok,
        },
        DbtRunSource {
            source: DbtRunSourceKind::Job,
            status: DbtRunSourceStatus::Ok,
        },
        DbtRunSource {
            source: DbtRunSourceKind::Backfill,
            status: DbtRunSourceStatus::Ok,
        },
    ];
    if q.kinds.contains(&DbtRunRowKind::Ci) || ci_left_out || hidden.is_some() {
        sources.push(DbtRunSource {
            source: DbtRunSourceKind::Ci,
            status: ci_status,
        });
    }
    Ok(DbtWorkspaceRunPage {
        items,
        next_cursor,
        sources,
        hidden,
    })
}

fn to_dto(r: Row) -> DbtRunRowDto {
    let kind = match r.kind.as_str() {
        "pipeline" => DbtRunRowKind::Pipeline,
        "backfill" => DbtRunRowKind::Backfill,
        "ci" => DbtRunRowKind::Ci,
        _ => DbtRunRowKind::Job,
    };
    let status = parse_status(&r.status);
    let env = match (r.env_id, r.env_name, r.deployment_type) {
        (Some(id), Some(name), Some(t)) => Some(DbtEnvRef {
            id,
            name,
            deployment_type: if t == "production" {
                DbtDeploymentType::Production
            } else {
                DbtDeploymentType::Staging
            },
        }),
        _ => None,
    };
    let trig = trigger_of(&r.trig);
    let progress = (status == DbtRunStatus::Running
        && matches!(kind, DbtRunRowKind::Pipeline | DbtRunRowKind::Job))
    .then(|| DbtRunProgress {
        step_label: r.step_label.clone(),
        models_done: r.models_done,
        models_total: r.models_total,
    });
    let duration_s = match (r.started_at, r.finished_at) {
        (Some(a), Some(b)) => Some((b - a).num_milliseconds() as f64 / 1000.0),
        _ => None,
    };
    DbtRunRowDto {
        kind,
        id: r.id,
        project_id: r.project_id,
        project_name: r.project_name,
        name: r.name,
        env,
        schema: r.schema_name,
        status,
        raw_status: r.raw_status,
        progress,
        waiting: None,
        partition: r.partition,
        range: match (r.from_day, r.to_day) {
            (Some(from), Some(to)) => Some(DbtDateRange { from, to }),
            _ => None,
        },
        release_id: r.release_id,
        release_number: r.release_number,
        triggered_by: DbtRunTrigger {
            kind: trig,
            user: match (trig, r.triggered_user) {
                (DbtRunRowTrigger::User, Some(id)) => Some(DbtUserRef {
                    id,
                    display_name: r.user_name.unwrap_or_default(),
                }),
                _ => None,
            },
            asset: if trig == DbtRunRowTrigger::Asset {
                r.asset
            } else {
                None
            },
        },
        parent_id: r.parent_id,
        children: match (r.c_done, r.c_total, r.c_failed, r.c_running) {
            (Some(done), Some(total), Some(failed), Some(running)) => Some(DbtRunRowChildren {
                done,
                total,
                failed,
                running,
            }),
            _ => None,
        },
        error_short: r.error.as_deref().and_then(crate::run_results::short_error),
        failed_model: r.failed_model,
        queued_at: r.queued_at,
        started_at: r.started_at,
        finished_at: r.finished_at,
        duration_s,
    }
}
