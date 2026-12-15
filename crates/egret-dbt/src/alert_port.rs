//! The `DbtAlertPort` of `egret-dbt-api` (P4.5): what a `dbt_alert` of `egret-automation` measures.
//!
//! Reads only what dbt already recorded (`node_state`, `freshness_state`, `run_models`); it runs
//! nothing. Every read starts from "this project and environment are in this workspace", so an alert
//! pointed at someone else's project has nothing to measure and answers `ProjectNotFound`.
//! Permissions are the caller's business (the alert runner re-checks its owner on every run).

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use chrono_tz::Tz;
use egret_automation_api::{
    parse_finish_by, DbtAlertCondition, DbtAlertDeadline, DbtAlertKind, DbtAlertScopeKind,
};
use egret_dbt_api::{
    DbtAlertIncident, DbtAlertMeasure, DbtAlertPort, DbtAlertPortError, DbtPipelineSpec,
    DbtPipelineTrigger,
};
use egret_metastore::Db;
use uuid::Uuid;

use crate::alert_deadline::{due_deadline, DeadlineInputs};
use crate::pipeline_state::PipelineStateRepo;

/// `(unique_id, run_id, failing_since, last_finished)` of a failing node.
type FailedRow = (String, Uuid, Option<DateTime<Utc>>, DateTime<Utc>);
/// Incidents the port hands back; the measured value is still the full count.
const MAX_INCIDENTS: usize = 50;
/// Days of build time the usual level is taken from, today not included.
const BASELINE_DAYS: i64 = 14;

pub struct DbtAlerts {
    db: Db,
}

fn internal(e: impl std::fmt::Display) -> DbtAlertPortError {
    DbtAlertPortError::Internal(e.to_string())
}

/// Where the alert looks: the project and environment, the release the environment has pinned.
struct Target {
    project: Uuid,
    env: Uuid,
    env_name: String,
    release: Option<Uuid>,
}

impl DbtAlerts {
    pub fn new(db: Db) -> Self {
        Self { db }
    }

    async fn target(&self, ws: Uuid, c: &DbtAlertCondition) -> Result<Target, DbtAlertPortError> {
        let row: Option<(String, Option<Uuid>)> = sqlx::query_as(
            "SELECT e.name, e.release_id FROM dbt.environments e \
             JOIN dbt.projects p ON p.id = e.project_id \
             WHERE p.id = $1 AND p.workspace_id = $2 AND e.id = $3",
        )
        .bind(c.project_id)
        .bind(ws)
        .bind(c.environment_id)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)?;
        let (env_name, release) = row.ok_or(DbtAlertPortError::ProjectNotFound)?;
        Ok(Target {
            project: c.project_id,
            env: c.environment_id,
            env_name,
            release,
        })
    }

    /// The manifest of the pinned release, parsed. `None` when there is no release or manifest.
    async fn manifest(&self, t: &Target) -> Result<Option<serde_json::Value>, DbtAlertPortError> {
        let Some(release) = t.release else {
            return Ok(None);
        };
        let bytes: Option<Vec<u8>> = sqlx::query_scalar(
            "SELECT content FROM dbt.release_manifests WHERE project_id = $1 AND release_id = $2",
        )
        .bind(t.project)
        .bind(release)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(bytes.and_then(|b| serde_json::from_slice(&b).ok()))
    }

    /// The `unique_id`s of the nodes and sources carrying `tag` in the manifest.
    fn tagged(manifest: &serde_json::Value, tag: &str) -> Vec<String> {
        let mut out = Vec::new();
        for section in ["nodes", "sources"] {
            let Some(map) = manifest.get(section).and_then(|v| v.as_object()) else {
                continue;
            };
            for (id, node) in map {
                let has = node
                    .get("tags")
                    .and_then(|t| t.as_array())
                    .is_some_and(|t| t.iter().any(|x| x.as_str() == Some(tag)));
                if has {
                    out.push(id.clone());
                }
            }
        }
        out
    }

    fn in_manifest(manifest: &serde_json::Value, id: &str) -> bool {
        ["nodes", "sources"]
            .iter()
            .any(|s| manifest.get(s).and_then(|m| m.get(id)).is_some())
    }
}

