//! What the pages read from the tables of deployments, DAG checks and tries. The caller has
//! checked that the project is one of the workspace; every query stays inside it.

use std::collections::BTreeMap;

use chrono::{DateTime, Duration, Utc};
use egret_core::Error;
use egret_dbt_api::{
    DbtDagCheck, DbtDagCheckDag, DbtDagCheckError, DbtDagCheckWarning, DbtDeploymentDetailDto,
    DbtDeploymentStatus, DbtDeploymentType, DbtReleaseRef, DbtRollout, DbtRolloutCheck,
    DbtRolloutDag, DbtRolloutDagChange, DbtRolloutDagEnvironment, DbtRolloutDagState,
    DbtRolloutEnvironment, DbtRolloutFailure, DbtRolloutFailureCode, DbtRolloutStep,
    DbtRolloutStepName, DbtRolloutStepState, DbtTry, DbtTryLine, DbtTryLineName, DbtTryLineState,
    DbtTryOutcome, DbtTryRef, DbtTryState, DbtTryViewerCan, DbtUserRef,
};
use egret_metastore::Db;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::Value;
use uuid::Uuid;

use crate::error::{DbtApiError, DbtResult};
use crate::release_store::{ReleaseRepo, Viewer};

fn internal(e: sqlx::Error) -> DbtApiError {
    Error::Internal(e.into()).into()
}

fn not_found(what: &str) -> DbtApiError {
    Error::NotFound(what.into()).into()
}

/// A value of a text column, by its wire name.
fn parsed<T: DeserializeOwned>(s: Option<String>) -> Option<T> {
    serde_json::from_value(Value::String(s?)).ok()
}

fn label(number: i32) -> String {
    format!("r{number}")
}

fn release_ref(id: Option<Uuid>, number: Option<i32>) -> Option<DbtReleaseRef> {
    Some(DbtReleaseRef {
        id: id?,
        label: label(number?),
    })
}

fn user(id: Option<Uuid>, name: Option<String>) -> Option<DbtUserRef> {
    Some(DbtUserRef {
        id: id?,
        display_name: name.unwrap_or_default(),
    })
}

type TryRefRow = (
    Uuid,
    String,
    String,
    Option<Uuid>,
    Option<String>,
    DateTime<Utc>,
);

macro_rules! try_ref_select {
    () => {
        "SELECT t.id, t.dag_id, t.commit, t.requested_by, \
         COALESCE(NULLIF(u.name, ''), u.email::text), t.created_at \
         FROM airflow.tries t LEFT JOIN users u ON u.id = t.requested_by"
    };
}

fn try_ref((id, dag_id, commit, by, name, since): TryRefRow) -> DbtTryRef {
    DbtTryRef {
        id,
        dag_id,
        commit,
        started_by: user(by, name),
        since,
    }
}

/// The try that holds the environment now.
pub(crate) async fn open_try(db: &Db, project: Uuid, env: Uuid) -> DbtResult<Option<DbtTryRef>> {
    let row: Option<TryRefRow> = sqlx::query_as(concat!(
        try_ref_select!(),
        " WHERE t.project_id = $1 AND t.environment_id = $2 AND t.state <> 'done'"
    ))
    .bind(project)
    .bind(env)
    .fetch_optional(&db.pool)
    .await
    .map_err(internal)?;
    Ok(row.map(try_ref))
}

/// The parts of a deployment that only a deployment to Airflow has.
pub(crate) struct Extras {
    pub steps: Vec<DbtRolloutStep>,
    pub confirm_until: Option<DateTime<Utc>>,
    pub confirm_seconds: Option<i64>,
    pub waits_for_try: Option<DbtTryRef>,
    pub failure: Option<DbtRolloutFailure>,
}

fn sentence(code: DbtRolloutFailureCode) -> &'static str {
    use DbtRolloutFailureCode as C;
    match code {
        C::DagsDoNotLoad => "A DAG file of this release does not load.",
        C::DagIdTaken => "Another project of this Airflow instance has a DAG with the same name.",
        C::ArchiveFailed => "The release could not be packed for Airflow.",
        C::ArchiveTooLarge => "The release is too large for Airflow.",
        C::NotConfirmed => "Airflow did not load the release in time.",
        C::AirflowUnreachable => "The Airflow instance does not answer.",
    }
}

