//! Releases, deployments and promotion policy (P4.1).
//!
//! **Every statement is scoped by `workspace_id` through `dbt.projects`**; a write first takes
//! the project row `FOR UPDATE`, so the deployments of one project are serialised (one open
//! deployment per environment, the auto-promote cascade and the activation never race).
//!
//! Activation is synchronous: a deployment that needs no (more) approval and no wait goes
//! `approved → deploying → active` inside the same transaction, pins the release on the
//! environment and marks the former `active` one `superseded`. A `wait_minutes` delay leaves the
//! deployment `approved` with `activate_at`; [`ReleaseRepo::settle_due`] activates it later (called
//! from reads and from the job runner's maintenance loop).

use std::str::FromStr;

use chrono::{DateTime, Duration, Utc};
use egret_core::Error;
use egret_dbt_api::*;
use egret_metastore::Db;
use serde_json::{json, Value};
use sqlx::{FromRow, Postgres, Transaction};
use uuid::Uuid;

use crate::error::{DbtHttpError, DbtResult};
use egret_core::http::ApiError;

type Tx<'a> = Transaction<'a, Postgres>;

fn internal(e: sqlx::Error) -> ApiError<DbtHttpError> {
    ApiError::from(Error::Internal(e.into()))
}

fn core(e: Error) -> ApiError<DbtHttpError> {
    ApiError::from(e)
}

/// Where the frontend shows a deployment (`DeploymentPage`, route `deploy/:projectId/deployments/:depId`
/// under `/pipelines/:ws`). The inbox hrefs must match the routes in `frontend/src/routes/pipelines/PipelinesRoutes.tsx`.
pub(crate) fn deployment_href(ws_slug: &str, project: Uuid, dep: Uuid) -> String {
    format!("/pipelines/{ws_slug}/deploy/{project}/deployments/{dep}")
}

/// Where the frontend shows a run (`RunPage`, route `runs/:projectId/:runId`).
pub(crate) fn run_href(ws_slug: &str, project: Uuid, run: Uuid) -> String {
    format!("/pipelines/{ws_slug}/runs/{project}/{run}")
}

/// Where the frontend shows a change request (`ChangeRequestPage`, route `changes/:projectId/:n`).
pub(crate) fn change_request_href(ws_slug: &str, project: Uuid, number: i32) -> String {
    format!("/pipelines/{ws_slug}/changes/{project}/{number}")
}

/// Where the frontend shows a project (`ProjectPage`, route `projects/:projectId`).
pub(crate) fn project_href(ws_slug: &str, project: Uuid) -> String {
    format!("/pipelines/{ws_slug}/projects/{project}")
}

#[cfg(test)]
mod href_tests {
    use super::*;

    /// The `path="..."` patterns of a frontend route file.
    fn patterns(src: &str) -> Vec<String> {
        src.split("path=\"")
            .skip(1)
            .filter_map(|r| r.split('"').next().map(String::from))
            .collect()
    }

    /// Routes of the Pipelines app, relative to `/pipelines/:workspace`: what every new href must hit.
    fn routes() -> Vec<String> {
        patterns(include_str!(
            "../../../frontend/src/routes/pipelines/PipelinesRoutes.tsx"
        ))
    }

    /// Routes of the old `/explore/:workspace/dbt/*` table (legacy, no longer mounted): what a link
    /// already stored in an inbox or an alert still carries; the frontend redirects it.
    fn legacy_routes() -> Vec<String> {
        patterns(include_str!(
            "../../../frontend/src/routes/dbt/DbtRoutes.tsx"
        ))
    }

    fn hits(table: &[String], rest: &str) -> bool {
        let got: Vec<&str> = rest.split('/').collect();
        table.iter().any(|p| {
            let want: Vec<&str> = p.split('/').collect();
            p != "*"
                && want.len() == got.len()
                && want
                    .iter()
                    .zip(&got)
                    .all(|(w, g)| w.starts_with(':') || w == g)
        })
    }

    /// `/pipelines/<slug>/<rest>` against the new table, `/explore/<slug>/dbt/<rest>` against the legacy one.
    fn matches(href: &str) -> bool {
        if let Some((_, rest)) = href
            .strip_prefix("/pipelines/")
            .and_then(|r| r.split_once('/'))
        {
            return hits(&routes(), rest);
        }
        match href
            .strip_prefix("/explore/")
            .and_then(|r| r.split_once("/dbt/"))
        {
            Some((_, rest)) => hits(&legacy_routes(), rest),
            None => false,
        }
    }

    #[test]
    fn every_href_hits_a_route_of_the_frontend() {
        let (p, x) = (Uuid::from_u128(7), Uuid::from_u128(8));
        for h in [
            deployment_href("acme", p, x),
            run_href("acme", p, x),
            change_request_href("acme", p, 12),
            project_href("acme", p),
        ] {
            assert!(
                matches(&h),
                "{h} is not a route of PipelinesRoutes.tsx: {:?}",
                routes()
            );
        }
        // The check can fail: paths the tables do not have.
        assert!(!matches(&format!("/ws/acme/dbt/{p}/changes/1")));
        assert!(!matches(&format!("/explore/acme/dbt/{p}/changes/1")));
        assert!(!matches(&format!("/pipelines/acme/{p}/changes/1")));
        assert!(!matches("/pipelines/acme"));
        // The old project and run shapes are not routes of the new area (the legacy table has them).
        assert!(!matches(&format!("/pipelines/acme/{p}/runs/{x}")));
        assert!(!matches(&format!("/pipelines/acme/{p}")));
        assert!(matches(&format!("/explore/acme/dbt/{p}/runs/{x}")));
        assert!(matches(&format!("/explore/acme/dbt/changes/{p}/1")));
    }
}

fn domain(e: DbtHttpError) -> ApiError<DbtHttpError> {
    ApiError::Domain(e)
}

/// One audit line a change produced; the handler emits it with the caller as the actor.
#[derive(Debug, Clone)]
pub struct AuditNote {
    pub action: &'static str,
    pub resource_type: &'static str,
    pub id: Uuid,
    pub detail: Value,
}

pub(crate) fn note(action: &'static str, id: Uuid, detail: Value) -> AuditNote {
    let resource_type = if action.starts_with("dbt_release") {
        "dbt_release"
    } else if action.starts_with("dbt_environment") {
        "dbt_environment"
    } else {
        "dbt_deployment"
    };
    AuditNote {
        action,
        resource_type,
        id,
        detail,
    }
}

/// Points `key` (a published view) at `schema` in `views` and keeps `release_schema_refs` in
/// step with the change: the new schema gets a row and a count, the old one gives one back.
async fn publish_view_in(
    tx: &mut Tx<'_>,
    release: Uuid,
    env: Uuid,
    views: &mut Value,
    key: &str,
    schema: &str,
) -> DbtResult<()> {
    let old = views.get(key).and_then(Value::as_str).map(str::to_string);
    if old.as_deref() == Some(schema) {
        return Ok(());
    }
    sqlx::query(
        "INSERT INTO dbt.release_schema_refs (release_id, environment_id, schema_name) \
         VALUES ($1, $2, $3) ON CONFLICT DO NOTHING",
    )
    .bind(release)
    .bind(env)
    .bind(schema)
    .execute(&mut **tx)
    .await
    .map_err(internal)?;
    if let Some(old) = old {
        sqlx::query(
            "UPDATE dbt.release_schema_refs SET \
             published_view_count = GREATEST(published_view_count - 1, 0) \
             WHERE environment_id = $1 AND schema_name = $2 AND dropped_at IS NULL",
        )
        .bind(env)
        .bind(old)
        .execute(&mut **tx)
        .await
        .map_err(internal)?;
    }
    sqlx::query(
        "UPDATE dbt.release_schema_refs SET published_view_count = published_view_count + 1 \
         WHERE environment_id = $1 AND schema_name = $2 AND dropped_at IS NULL",
    )
    .bind(env)
    .bind(schema)
    .execute(&mut **tx)
    .await
    .map_err(internal)?;
    views[key] = Value::String(schema.to_string());
    Ok(())
}

pub const MAX_APPROVALS: i32 = 3;
pub const MAX_WAIT_MINUTES: i32 = 7 * 24 * 60;
pub const MAX_FREEZE_WINDOWS: usize = 10;
pub const MAX_FREEZE_MINUTES: i32 = 31 * 24 * 60;

/// Names of the environment a new one follows by default, in the `dev → staging → prod` order:
/// `staging` follows `dev`. Anything else has no default source (production is manual anyway).
pub fn default_source_names(name: &str) -> &'static [&'static str] {
    match name.to_ascii_lowercase().as_str() {
        "staging" | "stage" => &["dev", "development"],
        _ => &[],
    }
}

/// The policy a new environment starts with: production needs one approval from someone other
/// than the requester; every other environment follows its source environment without approval
/// (`source_env` is filled in by the caller when a fitting environment exists; with none, `auto`
/// does nothing).
pub fn default_policy(name: &str, production: bool) -> DbtPromotionPolicy {
    let prod = production || matches!(name.to_ascii_lowercase().as_str(), "prod" | "production");
    DbtPromotionPolicy {
        mode: if prod {
            DbtPromotionMode::Manual
        } else {
            DbtPromotionMode::Auto
        },
        source_env: None,
        required_approvals: i32::from(prod),
        allow_self_approval: false,
        wait_minutes: 0,
        freeze_windows: Vec::new(),
    }
}

/// Shape checks of a policy the caller sets (400). `allow_self_approval` cannot be switched on
/// through the API.
pub fn validate_policy(p: &DbtPromotionPolicy) -> Result<(), Error> {
    use chrono::TimeZone;
    if p.allow_self_approval {
        return Err(Error::InvalidInput(
            "allow_self_approval cannot be enabled".into(),
        ));
    }
    if !(0..=MAX_APPROVALS).contains(&p.required_approvals) {
        return Err(Error::InvalidInput(format!(
            "required_approvals must be between 0 and {MAX_APPROVALS}"
        )));
    }
    if !(0..=MAX_WAIT_MINUTES).contains(&p.wait_minutes) {
        return Err(Error::InvalidInput(format!(
            "wait_minutes must be between 0 and {MAX_WAIT_MINUTES}"
        )));
    }
    if p.mode == DbtPromotionMode::Auto && p.required_approvals > 0 && p.source_env.is_none() {
        // allowed: the deployment is requested by the source and waits for approvals
    }
    if p.freeze_windows.len() > MAX_FREEZE_WINDOWS {
        return Err(Error::InvalidInput(format!(
            "at most {MAX_FREEZE_WINDOWS} freeze windows"
        )));
    }
    for w in &p.freeze_windows {
        if !(1..=MAX_FREEZE_MINUTES).contains(&w.duration_minutes) {
            return Err(Error::InvalidInput(format!(
                "freeze window duration_minutes must be between 1 and {MAX_FREEZE_MINUTES}"
            )));
        }
        if chrono_tz::Tz::from_str(&w.tz).is_err() {
            return Err(Error::InvalidInput(format!(
                "freeze window tz `{}` is not a time zone",
                w.tz
            )));
        }
        let c = croner::Cron::from_str(w.cron.trim()).map_err(|_| {
            Error::InvalidInput(format!("freeze window cron `{}` is not valid", w.cron))
        })?;
        // A schedule that never fires is a mistake, not a window.
        let tz = chrono_tz::Tz::from_str(&w.tz).expect("checked");
        let now = tz.from_utc_datetime(&Utc::now().naive_utc());
        if c.find_next_occurrence(&now, false).is_err() {
            return Err(Error::InvalidInput(format!(
                "freeze window cron `{}` never fires",
                w.cron
            )));
        }
    }
    Ok(())
}

