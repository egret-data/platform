//! P4.5-C: source freshness. `dbt source freshness` writes `sources.json`; any run that leaves one
//! in its pod feeds [`FreshnessRepo::record`], which keeps the latest state of each source, a
//! point of lag per check (30 days), and one `freshness_alerts` row per stretch of lateness (the
//! Home inbox item `freshness_late`). The rule itself (`warn_after`, `error_after`,
//! `loaded_at_field`) is read from the manifest of the environment's pinned release.

use std::collections::HashMap;

use chrono::{DateTime, Duration, Utc};
use egret_dbt_api::*;
use egret_metastore::Db;
use serde_json::Value;
use sqlx::FromRow;
use uuid::Uuid;

use crate::history_store::RunInfo;

type DbtResult<T> = Result<T, crate::error::DbtApiError>;

/// Days of lag points kept.
pub const POINT_DAYS: i64 = 30;

fn internal(e: sqlx::Error) -> crate::error::DbtApiError {
    tracing::error!(error = %e, "freshness: database error");
    egret_core::http::ApiError::from(egret_core::Error::Internal(e.into()))
}

/// One source in a `sources.json`.
#[derive(Debug, Clone, PartialEq)]
pub struct SourceResult {
    pub unique_id: String,
    pub name: String,
    pub status: DbtFreshnessStatus,
    pub last_loaded_at: Option<DateTime<Utc>>,
    pub lag_s: Option<i64>,
    pub error: Option<String>,
}

fn time(v: Option<&Value>) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(v?.as_str()?)
        .ok()
        .map(|t| t.with_timezone(&Utc))
}

/// When dbt wrote the file (`metadata.generated_at`), `None` when it did not say.
pub fn generated_at(sources: &[u8]) -> Option<DateTime<Utc>> {
    let v: Value = serde_json::from_slice(sources).ok()?;
    time(v.pointer("/metadata/generated_at"))
}

fn period_s(v: Option<&Value>) -> Option<i64> {
    let v = v?;
    let count = v.get("count")?.as_i64()?;
    let unit = match v.get("period")?.as_str()? {
        "minute" => 60,
        "hour" => 3600,
        "day" => 86_400,
        _ => return None,
    };
    count.checked_mul(unit).filter(|s| *s > 0)
}

/// What a source's `freshness` block says, `None` when it sets neither limit.
pub fn source_policy(node: &Value) -> Option<DbtFreshnessPolicy> {
    let f = node.get("freshness").filter(|f| !f.is_null())?;
    let (warn, error) = (
        period_s(f.get("warn_after")),
        period_s(f.get("error_after")),
    );
    if warn.is_none() && error.is_none() {
        return None;
    }
    Some(DbtFreshnessPolicy {
        warn_after_s: warn,
        error_after_s: error,
        measure: DbtFreshnessMeasure::LoadedAtField,
        column: node
            .get("loaded_at_field")
            .and_then(Value::as_str)
            .map(str::to_string),
        file: node
            .get("original_file_path")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        line: None,
    })
}

/// The display name of a source node: `source.table`.
pub fn source_name(id: &str, node: Option<&Value>) -> String {
    let name = node.and_then(|n| n.get("name")).and_then(Value::as_str);
    let src = node
        .and_then(|n| n.get("source_name"))
        .and_then(Value::as_str);
    match (src, name) {
        (Some(s), Some(n)) => format!("{s}.{n}"),
        (None, Some(n)) => n.to_string(),
        _ => id.rsplit('.').next().unwrap_or(id).to_string(),
    }
}

/// The sources of a manifest that carry a freshness rule: `(unique_id, node, policy)`.
pub fn manifest_sources(manifest: &Value) -> Vec<(&str, &Value, DbtFreshnessPolicy)> {
    let Some(s) = manifest.get("sources").and_then(Value::as_object) else {
        return vec![];
    };
    s.iter()
        .filter_map(|(id, n)| source_policy(n).map(|p| (id.as_str(), n, p)))
        .collect()
}

/// Most results one `sources.json` may contribute, the longest id and the longest name kept. The
/// file comes from the repository's own run: a malicious one must not fill the Inbox or the table.
pub const MAX_RESULTS: usize = 5000;
const MAX_ID: usize = 200;
const MAX_NAME: usize = 200;

fn bounded(s: &str, max: usize) -> String {
    s.chars().filter(|c| !c.is_control()).take(max).collect()
}