/// `(kind, value)` of the scope, with `Project` as no value.
fn scope(c: &DbtAlertCondition) -> (DbtAlertScopeKind, Option<String>) {
    let v = c
        .scope
        .value
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    (c.scope.kind, v)
}

#[async_trait]
impl DbtAlertPort for DbtAlerts {
    async fn check(
        &self,
        ws: Uuid,
        c: &DbtAlertCondition,
    ) -> Result<Vec<String>, DbtAlertPortError> {
        let t = self.target(ws, c).await?;
        let (kind, value) = scope(c);
        let Some(value) = value else {
            return Ok(Vec::new());
        };
        let mut warnings = Vec::new();
        match kind {
            DbtAlertScopeKind::Project => {}
            DbtAlertScopeKind::Node | DbtAlertScopeKind::Tag => {
                match self.manifest(&t).await? {
                    None => warnings.push(format!(
                        "the environment has no release with a manifest yet, so {value} cannot be checked"
                    )),
                    Some(m) if kind == DbtAlertScopeKind::Node => {
                        if !Self::in_manifest(&m, &value) {
                            warnings.push(format!("node {value} is not in the pinned release"));
                        }
                    }
                    Some(m) => {
                        if Self::tagged(&m, &value).is_empty() {
                            warnings.push(format!("no node has the tag {value} in the pinned release"));
                        }
                    }
                }
            }
            DbtAlertScopeKind::Pipeline => {
                let found: bool = match t.release {
                    Some(r) => sqlx::query_scalar(
                        "SELECT EXISTS (SELECT 1 FROM dbt.release_pipelines \
                         WHERE project_id = $1 AND release_id = $2 AND name = $3)",
                    )
                    .bind(t.project)
                    .bind(r)
                    .bind(&value)
                    .fetch_one(&self.db.pool)
                    .await
                    .map_err(internal)?,
                    None => false,
                };
                if !found {
                    warnings.push(format!("pipeline {value} is not in the pinned release"));
                }
            }
        }
        Ok(warnings)
    }

    async fn measure(
        &self,
        ws: Uuid,
        c: &DbtAlertCondition,
    ) -> Result<DbtAlertMeasure, DbtAlertPortError> {
        let t = self.target(ws, c).await?;
        let (kind, value) = scope(c);
        let incidents: Vec<DbtAlertIncident> = match c.kind {
            DbtAlertKind::NodeFailed => self.node_failed(&t, kind, value).await?,
            DbtAlertKind::FreshnessError => self.freshness(&t, kind, value, false).await?,
            DbtAlertKind::FreshnessWarn => self.freshness(&t, kind, value, true).await?,
            DbtAlertKind::PipelineFailed => self.pipeline_failed(&t, value).await?,
            DbtAlertKind::BuildTimeAbove => {
                let pct = c.threshold_pct.ok_or_else(|| {
                    DbtAlertPortError::Invalid("threshold_pct is required".into())
                })?;
                self.build_time(&t, pct).await?
            }
            DbtAlertKind::DeadlineMissed => {
                self.deadline_missed(&t, value, c.deadline.as_ref(), Utc::now())
                    .await?
            }
        };
        Ok(DbtAlertMeasure {
            value: incidents.len() as f64,
            incidents: incidents.into_iter().take(MAX_INCIDENTS).collect(),
            environment: t.env_name,
        })
    }
}

impl DbtAlerts {
    /// `deadline_missed` measured at a chosen instant; the integration tests call this with a
    /// fixed `now`, while [`DbtAlertPort::measure`] uses the current time.
    pub async fn deadline_missed_at(
        &self,
        ws: Uuid,
        c: &DbtAlertCondition,
        now: DateTime<Utc>,
    ) -> Result<Vec<DbtAlertIncident>, DbtAlertPortError> {
        let t = self.target(ws, c).await?;
        let (kind, value) = scope(c);
        if kind != DbtAlertScopeKind::Pipeline {
            return Ok(Vec::new());
        }
        self.deadline_missed(&t, value, c.deadline.as_ref(), now)
            .await
    }