/// Whether `now` falls inside one of the policy's freeze windows: a window opens at each cron
/// occurrence and lasts `duration_minutes`.
pub fn in_freeze(p: &DbtPromotionPolicy, now: DateTime<Utc>) -> bool {
    use chrono::TimeZone;
    for w in &p.freeze_windows {
        let (Ok(tz), Ok(c)) = (
            chrono_tz::Tz::from_str(&w.tz),
            croner::Cron::from_str(w.cron.trim()),
        ) else {
            continue;
        };
        let start = now - Duration::minutes(i64::from(w.duration_minutes));
        let start = tz.from_utc_datetime(&start.naive_utc());
        if let Ok(next) = c.find_next_occurrence(&start, false) {
            if next.with_timezone(&Utc) <= now {
                return true;
            }
        }
    }
    false
}

pub(crate) fn parse_policy(v: Value) -> DbtPromotionPolicy {
    serde_json::from_value(v).unwrap_or_else(|_| default_policy("", false))
}

fn kind_str(k: DbtDeploymentKind) -> &'static str {
    match k {
        DbtDeploymentKind::Promote => "promote",
        DbtDeploymentKind::Rollback => "rollback",
        DbtDeploymentKind::Redeploy => "redeploy",
    }
}

fn status_str(s: DbtDeploymentStatus) -> &'static str {
    match s {
        DbtDeploymentStatus::PendingApproval => "pending_approval",
        DbtDeploymentStatus::Approved => "approved",
        DbtDeploymentStatus::Deploying => "deploying",
        DbtDeploymentStatus::Active => "active",
        DbtDeploymentStatus::Failed => "failed",
        DbtDeploymentStatus::Rejected => "rejected",
        DbtDeploymentStatus::Cancelled => "cancelled",
        DbtDeploymentStatus::Superseded => "superseded",
    }
}

fn status_of(s: &str) -> DbtDeploymentStatus {
    match s {
        "approved" => DbtDeploymentStatus::Approved,
        "deploying" => DbtDeploymentStatus::Deploying,
        "active" => DbtDeploymentStatus::Active,
        "failed" => DbtDeploymentStatus::Failed,
        "rejected" => DbtDeploymentStatus::Rejected,
        "cancelled" => DbtDeploymentStatus::Cancelled,
        "superseded" => DbtDeploymentStatus::Superseded,
        _ => DbtDeploymentStatus::PendingApproval,
    }
}

// ── rows ────────────────────────────────────────────────────────────────────

#[derive(FromRow)]
struct ReleaseRow {
    id: Uuid,
    number: i32,
    sha: String,
    dbt_version: String,
    image_digest: Option<String>,
    manifest_artifact_id: Option<Uuid>,
    change_requests: Vec<i32>,
    changelog: Value,
    source: String,
    created_by: Option<Uuid>,
    created_at: DateTime<Utc>,
    running_in: Value,
}

impl From<ReleaseRow> for DbtReleaseDto {
    fn from(r: ReleaseRow) -> Self {
        DbtReleaseDto {
            id: r.id,
            number: r.number,
            label: format!("r{}", r.number),
            sha: r.sha,
            created_at: r.created_at,
            created_by: r.created_by,
            dbt_version: r.dbt_version,
            image_digest: r.image_digest,
            manifest_artifact_id: r.manifest_artifact_id,
            change_requests: r.change_requests,
            running_in: serde_json::from_value(r.running_in).unwrap_or_default(),
            source: if r.source == "ci" {
                DbtReleaseSource::Ci
            } else {
                DbtReleaseSource::Manual
            },
        }
    }
}

macro_rules! release_select {
    () => {
        "SELECT r.id, r.number, r.sha, r.dbt_version, r.image_digest, r.manifest_artifact_id, \
         r.change_requests, r.changelog, r.source, r.created_by, r.created_at, \
         (SELECT COALESCE(jsonb_agg(jsonb_build_object('environment_id', e.id, 'name', e.name) \
            ORDER BY e.name), '[]'::jsonb) FROM dbt.environments e WHERE e.release_id = r.id) \
            AS running_in \
         FROM dbt.releases r JOIN dbt.projects p ON p.id = r.project_id"
    };
}

#[derive(FromRow)]
struct DeploymentRow {
    id: Uuid,
    environment_id: Uuid,
    release_id: Uuid,
    from_release_id: Option<Uuid>,
    kind: String,
    status: String,
    note: Option<String>,
    required_approvals: i32,
    requested_by: Option<Uuid>,
    requested_at: DateTime<Utc>,
    started_at: Option<DateTime<Utc>>,
    finished_at: Option<DateTime<Utc>>,
    error: Option<String>,
    updated_at: DateTime<Utc>,
    activate_at: Option<DateTime<Utc>>,
    requested_by_name: Option<String>,
    cancelled_by: Option<Uuid>,
    cancelled_by_name: Option<String>,
    cancel_reason: Option<String>,
    superseded_at: Option<DateTime<Utc>>,
    /// Lower-cased author of the release's commit, and the environment's policy: what the
    /// approval rules read.
    commit_author: Option<String>,
    policy: Value,
    phase: Option<String>,
    failed_phase: Option<String>,
    run_id: Option<Uuid>,
    wap: Value,
    release_number: i32,
}

fn phase_of(s: Option<&str>) -> Option<DbtDeploymentPhase> {
    Some(match s? {
        "granting" => DbtDeploymentPhase::Granting,
        "writing" => DbtDeploymentPhase::Writing,
        "auditing" => DbtDeploymentPhase::Auditing,
        "publishing" => DbtDeploymentPhase::Publishing,
        "gc" => DbtDeploymentPhase::Gc,
        _ => return None,
    })
}

macro_rules! deployment_select {
    () => {
        "SELECT d.id, d.environment_id, d.release_id, d.from_release_id, d.kind, d.status, \
         d.note, d.required_approvals, d.requested_by, d.requested_at, d.started_at, \
         d.finished_at, d.error, d.updated_at, d.activate_at, d.cancelled_by, d.cancel_reason, \
         d.superseded_at, \
         COALESCE(NULLIF(ru.name, ''), ru.email::text) AS requested_by_name, \
         COALESCE(NULLIF(cu.name, ''), cu.email::text) AS cancelled_by_name, \
         lower(r.commit_author) AS commit_author, e.promotion_policy AS policy, \
         d.phase, d.failed_phase, d.run_id, d.wap, r.number AS release_number \
         FROM dbt.deployments d JOIN dbt.projects p ON p.id = d.project_id \
         JOIN dbt.releases r ON r.id = d.release_id \
         JOIN dbt.environments e ON e.id = d.environment_id \
         LEFT JOIN users ru ON ru.id = d.requested_by \
         LEFT JOIN users cu ON cu.id = d.cancelled_by"
    };
}

/// The caller of a read: what the rules for approving, rejecting and cancelling need to know.
#[derive(Debug, Clone, Copy)]
pub struct Viewer {
    pub user: Uuid,
    /// Holds `dbt:deploy`.
    pub deploy: bool,
    /// Holds `dbt:policy:manage`.
    pub manage: bool,
}

/// Why `user` may not approve or reject a deployment (they would be judging their own work).
pub(crate) fn self_approval(
    policy: &DbtPromotionPolicy,
    requested_by: Option<Uuid>,
    commit_author: Option<&str>,
    user: Uuid,
    email: Option<&str>,
) -> Option<DbtHttpError> {
    if policy.allow_self_approval {
        return None;
    }
    if requested_by == Some(user) {
        return Some(DbtHttpError::SelfApproval);
    }
    match (commit_author, email) {
        (Some(a), Some(e)) if a.eq_ignore_ascii_case(e) => Some(DbtHttpError::SelfApprovalAuthor),
        _ => None,
    }
}

impl DeploymentRow {
    fn viewer_can(&self, v: Viewer, email: Option<&str>, decided: bool) -> DbtDeploymentViewerCan {
        let pending = self.status == "pending_approval";
        let eligible = pending
            && v.deploy
            && self_approval(
                &parse_policy(self.policy.clone()),
                self.requested_by,
                self.commit_author.as_deref(),
                v.user,
                email,
            )
            .is_none();
        let open = pending || self.status == "approved";
        DbtDeploymentViewerCan {
            approve: eligible && !decided,
            reject: eligible,
            cancel: open && ((v.deploy && self.requested_by == Some(v.user)) || v.manage),
        }
    }

    fn dto(&self, viewer_can: DbtDeploymentViewerCan) -> DbtDeploymentDto {
        let status = status_of(&self.status);
        DbtDeploymentDto {
            id: self.id,
            environment_id: self.environment_id,
            release_id: self.release_id,
            from_release_id: self.from_release_id,
            kind: match self.kind.as_str() {
                "rollback" => DbtDeploymentKind::Rollback,
                "redeploy" => DbtDeploymentKind::Redeploy,
                _ => DbtDeploymentKind::Promote,
            },
            status,
            note: self.note.clone(),
            required_approvals: self.required_approvals,
            requested_by: self.requested_by.map(|id| DbtUserRef {
                id,
                display_name: self.requested_by_name.clone().unwrap_or_default(),
            }),
            activates_at: self
                .activate_at
                .filter(|_| status == DbtDeploymentStatus::Approved),
            viewer_can,
            updated_at: self.updated_at,
            phase: phase_of(self.phase.as_deref()),
            failed_phase: phase_of(self.failed_phase.as_deref()),
            run_id: self.run_id,
            wap: crate::wap_deploy::wap_dto(&self.wap, self.release_number),
        }
    }

    fn phases(&self) -> Vec<DbtDeploymentPhaseEvent> {
        crate::wap_deploy::phase_events(&self.wap)
    }
}

pub(crate) struct EnvLite {
    pub(crate) id: Uuid,
    pub(crate) name: String,
    pub(crate) release_id: Option<Uuid>,
    pub(crate) policy: DbtPromotionPolicy,
    pub(crate) production: bool,
}

/// What a state change ended in: the deployment and the audit lines it produced.
pub struct Outcome {
    pub deployment: Uuid,
    pub notes: Vec<AuditNote>,
}

/// A deployment the policy makes ready to go live now.
pub(crate) struct Ready {
    pub(crate) deployment: Uuid,
}