/// A `sources.json` as results. `manifest` names the sources. A source dbt could not read
/// (`runtime error`) is `unknown` with one line of why; a result without a status is skipped.
pub fn parse(sources: &[u8], manifest: Option<&Value>) -> Vec<SourceResult> {
    let Ok(v) = serde_json::from_slice::<Value>(sources) else {
        return vec![];
    };
    let Some(results) = v.get("results").and_then(Value::as_array) else {
        return vec![];
    };
    let mut out = vec![];
    for r in results {
        if out.len() >= MAX_RESULTS {
            tracing::warn!(
                "sources.json holds more than {MAX_RESULTS} results; the rest is ignored"
            );
            break;
        }
        let Some(id) = r.get("unique_id").and_then(Value::as_str) else {
            continue;
        };
        // Only a source of this release counts (and, with no manifest, only an id shaped like one).
        let known = manifest
            .and_then(|m| m.get("sources"))
            .and_then(Value::as_object)
            .map(|s| s.contains_key(id));
        if id.len() > MAX_ID
            || !id.starts_with("source.")
            || id.chars().any(char::is_control)
            || known == Some(false)
        {
            continue;
        }
        let status = match r.get("status").and_then(Value::as_str) {
            Some("pass") => DbtFreshnessStatus::Fresh,
            Some("warn") => DbtFreshnessStatus::Warn,
            Some("error") => DbtFreshnessStatus::Error,
            Some("runtime error") => DbtFreshnessStatus::Unknown,
            _ => continue,
        };
        let node = manifest
            .and_then(|m| m.get("sources"))
            .and_then(|s| s.get(id));
        let lag = r
            .get("max_loaded_at_time_ago_in_s")
            .and_then(Value::as_f64)
            .filter(|s| s.is_finite() && *s >= 0.0)
            .map(|s| s.round() as i64);
        out.push(SourceResult {
            unique_id: id.to_string(),
            name: bounded(&source_name(id, node), MAX_NAME),
            status,
            last_loaded_at: time(r.get("max_loaded_at")),
            lag_s: lag,
            error: if status == DbtFreshnessStatus::Unknown {
                Some(
                    r.get("error")
                        .and_then(Value::as_str)
                        .and_then(crate::run_results::short_error)
                        .unwrap_or_else(|| "dbt could not read the source".into()),
                )
            } else {
                None
            },
        });
    }
    out
}

fn status_str(s: DbtFreshnessStatus) -> &'static str {
    match s {
        DbtFreshnessStatus::Fresh => "fresh",
        DbtFreshnessStatus::Warn => "warn",
        DbtFreshnessStatus::Error => "error",
        _ => "unknown",
    }
}

pub fn status_of(s: &str) -> DbtFreshnessStatus {
    match s {
        "fresh" => DbtFreshnessStatus::Fresh,
        "warn" => DbtFreshnessStatus::Warn,
        "error" => DbtFreshnessStatus::Error,
        _ => DbtFreshnessStatus::Unknown,
    }
}

/// A stored state of one node.
#[derive(Debug, Clone, FromRow)]
pub struct StateRow {
    pub unique_id: String,
    pub name: String,
    pub resource_type: String,
    pub status: String,
    pub last_loaded_at: Option<DateTime<Utc>>,
    pub lag_s: Option<i64>,
    pub checked_at: DateTime<Utc>,
    pub check_run_id: Option<Uuid>,
    pub error: Option<String>,
}

impl StateRow {
    /// The DTO, with the rule from the manifest (`None` when the release no longer sets one).
    pub fn into_dto(self, policy: Option<DbtFreshnessPolicy>) -> DbtFreshnessDto {
        DbtFreshnessDto {
            unique_id: self.unique_id,
            name: self.name,
            resource_type: if self.resource_type == "model" {
                DbtFreshnessResourceType::Model
            } else {
                DbtFreshnessResourceType::Source
            },
            status: status_of(&self.status),
            policy,
            last_loaded_at: self.last_loaded_at,
            lag_s: self.lag_s,
            checked_at: Some(self.checked_at),
            check_run_id: self.check_run_id,
            error: self.error,
        }
    }
}

/// An open `freshness_late` item.
#[derive(Debug, Clone, FromRow)]
pub struct AlertRow {
    pub project_id: Uuid,
    pub environment_id: Uuid,
    pub env_name: String,
    pub unique_id: String,
    pub name: String,
    pub status: String,
    pub updated_at: DateTime<Utc>,
}