#[derive(sqlx::FromRow)]
struct StepRow {
    step: String,
    state: String,
    started_at: DateTime<Utc>,
    finished_at: Option<DateTime<Utc>>,
    code: Option<String>,
    done: Option<i32>,
    total: Option<i32>,
    waiting_for: Vec<String>,
}

/// `deployment` is one the caller may read.
pub(crate) async fn extras(db: &Db, deployment: Uuid) -> DbtResult<Extras> {
    let rows: Vec<StepRow> = sqlx::query_as(
        "SELECT step, state, started_at, finished_at, code, done, total, waiting_for \
           FROM airflow.steps WHERE deployment_id = $1 ORDER BY started_at, id",
    )
    .bind(deployment)
    .fetch_all(&db.pool)
    .await
    .map_err(internal)?;
    let steps: Vec<DbtRolloutStep> = rows
        .into_iter()
        .filter_map(|r| {
            Some(DbtRolloutStep {
                step: parsed::<DbtRolloutStepName>(Some(r.step))?,
                state: parsed::<DbtRolloutStepState>(Some(r.state))?,
                started_at: r.started_at,
                finished_at: r.finished_at,
                code: parsed(r.code),
                done: r.done.unwrap_or(0),
                total: r.total.unwrap_or(0),
                waiting_for: r.waiting_for,
            })
        })
        .collect();
    let rollout: Option<(Option<String>, i32, Option<DateTime<Utc>>)> = sqlx::query_as(
        "SELECT code, confirm_seconds, confirm_until FROM airflow.rollouts \
          WHERE deployment_id = $1",
    )
    .bind(deployment)
    .fetch_optional(&db.pool)
    .await
    .map_err(internal)?;
    let (code, confirm_seconds, confirm_until) = match rollout {
        Some((code, seconds, until)) => (parsed(code), Some(i64::from(seconds)), until),
        None => (None, None, None),
    };
    let waits: Option<TryRefRow> = sqlx::query_as(concat!(
        try_ref_select!(),
        " JOIN dbt.deployments d ON d.waits_for_try = t.id AND d.project_id = t.project_id \
         WHERE d.id = $1"
    ))
    .bind(deployment)
    .fetch_optional(&db.pool)
    .await
    .map_err(internal)?;
    let failure = code
        .or_else(|| steps.iter().find_map(|s| s.code))
        .map(|code| DbtRolloutFailure {
            code,
            message: sentence(code).into(),
        });
    Ok(Extras {
        steps,
        confirm_until,
        confirm_seconds,
        waits_for_try: waits.map(try_ref),
        failure,
    })
}

/// What `airflow.dag_checks.result` holds.
#[derive(Default, Deserialize)]
#[serde(default)]
struct CheckResult {
    errors: Vec<DbtDagCheckError>,
    warnings: Vec<DbtDagCheckWarning>,
    dags: Vec<DbtDagCheckDag>,
    truncated: bool,
}

fn check_result(v: Option<Value>) -> DbtResult<CheckResult> {
    match v {
        Some(v) => serde_json::from_value(v).map_err(|e| Error::Internal(e.into()).into()),
        None => Ok(CheckResult::default()),
    }
}

#[derive(sqlx::FromRow)]
struct CheckRow {
    id: Uuid,
    commit: String,
    state: String,
    reason: Option<String>,
    created_at: DateTime<Utc>,
    finished_at: Option<DateTime<Utc>>,
    seconds: Option<i32>,
    result: Option<Value>,
    log_tail: Option<String>,
}