pub struct NewRelease {
    pub sha: String,
    pub commit_author: Option<String>,
    pub dbt_version: String,
    pub image_digest: Option<String>,
    pub change_requests: Vec<i32>,
    pub changelog: Vec<DbtChangelogEntry>,
    /// `pipelines/*.yml` at `sha`, read and checked; stamped into the release.
    pub pipelines: Vec<crate::pipeline_store::Prepared>,
    /// The commit and all its ancestors, compared with the merged pull requests.
    pub history: crate::delivery::graph::History,
}

/// (user, display name, decision, reason, when)
type ApprovalRow = (Uuid, String, String, Option<String>, DateTime<Utc>);

/// `row`s as `viewer` sees them.
async fn dtos_for(
    db: &Db,
    rows: &[DeploymentRow],
    viewer: Viewer,
) -> DbtResult<Vec<DbtDeploymentDto>> {
    let email: Option<String> =
        sqlx::query_scalar("SELECT lower(email::text) FROM users WHERE id = $1")
            .bind(viewer.user)
            .fetch_optional(&db.pool)
            .await
            .map_err(internal)?;
    let ids: Vec<Uuid> = rows.iter().map(|r| r.id).collect();
    let decided: Vec<Uuid> = sqlx::query_scalar(
        "SELECT deployment_id FROM dbt.deployment_approvals \
         WHERE user_id = $1 AND deployment_id = ANY($2)",
    )
    .bind(viewer.user)
    .bind(&ids)
    .fetch_all(&db.pool)
    .await
    .map_err(internal)?;
    Ok(rows
        .iter()
        .map(|r| r.dto(r.viewer_can(viewer, email.as_deref(), decided.contains(&r.id))))
        .collect())
}

#[derive(Clone)]
pub struct ReleaseRepo {
    db: Db,
}

impl ReleaseRepo {
    pub fn new(db: Db) -> Self {
        Self { db }
    }

    // ── releases ────────────────────────────────────────────────────────────