#[derive(Clone)]
pub struct FreshnessRepo {
    db: Db,
}

impl FreshnessRepo {
    pub fn new(db: Db) -> Self {
        Self { db }
    }

    /// Keep the results of one `sources.json` read after a run. A result older than the state it
    /// meets (or equal: the same file read twice) changes nothing, so reading a file again is safe.
    /// A source going `warn`/`error` opens an alert when none is open; going `fresh` closes it;
    /// `unknown` leaves it as it is. Returns how many states moved.
    pub async fn record(
        &self,
        run: &RunInfo,
        checked_at: DateTime<Utc>,
        results: &[SourceResult],
    ) -> DbtResult<usize> {
        let mut tx = self.db.pool.begin().await.map_err(internal)?;
        let mut moved = 0;
        for r in results {
            let prev: Option<DateTime<Utc>> = sqlx::query_scalar(
                "SELECT checked_at FROM dbt.freshness_state \
                 WHERE environment_id = $1 AND unique_id = $2 FOR UPDATE",
            )
            .bind(run.environment_id)
            .bind(&r.unique_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(internal)?;
            if prev.is_some_and(|p| p >= checked_at) {
                continue;
            }
            sqlx::query(
                "INSERT INTO dbt.freshness_state (environment_id, project_id, unique_id, name, \
                   resource_type, status, last_loaded_at, lag_s, checked_at, check_run_id, error) \
                 VALUES ($1, $2, $3, $4, 'source', $5, $6, $7, $8, $9, $10) \
                 ON CONFLICT (environment_id, unique_id) DO UPDATE SET name = $4, status = $5, \
                   last_loaded_at = $6, lag_s = $7, checked_at = $8, check_run_id = $9, error = $10",
            )
            .bind(run.environment_id)
            .bind(run.project_id)
            .bind(&r.unique_id)
            .bind(&r.name)
            .bind(status_str(r.status))
            .bind(r.last_loaded_at)
            .bind(r.lag_s)
            .bind(checked_at)
            .bind(run.run_id)
            .bind(&r.error)
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
            sqlx::query(
                "INSERT INTO dbt.freshness_points (environment_id, unique_id, at, lag_s) \
                 VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING",
            )
            .bind(run.environment_id)
            .bind(&r.unique_id)
            .bind(checked_at)
            .bind(r.lag_s)
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
            match r.status {
                DbtFreshnessStatus::Warn | DbtFreshnessStatus::Error => {
                    // The open stretch (at most one: the partial unique index) just follows the
                    // worst status it has seen lately; no second item, no new `updated_at` unless
                    // the status moved, so the inbox item does not jump up on every run.
                    sqlx::query(
                        "INSERT INTO dbt.freshness_alerts (environment_id, project_id, unique_id, \
                           name, status, opened_at, updated_at) \
                         VALUES ($1, $2, $3, $4, $5, $6, $6) \
                         ON CONFLICT (environment_id, unique_id) WHERE resolved_at IS NULL \
                         DO UPDATE SET status = EXCLUDED.status, name = EXCLUDED.name, \
                           updated_at = CASE WHEN dbt.freshness_alerts.status <> EXCLUDED.status \
                                             THEN EXCLUDED.updated_at \
                                             ELSE dbt.freshness_alerts.updated_at END",
                    )
                    .bind(run.environment_id)
                    .bind(run.project_id)
                    .bind(&r.unique_id)
                    .bind(&r.name)
                    .bind(status_str(r.status))
                    .bind(checked_at)
                    .execute(&mut *tx)
                    .await
                    .map_err(internal)?;
                }
                DbtFreshnessStatus::Fresh => {
                    sqlx::query(
                        "UPDATE dbt.freshness_alerts SET resolved_at = $3, updated_at = $3 \
                         WHERE environment_id = $1 AND unique_id = $2 AND resolved_at IS NULL",
                    )
                    .bind(run.environment_id)
                    .bind(&r.unique_id)
                    .bind(checked_at)
                    .execute(&mut *tx)
                    .await
                    .map_err(internal)?;
                }
                _ => {}
            }
            moved += 1;
        }
        tx.commit().await.map_err(internal)?;
        Ok(moved)
    }

    /// Drop lag points past [`POINT_DAYS`] and alerts closed longer ago than `alert_days`.
    pub async fn prune(&self, alert_days: i64) -> DbtResult<u64> {
        let a = sqlx::query(
            "DELETE FROM dbt.freshness_points WHERE at < now() - make_interval(days => $1::int)",
        )
        .bind(POINT_DAYS as i32)
        .execute(&self.db.pool)
        .await
        .map_err(internal)?
        .rows_affected();
        let b = sqlx::query(
            "DELETE FROM dbt.freshness_alerts \
             WHERE resolved_at < now() - make_interval(days => $1::int)",
        )
        .bind(alert_days as i32)
        .execute(&self.db.pool)
        .await
        .map_err(internal)?
        .rows_affected();
        Ok(a + b)
    }

    /// Every stored state of the environment. The project must belong to the workspace.
    pub async fn states(&self, ws: Uuid, project: Uuid, env: Uuid) -> DbtResult<Vec<StateRow>> {
        sqlx::query_as(
            "SELECT f.unique_id, f.name, f.resource_type, f.status, f.last_loaded_at, f.lag_s, \
                    f.checked_at, f.check_run_id, f.error \
             FROM dbt.freshness_state f JOIN dbt.projects p ON p.id = f.project_id \
             WHERE p.workspace_id = $1 AND f.project_id = $2 AND f.environment_id = $3 \
             ORDER BY f.name, f.unique_id",
        )
        .bind(ws)
        .bind(project)
        .bind(env)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)
    }