pub(crate) async fn dag_check(db: &Db, project: Uuid, id: Uuid) -> DbtResult<DbtDagCheck> {
    let row: Option<CheckRow> = sqlx::query_as(
        "SELECT c.id, c.commit, c.state, c.reason, c.created_at, c.finished_at, c.seconds, \
                c.result, a.log_tail \
           FROM airflow.dag_checks c \
           JOIN airflow.archives a ON a.version = c.version AND a.project_id = c.project_id \
          WHERE c.id = $1 AND c.project_id = $2",
    )
    .bind(id)
    .bind(project)
    .fetch_optional(&db.pool)
    .await
    .map_err(internal)?;
    let r = row.ok_or_else(|| not_found("DAG check"))?;
    let result = check_result(r.result)?;
    Ok(DbtDagCheck {
        id: r.id,
        commit: r.commit,
        state: parsed(Some(r.state)).ok_or_else(|| not_found("DAG check"))?,
        reason: parsed(r.reason),
        created_at: r.created_at,
        finished_at: r.finished_at,
        seconds: r.seconds.map(i64::from),
        log_tail: r.log_tail,
        errors: result.errors,
        warnings: result.warnings,
        dags: result.dags,
        truncated: result.truncated,
    })
}

/// DAG id to digest, from the newest passed check of a release.
async fn release_dags(
    db: &Db,
    project: Uuid,
    release: Uuid,
) -> DbtResult<BTreeMap<String, String>> {
    let result: Option<Option<Value>> = sqlx::query_scalar(
        "SELECT result FROM airflow.dag_checks \
          WHERE project_id = $1 AND version = $2 AND state = 'passed' \
          ORDER BY created_at DESC, id DESC LIMIT 1",
    )
    .bind(project)
    .bind(release)
    .fetch_optional(&db.pool)
    .await
    .map_err(internal)?;
    Ok(check_result(result.flatten())?
        .dags
        .into_iter()
        .map(|d| (d.dag_id, d.digest))
        .collect())
}

/// What one environment says about a release.
struct Here {
    id: Uuid,
    runs_it: bool,
    deployment: Option<DbtDeploymentDetailDto>,
}

/// Whether Airflow has `dag` of the release in this environment, as far as the steps say.
fn dag_state(here: &Here, dag: &str, removed: bool) -> DbtRolloutDagState {
    use DbtDeploymentStatus as S;
    use DbtRolloutDagState as D;
    let loaded = if removed { D::NotDeployed } else { D::Loaded };
    let Some(d) = &here.deployment else {
        return D::NotDeployed;
    };
    let status = d.deployment.status;
    match status {
        S::PendingApproval | S::Rejected | S::Cancelled | S::Superseded => return D::NotDeployed,
        S::Active if !here.runs_it => return D::NotDeployed,
        S::Approved | S::Deploying | S::Active | S::Failed => {}
    }
    // Failed, and the environment is back on another release: Airflow has nothing of this one,
    // whatever it had loaded before. Only what did not load is still said to have failed.
    let back = status == S::Failed && !here.runs_it;
    let confirming = d
        .steps
        .iter()
        .find(|s| s.step == DbtRolloutStepName::Confirming);
    let Some(step) = confirming else {
        return match status {
            S::Failed => D::Failed,
            S::Active => D::Unknown,
            _ => D::Waiting,
        };
    };
    if step.state == DbtRolloutStepState::Done {
        return if back { D::NotDeployed } else { loaded };
    }
    if step.waiting_for.iter().any(|w| w == dag) {
        return match step.state {
            DbtRolloutStepState::Failed => D::Failed,
            _ => D::Waiting,
        };
    }
    if back {
        return D::NotDeployed;
    }
    // A DAG this release removes stays in Airflow until Airflow has confirmed the release.
    if removed && !here.runs_it {
        return match step.state {
            DbtRolloutStepState::Failed => D::Unknown,
            _ => D::Waiting,
        };
    }
    // A step that has counted nothing says nothing about any DAG.
    if step.total == 0 {
        return D::Unknown;
    }
    // The list is cut at five: only a complete one says something about the others.
    let missing = i64::from(step.total) - i64::from(step.done);
    if missing <= step.waiting_for.len() as i64 {
        loaded
    } else {
        D::Unknown
    }
}

#[derive(sqlx::FromRow)]
struct EnvRow {
    id: Uuid,
    name: String,
    production: bool,
    release_id: Option<Uuid>,
    release_number: Option<i32>,
    mapped: bool,
    version: Option<Uuid>,
    confirmed: bool,
}