    /// The sha of the project's newest release, where the next changelog starts.
    pub async fn latest_sha(&self, ws: Uuid, project: Uuid) -> DbtResult<Option<String>> {
        sqlx::query_scalar(
            "SELECT r.sha FROM dbt.releases r JOIN dbt.projects p ON p.id = r.project_id \
             WHERE p.workspace_id = $1 AND p.id = $2 ORDER BY r.number DESC LIMIT 1",
        )
        .bind(ws)
        .bind(project)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)
    }

    pub async fn create_release(
        &self,
        ws: Uuid,
        project: Uuid,
        by: Uuid,
        n: &NewRelease,
    ) -> DbtResult<(DbtReleaseDto, AuditNote)> {
        let mut tx = self.db.pool.begin().await.map_err(internal)?;
        lock_project(&mut tx, ws, project).await?;
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM dbt.releases WHERE project_id = $1 AND sha = $2)",
        )
        .bind(project)
        .bind(&n.sha)
        .fetch_one(&mut *tx)
        .await
        .map_err(internal)?;
        if exists {
            return Err(domain(DbtHttpError::ReleaseExists));
        }
        let id: Uuid = sqlx::query_scalar(
            "INSERT INTO dbt.releases (project_id, number, sha, commit_author, dbt_version, \
             image_digest, change_requests, changelog, source, created_by, out_of_process) \
             VALUES ($1, (SELECT COALESCE(max(number), 0) + 1 FROM dbt.releases WHERE project_id = $1), \
             $2, $3, $4, $5, $6, $7, 'manual', $8, \
             NOT EXISTS (SELECT 1 FROM dbt.change_requests m WHERE m.project_id = $1 \
                           AND m.merged_sha = $2 AND m.merge_state = 'merged')) \
             RETURNING id",
        )
        .bind(project)
        .bind(&n.sha)
        .bind(&n.commit_author)
        .bind(&n.dbt_version)
        .bind(&n.image_digest)
        .bind(&n.change_requests)
        .bind(serde_json::to_value(&n.changelog).unwrap_or_else(|_| json!([])))
        .bind(by)
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| match &e {
            sqlx::Error::Database(d) if d.is_unique_violation() => {
                domain(DbtHttpError::ReleaseExists)
            }
            _ => internal(e),
        })?;
        crate::pipeline_store::insert(&mut tx, id, project, &n.pipelines).await?;
        // Under the project lock taken above: a merge recorded before is seen here, a later one
        // marks this release. In a savepoint, because this never stops a release: without the
        // row the worker reads the repository again.
        let mut save = sqlx::Acquire::begin(&mut *tx).await.map_err(internal)?;
        match crate::delivery::contents::store_new(&mut save, project, id, &n.history).await {
            Ok(()) => save.commit().await.map_err(internal)?,
            Err(e) => {
                tracing::warn!(error = %e, release = %id, "what the release contains was not stored");
                save.rollback().await.map_err(internal)?;
            }
        }
        let dto = release_in(&mut tx, ws, project, id).await?;
        // A commit no change request merged through the gate (pushed straight to the branch, or
        // merged on the host): allowed, flagged, and the deploy gate warns (contract P4.2 Q14).
        let out_of_process: bool =
            sqlx::query_scalar("SELECT out_of_process FROM dbt.releases WHERE id = $1")
                .bind(id)
                .fetch_one(&mut *tx)
                .await
                .map_err(internal)?;
        tx.commit().await.map_err(internal)?;
        let ev = note(
            "dbt_release:create",
            id,
            json!({"project_id": project, "number": dto.number, "sha": dto.sha,
                   "out_of_process": out_of_process}),
        );
        Ok((dto, ev))
    }

    pub async fn get_release(
        &self,
        ws: Uuid,
        project: Uuid,
        id: Uuid,
    ) -> DbtResult<DbtReleaseDetailDto> {
        let row: Option<ReleaseRow> = sqlx::query_as(concat!(
            release_select!(),
            " WHERE p.workspace_id = $1 AND p.id = $2 AND r.id = $3"
        ))
        .bind(ws)
        .bind(project)
        .bind(id)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)?;
        let row = row.ok_or_else(|| core(Error::NotFound("dbt release".into())))?;
        let changelog = serde_json::from_value(row.changelog.clone()).unwrap_or_default();
        Ok(DbtReleaseDetailDto {
            release: row.into(),
            changelog,
        })
    }

    /// Newest first; the cursor is the last number of the previous page.
    pub async fn list_releases(
        &self,
        ws: Uuid,
        project: Uuid,
        limit: i64,
        cursor: Option<i32>,
    ) -> DbtResult<DbtReleasePage> {
        let mut rows: Vec<ReleaseRow> = sqlx::query_as(concat!(
            release_select!(),
            " WHERE p.workspace_id = $1 AND p.id = $2 AND ($3::int IS NULL OR r.number < $3) \
             ORDER BY r.number DESC LIMIT $4"
        ))
        .bind(ws)
        .bind(project)
        .bind(cursor)
        .bind(limit + 1)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)?;
        let more = rows.len() as i64 > limit;
        rows.truncate(limit as usize);
        let next_cursor = more
            .then(|| rows.last().map(|r| r.number.to_string()))
            .flatten();
        Ok(DbtReleasePage {
            items: rows.into_iter().map(Into::into).collect(),
            next_cursor,
        })
    }

    // ── promotion policy ────────────────────────────────────────────────────

    /// Replaces the policy of an environment. A policy that follows a source environment which
    /// already runs a release requests that release for this environment right away.
    pub async fn update_policy(
        &self,
        ws: Uuid,
        project: Uuid,
        env: Uuid,
        p: &DbtPromotionPolicy,
    ) -> DbtResult<Vec<AuditNote>> {
        validate_policy(p).map_err(core)?;
        let mut tx = self.db.pool.begin().await.map_err(internal)?;
        lock_project(&mut tx, ws, project).await?;
        let cur = env_lite(&mut tx, project, env).await?;
        if let Some(src) = p.source_env {
            if src == env {
                return Err(core(Error::InvalidInput(
                    "source_env cannot be the environment itself".into(),
                )));
            }
            let ok: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM dbt.environments WHERE id = $1 AND project_id = $2)",
            )
            .bind(src)
            .bind(project)
            .fetch_one(&mut *tx)
            .await
            .map_err(internal)?;
            if !ok {
                return Err(core(Error::InvalidInput(
                    "source_env is not an environment of this project".into(),
                )));
            }
        }
        sqlx::query(
            "UPDATE dbt.environments SET promotion_policy = $3, updated_at = now() \
             WHERE id = $1 AND project_id = $2",
        )
        .bind(env)
        .bind(project)
        .bind(serde_json::to_value(p).map_err(|e| core(Error::Internal(e.into())))?)
        .execute(&mut *tx)
        .await
        .map_err(internal)?;
        let mut notes = vec![note(
            "dbt_environment:policy_update",
            env,
            json!({
                "project_id": project,
                "environment": cur.name,
                "from": serde_json::to_value(&cur.policy).unwrap_or_default(),
                "to": serde_json::to_value(p).unwrap_or_default(),
            }),
        )];
        crate::wap_schedule::store::on_policy_change(
            &mut tx,
            project,
            env,
            p.required_approvals,
            &mut notes,
        )
        .await?;
        // Catch up with the source environment.
        if p.mode == DbtPromotionMode::Auto {
            if let Some(src) = p.source_env {
                let src_release: Option<Uuid> = sqlx::query_scalar(
                    "SELECT release_id FROM dbt.environments WHERE id = $1 AND project_id = $2",
                )
                .bind(src)
                .bind(project)
                .fetch_one(&mut *tx)
                .await
                .map_err(internal)?;
                if let Some(rel) = src_release.filter(|r| Some(*r) != cur.release_id) {
                    let mut stack = Vec::new();
                    auto_request(&mut tx, project, env, rel, &mut stack, &mut notes).await?;
                    drain(&mut tx, project, stack, &mut notes).await?;
                }
            }
        }
        tx.commit().await.map_err(internal)?;
        Ok(notes)
    }

    // ── deployments ─────────────────────────────────────────────────────────

    /// `wap_unsupported_engine` when the project's engine is StarRocks: it cannot move a table
    /// into another database, so the adoption and the release schemas cannot work.
    async fn refuse_unsupported_wap_engine(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        project: Uuid,
    ) -> DbtResult<()> {
        let engine: Option<String> = sqlx::query_scalar(
            "SELECT d.engine FROM dbt.projects p \
               JOIN query.databases d ON d.id = p.engine_database_id WHERE p.id = $1",
        )
        .bind(project)
        .fetch_optional(&mut **tx)
        .await
        .map_err(internal)?;
        if engine
            .is_some_and(|e| crate::engine::Adapter::of(&e) == crate::engine::Adapter::StarRocks)
        {
            return Err(domain(DbtHttpError::WapUnsupportedEngine));
        }
        Ok(())
    }

    /// Turns write-audit-publish on or off for an environment. `None` when nothing changed.
    pub async fn set_wap(
        &self,
        ws: Uuid,
        project: Uuid,
        env: Uuid,
        enabled: bool,
    ) -> DbtResult<Vec<AuditNote>> {
        let mut tx = self.db.pool.begin().await.map_err(internal)?;
        lock_project(&mut tx, ws, project).await?;
        // Same lock order as record_adoption and delete_environment: every deployment row
        // before the environment row.
        let _deployment_locks: Vec<Uuid> = sqlx::query_scalar(
            "SELECT id FROM dbt.deployments WHERE environment_id = $1 ORDER BY id FOR UPDATE",
        )
        .bind(env)
        .fetch_all(&mut *tx)
        .await
        .map_err(internal)?;
        let cur = env_lite(&mut tx, project, env).await?;
        if enabled {
            self.refuse_unsupported_wap_engine(&mut tx, project).await?;
            // The Iceberg catalog name must be the same on every engine: a catalog the engine
            // knows under another name would make the published views unreadable there.
            let attached: Vec<String> = sqlx::query_scalar(
                "SELECT c.name FROM dbt.projects p \
                   JOIN query.databases d ON d.id = p.engine_database_id \
                   JOIN registry.engine_catalog_attachments a ON a.engine_id = d.engine_id \
                   JOIN registry.catalogs c ON c.id = a.catalog_id \
                  WHERE p.id = $1",
            )
            .bind(project)
            .fetch_all(&mut *tx)
            .await
            .map_err(internal)?;
            let catalog: String =
                sqlx::query_scalar("SELECT target_catalog FROM dbt.environments WHERE id = $1")
                    .bind(env)
                    .fetch_one(&mut *tx)
                    .await
                    .map_err(internal)?;
            // Fail closed: an engine that reports no attachment at all proves nothing.
            if !attached.contains(&catalog) {
                return Err(domain(DbtHttpError::WapCatalogMismatch));
            }
            // The build supplies its own `generate_schema_name`: a project's own override of it
            // (in the latest release's manifest) cannot be combined with that. A project with no
            // manifest yet is checked again by the build, from the manifest it compiles.
            let manifest: Option<Vec<u8>> = sqlx::query_scalar(
                "SELECT m.content FROM dbt.release_manifests m \
                  WHERE m.project_id = $1 ORDER BY m.created_at DESC LIMIT 1",
            )
            .bind(project)
            .fetch_optional(&mut *tx)
            .await
            .map_err(internal)?;
            if manifest
                .as_deref()
                .is_some_and(|m| crate::wap_deploy::manifest_macro_conflict(m).is_some())
            {
                return Err(domain(DbtHttpError::WapMacroConflict));
            }
        }
        let was: Value = sqlx::query_scalar(
            "SELECT wap FROM dbt.environments WHERE id = $1 AND project_id = $2 FOR UPDATE",
        )
        .bind(env)
        .bind(project)
        .fetch_one(&mut *tx)
        .await
        .map_err(internal)?;
        let before = crate::wap::wap_state(&was);
        if before.enabled == enabled {
            return Ok(Vec::new());
        }
        // A build that is already writing the published schema would go on doing so, unaudited.
        if enabled {
            let running: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM dbt.job_runs r \
                   JOIN dbt.job_run_steps s ON s.run_id = r.id \
                  WHERE r.environment_id = $1 AND r.status = 'running' \
                    AND (s.step_type IN ('dbt.build','dbt.run','dbt.seed','dbt.snapshot','dbt.run_operation') \
                         OR lower(split_part(btrim(s.command), ' ', 1)) \
                            IN ('build','run','seed','snapshot','run-operation')))",
            )
            .bind(env)
            .fetch_one(&mut *tx)
            .await
            .map_err(internal)?;
            if running {
                return Err(domain(DbtHttpError::WapBuildRunning));
            }
        }
        sqlx::query(
            "UPDATE dbt.environments SET wap = jsonb_set(wap, '{enabled}', to_jsonb($3::bool)), \
             updated_at = now() WHERE id = $1 AND project_id = $2",
        )
        .bind(env)
        .bind(project)
        .bind(enabled)
        .execute(&mut *tx)
        .await
        .map_err(
            |e| match e.as_database_error().and_then(|d| d.constraint()) {
                Some("environments_airflow_safe_publish") => {
                    domain(DbtHttpError::AirflowEnvironmentMapped)
                }
                _ => internal(e),
            },
        )?;
        let stopped: Vec<(Uuid, String)> = if enabled {
            let jobs: Vec<(Uuid, String, Vec<String>)> = sqlx::query_as(
                "SELECT id, name, steps FROM dbt.jobs WHERE environment_id = $1 AND enabled \
                 ORDER BY name",
            )
            .bind(env)
            .fetch_all(&mut *tx)
            .await
            .map_err(internal)?;
            jobs.into_iter()
                .filter(|(_, _, steps)| crate::wap::steps_build_models(steps))
                .map(|(id, name, _)| (id, name))
                .collect()
        } else {
            Vec::new()
        };
        let mut notes = Vec::new();
        if !enabled {
            // A redeploy builds only through write-audit-publish: one that is still waiting
            // (for approval or its delay) must not later activate as a plain pin.
            let pending: Vec<Uuid> = sqlx::query_scalar(
                "SELECT id FROM dbt.deployments WHERE environment_id = $1 AND project_id = $2 \
                   AND kind = 'redeploy' AND status IN ('pending_approval','approved') \
                 FOR UPDATE",
            )
            .bind(env)
            .bind(project)
            .fetch_all(&mut *tx)
            .await
            .map_err(internal)?;
            for dep in pending {
                sqlx::query(
                    "UPDATE dbt.deployments SET status = 'cancelled', finished_at = now(), \
                     updated_at = now(), activate_at = NULL, \
                     cancel_reason = 'Cancelled: safe publish was switched off' WHERE id = $1",
                )
                .bind(dep)
                .execute(&mut *tx)
                .await
                .map_err(internal)?;
                notes.push(note(
                    "dbt_deployment:cancel",
                    dep,
                    json!({"project_id": project, "environment_id": env,
                           "reason": "Cancelled: safe publish was switched off"}),
                ));
            }
        }
        tx.commit().await.map_err(internal)?;
        notes.push(note(
            "dbt_environment:wap",
            env,
            json!({"project_id": project, "environment": cur.name,
                   "from": before.enabled, "to": enabled, "adopted": before.adopted,
                   "stopped_jobs": stopped.iter().map(|(id, name)| json!({"id": id, "name": name})).collect::<Vec<_>>()}),
        ));
        Ok(notes)
    }

    pub async fn create_deployment(
        &self,
        ws: Uuid,
        project: Uuid,
        env: Uuid,
        by: Uuid,
        req: &DbtCreateDeploymentRequest,
    ) -> DbtResult<Outcome> {
        if req.kind == DbtDeploymentKind::Redeploy {
            return Err(core(Error::InvalidInput(
                "a redeploy runs the environment's current release: POST .../redeploy".into(),
            )));
        }
        let mut tx = self.db.pool.begin().await.map_err(internal)?;
        lock_project(&mut tx, ws, project).await?;
        let cur = env_lite(&mut tx, project, env).await?;
        let wap: Value = sqlx::query_scalar("SELECT wap FROM dbt.environments WHERE id = $1")
            .bind(env)
            .fetch_one(&mut *tx)
            .await
            .map_err(internal)?;
        // Before any grant or rename: an environment switched on before the engine changed (or
        // already `adopted`) is refused too.
        if crate::wap::wap_state(&wap).enabled {
            self.refuse_unsupported_wap_engine(&mut tx, project).await?;
        }
        if crate::wap::needs_adoption_confirmation(crate::wap::wap_state(&wap), req.confirm_adopt) {
            return Err(domain(DbtHttpError::WapAdoptionRequired));
        }
        // Rolling back to the current release takes a rerun back: the views it replaced.
        if req.kind == DbtDeploymentKind::Rollback && crate::wap::wap_state(&wap).enabled {
            // A rollback republishes the schemas the release's latest published state points
            // at: only those having been collected makes the rollback impossible. Another
            // build schema of the same release (a rerun's, later superseded) may be gone.
            let gone: bool = sqlx::query_scalar(
                "WITH latest AS ( \
                   SELECT CASE WHEN e.release_id = $1 THEN \
                     (SELECT wap->'views_before' FROM dbt.deployments \
                       WHERE environment_id = $2 AND status = 'active' AND kind = 'redeploy') \
                   ELSE \
                     (SELECT wap->'views_after' FROM dbt.deployments \
                       WHERE environment_id = $2 AND release_id = $1 \
                         AND status IN ('active','superseded') AND wap ? 'views_after' \
                       ORDER BY requested_at DESC, id DESC LIMIT 1) \
                   END AS v FROM dbt.environments e WHERE e.id = $2 \
                 ) \
                 SELECT EXISTS ( \
                   SELECT 1 FROM latest, jsonb_each_text(latest.v) kv \
                     JOIN dbt.release_schema_refs r \
                       ON r.environment_id = $2 AND r.release_id = $1 \
                      AND r.schema_name = kv.value AND r.dropped_at IS NOT NULL)",
            )
            .bind(req.release_id)
            .bind(env)
            .fetch_one(&mut *tx)
            .await
            .map_err(internal)?;
            if gone {
                return Err(domain(DbtHttpError::ReleaseDataGone));
            }
        }
        // The server counts the partitions; the client's number is never trusted.
        let partitions = crate::deploy_gate::count_partitions(
            req.backfill_partitions,
            req.backfill.map(|b| (b.from, b.to)),
        )
        .map_err(|e| core(Error::InvalidInput(e.into())))?;
        let mut notes = Vec::new();
        let (dep, ready) = insert_request(
            &mut tx,
            project,
            &cur,
            req.release_id,
            req.kind,
            req.note.as_deref(),
            Some(by),
            partitions,
            false,
            &mut notes,
        )
        .await?;
        if let Some(r) = ready {
            let mut stack = Vec::new();
            activate(&mut tx, project, &r, &mut stack, &mut notes).await?;
            drain(&mut tx, project, stack, &mut notes).await?;
        }
        tx.commit().await.map_err(internal)?;
        Ok(Outcome {
            deployment: dep,
            notes,
        })
    }

    /// Runs the environment's current release again through write-audit-publish: a `redeploy`
    /// deployment for the same release that builds into a fresh `<schema>__r<number>_<build>`
    /// schema. Same permission, gate, approvals and phases as a promotion; one open deployment
    /// per environment as for any deployment.
    pub async fn create_redeploy(
        &self,
        ws: Uuid,
        project: Uuid,
        env: Uuid,
        by: Uuid,
        req: &DbtRedeployRequest,
    ) -> DbtResult<Outcome> {
        let mut tx = self.db.pool.begin().await.map_err(internal)?;
        lock_project(&mut tx, ws, project).await?;
        let cur = env_lite(&mut tx, project, env).await?;
        let wap: Value = sqlx::query_scalar("SELECT wap FROM dbt.environments WHERE id = $1")
            .bind(env)
            .fetch_one(&mut *tx)
            .await
            .map_err(internal)?;
        let state = crate::wap::wap_state(&wap);
        if !state.enabled {
            return Err(domain(DbtHttpError::WapNotEnabled));
        }
        let release = cur
            .release_id
            .ok_or_else(|| domain(DbtHttpError::WapNoCurrentRelease))?;
        self.refuse_unsupported_wap_engine(&mut tx, project).await?;
        if crate::wap::needs_adoption_confirmation(state, req.confirm_adopt) {
            return Err(domain(DbtHttpError::WapAdoptionRequired));
        }
        let mut notes = Vec::new();
        let (dep, ready) = insert_request(
            &mut tx,
            project,
            &cur,
            release,
            DbtDeploymentKind::Redeploy,
            req.note.as_deref(),
            Some(by),
            None,
            false,
            &mut notes,
        )
        .await?;
        if let Some(r) = ready {
            let mut stack = Vec::new();
            activate(&mut tx, project, &r, &mut stack, &mut notes).await?;
            drain(&mut tx, project, stack, &mut notes).await?;
        }
        tx.commit().await.map_err(internal)?;
        Ok(Outcome {
            deployment: dep,
            notes,
        })
    }

    /// The last step of a write-audit-publish deployment, once its views are published: records
    /// which release schema each published view points into (the reference ledger the GC reads),
    /// pins the release, and promotes onward like a plain activation.
    pub async fn finish_wap(
        &self,
        project: Uuid,
        deployment: Uuid,
        schemas: &[String],
        published: &[(String, String)],
    ) -> DbtResult<(Uuid, Vec<AuditNote>)> {
        let mut tx = self.db.pool.begin().await.map_err(internal)?;
        let (ws, env, release, kind, from): (Uuid, Uuid, Uuid, String, Option<Uuid>) =
            sqlx::query_as(
                "SELECT p.workspace_id, d.environment_id, d.release_id, d.kind, d.from_release_id \
             FROM dbt.deployments d \
             JOIN dbt.projects p ON p.id = d.project_id \
             WHERE d.id = $1 AND d.project_id = $2 AND d.status = 'deploying' FOR UPDATE OF d",
            )
            .bind(deployment)
            .bind(project)
            .fetch_one(&mut *tx)
            .await
            .map_err(internal)?;
        lock_project(&mut tx, ws, project).await?;
        let mut views: Value = sqlx::query_scalar(
            "SELECT COALESCE(wap->'views', '{}'::jsonb) FROM dbt.environments WHERE id = $1 FOR UPDATE",
        )
        .bind(env)
        .fetch_one(&mut *tx)
        .await
        .map_err(internal)?;
        for s in schemas {
            sqlx::query(
                "INSERT INTO dbt.release_schema_refs (release_id, environment_id, schema_name) \
                 VALUES ($1, $2, $3) ON CONFLICT DO NOTHING",
            )
            .bind(release)
            .bind(env)
            .bind(s)
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
        }
        for (key, schema) in published {
            publish_view_in(&mut tx, release, env, &mut views, key, schema).await?;
        }
        sqlx::query(
            "UPDATE dbt.environments SET wap = jsonb_set(wap, '{views}', $2) WHERE id = $1",
        )
        .bind(env)
        .bind(&views)
        .execute(&mut *tx)
        .await
        .map_err(internal)?;
        // What every published view pointed at once this deployment was live: a rollback to
        // this release republishes exactly this.
        sqlx::query(
            "UPDATE dbt.deployments SET wap = jsonb_set(wap, '{views_after}', $2) WHERE id = $1",
        )
        .bind(deployment)
        .bind(&views)
        .execute(&mut *tx)
        .await
        .map_err(internal)?;
        pin(&mut tx, env, release, deployment).await?;
        let mut notes = Vec::new();
        crate::wap_schedule::store::lapse_on_release_change(
            &mut tx, project, env, release, &mut notes,
        )
        .await?;
        notes.push(note(
            "dbt_deployment:activate",
            deployment,
            json!({"project_id": project, "environment_id": env, "release_id": release,
                   "wap": true}),
        ));
        // A rerun releases nothing new: environments that follow this one keep whatever
        // release they were on (a rollback of a follower must not be undone by a rerun).
        // Taking a rerun back (same release before and after) releases nothing new either.
        if kind != "redeploy" && from != Some(release) {
            drain(&mut tx, project, vec![env], &mut notes).await?;
        }
        tx.commit().await.map_err(internal)?;
        Ok((ws, notes))
    }

    /// Records one published view as soon as its view exists on the engine: the environment's
    /// view map and the reference ledger (so a failed publish or the sweeper never drops the
    /// schema a published view already points at).
    pub async fn record_published_view(
        &self,
        deployment: Uuid,
        key: &str,
        schema: &str,
    ) -> DbtResult<()> {
        let mut tx = self.db.pool.begin().await.map_err(internal)?;
        let row: Option<(Uuid, Uuid)> = sqlx::query_as(
            "SELECT environment_id, release_id FROM dbt.deployments \
              WHERE id = $1 AND status = 'deploying' FOR UPDATE",
        )
        .bind(deployment)
        .fetch_optional(&mut *tx)
        .await
        .map_err(internal)?;
        let Some((env, release)) = row else {
            return Ok(());
        };
        let mut views: Value = sqlx::query_scalar(
            "SELECT COALESCE(wap->'views', '{}'::jsonb) FROM dbt.environments WHERE id = $1 FOR UPDATE",
        )
        .bind(env)
        .fetch_one(&mut *tx)
        .await
        .map_err(internal)?;
        publish_view_in(&mut tx, release, env, &mut views, key, schema).await?;
        sqlx::query(
            "UPDATE dbt.environments SET wap = jsonb_set(wap, '{views}', $2) WHERE id = $1",
        )
        .bind(env)
        .bind(&views)
        .execute(&mut *tx)
        .await
        .map_err(internal)?;
        tx.commit().await.map_err(internal)?;
        Ok(())
    }

    /// Takes a view this deployment created, and put away again, out of the environment's map.
    pub async fn forget_published_view(&self, deployment: Uuid, key: &str) -> DbtResult<()> {
        let mut tx = self.db.pool.begin().await.map_err(internal)?;
        let env: Option<Uuid> = sqlx::query_scalar(
            "SELECT environment_id FROM dbt.deployments \
              WHERE id = $1 AND status = 'deploying' FOR UPDATE",
        )
        .bind(deployment)
        .fetch_optional(&mut *tx)
        .await
        .map_err(internal)?;
        let Some(env) = env else {
            return Ok(());
        };
        sqlx::query(
            "UPDATE dbt.release_schema_refs r SET \
               published_view_count = GREATEST(published_view_count - 1, 0) \
              FROM dbt.environments e \
             WHERE e.id = $1 AND r.environment_id = e.id AND r.dropped_at IS NULL \
               AND r.schema_name = e.wap->'views'->>$2",
        )
        .bind(env)
        .bind(key)
        .execute(&mut *tx)
        .await
        .map_err(internal)?;
        sqlx::query("UPDATE dbt.environments SET wap = wap #- ARRAY['views', $2] WHERE id = $1")
            .bind(env)
            .bind(key)
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
        tx.commit().await.map_err(internal)?;
        Ok(())
    }

    pub async fn approve(
        &self,
        ws: Uuid,
        project: Uuid,
        dep: Uuid,
        user: Uuid,
    ) -> DbtResult<Outcome> {
        let mut tx = self.db.pool.begin().await.map_err(internal)?;
        lock_project(&mut tx, ws, project).await?;
        let d = open_deployment(&mut tx, project, dep).await?;
        if d.status != "pending_approval" {
            return Err(core(Error::Conflict(
                "the deployment is not waiting for approval".into(),
            )));
        }
        ensure_eligible(&mut tx, &d, user).await?;
        let n = sqlx::query(
            "INSERT INTO dbt.deployment_approvals (deployment_id, user_id, decision) \
             VALUES ($1, $2, 'approve') ON CONFLICT DO NOTHING",
        )
        .bind(dep)
        .bind(user)
        .execute(&mut *tx)
        .await
        .map_err(internal)?
        .rows_affected();
        if n == 0 {
            return Err(core(Error::Conflict(
                "you already decided on this deployment".into(),
            )));
        }
        let approvals: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM dbt.deployment_approvals WHERE deployment_id = $1 \
             AND decision = 'approve'",
        )
        .bind(dep)
        .fetch_one(&mut *tx)
        .await
        .map_err(internal)?;
        let mut notes = vec![note(
            "dbt_deployment:approve",
            dep,
            json!({"project_id": project, "environment_id": d.environment_id,
                   "release_id": d.release_id, "approvals": approvals,
                   "required": d.required_approvals}),
        )];
        if approvals >= i64::from(d.required_approvals) {
            let wait = i64::from(d.policy.wait_minutes);
            sqlx::query(
                "UPDATE dbt.deployments SET status = 'approved', updated_at = now(), \
                 activate_at = CASE WHEN $2 > 0 THEN now() + make_interval(mins => $2::int) END \
                 WHERE id = $1",
            )
            .bind(dep)
            .bind(wait)
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
            if wait == 0 {
                let mut stack = Vec::new();
                activate(
                    &mut tx,
                    project,
                    &Ready { deployment: dep },
                    &mut stack,
                    &mut notes,
                )
                .await?;
                drain(&mut tx, project, stack, &mut notes).await?;
            }
        }
        tx.commit().await.map_err(internal)?;
        Ok(Outcome {
            deployment: dep,
            notes,
        })
    }

    pub async fn reject(
        &self,
        ws: Uuid,
        project: Uuid,
        dep: Uuid,
        user: Uuid,
        reason: &str,
    ) -> DbtResult<Outcome> {
        let mut tx = self.db.pool.begin().await.map_err(internal)?;
        lock_project(&mut tx, ws, project).await?;
        let d = open_deployment(&mut tx, project, dep).await?;
        if d.status != "pending_approval" {
            return Err(core(Error::Conflict(
                "the deployment is not waiting for approval".into(),
            )));
        }
        ensure_eligible(&mut tx, &d, user).await?;
        sqlx::query(
            "INSERT INTO dbt.deployment_approvals (deployment_id, user_id, decision, reason) \
             VALUES ($1, $2, 'reject', $3) \
             ON CONFLICT (deployment_id, user_id) DO UPDATE \
             SET decision = 'reject', reason = $3, created_at = now()",
        )
        .bind(dep)
        .bind(user)
        .bind(reason)
        .execute(&mut *tx)
        .await
        .map_err(internal)?;
        sqlx::query(
            "UPDATE dbt.deployments SET status = 'rejected', finished_at = now(), \
             updated_at = now() WHERE id = $1",
        )
        .bind(dep)
        .execute(&mut *tx)
        .await
        .map_err(internal)?;
        tx.commit().await.map_err(internal)?;
        Ok(Outcome {
            deployment: dep,
            notes: vec![note(
                "dbt_deployment:reject",
                dep,
                json!({"project_id": project, "environment_id": d.environment_id,
                       "release_id": d.release_id, "reason": reason}),
            )],
        })
    }

    /// Cancels a deployment that has not started: `pending_approval`, or `approved` and waiting
    /// for its delay. The requester may, and so may whoever manages the promotion policy.
    pub async fn cancel(
        &self,
        ws: Uuid,
        project: Uuid,
        dep: Uuid,
        user: Uuid,
        policy_manager: bool,
    ) -> DbtResult<Outcome> {
        let mut tx = self.db.pool.begin().await.map_err(internal)?;
        lock_project(&mut tx, ws, project).await?;
        let d = open_deployment(&mut tx, project, dep).await?;
        if d.requested_by != Some(user) && !policy_manager {
            return Err(ApiError::Domain(DbtHttpError::MissingPermission(
                "You need dbt:policy:manage to cancel a deployment someone else requested".into(),
            )));
        }
        if !matches!(d.status.as_str(), "pending_approval" | "approved") {
            return Err(core(Error::Conflict(
                "only a deployment that has not started can be cancelled".into(),
            )));
        }
        let mut notes = Vec::new();
        cancel_in(&mut tx, project, dep, &d, user, None, &mut notes).await?;
        tx.commit().await.map_err(internal)?;
        Ok(Outcome {
            deployment: dep,
            notes,
        })
    }

    /// Activates the approved deployments whose wait has elapsed. `project` limits it to one
    /// project, `None` settles the whole workspace. Returns the audit lines of what it did.
    pub async fn settle_due(
        &self,
        ws: Option<Uuid>,
        project: Option<Uuid>,
    ) -> DbtResult<Vec<(Uuid, AuditNote)>> {
        let due: Vec<(Uuid, Uuid)> = sqlx::query_as(
            "SELECT DISTINCT d.project_id, p.workspace_id FROM dbt.deployments d \
             JOIN dbt.projects p ON p.id = d.project_id \
             WHERE d.status = 'approved' AND d.activate_at <= now() \
             AND ($1::uuid IS NULL OR p.workspace_id = $1) AND ($2::uuid IS NULL OR p.id = $2)",
        )
        .bind(ws)
        .bind(project)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)?;
        let mut out = Vec::new();
        for (pid, wid) in due {
            let mut tx = self.db.pool.begin().await.map_err(internal)?;
            lock_project(&mut tx, wid, pid).await?;
            let ids: Vec<Uuid> = sqlx::query_scalar(
                "SELECT id FROM dbt.deployments WHERE project_id = $1 AND status = 'approved' \
                 AND activate_at <= now() ORDER BY activate_at, id FOR UPDATE",
            )
            .bind(pid)
            .fetch_all(&mut *tx)
            .await
            .map_err(internal)?;
            let mut notes = Vec::new();
            let mut stack = Vec::new();
            for id in ids {
                activate(
                    &mut tx,
                    pid,
                    &Ready { deployment: id },
                    &mut stack,
                    &mut notes,
                )
                .await?;
            }
            drain(&mut tx, pid, stack, &mut notes).await?;
            tx.commit().await.map_err(internal)?;
            out.extend(notes.into_iter().map(|n| (wid, n)));
        }
        Ok(out)
    }

    pub async fn get_deployment(
        &self,
        ws: Uuid,
        project: Uuid,
        id: Uuid,
        viewer: Viewer,
    ) -> DbtResult<DbtDeploymentDetailDto> {
        let row: Option<DeploymentRow> = sqlx::query_as(concat!(
            deployment_select!(),
            " WHERE p.workspace_id = $1 AND p.id = $2 AND d.id = $3"
        ))
        .bind(ws)
        .bind(project)
        .bind(id)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)?;
        let row = row.ok_or_else(|| core(Error::NotFound("dbt deployment".into())))?;
        let approvals: Vec<ApprovalRow> = sqlx::query_as(
            "SELECT a.user_id, COALESCE(NULLIF(u.name, ''), u.email::text), a.decision, \
                 a.reason, a.created_at \
                 FROM dbt.deployment_approvals a JOIN users u ON u.id = a.user_id \
                 WHERE a.deployment_id = $1 ORDER BY a.created_at, a.user_id",
        )
        .bind(id)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)?;
        let rejected = approvals
            .iter()
            .find(|a| a.2 == "reject")
            .filter(|_| row.status == "rejected")
            .map(|(user, name, _, reason, at)| DbtDeploymentEvent {
                actor: Some(DbtUserRef {
                    id: *user,
                    display_name: name.clone(),
                }),
                reason: reason.clone(),
                at: *at,
            });
        let cancelled = (row.status == "cancelled").then(|| DbtDeploymentEvent {
            actor: row.cancelled_by.map(|id| DbtUserRef {
                id,
                display_name: row.cancelled_by_name.clone().unwrap_or_default(),
            }),
            reason: row.cancel_reason.clone(),
            at: row.finished_at.unwrap_or(row.updated_at),
        });
        let deployment = dtos_for(&self.db, std::slice::from_ref(&row), viewer)
            .await?
            .remove(0);
        let phases = row.phases();
        let airflow = crate::rollout::store::extras(&self.db, id).await?;
        Ok(DbtDeploymentDetailDto {
            steps: airflow.steps,
            confirm_until: airflow.confirm_until,
            confirm_seconds: airflow.confirm_seconds,
            waits_for_try: airflow.waits_for_try,
            failure: airflow.failure,
            deployment,
            timeline: DbtDeploymentTimeline {
                requested_at: row.requested_at,
                requested_by: row.requested_by,
                approvals: approvals
                    .into_iter()
                    .map(
                        |(user, display_name, d, reason, at)| DbtDeploymentApprovalDto {
                            user,
                            display_name,
                            decision: if d == "reject" {
                                DbtApprovalDecision::Reject
                            } else {
                                DbtApprovalDecision::Approve
                            },
                            reason,
                            at,
                        },
                    )
                    .collect(),
                started_at: row.started_at,
                finished_at: row.finished_at,
                error: row.error,
                superseded_at: row.superseded_at,
                cancelled,
                rejected,
                phases,
            },
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn list_deployments(
        &self,
        ws: Uuid,
        project: Uuid,
        env: Option<Uuid>,
        statuses: &[DbtDeploymentStatus],
        limit: i64,
        cursor: Option<(DateTime<Utc>, Uuid)>,
        viewer: Viewer,
    ) -> DbtResult<DbtDeploymentPage> {
        let st: Vec<&str> = statuses.iter().map(|s| status_str(*s)).collect();
        let (c_at, c_id) = cursor.unzip();
        let mut rows: Vec<DeploymentRow> = sqlx::query_as(concat!(
            deployment_select!(),
            " WHERE p.workspace_id = $1 AND p.id = $2 \
             AND ($3::uuid IS NULL OR d.environment_id = $3) \
             AND (cardinality($4::text[]) = 0 OR d.status = ANY($4)) \
             AND ($5::timestamptz IS NULL OR (d.requested_at, d.id) < ($5, $6)) \
             ORDER BY d.requested_at DESC, d.id DESC LIMIT $7"
        ))
        .bind(ws)
        .bind(project)
        .bind(env)
        .bind(&st)
        .bind(c_at)
        .bind(c_id)
        .bind(limit + 1)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)?;
        let more = rows.len() as i64 > limit;
        rows.truncate(limit as usize);
        let next_cursor = if more {
            rows.last()
                .map(|r| format!("{}_{}", r.requested_at.timestamp_micros(), r.id))
        } else {
            None
        };
        Ok(DbtDeploymentPage {
            items: dtos_for(&self.db, &rows, viewer).await?,
            next_cursor,
        })
    }

    // ── inbox ───────────────────────────────────────────────────────────────

    /// Deployments waiting for `user`'s approval (`href` built by the caller from `ws_slug`).
    pub async fn approvals_waiting(
        &self,
        ws: Uuid,
        user: Uuid,
        ws_slug: &str,
    ) -> DbtResult<Vec<DbtInboxItem>> {
        let rows: Vec<WaitingRow> = sqlx::query_as(
            "SELECT d.id, d.project_id, r.number, e.name, d.kind, d.required_approvals, \
                 (SELECT count(*) FROM dbt.deployment_approvals a \
                    WHERE a.deployment_id = d.id AND a.decision = 'approve'), \
                 d.updated_at, e.promotion_policy, lower(r.commit_author), d.requested_by \
                 FROM dbt.deployments d JOIN dbt.projects p ON p.id = d.project_id \
                 JOIN dbt.environments e ON e.id = d.environment_id \
                 JOIN dbt.releases r ON r.id = d.release_id \
                 WHERE p.workspace_id = $1 AND d.status = 'pending_approval' \
                 AND d.requested_by IS DISTINCT FROM $2 \
                 AND NOT EXISTS (SELECT 1 FROM dbt.deployment_approvals a \
                    WHERE a.deployment_id = d.id AND a.user_id = $2) \
                 ORDER BY d.updated_at DESC LIMIT 50",
        )
        .bind(ws)
        .bind(user)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)?;
        let email: Option<String> =
            sqlx::query_scalar("SELECT lower(email::text) FROM users WHERE id = $1")
                .bind(user)
                .fetch_optional(&self.db.pool)
                .await
                .map_err(internal)?;
        Ok(rows
            .into_iter()
            .filter(|(.., policy, author, _)| {
                parse_policy(policy.clone()).allow_self_approval
                    || !matches!((author, &email), (Some(a), Some(e)) if a == e)
            })
            .map(
                |(id, project, number, env, _kind, required, got, at, _, _, _)| DbtInboxItem {
                    kind: DbtInboxKind::DeploymentApproval,
                    title: format!("Deploy r{number} to {env}"),
                    status: "pending_approval".into(),
                    waiting_on: Some(format!("{got}/{required} approvals")),
                    updated_at: at,
                    href: deployment_href(ws_slug, project, id),
                },
            )
            .collect())
    }

    /// Failed or timed-out runs of the last 7 days of jobs `user` created.
    pub async fn failed_runs(
        &self,
        ws: Uuid,
        user: Uuid,
        ws_slug: &str,
    ) -> DbtResult<Vec<DbtInboxItem>> {
        let rows: Vec<(Uuid, Uuid, String, String, DateTime<Utc>)> = sqlx::query_as(
            "SELECT r.id, r.project_id, j.name, r.status, COALESCE(r.finished_at, r.queued_at) AS at \
             FROM dbt.job_runs r JOIN dbt.jobs j ON j.id = r.job_id \
             JOIN dbt.projects p ON p.id = r.project_id \
             WHERE p.workspace_id = $1 AND j.created_by = $2 \
             AND r.status IN ('error','timed_out') \
             AND COALESCE(r.finished_at, r.queued_at) > now() - interval '7 days' \
             ORDER BY at DESC, r.id DESC LIMIT 50",
        )
        .bind(ws)
        .bind(user)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(rows
            .into_iter()
            .map(|(run, project, job, status, at)| DbtInboxItem {
                kind: DbtInboxKind::FailedRun,
                title: format!("Run of {job} failed"),
                status,
                waiting_on: None,
                updated_at: at,
                href: run_href(ws_slug, project, run),
            })
            .collect())
    }
}