    /// Lag points of one node since `days` ago, oldest first.
    pub async fn points(
        &self,
        ws: Uuid,
        project: Uuid,
        env: Uuid,
        node: &str,
        days: i64,
    ) -> DbtResult<Vec<DbtFreshnessPoint>> {
        let rows: Vec<(DateTime<Utc>, Option<i64>)> = sqlx::query_as(
            "SELECT pt.at, pt.lag_s FROM dbt.freshness_points pt \
             JOIN dbt.freshness_state f \
               ON f.environment_id = pt.environment_id AND f.unique_id = pt.unique_id \
             JOIN dbt.projects p ON p.id = f.project_id \
             WHERE p.workspace_id = $1 AND f.project_id = $2 AND pt.environment_id = $3 \
               AND pt.unique_id = $4 AND pt.at >= $5 ORDER BY pt.at",
        )
        .bind(ws)
        .bind(project)
        .bind(env)
        .bind(node)
        .bind(Utc::now() - Duration::days(days))
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(rows
            .into_iter()
            .map(|(at, lag_s)| DbtFreshnessPoint { at, lag_s })
            .collect())
    }

    /// `(error, warn, configured)` over the environments, by environment id.
    pub async fn counts(&self, envs: &[Uuid]) -> DbtResult<HashMap<Uuid, (i64, i64, i64)>> {
        let rows: Vec<(Uuid, i64, i64, i64)> = sqlx::query_as(
            "SELECT environment_id, count(*) FILTER (WHERE status = 'error'), \
                    count(*) FILTER (WHERE status = 'warn'), count(*) \
             FROM dbt.freshness_state WHERE environment_id = ANY($1) GROUP BY environment_id",
        )
        .bind(envs)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(rows
            .into_iter()
            .map(|(e, a, b, c)| (e, (a, b, c)))
            .collect())
    }

    /// Open alerts of the workspace, newest first.
    pub async fn open_alerts(&self, ws: Uuid) -> DbtResult<Vec<AlertRow>> {
        sqlx::query_as(
            "SELECT a.project_id, a.environment_id, e.name AS env_name, a.unique_id, a.name, \
                    a.status, a.updated_at \
             FROM dbt.freshness_alerts a \
             JOIN dbt.projects p ON p.id = a.project_id \
             JOIN dbt.environments e ON e.id = a.environment_id AND e.project_id = a.project_id \
             WHERE p.workspace_id = $1 AND a.resolved_at IS NULL \
             ORDER BY a.updated_at DESC, a.unique_id LIMIT 200",
        )
        .bind(ws)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)
    }
}