pub(crate) async fn rollout(
    db: &Db,
    ws: Uuid,
    project: Uuid,
    release: Uuid,
    airflow_enabled: bool,
    viewer: Viewer,
) -> DbtResult<DbtRollout> {
    let (number, created_by, creator): (i32, Option<Uuid>, Option<String>) = sqlx::query_as(
        "SELECT r.number, u.id, COALESCE(NULLIF(u.name, ''), u.email::text) \
           FROM dbt.releases r LEFT JOIN users u ON u.id = r.created_by \
          WHERE r.id = $1 AND r.project_id = $2",
    )
    .bind(release)
    .bind(project)
    .fetch_optional(&db.pool)
    .await
    .map_err(internal)?
    .ok_or_else(|| not_found("dbt release"))?;
    let envs: Vec<EnvRow> = sqlx::query_as(
        "SELECT e.id, e.name, e.deployment_type = 'production' AS production, e.release_id, \
                r.number AS release_number, ei.environment_id IS NOT NULL AS mapped, \
                p.version, p.confirmed_at IS NOT NULL AS confirmed \
           FROM dbt.environments e \
           LEFT JOIN dbt.releases r ON r.id = e.release_id \
           LEFT JOIN airflow.environment_instances ei ON ei.environment_id = e.id \
           LEFT JOIN airflow.pointers p ON p.environment_id = e.id \
          WHERE e.project_id = $1 ORDER BY production, e.name",
    )
    .bind(project)
    .fetch_all(&db.pool)
    .await
    .map_err(internal)?;

    let repo = ReleaseRepo::new(db.clone());
    let mut environments = Vec::new();
    let mut heres = Vec::new();
    for e in envs {
        let newest: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM dbt.deployments WHERE environment_id = $1 AND release_id = $2 \
              ORDER BY requested_at DESC, id DESC LIMIT 1",
        )
        .bind(e.id)
        .bind(release)
        .fetch_optional(&db.pool)
        .await
        .map_err(internal)?;
        let deployment = match newest {
            Some(id) => Some(repo.get_deployment(ws, project, id, viewer).await?),
            None => None,
        };
        let airflow = airflow_enabled && e.mapped;
        let release_now = release_ref(e.release_id, e.release_number);
        let confirmed = release_now
            .as_ref()
            .filter(|_| airflow)
            .map(|now| e.version == Some(now.id) && e.confirmed);
        heres.push(Here {
            id: e.id,
            runs_it: e.release_id == Some(release),
            deployment: deployment.clone(),
        });
        environments.push(DbtRolloutEnvironment {
            environment_id: e.id,
            environment_name: e.name,
            deployment_type: if e.production {
                DbtDeploymentType::Production
            } else {
                DbtDeploymentType::Staging
            },
            airflow,
            release_now,
            confirmed,
            deployment,
            running_try: open_try(db, project, e.id).await?,
        });
    }

    let check: Option<(Uuid, String, Option<i32>)> = sqlx::query_as(
        "SELECT id, state, seconds FROM airflow.dag_checks \
          WHERE project_id = $1 AND version = $2 ORDER BY created_at DESC, id DESC LIMIT 1",
    )
    .bind(project)
    .bind(release)
    .fetch_optional(&db.pool)
    .await
    .map_err(internal)?;
    let dag_check = check.and_then(|(id, state, seconds)| {
        Some(DbtRolloutCheck {
            id,
            state: parsed(Some(state))?,
            seconds: seconds.map(i64::from),
        })
    });
    let previous: Option<(Uuid, i32)> = sqlx::query_as(
        "SELECT r.id, r.number FROM dbt.releases r \
          WHERE r.project_id = $1 AND r.number < $2 AND EXISTS ( \
                SELECT 1 FROM airflow.dag_checks c \
                 WHERE c.project_id = r.project_id AND c.version = r.id AND c.state = 'passed') \
          ORDER BY r.number DESC LIMIT 1",
    )
    .bind(project)
    .bind(number)
    .fetch_optional(&db.pool)
    .await
    .map_err(internal)?;

    let now = release_dags(db, project, release).await?;
    let before = match previous {
        Some((id, _)) => Some(release_dags(db, project, id).await?),
        None => None,
    };
    // A release without a passed check has no DAGs, and removes none.
    let mut changes: BTreeMap<&String, Option<DbtRolloutDagChange>> = BTreeMap::new();
    for (dag, digest) in &now {
        let change = before.as_ref().map(|b| match b.get(dag) {
            None => DbtRolloutDagChange::New,
            Some(d) if d != digest => DbtRolloutDagChange::Changed,
            Some(_) => DbtRolloutDagChange::None,
        });
        changes.insert(dag, change);
    }
    if !now.is_empty() {
        for dag in before.iter().flat_map(|b| b.keys()) {
            if !now.contains_key(dag) {
                changes.insert(dag, Some(DbtRolloutDagChange::Removed));
            }
        }
    }
    let dags = changes
        .into_iter()
        .map(|(dag, change)| DbtRolloutDag {
            dag_id: dag.clone(),
            change,
            environments: heres
                .iter()
                .map(|h| DbtRolloutDagEnvironment {
                    environment_id: h.id,
                    state: dag_state(h, dag, change == Some(DbtRolloutDagChange::Removed)),
                })
                .collect(),
        })
        .collect();

    Ok(DbtRollout {
        release_id: release,
        release_created_by: user(created_by, creator),
        previous_release: previous.map(|(id, n)| DbtReleaseRef {
            id,
            label: label(n),
        }),
        dag_check,
        environments,
        dags,
    })
}