// ── transaction helpers ─────────────────────────────────────────────────────

pub(crate) async fn lock_project(tx: &mut Tx<'_>, ws: Uuid, project: Uuid) -> DbtResult<()> {
    let found: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM dbt.projects WHERE id = $1 AND workspace_id = $2 FOR UPDATE",
    )
    .bind(project)
    .bind(ws)
    .fetch_optional(&mut **tx)
    .await
    .map_err(internal)?;
    found
        .map(|_| ())
        .ok_or_else(|| core(Error::NotFound("dbt project".into())))
}

pub(crate) async fn env_lite(tx: &mut Tx<'_>, project: Uuid, env: Uuid) -> DbtResult<EnvLite> {
    let row: Option<(Uuid, String, Option<Uuid>, Value, String)> = sqlx::query_as(
        "SELECT id, name, release_id, promotion_policy, deployment_type FROM dbt.environments \
         WHERE id = $1 AND project_id = $2",
    )
    .bind(env)
    .bind(project)
    .fetch_optional(&mut **tx)
    .await
    .map_err(internal)?;
    let (id, name, release_id, policy, dtype) =
        row.ok_or_else(|| core(Error::NotFound("dbt environment".into())))?;
    Ok(EnvLite {
        id,
        name,
        release_id,
        policy: parse_policy(policy),
        production: dtype == "production",
    })
}