/// The Home inbox items of the open alerts: one per stretch of lateness, for a caller who can
/// read runs (the Health page they open). `status` is `warn` or `error`.
pub(crate) async fn inbox_items(
    repo: &FreshnessRepo,
    ws: Uuid,
    slug: &str,
) -> DbtResult<Vec<DbtInboxItem>> {
    Ok(repo
        .open_alerts(ws)
        .await?
        .into_iter()
        .map(|a| DbtInboxItem {
            kind: DbtInboxKind::FreshnessLate,
            title: format!("{} is late in {}", a.name, a.env_name),
            status: a.status,
            waiting_on: None,
            updated_at: a.updated_at,
            href: format!(
                "/explore/{slug}/dbt/health?project={}&env={}",
                a.project_id, a.environment_id
            ),
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn manifest() -> Value {
        json!({"sources": {
            "source.p.raw.orders": {"name": "orders", "source_name": "raw",
                "loaded_at_field": "_loaded_at", "original_file_path": "models/src.yml",
                "freshness": {"warn_after": {"count": 6, "period": "hour"},
                              "error_after": {"count": 1, "period": "day"}}},
            "source.p.raw.users": {"name": "users", "source_name": "raw",
                "freshness": {"warn_after": {"count": null, "period": null},
                              "error_after": {"count": null, "period": null}}},
            "source.p.raw.plain": {"name": "plain", "source_name": "raw", "freshness": null},
            "source.p.raw.x": {"name": "x", "source_name": "raw", "freshness": null}
        }})
    }

    #[test]
    fn only_a_source_with_a_limit_has_a_policy() {
        let m = manifest();
        let s = manifest_sources(&m);
        assert_eq!(s.len(), 1);
        let p = &s[0].2;
        assert_eq!(
            (p.warn_after_s, p.error_after_s),
            (Some(21_600), Some(86_400))
        );
        assert_eq!(p.column.as_deref(), Some("_loaded_at"));
        assert_eq!(p.file, "models/src.yml");
    }

    #[test]
    fn sources_json_maps_every_status() {
        let j = json!({"metadata": {"generated_at": "2026-12-10T10:00:00Z"}, "results": [
            {"unique_id": "source.p.raw.orders", "status": "warn",
             "max_loaded_at": "2026-12-10T02:00:00Z", "max_loaded_at_time_ago_in_s": 28800.4},
            {"unique_id": "source.p.raw.users", "status": "pass"},
            {"unique_id": "source.p.raw.x", "status": "runtime error",
             "error": "Database Error in source (models/src.yml)\nboom"},
            {"unique_id": "source.p.raw.y", "status": "weird"}
        ]})
        .to_string();
        let r = parse(j.as_bytes(), Some(&manifest()));
        assert_eq!(r.len(), 3);
        assert_eq!(r[0].status, DbtFreshnessStatus::Warn);
        assert_eq!(r[0].lag_s, Some(28_800));
        assert_eq!(r[0].name, "raw.orders");
        assert_eq!(r[2].status, DbtFreshnessStatus::Unknown);
        assert!(!r[2].error.as_deref().unwrap().contains('/'));
        assert!(generated_at(j.as_bytes()).is_some());
        assert!(parse(b"not json", None).is_empty());
    }

    #[test]
    fn a_hostile_sources_json_is_bounded() {
        let long = "n".repeat(5000);
        let mut results = vec![
            json!({"unique_id": "source.p.raw.orders", "status": "pass"}),
            // Not a source of this release.
            json!({"unique_id": "source.p.raw.injected", "status": "error"}),
            // Not shaped like a source at all.
            json!({"unique_id": "model.p.orders", "status": "error"}),
            json!({"unique_id": long, "status": "error"}),
            json!({"unique_id": "source.p.raw.\u{7}bell", "status": "error"}),
        ];
        for i in 0..(MAX_RESULTS + 50) {
            results.push(json!({"unique_id": format!("source.p.raw.s{i}"), "status": "error"}));
        }
        let j = json!({ "results": results }).to_string();
        let r = parse(j.as_bytes(), Some(&manifest()));
        assert_eq!(
            r.len(),
            1,
            "{:?}",
            r.iter().map(|x| &x.unique_id).collect::<Vec<_>>()
        );
        assert_eq!(r[0].unique_id, "source.p.raw.orders");

        // Without a manifest: shaped ids only, the count is capped and a name is cut.
        let mut m = json!({"sources": {}});
        m["sources"]["source.p.raw.big"] = json!({"name": long, "source_name": "raw"});
        let mut results = vec![json!({"unique_id": "source.p.raw.big", "status": "pass"})];
        for i in 0..(MAX_RESULTS + 50) {
            results.push(json!({"unique_id": format!("source.p.raw.s{i}"), "status": "error"}));
        }
        let j = json!({ "results": results }).to_string();
        let r = parse(j.as_bytes(), None);
        assert_eq!(r.len(), MAX_RESULTS);
        let r = parse(j.as_bytes(), Some(&m));
        assert_eq!(r.len(), 1);
        assert!(r[0].name.chars().count() <= 200);
    }
}