/// A step of a try, as its lines need it.
#[derive(Debug, Clone, sqlx::FromRow)]
struct TryStep {
    step: String,
    state: String,
    started_at: DateTime<Utc>,
    finished_at: Option<DateTime<Utc>>,
    code: Option<String>,
    done: Option<i32>,
    total: Option<i32>,
}

/// The state on the wire of a value of `airflow.tries.state`.
fn try_state(s: &str) -> DbtTryState {
    match s {
        "draining" | "pointing" | "confirming" => DbtTryState::Loading,
        "running" | "stopping" => DbtTryState::Running,
        "returning" | "restoring" => DbtTryState::Returning,
        _ => DbtTryState::Done,
    }
}

/// The four lines of a try. `check`: when its DAG check ended and how long it took.
fn try_lines(
    state: DbtTryState,
    outcome: Option<DbtTryOutcome>,
    check: (Option<DateTime<Utc>>, Option<i32>),
    steps: &[TryStep],
) -> Vec<DbtTryLine> {
    use DbtTryLineName as N;
    use DbtTryLineState as L;
    let (finished, seconds) = check;
    let checking = DbtTryLine {
        line: N::Checking,
        state: L::Done,
        started_at: finished
            .zip(seconds)
            .map(|(at, s)| at - Duration::seconds(s.into())),
        finished_at: finished,
        done: 0,
        total: 0,
        code: None,
    };
    let lines: [(N, DbtTryState, &[&str]); 3] = [
        (
            N::Loading,
            DbtTryState::Loading,
            &["draining", "pointing", "confirming"],
        ),
        (N::Running, DbtTryState::Running, &["running", "stopping"]),
        (
            N::Returning,
            DbtTryState::Returning,
            &["returning", "restoring"],
        ),
    ];
    std::iter::once(checking)
        .chain(lines.into_iter().map(|(line, during, names)| {
            let mine: Vec<&TryStep> = steps
                .iter()
                .filter(|s| names.contains(&s.step.as_str()))
                .collect();
            let never_ran = line == N::Running
                && (outcome == Some(DbtTryOutcome::NotLoaded)
                    || (outcome == Some(DbtTryOutcome::Stopped)
                        && !mine.iter().any(|s| s.step == "running")));
            let line_state = if never_ran {
                L::Skipped
            } else if mine.iter().any(|s| s.state == "failed") {
                L::Failed
            } else if state == during || mine.iter().any(|s| s.state == "running") {
                L::Running
            } else if !mine.is_empty() {
                L::Done
            } else {
                L::Pending
            };
            let over = matches!(line_state, L::Done | L::Failed);
            let last = mine.iter().max_by_key(|s| s.started_at);
            DbtTryLine {
                line,
                state: line_state,
                started_at: mine.iter().map(|s| s.started_at).min(),
                finished_at: mine
                    .iter()
                    .filter_map(|s| s.finished_at)
                    .max()
                    .filter(|_| over),
                done: last.and_then(|s| s.done).unwrap_or(0),
                total: last.and_then(|s| s.total).unwrap_or(0),
                code: mine.iter().find_map(|s| parsed(s.code.clone())),
            }
        }))
        .collect()
}