async fn release_in(
    tx: &mut Tx<'_>,
    ws: Uuid,
    project: Uuid,
    id: Uuid,
) -> DbtResult<DbtReleaseDto> {
    let row: ReleaseRow = sqlx::query_as(concat!(
        release_select!(),
        " WHERE p.workspace_id = $1 AND p.id = $2 AND r.id = $3"
    ))
    .bind(ws)
    .bind(project)
    .bind(id)
    .fetch_one(&mut **tx)
    .await
    .map_err(internal)?;
    Ok(row.into())
}

/// (id, project, release number, environment, kind, required, approved so far, updated at,
/// policy, lower-cased commit author, requester)
type WaitingRow = (
    Uuid,
    Uuid,
    i32,
    String,
    String,
    i32,
    i64,
    DateTime<Utc>,
    Value,
    Option<String>,
    Option<Uuid>,
);

/// (status, environment, release, required approvals, requester, commit author, policy)
type OpenRow = (String, Uuid, Uuid, i32, Option<Uuid>, Option<String>, Value);

struct OpenDeployment {
    status: String,
    environment_id: Uuid,
    release_id: Uuid,
    required_approvals: i32,
    requested_by: Option<Uuid>,
    commit_author: Option<String>,
    policy: DbtPromotionPolicy,
}