    /// Today's run of `pipeline` has not finished successfully by the configured local deadline.
    async fn deadline_missed(
        &self,
        t: &Target,
        value: Option<String>,
        deadline: Option<&DbtAlertDeadline>,
        now: DateTime<Utc>,
    ) -> Result<Vec<DbtAlertIncident>, DbtAlertPortError> {
        let Some(pipeline) = value else {
            return Ok(Vec::new());
        };
        let deadline = deadline.ok_or_else(|| {
            DbtAlertPortError::Invalid("deadline is required for deadline_missed".into())
        })?;
        let finish_by = parse_finish_by(&deadline.finish_by).ok_or_else(|| {
            DbtAlertPortError::Invalid(
                "deadline.finish_by must be a time from 00:01 to 23:59 (HH:MM)".into(),
            )
        })?;
        let tz: Tz = deadline.timezone.parse().map_err(|_| {
            DbtAlertPortError::Invalid("deadline.timezone is not a known time zone".into())
        })?;
        let Some(release) = t.release else {
            return Ok(Vec::new());
        };
        let row: Option<(Option<serde_json::Value>,)> = sqlx::query_as(
            "SELECT spec FROM dbt.release_pipelines \
             WHERE project_id = $1 AND release_id = $2 AND name = $3",
        )
        .bind(t.project)
        .bind(release)
        .bind(&pipeline)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)?;
        let Some((Some(spec),)) = row else {
            return Ok(Vec::new());
        };
        let spec: DbtPipelineSpec = serde_json::from_value(spec).map_err(internal)?;
        let mut schedules: Vec<(String, String)> = Vec::new();
        for trigger in &spec.triggers {
            if let DbtPipelineTrigger::Schedule { cron, timezone } = trigger {
                let cron_ok = cron.trim().parse::<croner::Cron>().is_ok();
                let tz_ok = timezone.trim().parse::<Tz>().is_ok();
                if !cron_ok || !tz_ok {
                    tracing::warn!(
                        pipeline = %pipeline,
                        cron = %cron,
                        timezone = %timezone,
                        "deadline_missed: schedule trigger does not parse; not counted as firing"
                    );
                }
                schedules.push((cron.clone(), timezone.clone()));
            }
        }
        let paused = PipelineStateRepo::new(self.db.clone())
            .state(t.env, &pipeline)
            .await
            .map_err(|e| internal(format!("{e:?}")))?
            .paused;
        let inputs = DeadlineInputs {
            now,
            finish_by,
            tz,
            schedules: &schedules,
            paused,
        };
        let Some((day, day_start, deadline_at)) = due_deadline(&inputs) else {
            return Ok(Vec::new());
        };
        let succeeded: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM dbt.job_runs \
             WHERE project_id = $1 AND environment_id = $2 AND pipeline_name = $3 \
               AND status = 'success' AND backfill_id IS NULL AND finished_at >= $4)",
        )
        .bind(t.project)
        .bind(t.env)
        .bind(&pipeline)
        .bind(day_start)
        .fetch_one(&self.db.pool)
        .await
        .map_err(internal)?;
        if succeeded {
            return Ok(Vec::new());
        }
        Ok(vec![DbtAlertIncident {
            key: format!("{pipeline}:{day}"),
            title: format!(
                "pipeline {pipeline} did not finish by {} ({}) on {day}",
                deadline.finish_by, deadline.timezone
            ),
            path: format!("/runs/{}", t.project),
            since: Some(deadline_at),
        }])
    }

    /// The nodes of the scope as a list of `unique_id`s, for a tag scope; `None` for the others.
    async fn tag_ids(
        &self,
        t: &Target,
        kind: DbtAlertScopeKind,
        value: &Option<String>,
    ) -> Result<Option<Vec<String>>, DbtAlertPortError> {
        match (kind, value) {
            (DbtAlertScopeKind::Tag, Some(tag)) => Ok(Some(
                self.manifest(t)
                    .await?
                    .map(|m| Self::tagged(&m, tag))
                    .unwrap_or_default(),
            )),
            _ => Ok(None),
        }
    }

    async fn node_failed(
        &self,
        t: &Target,
        kind: DbtAlertScopeKind,
        value: Option<String>,
    ) -> Result<Vec<DbtAlertIncident>, DbtAlertPortError> {
        let tags = self.tag_ids(t, kind, &value).await?;
        let node = (kind == DbtAlertScopeKind::Node)
            .then(|| value.clone())
            .flatten();
        let pipeline = (kind == DbtAlertScopeKind::Pipeline)
            .then(|| value.clone())
            .flatten();
        let rows: Vec<FailedRow> = sqlx::query_as(
            "SELECT s.unique_id, s.last_run_id, s.failing_since_at, s.last_finished_at \
             FROM dbt.node_state s \
             WHERE s.project_id = $1 AND s.environment_id = $2 \
               AND s.last_status IN ('error', 'fail') \
               AND ($3::text IS NULL OR s.unique_id = $3 OR s.attached_node = $3) \
               AND ($4::text[] IS NULL OR s.unique_id = ANY($4) OR s.attached_node = ANY($4)) \
               AND ($5::text IS NULL OR EXISTS (SELECT 1 FROM dbt.run_models m \
                      WHERE m.run_id = s.last_run_id AND m.unique_id = s.unique_id \
                        AND m.pipeline = $5)) \
             ORDER BY s.last_finished_at DESC, s.unique_id",
        )
        .bind(t.project)
        .bind(t.env)
        .bind(&node)
        .bind(&tags)
        .bind(&pipeline)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(rows
            .into_iter()
            .map(|(id, run, since, finished)| DbtAlertIncident {
                title: format!("{id} failed"),
                key: id,
                path: format!("/runs/{}/{run}", t.project),
                since: since.or(Some(finished)),
            })
            .collect())
    }

    /// `warn`: the sources whose state is `warn`; otherwise the ones whose state is `error`. The
    /// two alerts are separate on purpose (contract §7: "`freshness_state` at that level"), so a
    /// source past its error limit does not also count for the warning alert.
    async fn freshness(
        &self,
        t: &Target,
        kind: DbtAlertScopeKind,
        value: Option<String>,
        warn: bool,
    ) -> Result<Vec<DbtAlertIncident>, DbtAlertPortError> {
        let tags = self.tag_ids(t, kind, &value).await?;
        let node = (kind == DbtAlertScopeKind::Node)
            .then(|| value.clone())
            .flatten();
        let rows: Vec<(String, String, String, DateTime<Utc>)> = sqlx::query_as(
            "SELECT f.unique_id, f.name, f.status, f.checked_at \
             FROM dbt.freshness_state f \
             WHERE f.project_id = $1 AND f.environment_id = $2 \
               AND f.status = CASE WHEN $3 THEN 'warn' ELSE 'error' END \
               AND ($4::text IS NULL OR f.unique_id = $4) \
               AND ($5::text[] IS NULL OR f.unique_id = ANY($5)) \
             ORDER BY f.name, f.unique_id",
        )
        .bind(t.project)
        .bind(t.env)
        .bind(warn)
        .bind(&node)
        .bind(&tags)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(rows
            .into_iter()
            .map(|(id, name, status, at)| DbtAlertIncident {
                title: format!("{name} is late ({status})"),
                // The catalog page of the source, on its Freshness tab.
                path: format!(
                    "/catalog/{}/{}?env={}&tab=freshness",
                    t.project,
                    path_segment(&id),
                    t.env
                ),
                key: id,
                since: Some(at),
            })
            .collect())
    }

    /// A pipeline whose newest run in the environment has a failed node.
    async fn pipeline_failed(
        &self,
        t: &Target,
        value: Option<String>,
    ) -> Result<Vec<DbtAlertIncident>, DbtAlertPortError> {
        let rows: Vec<(String, Uuid, DateTime<Utc>)> = sqlx::query_as(
            "WITH newest AS ( \
               SELECT DISTINCT ON (pipeline) pipeline, run_id, finished_at \
               FROM dbt.run_models \
               WHERE project_id = $1 AND environment_id = $2 AND pipeline IS NOT NULL \
                 AND ($3::text IS NULL OR pipeline = $3) \
               ORDER BY pipeline, finished_at DESC) \
             SELECT n.pipeline, n.run_id, n.finished_at FROM newest n \
             WHERE EXISTS (SELECT 1 FROM dbt.run_models m WHERE m.run_id = n.run_id \
                             AND m.pipeline = n.pipeline AND m.status IN ('error', 'fail')) \
             ORDER BY n.pipeline",
        )
        .bind(t.project)
        .bind(t.env)
        .bind(&value)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(rows
            .into_iter()
            .map(|(name, run, at)| DbtAlertIncident {
                title: format!("pipeline {name} failed"),
                key: name,
                path: format!("/runs/{}/{run}", t.project),
                since: Some(at),
            })
            .collect())
    }

    /// Today's build time (UTC day, models and seeds that succeeded) against the median of the 14
    /// days before it: one incident when it is more than `pct` percent above.
    async fn build_time(
        &self,
        t: &Target,
        pct: i32,
    ) -> Result<Vec<DbtAlertIncident>, DbtAlertPortError> {
        let now = Utc::now();
        let today = now.date_naive();
        let from = (today - Duration::days(BASELINE_DAYS))
            .and_hms_opt(0, 0, 0)
            .map(|d| d.and_utc())
            .unwrap_or(now);
        let to = (today + Duration::days(1))
            .and_hms_opt(0, 0, 0)
            .map(|d| d.and_utc())
            .unwrap_or(now);
        let days: Vec<(chrono::NaiveDate, f64)> = sqlx::query_as(
            "SELECT (finished_at AT TIME ZONE 'UTC')::date AS d, sum(duration_s) \
             FROM dbt.run_models WHERE environment_id = $1 AND resource_type <> 'test' \
               AND status = 'success' AND duration_s IS NOT NULL \
               AND finished_at >= $2 AND finished_at < $3 GROUP BY 1 ORDER BY 1",
        )
        .bind(t.env)
        .bind(from)
        .bind(to)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)?;
        let current = days
            .iter()
            .find(|(d, _)| *d == today)
            .map(|(_, s)| *s)
            .unwrap_or(0.0);
        let mut before: Vec<f64> = days
            .iter()
            .filter(|(d, _)| *d < today)
            .map(|(_, s)| *s)
            .collect();
        if before.is_empty() {
            return Ok(Vec::new());
        }
        before.sort_by(|a, b| a.total_cmp(b));
        let mid = before.len() / 2;
        let median = if before.len() % 2 == 1 {
            before[mid]
        } else {
            (before[mid - 1] + before[mid]) / 2.0
        };
        if median <= 0.0 || current <= median * (1.0 + f64::from(pct) / 100.0) {
            return Ok(Vec::new());
        }
        Ok(vec![DbtAlertIncident {
            key: "build_time".into(),
            title: format!(
                "today's build time is {:.0}s, {:.0}% above the usual {:.0}s",
                current,
                (current / median - 1.0) * 100.0,
                median
            ),
            path: format!("/projects/{}", t.project),
            since: Some(now),
        }])
    }
}

/// A `unique_id` as one URL path segment (what the UI's `encodeURIComponent` makes of it).
fn path_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::path_segment;

    #[test]
    fn a_unique_id_is_one_escaped_path_segment() {
        assert_eq!(path_segment("model.shop.orders"), "model.shop.orders");
        assert_eq!(path_segment("a/b"), "a%2Fb");
        assert_eq!(path_segment("a b?c#d%e"), "a%20b%3Fc%23d%25e");
        assert_eq!(path_segment("a-b_c~d"), "a-b_c~d");
        // Non-ASCII goes byte by byte, as `encodeURIComponent` does.
        assert_eq!(path_segment("é"), "%C3%A9");
    }
}