#[derive(sqlx::FromRow)]
struct TryRow {
    id: Uuid,
    environment_id: Uuid,
    environment_name: String,
    branch: String,
    commit: String,
    dag_id: String,
    state: String,
    outcome: Option<String>,
    reason: Option<String>,
    requested_by: Option<Uuid>,
    requested_by_name: Option<String>,
    stopped_by: Option<Uuid>,
    stopped_by_name: Option<String>,
    created_at: DateTime<Utc>,
    finished_at: Option<DateTime<Utc>>,
    release_before: Option<Uuid>,
    release_before_number: Option<i32>,
    instance_away: bool,
    confirm_until: Option<DateTime<Utc>>,
    run_until: Option<DateTime<Utc>>,
    tasks: Value,
    check_finished_at: Option<DateTime<Utc>>,
    check_seconds: Option<i32>,
}

macro_rules! try_select {
    () => {
        "SELECT t.id, t.environment_id, e.name AS environment_name, t.branch, t.commit, \
         t.dag_id, t.state, t.outcome, t.reason, t.requested_by, \
         COALESCE(NULLIF(ru.name, ''), ru.email::text) AS requested_by_name, t.stopped_by, \
         COALESCE(NULLIF(su.name, ''), su.email::text) AS stopped_by_name, t.created_at, \
         t.finished_at, r.id AS release_before, r.number AS release_before_number, \
         (i.id IS NULL OR i.desired = 'stopped' \
          OR i.phase IN ('stopping', 'stopped', 'blocked')) AS instance_away, \
         t.confirm_until, t.run_until, t.tasks, c.finished_at AS check_finished_at, \
         c.seconds AS check_seconds \
         FROM airflow.tries t \
         JOIN dbt.environments e ON e.id = t.environment_id AND e.project_id = t.project_id \
         LEFT JOIN users ru ON ru.id = t.requested_by \
         LEFT JOIN users su ON su.id = t.stopped_by \
         LEFT JOIN dbt.releases r ON r.id = t.release_before AND r.project_id = t.project_id \
         LEFT JOIN airflow.instances i ON i.id = t.instance_id \
         LEFT JOIN airflow.dag_checks c ON c.id = t.dag_check_id"
    };
}

/// Whether the caller may stop a try of this environment that somebody else started.
pub(crate) type MayStop = std::collections::HashSet<Uuid>;

async fn dtos(
    db: &Db,
    rows: Vec<TryRow>,
    caller: Uuid,
    may_stop: &MayStop,
) -> DbtResult<Vec<DbtTry>> {
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let steps: Vec<TryStep> = sqlx::query_as(
            "SELECT step, state, started_at, finished_at, code, done, total FROM airflow.steps \
              WHERE try_id = $1 ORDER BY started_at, id",
        )
        .bind(r.id)
        .fetch_all(&db.pool)
        .await
        .map_err(internal)?;
        let state = try_state(&r.state);
        let outcome: Option<DbtTryOutcome> = parsed(r.outcome);
        let stop = state != DbtTryState::Done
            && (r.requested_by == Some(caller) || may_stop.contains(&r.environment_id));
        out.push(DbtTry {
            id: r.id,
            environment_id: r.environment_id,
            environment_name: r.environment_name,
            branch: r.branch,
            commit: r.commit,
            dag_id: r.dag_id,
            state,
            outcome,
            reason: parsed(r.reason),
            started_by: user(r.requested_by, r.requested_by_name),
            stopped_by: user(r.stopped_by, r.stopped_by_name),
            created_at: r.created_at,
            finished_at: r.finished_at,
            release_before: release_ref(r.release_before, r.release_before_number),
            waiting_for_instance: state == DbtTryState::Returning && r.instance_away,
            confirm_until: r.confirm_until,
            run_until: r.run_until,
            lines: try_lines(
                state,
                outcome,
                (r.check_finished_at, r.check_seconds),
                &steps,
            ),
            tasks: serde_json::from_value(r.tasks).map_err(|e| Error::Internal(e.into()))?,
            restored: Vec::new(),
            viewer_can: DbtTryViewerCan { stop },
        });
    }
    Ok(out)
}