/// Approving and rejecting are for someone who could approve: neither the requester nor the
/// author of the release's commits (`self_approval`), unless the policy allows it.
async fn ensure_eligible(tx: &mut Tx<'_>, d: &OpenDeployment, user: Uuid) -> DbtResult<()> {
    let email: Option<String> =
        sqlx::query_scalar("SELECT lower(email::text) FROM users WHERE id = $1")
            .bind(user)
            .fetch_optional(&mut **tx)
            .await
            .map_err(internal)?;
    match self_approval(
        &d.policy,
        d.requested_by,
        d.commit_author.as_deref(),
        user,
        email.as_deref(),
    ) {
        Some(e) => Err(domain(e)),
        None => Ok(()),
    }
}

/// The deployment, locked, with what the approval rules read.
async fn open_deployment(tx: &mut Tx<'_>, project: Uuid, dep: Uuid) -> DbtResult<OpenDeployment> {
    let row: Option<OpenRow> = sqlx::query_as(
        "SELECT d.status, d.environment_id, d.release_id, d.required_approvals, \
             d.requested_by, lower(r.commit_author), e.promotion_policy \
             FROM dbt.deployments d JOIN dbt.releases r ON r.id = d.release_id \
             JOIN dbt.environments e ON e.id = d.environment_id \
             WHERE d.id = $1 AND d.project_id = $2 FOR UPDATE OF d",
    )
    .bind(dep)
    .bind(project)
    .fetch_optional(&mut **tx)
    .await
    .map_err(internal)?;
    let (
        status,
        environment_id,
        release_id,
        required_approvals,
        requested_by,
        commit_author,
        policy,
    ) = row.ok_or_else(|| core(Error::NotFound("dbt deployment".into())))?;
    Ok(OpenDeployment {
        status,
        environment_id,
        release_id,
        required_approvals,
        requested_by,
        commit_author,
        policy: parse_policy(policy),
    })
}

/// Marks `dep` (already read with [`open_deployment`]) cancelled by `by`.
async fn cancel_in(
    tx: &mut Tx<'_>,
    project: Uuid,
    dep: Uuid,
    d: &OpenDeployment,
    by: Uuid,
    reason: Option<&str>,
    notes: &mut Vec<AuditNote>,
) -> DbtResult<()> {
    sqlx::query(
        "UPDATE dbt.deployments SET status = 'cancelled', finished_at = now(), \
         updated_at = now(), activate_at = NULL, cancelled_by = $2, cancel_reason = $3 \
         WHERE id = $1",
    )
    .bind(dep)
    .bind(by)
    .bind(reason)
    .execute(&mut **tx)
    .await
    .map_err(internal)?;
    notes.push(note(
        "dbt_deployment:cancel",
        dep,
        json!({"project_id": project, "environment_id": d.environment_id,
               "release_id": d.release_id, "reason": reason}),
    ));
    Ok(())
}

/// Creates a deployment request after the checks of the state machine. Returns it and, when no
/// approval or wait stands in the way, the handle to activate it.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn insert_request(
    tx: &mut Tx<'_>,
    project: Uuid,
    env: &EnvLite,
    release: Uuid,
    kind: DbtDeploymentKind,
    note_text: Option<&str>,
    by: Option<Uuid>,
    partitions: Option<u32>,
    skip_approval: bool,
    notes: &mut Vec<AuditNote>,
) -> DbtResult<(Uuid, Option<Ready>)> {
    let found: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM dbt.releases WHERE id = $1 AND project_id = $2)",
    )
    .bind(release)
    .bind(project)
    .fetch_one(&mut **tx)
    .await
    .map_err(internal)?;
    if !found {
        return Err(core(Error::NotFound("dbt release".into())));
    }
    let open: Vec<(Uuid, String, Option<DateTime<Utc>>)> = sqlx::query_as(
        "SELECT id, status, activate_at FROM dbt.deployments WHERE environment_id = $1 \
         AND status IN ('pending_approval','approved','deploying') FOR UPDATE",
    )
    .bind(env.id)
    .fetch_all(&mut **tx)
    .await
    .map_err(internal)?;
    // A deployment that is running cannot be taken back. One that is still waiting (for an
    // approval, or for its delay) blocks a promotion or a redeploy, which says so; a rollback
    // replaces it.
    if open.iter().any(|(_, st, _)| st == "deploying") {
        return Err(domain(DbtHttpError::DeployInProgress));
    }
    let promotion_like = kind != DbtDeploymentKind::Rollback;
    if promotion_like {
        if let Some((_, st, at)) = open.first() {
            return Err(domain(match (st.as_str(), at) {
                ("approved", Some(at)) => DbtHttpError::DeployWaiting(*at),
                _ => DbtHttpError::DeployInProgress,
            }));
        }
    }
    // A rollback to the release already running is allowed for one thing: taking back a rerun,
    // while the rerun is the active deployment and there were views before it.
    let takes_back = kind == DbtDeploymentKind::Rollback
        && env.release_id == Some(release)
        && sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM dbt.deployments d \
               JOIN dbt.environments e ON e.id = d.environment_id \
              WHERE d.environment_id = $1 AND d.status = 'active' AND d.kind = 'redeploy' \
                AND e.wap->>'enabled' = 'true' AND d.wap->'views_before' <> '{}'::jsonb)",
        )
        .bind(env.id)
        .fetch_one(&mut **tx)
        .await
        .map_err(internal)?;
    if kind != DbtDeploymentKind::Redeploy && env.release_id == Some(release) && !takes_back {
        return Err(core(Error::Conflict(
            "the environment already runs this release".into(),
        )));
    }
    if kind == DbtDeploymentKind::Redeploy && env.release_id != Some(release) {
        return Err(core(Error::Conflict(
            "a redeploy runs the environment's current release".into(),
        )));
    }
    let promote = promotion_like;
    if promote {
        if in_freeze(&env.policy, Utc::now()) {
            return Err(domain(DbtHttpError::FreezeWindow));
        }
    } else {
        let was: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM dbt.deployments WHERE environment_id = $1 \
             AND release_id = $2 AND status IN ('active','superseded'))",
        )
        .bind(env.id)
        .bind(release)
        .fetch_one(&mut **tx)
        .await
        .map_err(internal)?;
        if !was {
            return Err(core(Error::InvalidInput(
                "a rollback needs a release the environment has run before".into(),
            )));
        }
    }
    if kind == DbtDeploymentKind::Rollback && !open.is_empty() {
        let number: i32 = sqlx::query_scalar("SELECT number FROM dbt.releases WHERE id = $1")
            .bind(release)
            .fetch_one(&mut **tx)
            .await
            .map_err(internal)?;
        let by = by.ok_or_else(|| domain(DbtHttpError::DeployInProgress))?;
        let reason = format!("Cancelled by rollback to r{number}");
        for (id, _, _) in &open {
            let d = open_deployment(tx, project, *id).await?;
            cancel_in(tx, project, *id, &d, by, Some(&reason), notes).await?;
        }
    }
    let required = if skip_approval {
        0
    } else {
        crate::deploy_gate::required_approvals(
            env.policy.required_approvals,
            promote,
            env.production,
            partitions,
        )
    };
    let wait = if promote && required == 0 {
        i64::from(env.policy.wait_minutes)
    } else {
        0
    };
    let status = if required == 0 {
        "approved"
    } else {
        "pending_approval"
    };
    // A rerun's build number is chosen once, here, and written to the row with the deployment:
    // a resumed phase machine and a second replica use the same schema name.
    let build: Option<i64> = if kind == DbtDeploymentKind::Redeploy {
        Some(
            sqlx::query_scalar("SELECT nextval('dbt.wap_build_seq')")
                .fetch_one(&mut **tx)
                .await
                .map_err(internal)?,
        )
    } else {
        None
    };
    let dep: Uuid = sqlx::query_scalar(
        "INSERT INTO dbt.deployments (project_id, environment_id, release_id, from_release_id, \
         kind, status, note, required_approvals, requested_by, activate_at, wap) \
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9, \
         CASE WHEN $10 > 0 THEN now() + make_interval(mins => $10::int) END, \
         CASE WHEN $11::bigint IS NULL THEN '{}'::jsonb \
              ELSE jsonb_build_object('build', $11::bigint) END) RETURNING id",
    )
    .bind(project)
    .bind(env.id)
    .bind(release)
    .bind(env.release_id)
    .bind(kind_str(kind))
    .bind(status)
    .bind(note_text)
    .bind(required)
    .bind(by)
    .bind(wait)
    .bind(build)
    .fetch_one(&mut **tx)
    .await
    .map_err(|e| match &e {
        sqlx::Error::Database(d) if d.is_unique_violation() => {
            domain(DbtHttpError::DeployInProgress)
        }
        _ => internal(e),
    })?;
    notes.push(note(
        match kind {
            DbtDeploymentKind::Promote => "dbt_deployment:request",
            DbtDeploymentKind::Rollback => "dbt_deployment:rollback",
            DbtDeploymentKind::Redeploy => "dbt_deployment:redeploy",
        },
        dep,
        json!({"project_id": project, "environment_id": env.id, "environment": env.name,
               "release_id": release, "from_release_id": env.release_id,
               "kind": kind_str(kind), "required_approvals": required, "auto": by.is_none()}),
    ));
    Ok((
        dep,
        (required == 0 && wait == 0).then_some(Ready { deployment: dep }),
    ))
}