/// Which tries are asked for.
#[derive(Debug, Default)]
pub(crate) struct TryFilter {
    pub id: Option<Uuid>,
    pub environment: Option<Uuid>,
    pub commit: Option<String>,
    pub limit: i64,
}

/// Newest first.
pub(crate) async fn tries(
    db: &Db,
    project: Uuid,
    f: TryFilter,
    caller: Uuid,
    may_stop: &MayStop,
) -> DbtResult<Vec<DbtTry>> {
    let rows: Vec<TryRow> = sqlx::query_as(concat!(
        try_select!(),
        " WHERE t.project_id = $1 AND ($2::uuid IS NULL OR t.id = $2) \
           AND ($3::uuid IS NULL OR t.environment_id = $3) \
           AND ($4::text IS NULL OR t.commit = $4) \
         ORDER BY t.created_at DESC, t.id DESC LIMIT $5"
    ))
    .bind(project)
    .bind(f.id)
    .bind(f.environment)
    .bind(f.commit)
    .bind(f.limit)
    .fetch_all(&db.pool)
    .await
    .map_err(internal)?;
    dtos(db, rows, caller, may_stop).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(name: &str, state: &str) -> TryStep {
        TryStep {
            step: name.into(),
            state: state.into(),
            started_at: Utc::now(),
            finished_at: (state != "running").then(Utc::now),
            code: None,
            done: None,
            total: None,
        }
    }

    /// For every state and every outcome: four lines in order, and the one of the state runs.
    #[test]
    fn a_try_has_its_four_lines_in_every_state_and_outcome() {
        use DbtTryLineState as L;
        use DbtTryOutcome as O;
        let states = [
            ("draining", Some(1)),
            ("pointing", Some(1)),
            ("confirming", Some(1)),
            ("running", Some(2)),
            ("stopping", Some(2)),
            ("returning", Some(3)),
            ("restoring", Some(3)),
            ("done", None),
        ];
        let outcomes = [
            None,
            Some(O::Passed),
            Some(O::RunFailed),
            Some(O::NotLoaded),
            Some(O::Stopped),
            Some(O::TimeLimit),
            Some(O::Error),
        ];
        for (state, running) in states {
            for outcome in outcomes {
                let lines = try_lines(try_state(state), outcome, (None, None), &[]);
                let names: Vec<_> = lines.iter().map(|l| l.line).collect();
                use DbtTryLineName as N;
                assert_eq!(names, [N::Checking, N::Loading, N::Running, N::Returning]);
                assert_eq!(lines[0].state, L::Done);
                for (i, line) in lines.iter().enumerate().skip(1) {
                    let never_ran =
                        i == 2 && matches!(outcome, Some(O::NotLoaded) | Some(O::Stopped));
                    let want = if never_ran {
                        L::Skipped
                    } else if running == Some(i) {
                        L::Running
                    } else {
                        L::Pending
                    };
                    assert_eq!(line.state, want, "{state} {outcome:?} line {i}");
                }
            }
        }
    }

    #[test]
    fn a_stopped_try_that_ran_keeps_its_running_line() {
        let lines = try_lines(
            DbtTryState::Done,
            Some(DbtTryOutcome::Stopped),
            (None, None),
            &[step("running", "done"), step("stopping", "done")],
        );
        assert_eq!(lines[2].state, DbtTryLineState::Done);
        assert_eq!(lines[3].state, DbtTryLineState::Pending);
    }
}