/// Supersedes the active deployment of `env`, pins `release` on it and marks `deployment` active.
async fn pin(tx: &mut Tx<'_>, env: Uuid, release: Uuid, deployment: Uuid) -> DbtResult<()> {
    sqlx::query(
        "UPDATE dbt.deployments SET status = 'superseded', updated_at = now(), \
         superseded_at = now() WHERE environment_id = $1 AND status = 'active'",
    )
    .bind(env)
    .execute(&mut **tx)
    .await
    .map_err(internal)?;
    sqlx::query("UPDATE dbt.environments SET release_id = $2, updated_at = now() WHERE id = $1")
        .bind(env)
        .bind(release)
        .execute(&mut **tx)
        .await
        .map_err(internal)?;
    sqlx::query(
        "UPDATE dbt.deployments SET status = 'active', phase = NULL, finished_at = now(), \
         updated_at = now() WHERE id = $1",
    )
    .bind(deployment)
    .execute(&mut **tx)
    .await
    .map_err(internal)?;
    Ok(())
}

/// `approved → deploying → active`: pins the release on the environment and supersedes the
/// former active deployment. Environments that follow this one are pushed on `stack`.
pub(crate) async fn activate(
    tx: &mut Tx<'_>,
    project: Uuid,
    r: &Ready,
    stack: &mut Vec<Uuid>,
    notes: &mut Vec<AuditNote>,
) -> DbtResult<()> {
    let (env, release, kind): (Uuid, Uuid, String) = sqlx::query_as(
        "UPDATE dbt.deployments SET status = 'deploying', started_at = now(), updated_at = now() \
         WHERE id = $1 AND project_id = $2 AND status = 'approved' \
         RETURNING environment_id, release_id, kind",
    )
    .bind(r.deployment)
    .bind(project)
    .fetch_one(&mut **tx)
    .await
    .map_err(internal)?;
    let wap: Value = sqlx::query_scalar("SELECT wap FROM dbt.environments WHERE id = $1")
        .bind(env)
        .fetch_one(&mut **tx)
        .await
        .map_err(internal)?;
    if kind == "redeploy" && !crate::wap::wap_state(&wap).enabled {
        sqlx::query(
            "UPDATE dbt.deployments SET status = 'failed', error = 'wap_not_enabled', \
             finished_at = now(), updated_at = now() WHERE id = $1",
        )
        .bind(r.deployment)
        .execute(&mut **tx)
        .await
        .map_err(internal)?;
        notes.push(note(
            "dbt_deployment:phase",
            r.deployment,
            json!({"project_id": project, "environment_id": env, "release_id": release,
                   "error": "wap_not_enabled"}),
        ));
        return Ok(());
    }
    if crate::wap::wap_state(&wap).enabled {
        // Write-audit-publish: the deployment stays `deploying` and the phase machine
        // (`wap_deploy::drive`) pins the release only once the views are published.
        sqlx::query("UPDATE dbt.deployments SET phase = 'granting' WHERE id = $1")
            .bind(r.deployment)
            .execute(&mut **tx)
            .await
            .map_err(internal)?;
        notes.push(note(
            "dbt_deployment:phase",
            r.deployment,
            json!({"project_id": project, "environment_id": env, "release_id": release,
                   "phase": "granting"}),
        ));
        return Ok(());
    }
    pin(tx, env, release, r.deployment).await?;
    crate::wap_schedule::store::lapse_on_release_change(tx, project, env, release, notes).await?;
    notes.push(note(
        "dbt_deployment:activate",
        r.deployment,
        json!({"project_id": project, "environment_id": env, "release_id": release}),
    ));
    stack.push(env);
    Ok(())
}

/// Requests `release` for `env` on behalf of its source environment; a request the state
/// machine refuses (an open deployment, a freeze window, …) is skipped, not an error.
async fn auto_request(
    tx: &mut Tx<'_>,
    project: Uuid,
    env: Uuid,
    release: Uuid,
    stack: &mut Vec<Uuid>,
    notes: &mut Vec<AuditNote>,
) -> DbtResult<()> {
    let cur = env_lite(tx, project, env).await?;
    let mut sp = sqlx::Acquire::begin(&mut **tx).await.map_err(internal)?;
    let mut local = Vec::new();
    let res = insert_request(
        &mut sp,
        project,
        &cur,
        release,
        DbtDeploymentKind::Promote,
        Some("auto-promote"),
        None,
        None,
        false,
        &mut local,
    )
    .await;
    match res {
        Ok((_, ready)) => {
            let mut inner = Vec::new();
            if let Some(r) = ready {
                activate(&mut sp, project, &r, &mut inner, &mut local).await?;
            }
            sp.commit().await.map_err(internal)?;
            notes.append(&mut local);
            stack.append(&mut inner);
        }
        Err(e) => {
            sp.rollback().await.map_err(internal)?;
            tracing::info!(error = ?e, environment = %env, "auto-promote skipped");
        }
    }
    Ok(())
}

/// Promotes onward from every environment on `stack` to the ones that follow it (`auto` mode,
/// `source_env` = that environment) until nothing moves.
pub(crate) async fn drain(
    tx: &mut Tx<'_>,
    project: Uuid,
    mut stack: Vec<Uuid>,
    notes: &mut Vec<AuditNote>,
) -> DbtResult<()> {
    let mut guard = 0;
    while let Some(src) = stack.pop() {
        guard += 1;
        if guard > 64 {
            break;
        }
        let rel: Option<Uuid> = sqlx::query_scalar(
            "SELECT release_id FROM dbt.environments WHERE id = $1 AND project_id = $2",
        )
        .bind(src)
        .bind(project)
        .fetch_one(&mut **tx)
        .await
        .map_err(internal)?;
        let Some(rel) = rel else { continue };
        let followers: Vec<Uuid> = sqlx::query_scalar(
            "SELECT id FROM dbt.environments WHERE project_id = $1 AND id <> $2 \
             AND promotion_policy->>'mode' = 'auto' \
             AND promotion_policy->>'source_env' = $2::text \
             AND release_id IS DISTINCT FROM $3 ORDER BY name",
        )
        .bind(project)
        .bind(src)
        .bind(rel)
        .fetch_all(&mut **tx)
        .await
        .map_err(internal)?;
        for f in followers {
            auto_request(tx, project, f, rel, &mut stack, notes).await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy(windows: Vec<DbtFreezeWindow>) -> DbtPromotionPolicy {
        DbtPromotionPolicy {
            mode: DbtPromotionMode::Manual,
            source_env: None,
            required_approvals: 0,
            allow_self_approval: false,
            wait_minutes: 0,
            freeze_windows: windows,
        }
    }

    fn at(s: &str) -> DateTime<Utc> {
        s.parse().unwrap()
    }

    #[test]
    fn default_source_follows_dev_to_staging() {
        assert_eq!(default_source_names("Staging"), &["dev", "development"]);
        assert!(default_source_names("dev").is_empty());
        assert!(default_source_names("prod").is_empty());
        assert!(default_source_names("qa").is_empty());
    }

    #[test]
    fn freeze_window_opens_at_the_cron_and_lasts_its_duration() {
        // Fridays 17:00 for 60 hours (to Monday 05:00) in Hanoi time (UTC+7).
        let p = policy(vec![DbtFreezeWindow {
            cron: "0 17 * * 5".into(),
            duration_minutes: 60 * 60,
            tz: "Asia/Ho_Chi_Minh".into(),
        }]);
        // Friday 2026-12-04 10:00 UTC = 17:00 local: just opened.
        assert!(in_freeze(&p, at("2026-12-04T10:00:00Z")));
        assert!(!in_freeze(&p, at("2026-12-04T09:59:59Z")));
        // Sunday noon.
        assert!(in_freeze(&p, at("2026-12-06T12:00:00Z")));
        // Monday 05:00 local = Sunday 22:00 UTC: closed (end is exclusive).
        assert!(!in_freeze(&p, at("2026-12-06T22:00:00Z")));
        assert!(in_freeze(&p, at("2026-12-06T21:59:59Z")));
        assert!(!in_freeze(&policy(vec![]), at("2026-12-06T12:00:00Z")));
    }

    #[test]
    fn policy_validation() {
        let ok = policy(vec![]);
        assert!(validate_policy(&ok).is_ok());
        let mut p = ok.clone();
        p.allow_self_approval = true;
        assert!(validate_policy(&p).is_err());
        let mut p = ok.clone();
        p.required_approvals = 4;
        assert!(validate_policy(&p).is_err());
        let mut p = ok.clone();
        p.wait_minutes = -1;
        assert!(validate_policy(&p).is_err());
        let w = |cron: &str, d: i32, tz: &str| {
            policy(vec![DbtFreezeWindow {
                cron: cron.into(),
                duration_minutes: d,
                tz: tz.into(),
            }])
        };
        assert!(validate_policy(&w("0 17 * * 5", 60, "UTC")).is_ok());
        assert!(validate_policy(&w("nope", 60, "UTC")).is_err());
        assert!(validate_policy(&w("0 17 * * 5", 0, "UTC")).is_err());
        assert!(validate_policy(&w("0 17 * * 5", 60, "Mars/Olympus")).is_err());
    }

    #[test]
    fn default_policy_by_environment() {
        assert_eq!(default_policy("prod", false).required_approvals, 1);
        assert_eq!(
            default_policy("Production", false).mode,
            DbtPromotionMode::Manual
        );
        assert_eq!(default_policy("anything", true).required_approvals, 1);
        let s = default_policy("staging", false);
        assert_eq!(s.mode, DbtPromotionMode::Auto);
        assert_eq!(s.required_approvals, 0);
        assert!(!s.allow_self_approval);
    }
}
