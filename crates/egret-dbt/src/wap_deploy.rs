//! The phase machine of a write-audit-publish deployment (spec §4.2):
//! `granting → writing → auditing → publishing → gc`.
//!
//! `activate` leaves a deployment of a WAP environment in `deploying` with `phase = granting`;
//! [`drive`] then runs it. The engine, the access guard and the dbt build are traits, so the
//! machine is tested without a cluster. A red audit or a publish error ends in `failed` with
//! `failed_phase`; the published views and the environment's release are untouched until every
//! view is published.

use chrono::Utc;
use egret_dbt_api::{
    DbtDeploymentPhaseEvent, DbtDeploymentWap, DbtWapAudit, DbtWapAuditTest, DbtWapGcState,
    DbtWapPublish,
};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use uuid::Uuid;

use crate::ci_guard::{wap_build_schema_name, wap_schema_name, CiSchemaGuard, CiSchemaRequest};
use crate::release_store::ReleaseRepo;
use crate::wap_adopt::{
    adopt, collision_message, create_missing_view, create_view, ident, record_adoption,
    save_adoption_marker, AdoptOwner, AdoptionMarker, AdoptionTable, Retry, WapError, WapSql,
    WapTarget,
};
use crate::wap_gc::{collect, GcEnv};

pub use crate::ci_guard::GRANT_NOT_EFFECTIVE;

/// What one deployment builds and where.
#[derive(Debug, Clone)]
pub struct DeployJob {
    pub workspace: Uuid,
    pub project: Uuid,
    pub environment: Uuid,
    pub deployment: Uuid,
    pub release: Uuid,
    /// `dbt.releases.number`: the `n` of `<schema>__r<n>`.
    pub number: i32,
    pub database: Uuid,
    pub catalog: String,
    /// The environment's target schema.
    pub schema: String,
    pub run_as: String,
    pub adopted: bool,
    /// A rollback republishes the views of an earlier release: no build, no audit.
    pub rollback: bool,
    /// A rerun's build number (`deployments.wap.build`): its release schema is
    /// `<schema>__r<number>_<build>` so it never writes into the tables readers see.
    pub build: Option<i64>,
    /// A rerun builds every model in that fresh schema (no `state:modified+` baseline).
    pub full: bool,
    /// The claim of the worker that holds the deployment.
    pub claim: String,
}

/// The path of the first file in `files` (path, content) that defines its own
/// `generate_schema_name` macro, which write-audit-publish supplies itself (`wap_macro_conflict`).
pub fn macro_conflict(files: &[(&str, &str)]) -> Option<String> {
    const NAME: &str = "generate_schema_name";
    files.iter().find_map(|(path, text)| {
        text.match_indices(NAME)
            .any(|(i, _)| {
                let before = text[..i].trim_end();
                let after = text[i + NAME.len()..].trim_start();
                let Some(before) = before.strip_suffix("macro") else {
                    return false;
                };
                let before = before.trim_end();
                let tag = before.strip_suffix(['-', '+']).unwrap_or(before);
                tag.ends_with("{%") && after.starts_with('(')
            })
            .then(|| path.to_string())
    })
}

/// The unique id of the first macro in a compiled `manifest.json` that is a
/// `generate_schema_name` of the project or of a package (anything but dbt's own): the build
/// supplies this macro itself, so another one conflicts (`wap_macro_conflict`). A manifest that
/// does not parse is a conflict too (fail closed).
pub fn manifest_macro_conflict(manifest: &[u8]) -> Option<String> {
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(manifest) else {
        return Some("manifest.json is not JSON".into());
    };
    v.get("macros")?.as_object()?.iter().find_map(|(id, m)| {
        let name = m.get("name").and_then(|n| n.as_str());
        let pkg = m.get("package_name").and_then(|n| n.as_str());
        (name == Some("generate_schema_name") && pkg != Some("dbt")).then(|| id.clone())
    })
}

impl DeployJob {
    /// The release's canonical schema, `<base>__r<number>`: where adoption moves the tables that
    /// lived in the published schema.
    pub fn adopt_schema(&self, base: &str) -> String {
        wap_schema_name(base, self.number)
    }

    /// Where this deployment builds: `<base>__r<number>`, or `<base>__r<number>_<build>` for a
    /// rerun of the release.
    pub fn release_schema(&self, base: &str) -> String {
        match self.build {
            Some(b) => wap_build_schema_name(base, self.number, b),
            None => wap_schema_name(base, self.number),
        }
    }

    fn target(&self) -> WapTarget {
        WapTarget {
            workspace: self.workspace,
            database: self.database,
            catalog: self.catalog.clone(),
            run_as: self.run_as.clone(),
        }
    }
}

/// A model to publish: the published schema it belongs to and its name.
#[derive(Debug, Clone)]
pub struct WapModel {
    pub schema: String,
    pub name: String,
}

#[derive(Debug, Clone)]
pub struct BuildOut {
    /// The run that built the release schema (its log).
    pub run_id: Option<Uuid>,
    pub rebuilt: i32,
    pub reused: i32,
    /// Every model to publish, in DAG order.
    pub models: Vec<WapModel>,
}

#[derive(Debug, Clone)]
pub struct AuditTest {
    pub name: String,
    /// `pass`, `fail`, `error` or `skipped`.
    pub status: String,
    pub model: Option<String>,
}

#[derive(Debug, Clone)]
pub struct AuditOut {
    pub tests: Vec<AuditTest>,
}

/// What has to happen between `dbt parse` and `dbt build`: the tables that hold history are
/// copied into the build schema.
#[async_trait::async_trait]
pub trait BeforeBuild: Send + Sync {
    /// `manifest` is the build's own `manifest.json`, `selected` the unique ids the build picks
    /// (`None`: all of them) and `limit` how long the build itself may take. On an error the
    /// build must not run.
    async fn run(
        &self,
        manifest: &[u8],
        selected: Option<&[String]>,
        limit: Duration,
    ) -> Result<(), String>;
}

/// The seam to the dbt pod.
#[async_trait::async_trait]
pub trait WapBuilder: Send + Sync {
    /// The published schemas the build writes to (each gets a `__r<n>` twin).
    async fn schemas(&self, job: &DeployJob) -> Result<Vec<String>, String>;
    /// `dbt parse`, then `before`, then `dbt build --select state:modified+ --defer …` into the
    /// `__r<n>` schemas.
    async fn write(&self, job: &DeployJob, before: &dyn BeforeBuild) -> Result<BuildOut, String>;
    /// The tests of the build: every node must pass.
    async fn audit(&self, job: &DeployJob) -> Result<AuditOut, String>;
    /// Stops a pod a worker that is gone left running (`deployments.wap.pod`).
    async fn stop_pod(&self, _pod: &str) {}
}

pub struct DeployDeps<'a> {
    pub pool: &'a PgPool,
    pub sql: &'a dyn WapSql,
    pub guard: &'a dyn CiSchemaGuard,
    pub builder: &'a dyn WapBuilder,
    pub audit: Option<&'a egret_audit::AuditSink>,
    pub retry: Retry,
    /// How often a running deployment says it is alive ([`HEARTBEAT`]).
    pub beat: std::time::Duration,
}

pub const HEARTBEAT: std::time::Duration = std::time::Duration::from_secs(30);

/// How many times a deployment whose worker died is taken up again before it is failed.
const MAX_RESUMES: i64 = 2;

type R<T> = Result<T, sqlx::Error>;

const LOAD: &str = "\
SELECT p.workspace_id, d.project_id, d.environment_id, d.release_id, r.number, \
       p.engine_database_id, e.target_catalog, e.target_schema, e.run_as_principal, e.wap, d.kind, \
       d.wap, d.phase \
  FROM dbt.deployments d \
  JOIN dbt.projects p ON p.id = d.project_id \
  JOIN dbt.releases r ON r.id = d.release_id \
  JOIN dbt.environments e ON e.id = d.environment_id \
 WHERE d.id = $1";

/// The phases of write-audit-publish, as SQL. The others of `deployments.phase` are Airflow's.
macro_rules! wap_phases {
    () => {
        "('granting','writing','auditing','publishing','gc')"
    };
}

/// Drives every WAP deployment nobody holds. One whose worker stopped saying it is alive for
/// `lost_after` is taken up again: from the start in a fresh build schema, or, once publishing
/// had begun, by publishing what was already built and audited. After [`MAX_RESUMES`] of those
/// it is failed (`worker_lost`) and the views are put back. Returns how many were driven.
pub async fn drive_due(
    deps: &DeployDeps<'_>,
    only_workspace: Option<Uuid>,
    lost_after: std::time::Duration,
) -> R<usize> {
    let lost: Vec<(Uuid, String, String, i64, String)> = sqlx::query_as(concat!(
        "SELECT d.id, d.phase, d.kind, COALESCE((d.wap->>'resumes')::bigint, 0), \
                COALESCE(d.wap->>'claim', '') \
           FROM dbt.deployments d JOIN dbt.projects p ON p.id = d.project_id \
          WHERE d.status = 'deploying' AND d.wap ? 'heartbeat' AND d.phase IN ",
        wap_phases!(),
        " AND d.updated_at < now() - make_interval(secs => $1) \
            AND ($2::uuid IS NULL OR p.workspace_id = $2) LIMIT 10"
    ))
    .bind(lost_after.as_secs_f64())
    .bind(only_workspace)
    .fetch_all(deps.pool)
    .await?;
    for (id, phase, kind, resumes, old) in lost {
        tracing::warn!(deployment = %id, phase, resumes, "write-audit-publish deployment lost its worker");
        // Taken from the old claim in one statement, so only one worker gets it and the old one,
        // if it wakes up, can change nothing.
        let claim = Uuid::new_v4().to_string();
        let taken = sqlx::query(
            "UPDATE dbt.deployments SET updated_at = now(), wap = wap || \
               jsonb_build_object('claim', $2::text, 'resumes', $4::bigint) \
             WHERE id = $1 AND status = 'deploying' AND COALESCE(wap->>'claim', '') = $3 \
               AND updated_at < now() - make_interval(secs => $5)",
        )
        .bind(id)
        .bind(&claim)
        .bind(&old)
        .bind(resumes + 1)
        .bind(lost_after.as_secs_f64())
        .execute(deps.pool)
        .await?
        .rows_affected();
        if taken == 0 {
            continue;
        }
        // The lease ran out and the claim is ours: the old worker's pod may run on for hours and
        // write beside its successor. Stopped before the key goes, so a worker that dies here
        // leaves it to the next one.
        let pod: Option<String> =
            sqlx::query_scalar("SELECT wap->>'pod' FROM dbt.deployments WHERE id = $1")
                .bind(id)
                .fetch_one(deps.pool)
                .await?;
        if let Some(pod) = pod {
            deps.builder.stop_pod(&pod).await;
            sqlx::query(
                "UPDATE dbt.deployments SET wap = wap - 'pod' \
                 WHERE id = $1 AND wap->>'claim' = $2",
            )
            .bind(id)
            .bind(&claim)
            .execute(deps.pool)
            .await?;
        }
        if resumes >= MAX_RESUMES {
            let m = Machine::load(deps, id, claim).await?;
            m.give_up().await?;
            continue;
        }
        // What the dead worker may still be writing is left behind: a fresh build schema.
        if phase != "publishing" && kind != "rollback" {
            sqlx::query(
                "UPDATE dbt.deployments SET wap = (wap - 'schemas') || jsonb_build_object( \
                   'build', nextval('dbt.wap_build_seq'), 'abandoned', \
                   COALESCE(wap->'abandoned', '[]'::jsonb) || COALESCE(wap->'schemas', '[]'::jsonb)) \
                 WHERE id = $1 AND wap->>'claim' = $2",
            )
            .bind(id)
            .bind(&claim)
            .execute(deps.pool)
            .await?;
        }
        sqlx::query(
            "UPDATE dbt.deployments SET wap = wap - 'heartbeat' - 'claim' \
             WHERE id = $1 AND wap->>'claim' = $2",
        )
        .bind(id)
        .bind(&claim)
        .execute(deps.pool)
        .await?;
    }
    let ids: Vec<Uuid> = sqlx::query_scalar(concat!(
        "SELECT d.id FROM dbt.deployments d JOIN dbt.projects p ON p.id = d.project_id \
         WHERE d.status = 'deploying' AND NOT (d.wap ? 'heartbeat') AND d.phase IN ",
        wap_phases!(),
        " AND ($1::uuid IS NULL OR p.workspace_id = $1) ORDER BY d.updated_at LIMIT 10"
    ))
    .bind(only_workspace)
    .fetch_all(deps.pool)
    .await?;
    for id in &ids {
        drive(deps, *id).await?;
    }
    Ok(ids.len())
}

#[async_trait::async_trait]
impl<'a, 'b> AdoptOwner for Machine<'a, 'b> {
    async fn held(&self) -> Result<bool, sqlx::Error> {
        self.owned().await
    }
}

/// Runs the deployment from `granting` to the end, or takes up the publishing a dead worker left.
/// A deployment that is not `deploying` with a phase, or that another worker already holds, is
/// left alone.
pub async fn drive(deps: &DeployDeps<'_>, deployment: Uuid) -> R<()> {
    let claim = Uuid::new_v4().to_string();
    let claimed: Option<Uuid> = sqlx::query_scalar(concat!(
        "UPDATE dbt.deployments SET wap = wap || \
           jsonb_build_object('heartbeat', now()::text, 'claim', $2::text), updated_at = now() \
         WHERE id = $1 AND status = 'deploying' AND phase IN ",
        wap_phases!(),
        " AND NOT (wap ? 'heartbeat') RETURNING id"
    ))
    .bind(deployment)
    .bind(&claim)
    .fetch_optional(deps.pool)
    .await?;
    if claimed.is_none() {
        return Ok(());
    }
    Machine::load(deps, deployment, claim).await?.run().await
}

struct Machine<'a, 'b> {
    deps: &'a DeployDeps<'b>,
    job: DeployJob,
    /// Who holds the deployment; every change checks it.
    claim: String,
    phase_at_start: String,
}

/// How a `create_view` failure during publish is treated: a lost claim and a database error
/// propagate (the worker is taken up again); a refused view is a publish failure.
#[derive(Debug, PartialEq, Eq)]
enum ViewMoveError {
    Lost,
    Database(String),
    Failed(String),
}

fn view_move_error(e: WapError) -> ViewMoveError {
    match e {
        WapError::Lost => ViewMoveError::Lost,
        WapError::Database(m) => ViewMoveError::Database(m),
        other => ViewMoveError::Failed(other.to_string()),
    }
}

/// Why the machine stopped: the phase, the code in `error` and a line for the timeline.
struct Stop {
    phase: &'static str,
    error: &'static str,
    kind: Option<&'static str>,
    detail: String,
}

impl Stop {
    fn new(phase: &'static str, error: &'static str, detail: String) -> Self {
        Self {
            phase,
            error,
            kind: None,
            detail: line(&detail),
        }
    }
}

fn line(s: &str) -> String {
    s.lines().next().unwrap_or("").chars().take(300).collect()
}

/// Whether the engine refused the statement for a missing right: retrying cannot help.
fn rights_refused(e: &str) -> bool {
    let e = e.to_ascii_lowercase();
    e.contains("access denied") || e.contains("permission denied") || e.contains("not authorized")
}

/// The refusal for the first table of `marker` whose name egret would not put in a statement:
/// such a name must never be recorded, or no later deployment could finish the adoption.
fn unusable_name(catalog: &str, base: &str, marker: &AdoptionMarker) -> Option<String> {
    let table = marker.tables.iter().find(|t| ident(&t.name).is_err())?;
    Some(format!(
        "rename the table {catalog}.{base}.{} and deploy again: safe publish only takes names of \
         a-z, 0-9 and _, at most 63 characters",
        table.name
    ))
}

/// The refusal when a release schema cannot be shown to be this environment's own.
fn shared_schema_message(catalog: &str, base: &str, schema: &str) -> String {
    format!(
        "another environment publishes to the same schema {catalog}.{base} and the tables of \
         {catalog}.{schema} cannot be shown to be this environment's: give each environment its \
         own schema, then deploy again"
    )
}

/// Puts the reader's sentence before the engine's own line, where the 300-character cut cannot
/// drop it.
fn with_tail(message: String, tail: &str) -> String {
    match message.split_once(" Engine: ") {
        Some((head, engine)) => format!("{head} {tail} Engine: {engine}"),
        None => format!("{message} {tail}"),
    }
}

/// Copies the published table of every incremental model and snapshot this deployment is about to
/// build into the build schema, so `dbt build` adds to it instead of starting empty. Which models
/// those are comes from `manifest`, the build's own; `selected` is what the build picks (`None`:
/// everything). The source is the schema the published view points at now. All copies together
/// may take `limit`.
async fn carry_history_tables(
    deps: &DeployDeps<'_>,
    j: &DeployJob,
    manifest: &[u8],
    selected: Option<&[String]>,
    limit: Duration,
) -> Result<(), String> {
    let deadline = Instant::now() + limit;
    let views: Value = sqlx::query_scalar(
        "SELECT COALESCE(wap->'views', '{}'::jsonb) FROM dbt.environments WHERE id = $1",
    )
    .bind(j.environment)
    .fetch_one(deps.pool)
    .await
    .map_err(|e| e.to_string())?;
    let target_schema = j.release_schema(&j.schema);
    let published = |name: &str| {
        views
            .get(format!("{}.{name}", j.schema))
            .and_then(Value::as_str)
            .filter(|s| *s != target_schema)
    };
    let target = j.target();
    for node in crate::wap_carry::history_nodes(manifest)? {
        if node.full_refresh || selected.is_some_and(|s| !s.contains(&node.unique_id)) {
            continue;
        }
        let Some(src) = published(&node.name).or_else(|| published(&node.relation)) else {
            continue;
        };
        let failed = |e: String| format!("could not carry {} into the build: {e}", node.relation);
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(failed("the copy timed out".into()));
        }
        crate::wap_carry::copy_table(
            deps.sql,
            &target,
            &j.catalog,
            src,
            &target_schema,
            &node.relation,
            left,
        )
        .await
        .map_err(failed)?;
    }
    Ok(())
}

/// The carry of history tables, run by the builder between `dbt parse` and `dbt build`.
struct Carry<'m, 'a, 'b> {
    machine: &'m Machine<'a, 'b>,
    failed: AtomicBool,
}

#[async_trait::async_trait]
impl BeforeBuild for Carry<'_, '_, '_> {
    async fn run(
        &self,
        manifest: &[u8],
        selected: Option<&[String]>,
        limit: Duration,
    ) -> Result<(), String> {
        let m = self.machine;
        // A copy can run for hours: stop it (and its statement) once the deployment is no longer
        // this worker's, because it was ended or taken over.
        let lost = async {
            let every = m.deps.beat.min(Duration::from_secs(5));
            loop {
                tokio::time::sleep(every).await;
                if matches!(m.owned().await, Ok(false)) {
                    break;
                }
            }
        };
        let out = tokio::select! {
            out = carry_history_tables(m.deps, &m.job, manifest, selected, limit) => out,
            () = lost => Err("the deployment was taken from this worker".into()),
        };
        self.failed.store(out.is_err(), Ordering::Relaxed);
        out?;
        match m.owned().await {
            Ok(true) => Ok(()),
            _ => Err("the deployment was taken from this worker".into()),
        }
    }
}

impl<'a, 'b> Machine<'a, 'b> {
    async fn run(&self) -> R<()> {
        let beat = async {
            loop {
                tokio::time::sleep(self.deps.beat).await;
                let _ = sqlx::query(
                    "UPDATE dbt.deployments SET updated_at = now(), \
                     wap = jsonb_set(wap, '{heartbeat}', to_jsonb(now()::text)) \
                     WHERE id = $1 AND status = 'deploying' AND wap->>'claim' = $2",
                )
                .bind(self.job.deployment)
                .bind(&self.claim)
                .execute(self.deps.pool)
                .await;
            }
        };
        let out = async {
            match self.phases().await? {
                Ok(()) => Ok(()),
                Err(stop) => self.fail(stop).await,
            }
        };
        let out: R<()> = tokio::select! {
            out = out => out,
            () = beat => Ok(()),
        };
        match out {
            // Another worker took the deployment over (or it was ended): nothing left to do here.
            Err(sqlx::Error::RowNotFound) if !self.owned().await? => Ok(()),
            out => out,
        }
    }

    async fn load(deps: &'a DeployDeps<'b>, deployment: Uuid, claim: String) -> R<Self> {
        type Row = (
            Uuid,
            Uuid,
            Uuid,
            Uuid,
            i32,
            Uuid,
            String,
            String,
            String,
            Value,
            String,
            Value,
            Option<String>,
        );
        let (
            workspace,
            project,
            environment,
            release,
            number,
            database,
            catalog,
            schema,
            run_as,
            env_wap,
            kind,
            dep_wap,
            phase,
        ): Row = sqlx::query_as(LOAD)
            .bind(deployment)
            .fetch_one(deps.pool)
            .await?;
        let mut job = DeployJob {
            workspace,
            project,
            environment,
            deployment,
            release,
            number,
            database,
            catalog,
            schema,
            run_as,
            adopted: crate::wap::wap_state(&env_wap).adopted,
            rollback: kind == "rollback",
            build: dep_wap.get("build").and_then(Value::as_i64),
            full: kind == "redeploy",
            claim: claim.clone(),
        };
        // `<schema>__r<n>` may be what readers see: adoption moves the live tables there, and a
        // release deployed before may have built there. Such a build gets a schema of its own.
        if job.build.is_none() && !job.rollback && phase.as_deref() != Some("publishing") {
            let taken: bool = !job.adopted
                || sqlx::query_scalar(
                    // An earlier deployment that failed published nothing, so it is in no
                    // ledger row, and its tables are still in the schema it named.
                    "SELECT EXISTS (SELECT 1 FROM dbt.release_schema_refs \
                      WHERE environment_id = $1 AND release_id = $2) \
                     OR EXISTS (SELECT 1 FROM dbt.deployments \
                      WHERE environment_id = $1 AND release_id = $2 AND id <> $3 \
                        AND wap ?| array['schemas', 'abandoned'])",
                )
                .bind(environment)
                .bind(release)
                .bind(deployment)
                .fetch_one(deps.pool)
                .await?;
            if taken {
                job.build = sqlx::query_scalar(
                    "UPDATE dbt.deployments SET wap = jsonb_set(wap, '{build}', \
                       to_jsonb(nextval('dbt.wap_build_seq'))) \
                     WHERE id = $1 AND wap->>'claim' = $2 RETURNING (wap->>'build')::bigint",
                )
                .bind(deployment)
                .bind(&claim)
                .fetch_one(deps.pool)
                .await?;
            }
        }
        Ok(Self {
            deps,
            job,
            claim,
            phase_at_start: phase.unwrap_or_default(),
        })
    }

    async fn owned(&self) -> R<bool> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM dbt.deployments \
              WHERE id = $1 AND status = 'deploying' AND wap->>'claim' = $2)",
        )
        .bind(self.job.deployment)
        .bind(&self.claim)
        .fetch_one(self.deps.pool)
        .await
    }

    /// `RowNotFound` when this worker no longer holds the deployment.
    async fn alive(&self) -> R<()> {
        if self.owned().await? {
            Ok(())
        } else {
            Err(sqlx::Error::RowNotFound)
        }
    }

    /// The deployment's `wap` field `key`.
    async fn stored(&self, key: &str) -> R<Option<Value>> {
        sqlx::query_scalar("SELECT wap->$2 FROM dbt.deployments WHERE id = $1")
            .bind(self.job.deployment)
            .bind(key)
            .fetch_one(self.deps.pool)
            .await
    }

    async fn store(&self, patch: Value) -> R<()> {
        let n = sqlx::query(
            "UPDATE dbt.deployments SET wap = wap || $2 \
             WHERE id = $1 AND status = 'deploying' AND wap->>'claim' = $3",
        )
        .bind(self.job.deployment)
        .bind(patch)
        .bind(&self.claim)
        .execute(self.deps.pool)
        .await?
        .rows_affected();
        if n == 0 {
            return Err(sqlx::Error::RowNotFound);
        }
        Ok(())
    }

    /// The views this deployment will move, as `(schema.model, release schema)`.
    async fn plan(&self) -> R<Vec<(String, String)>> {
        Ok(self
            .stored("plan")
            .await?
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default())
    }

    /// Fails a deployment nobody could finish, first putting the views back.
    async fn give_up(&self) -> R<()> {
        let phase = match self.phase_at_start.as_str() {
            "publishing" => {
                self.revert(&self.plan().await?).await?;
                "publishing"
            }
            "writing" => "writing",
            "auditing" => "auditing",
            _ => "granting",
        };
        self.fail(Stop {
            phase,
            error: "worker_lost",
            kind: Some("worker_lost"),
            detail: "the worker running the deployment stopped".into(),
        })
        .await
    }

    /// The environment's unfinished adoption marker, when it has one.
    async fn adoption_marker(&self) -> R<Option<AdoptionMarker>> {
        let raw: Option<Value> =
            sqlx::query_scalar("SELECT wap->'adopting' FROM dbt.environments WHERE id = $1")
                .bind(self.job.environment)
                .fetch_optional(self.deps.pool)
                .await?
                .flatten();
        Ok(raw.and_then(|v| serde_json::from_value(v).ok()))
    }

    /// The marker for a fresh adoption, or, when the old code left tables in an earlier release
    /// schema without a marker, the one derived from that release's manifest.
    async fn derive_adoption(&self, target: &WapTarget) -> Result<AdoptionMarker, String> {
        let j = &self.job;
        let base_tables = self
            .deps
            .sql
            .base_tables_in(target, &j.schema)
            .await
            .map_err(|e| {
                format!(
                    "could not read the tables of {}.{}: {e}",
                    j.catalog, j.schema
                )
            })?;
        let include_self = self.phase_at_start == "writing";
        let earlier: Vec<i32> = sqlx::query_scalar(
            "SELECT DISTINCT r.number FROM dbt.deployments d \
               JOIN dbt.releases r ON r.id = d.release_id \
              WHERE d.environment_id = $1 AND d.project_id = $2 \
                AND (d.id <> $3 OR $4::bool) \
                AND d.requested_at <= \
                    (SELECT requested_at FROM dbt.deployments WHERE id = $3) \
                AND (d.wap ?| array['schemas', 'abandoned'] OR d.failed_phase = 'writing' \
                     OR d.id = $3) \
              ORDER BY r.number",
        )
        .bind(j.environment)
        .bind(j.project)
        .bind(j.deployment)
        .bind(include_self)
        .fetch_all(self.deps.pool)
        .await
        .map_err(|e| e.to_string())?;
        let mut candidates: std::collections::BTreeMap<String, std::collections::BTreeSet<String>> =
            std::collections::BTreeMap::new();
        for number in earlier {
            let schema = crate::ci_guard::wap_schema_name(&j.schema, number);
            let raw = self
                .deps
                .sql
                .base_tables_in(target, &schema)
                .await
                .map_err(|e| format!("could not read the tables of {}.{schema}: {e}", j.catalog))?;
            if raw.is_empty() {
                continue;
            }
            if self.claimed_by_another(&schema, number).await? {
                return Err(shared_schema_message(&j.catalog, &j.schema, &schema));
            }
            candidates
                .entry(schema)
                .or_default()
                .extend(raw.into_iter().map(|t| t.to_ascii_lowercase()));
        }
        let mut name_schemas: std::collections::BTreeMap<String, Vec<String>> =
            std::collections::BTreeMap::new();
        for (schema, tables) in &candidates {
            for name in tables {
                name_schemas
                    .entry(name.clone())
                    .or_default()
                    .push(schema.clone());
            }
        }
        for (name, schemas) in &name_schemas {
            if schemas.len() > 1 {
                let said: Vec<String> = schemas
                    .iter()
                    .map(|s| format!("{}.{s}.{name}", j.catalog))
                    .collect();
                return Err(format!(
                    "cannot decide the pending adoption: the table {}.{} sits in more than one \
                     release schema: {}",
                    j.catalog,
                    name,
                    said.join(" and ")
                ));
            }
        }
        let published_names: std::collections::BTreeSet<String> =
            base_tables.iter().map(|b| b.to_ascii_lowercase()).collect();
        for (name, schemas) in &name_schemas {
            if published_names.contains(name) {
                if let Some(schema) = schemas.first() {
                    return Err(collision_message(&j.catalog, &j.schema, schema, name));
                }
            }
        }
        let default_schema = if candidates.len() == 1 {
            candidates.keys().next().cloned().unwrap_or_default()
        } else {
            j.adopt_schema(&j.schema)
        };
        // New tables move into `default_schema`: never into another environment's.
        if base_tables
            .iter()
            .any(|b| !name_schemas.contains_key(&b.to_ascii_lowercase()))
            && !candidates.contains_key(&default_schema)
            && self.claimed_by_another(&default_schema, j.number).await?
        {
            return Err(shared_schema_message(
                &j.catalog,
                &j.schema,
                &default_schema,
            ));
        }
        let mut entries: Vec<AdoptionTable> = Vec::new();
        for (schema, tables) in &candidates {
            for name in tables {
                entries.push(AdoptionTable {
                    name: name.clone(),
                    schema: schema.clone(),
                });
            }
        }
        let candidate_names: std::collections::BTreeSet<String> =
            name_schemas.into_keys().collect();
        for b in base_tables {
            let b = b.to_ascii_lowercase();
            if !candidate_names.contains(&b) {
                entries.push(AdoptionTable {
                    name: b,
                    schema: default_schema.clone(),
                });
            }
        }
        entries.sort_by(|a, b| a.name.cmp(&b.name).then(a.schema.cmp(&b.schema)));
        Ok(AdoptionMarker { tables: entries })
    }

    /// Whether another environment publishing to the same catalog and schema, on the same engine
    /// database, may have written the release schema `schema` of release number `number`.
    async fn claimed_by_another(&self, schema: &str, number: i32) -> Result<bool, String> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM dbt.environments me \
               JOIN dbt.projects mp ON mp.id = me.project_id \
               JOIN dbt.projects p ON p.engine_database_id = mp.engine_database_id \
               JOIN dbt.environments e ON e.project_id = p.id AND e.id <> me.id \
                AND e.target_catalog = me.target_catalog \
                AND e.target_schema = me.target_schema \
              WHERE me.id = $1 AND ( \
                EXISTS (SELECT 1 FROM dbt.release_schema_refs x \
                   WHERE x.environment_id = e.id AND x.schema_name = $2 AND x.dropped_at IS NULL) \
                OR e.wap->'adopting'->>'schema' = $2 \
                OR e.wap->'adopting'->'tables' @> \
                   jsonb_build_array(jsonb_build_object('schema', $2::text)) \
                OR EXISTS (SELECT 1 FROM jsonb_each_text(COALESCE(e.wap->'views', '{}'::jsonb)) v \
                   WHERE v.value = $2) \
                OR EXISTS (SELECT 1 FROM dbt.deployments d \
                     JOIN dbt.releases r ON r.id = d.release_id \
                   WHERE d.environment_id = e.id AND (d.wap->'schemas' ? $2 \
                     OR d.wap->'abandoned' ? $2 \
                     OR (r.number = $3 AND (d.wap ?| array['schemas', 'abandoned'] \
                          OR d.failed_phase = 'writing'))))))",
        )
        .bind(self.job.environment)
        .bind(schema)
        .bind(number)
        .fetch_one(self.deps.pool)
        .await
        .map_err(|e| e.to_string())
    }

    /// Restores, best effort, the published views of the marker's tables that already moved into
    /// their release schema. Returns `None` when the environment has no marker, else the names
    /// that are still missing after trying each one on its own.
    async fn restore_adoption_views(&self) -> R<Option<Vec<String>>> {
        let Some(marker) = self.adoption_marker().await? else {
            return Ok(None);
        };
        let j = &self.job;
        let t = j.target();
        let base = &j.schema;
        let key = |name: &str| format!("{base}.{name}");
        let all_missing = || {
            let mut v: Vec<String> = marker.tables.iter().map(|x| key(&x.name)).collect();
            v.sort();
            v.dedup();
            v
        };
        let Ok(catalog) = ident(&j.catalog) else {
            return Ok(Some(all_missing()));
        };
        let mut have: std::collections::BTreeMap<String, Vec<String>> =
            std::collections::BTreeMap::new();
        for schema in marker
            .tables
            .iter()
            .map(|x| x.schema.clone())
            .collect::<std::collections::BTreeSet<_>>()
        {
            if ident(&schema).is_err() {
                continue;
            }
            if let Ok(found) = self.deps.sql.base_tables_in(&t, &schema).await {
                have.insert(schema, found);
            }
        }
        let mut counts: std::collections::BTreeMap<String, usize> =
            std::collections::BTreeMap::new();
        for table in &marker.tables {
            *counts.entry(table.name.clone()).or_insert(0) += 1;
        }
        let mut missing = Vec::new();
        for table in &marker.tables {
            if counts.get(&table.name).copied().unwrap_or(0) > 1 {
                missing.push(key(&table.name));
                continue;
            }
            if ident(&table.name).is_err() {
                continue;
            }
            let Some(found) = have.get(&table.schema) else {
                missing.push(key(&table.name));
                continue;
            };
            if !found.iter().any(|h| h == &table.name) {
                continue;
            }
            if create_missing_view(
                self.deps.sql,
                &t,
                catalog,
                base,
                &table.schema,
                &table.name,
                self.deps.retry,
                self,
            )
            .await
            .is_err()
            {
                missing.push(key(&table.name));
            }
        }
        // A name that exists in the published schema is not missing, whatever failed above.
        if !missing.is_empty() {
            if let Ok(have) = self.deps.sql.tables_in(&t, base).await {
                let have: std::collections::BTreeSet<String> =
                    have.iter().map(|n| key(&n.to_ascii_lowercase())).collect();
                missing.retain(|m| !have.contains(m));
            }
        }
        missing.sort();
        missing.dedup();
        Ok(Some(missing))
    }

    /// Writes down what is about to move (the plan, where every view points now, and a ledger row
    /// for every schema built) before the first view moves, so no schema is ever in use without
    /// being known.
    async fn open_publishing(&self, plan: &[(String, String)]) -> R<()> {
        let j = &self.job;
        let mut schemas: Vec<String> = plan.iter().map(|(_, s)| s.clone()).collect();
        for key in ["schemas", "abandoned"] {
            let more: Vec<String> = self
                .stored(key)
                .await?
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_default();
            schemas.extend(more);
        }
        schemas.sort();
        schemas.dedup();
        let mut tx = self.deps.pool.begin().await?;
        sqlx::query(
            "INSERT INTO dbt.release_schema_refs (release_id, environment_id, schema_name) \
             SELECT $1, $2, s FROM unnest($3::text[]) s \
             ON CONFLICT (release_id, environment_id, schema_name) DO UPDATE SET dropped_at = NULL",
        )
        .bind(j.release)
        .bind(j.environment)
        .bind(&schemas)
        .execute(&mut *tx)
        .await?;
        let n = sqlx::query(
            "UPDATE dbt.deployments d SET wap = d.wap || jsonb_build_object( \
               'plan', $3::jsonb, \
               'views_before', COALESCE(d.wap->'views_before', e.wap->'views', '{}'::jsonb)) \
             FROM dbt.environments e \
             WHERE d.id = $1 AND e.id = d.environment_id AND d.status = 'deploying' \
               AND d.wap->>'claim' = $2",
        )
        .bind(j.deployment)
        .bind(&self.claim)
        .bind(json!(plan))
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if n == 0 {
            return Err(sqlx::Error::RowNotFound);
        }
        tx.commit().await
    }

    /// One attempt and its retries of the published-schema lookup (a transient engine error must
    /// not fail a built, audited release); a refusal of rights is final.
    async fn schema_exists(&self, target: &WapTarget, find: &str) -> Result<bool, String> {
        let sql = self.deps.sql;
        let retry = self.deps.retry;
        let mut tries = 0;
        loop {
            tries += 1;
            match sql.query(target, find, 1).await {
                Ok(rows) => return Ok(!rows.rows.is_empty()),
                Err(e) if tries >= retry.attempts || rights_refused(&e) => return Err(e),
                Err(_) => tokio::time::sleep(retry.wait).await,
            }
        }
    }

    /// Creates the published schemas of `plan` that do not exist, before any view moves. One that
    /// exists is only read, so it needs no right to create it. `Err` is the line for the reader.
    async fn published_schemas(&self, plan: &[(String, String)]) -> Result<(), String> {
        let j = &self.job;
        let sql = self.deps.sql;
        let target = j.target();
        let bases: std::collections::BTreeSet<&str> = plan
            .iter()
            .filter_map(|(key, _)| key.split_once('.').map(|(base, _)| base))
            .collect();
        // A name egret would not put in a statement is refused by `publish`.
        let Ok(catalog) = ident(&j.catalog) else {
            return Ok(());
        };
        for base in bases.into_iter().filter(|b| ident(b).is_ok()) {
            let find = format!(
                "SELECT schema_name FROM \"{catalog}\".information_schema.schemata \
                 WHERE schema_name = '{base}'"
            );
            let unknown = |e: String| {
                format!("Could not check that the schema {catalog}.{base} exists. Engine: {e}")
            };
            if self.schema_exists(&target, &find).await.map_err(unknown)? {
                continue;
            }
            let create = format!("CREATE SCHEMA IF NOT EXISTS \"{catalog}\".\"{base}\"");
            if let Err(e) = sql.execute(&target, &create).await {
                // Another publisher may have made it in between.
                if !self.schema_exists(&target, &find).await.map_err(unknown)? {
                    return Err(format!(
                        "The schema {catalog}.{base} is missing and could not be made: create it, \
                         or let {} create schemas in catalog {catalog}. Engine: {e}",
                        j.run_as
                    ));
                }
            }
        }
        Ok(())
    }

    /// Moves every view of `plan`; when one cannot be moved, the ones already moved go back.
    async fn publish(&self, plan: &[(String, String)]) -> R<Result<(), Stop>> {
        let j = &self.job;
        let d = self.deps;
        let target = j.target();
        let repo = ReleaseRepo::new(egret_metastore::Db {
            pool: d.pool.clone(),
        });
        self.alive().await?;
        if let Err(e) = self.published_schemas(plan).await {
            let taken_over = self.phase_at_start == "publishing";
            // A worker that stopped part-way through publishing may have moved some already.
            if taken_over {
                self.revert(plan).await?;
            }
            let (kind, tail) = if taken_over {
                (
                    "publish_failed",
                    "A few views may already show the new release. Deploy again, or roll back.",
                )
            } else {
                ("schema_failed", "No view was switched.")
            };
            return Ok(Err(Stop {
                kind: Some(kind),
                ..Stop::new("publishing", "publish_failed", with_tail(e, tail))
            }));
        }
        for (i, (key, schema)) in plan.iter().enumerate() {
            let Some((Ok(base), Ok(name))) = key.split_once('.').map(|(b, n)| (ident(b), ident(n)))
            else {
                self.revert(&plan[..i]).await?;
                return Ok(Err(Stop::new(
                    "publishing",
                    "bad_model",
                    format!("refusing {key}"),
                )));
            };
            self.alive().await?;
            let moved = match create_view(
                d.sql,
                &target,
                &j.catalog,
                base,
                schema,
                name,
                d.retry,
                Some(self),
            )
            .await
            {
                Ok(()) => repo
                    .record_published_view(j.deployment, key, schema)
                    .await
                    .map_err(|e| (true, format!("could not record the published view: {e:?}"))),
                Err(e) => match view_move_error(e) {
                    ViewMoveError::Lost => return Err(sqlx::Error::RowNotFound),
                    ViewMoveError::Database(m) => return Err(sqlx::Error::Protocol(m)),
                    ViewMoveError::Failed(e) => Err((false, e)),
                },
            };
            if let Err((view_moved, e)) = moved {
                self.revert(&plan[..i + usize::from(view_moved)]).await?;
                return Ok(Err(Stop::new("publishing", "publish_failed", e)));
            }
        }
        Ok(Ok(()))
    }

    /// Points the views of `moved` back where they were before publishing began; a view that did
    /// not exist then is dropped. What cannot be put back stays, is said in the timeline, and its
    /// schema is kept because a view still reads it.
    async fn revert(&self, moved: &[(String, String)]) -> R<()> {
        let j = &self.job;
        let d = self.deps;
        let target = j.target();
        let before = self.stored("views_before").await?.unwrap_or(Value::Null);
        let repo = ReleaseRepo::new(egret_metastore::Db {
            pool: d.pool.clone(),
        });
        let mut stuck = Vec::new();
        for (key, _) in moved {
            let Some((Ok(base), Ok(name))) = key.split_once('.').map(|(b, n)| (ident(b), ident(n)))
            else {
                continue;
            };
            self.alive().await?;
            let back = match before.get(key).and_then(Value::as_str) {
                Some(old) => {
                    match create_view(
                        d.sql,
                        &target,
                        &j.catalog,
                        base,
                        old,
                        name,
                        d.retry,
                        Some(self),
                    )
                    .await
                    {
                        Ok(()) => repo
                            .record_published_view(j.deployment, key, old)
                            .await
                            .is_ok(),
                        Err(e) => match view_move_error(e) {
                            ViewMoveError::Lost => return Err(sqlx::Error::RowNotFound),
                            ViewMoveError::Database(m) => return Err(sqlx::Error::Protocol(m)),
                            ViewMoveError::Failed(_) => false,
                        },
                    }
                }
                None => match ident(&j.catalog) {
                    Ok(cat) => {
                        d.sql
                            .execute(
                                &target,
                                &format!("DROP VIEW IF EXISTS \"{cat}\".\"{base}\".\"{name}\""),
                            )
                            .await
                            .is_ok()
                            && repo.forget_published_view(j.deployment, key).await.is_ok()
                    }
                    Err(_) => false,
                },
            };
            if !back {
                stuck.push(key.as_str());
            }
        }
        if !stuck.is_empty() {
            self.event("revert_failed", Some(line(&stuck.join(", "))))
                .await?;
        }
        Ok(())
    }

    async fn phases(&self) -> R<Result<(), Stop>> {
        let j = &self.job;
        let d = self.deps;
        let stop = |phase, error, detail: String| Stop {
            phase,
            error,
            kind: None,
            detail: line(&detail),
        };
        if self.phase_at_start == "publishing" {
            // Built and audited already: only the views are left.
            let plan = self.plan().await?;
            if !plan.is_empty() {
                let schemas: Vec<String> = self
                    .stored("schemas")
                    .await?
                    .and_then(|v| serde_json::from_value(v).ok())
                    .unwrap_or_default();
                let started = Utc::now();
                if let Err(s) = self.publish(&plan).await? {
                    return Ok(Err(s));
                }
                return self.finish(&schemas, &plan, started).await;
            }
        }

        // ── granting ────────────────────────────────────────────────────────
        // The switch and the deployment refuse a StarRocks project when they are made, but a
        // deployment opened before the project's engine changed still gets here: stop it before
        // any grant is asked for.
        let engine: Option<String> =
            sqlx::query_scalar("SELECT engine FROM query.databases WHERE id = $1")
                .bind(j.database)
                .fetch_optional(d.pool)
                .await?;
        if engine
            .is_some_and(|e| crate::engine::Adapter::of(&e) == crate::engine::Adapter::StarRocks)
        {
            return Ok(Err(stop(
                "granting",
                "wap_unsupported_engine",
                "write-audit-publish is not available on this project's engine".into(),
            )));
        }
        self.event("grants_requested", None).await?;
        if j.rollback {
            return self.rollback().await;
        }
        let bases = match d.builder.schemas(j).await {
            Ok(b) if !b.is_empty() => b,
            Ok(_) => {
                return Ok(Err(stop(
                    "granting",
                    "no_schemas",
                    "the build writes no schema".into(),
                )))
            }
            Err(e) => {
                let code = ["wap_macro_conflict", "wap_catalog_mismatch"]
                    .into_iter()
                    .find(|c| e.starts_with(c))
                    .unwrap_or("plan_failed");
                return Ok(Err(stop("granting", code, e)));
            }
        };
        let mut release_schemas = Vec::new();
        for b in &bases {
            if ident(b).is_err() {
                return Ok(Err(stop(
                    "granting",
                    "bad_schema",
                    format!("refusing the name {b:?}"),
                )));
            }
            release_schemas.push(j.release_schema(b));
        }
        self.store(json!({"schemas": release_schemas})).await?;
        for s in &release_schemas {
            // Deny for everyone else and allow for the run-as account, effective on the engine
            // before the build starts: `protect` returns once the engine has loaded the policy.
            let r = d
                .guard
                .protect(&CiSchemaRequest {
                    workspace_id: j.workspace,
                    engine_database_id: j.database,
                    catalog: j.catalog.clone(),
                    schema: s.clone(),
                    run_as: j.run_as.clone(),
                })
                .await;
            if let Err(e) = r {
                let code = if e.starts_with(GRANT_NOT_EFFECTIVE) {
                    GRANT_NOT_EFFECTIVE
                } else {
                    "grant_failed"
                };
                return Ok(Err(stop("granting", code, e)));
            }
        }
        sqlx::query(
            "UPDATE dbt.deployments SET wap = jsonb_set(wap, '{grants_ready_at}', to_jsonb($2::text)) \
             WHERE id = $1",
        )
        .bind(j.deployment)
        .bind(Utc::now().to_rfc3339())
        .execute(d.pool)
        .await?;
        self.event("grants_effective", None).await?;

        // ── writing ─────────────────────────────────────────────────────────
        self.phase("writing").await?;
        let target = j.target();
        if !j.adopted {
            // First deployment of the environment: its tables move into the recorded release
            // schema and the published names become views (the caller confirmed with
            // `confirm_adopt`). Every later deployment of the environment finishes the adoption
            // its marker names first.
            let existing = self.adoption_marker().await?;
            let refused = |detail: String| Stop {
                kind: Some("adopt_failed"),
                ..stop("writing", "adopt_failed", detail)
            };
            let marker = match existing {
                Some(mut m) => {
                    // The published schema is listed before the release schemas, so a table
                    // renamed in between is still seen in one of them. A listing that fails
                    // stops here: an engine error never means a table is gone.
                    let unread = |schema: &str, e: String| {
                        refused(format!(
                            "could not read the tables of {}.{schema}: {e}",
                            j.catalog
                        ))
                    };
                    let published: std::collections::BTreeSet<String> =
                        match d.sql.base_tables_in(&target, &j.schema).await {
                            Ok(v) => v.into_iter().map(|b| b.to_ascii_lowercase()).collect(),
                            Err(e) => return Ok(Err(unread(&j.schema, e))),
                        };
                    let mut released: std::collections::BTreeMap<String, Vec<String>> =
                        std::collections::BTreeMap::new();
                    for t in &m.tables {
                        if released.contains_key(&t.schema) {
                            continue;
                        }
                        match d.sql.base_tables_in(&target, &t.schema).await {
                            Ok(v) => released.insert(t.schema.clone(), v),
                            Err(e) => return Ok(Err(unread(&t.schema, e))),
                        };
                    }
                    let mut schemas: Vec<String> = released.keys().cloned().collect();
                    schemas.sort();
                    let chosen = if schemas.len() == 1 {
                        schemas[0].clone()
                    } else {
                        j.adopt_schema(&j.schema)
                    };
                    // A recorded table that is in neither schema was dropped or renamed: it
                    // leaves the adoption (a new name joins it below as an ordinary table).
                    let mut gone: Vec<String> = Vec::new();
                    m.tables.retain(|t| {
                        let there = published.contains(&t.name)
                            || released
                                .get(&t.schema)
                                .is_some_and(|h| h.iter().any(|n| n.eq_ignore_ascii_case(&t.name)));
                        if !there {
                            gone.push(t.name.clone());
                        }
                        there
                    });
                    // Tables a direct run made in the published schema while the marker existed
                    // belong to this adoption too: add them to the list and record them.
                    let mut known: std::collections::BTreeSet<String> =
                        m.tables.iter().map(|t| t.name.clone()).collect();
                    let mut added = false;
                    for b in published {
                        if known.insert(b.clone()) {
                            m.tables.push(AdoptionTable {
                                name: b,
                                schema: chosen.clone(),
                            });
                            added = true;
                        }
                    }
                    if let Some(why) = unusable_name(&j.catalog, &j.schema, &m) {
                        return Ok(Err(refused(why)));
                    }
                    if added || !gone.is_empty() {
                        m.tables
                            .sort_by(|a, b| a.name.cmp(&b.name).then(a.schema.cmp(&b.schema)));
                        save_adoption_marker(d.pool, j.deployment, &self.claim, j.environment, &m)
                            .await?;
                    }
                    for name in gone {
                        self.event(
                            "adoption_table_gone",
                            Some(line(&format!(
                                "{}.{}.{name} no longer exists as a table: removed from the \
                                 adoption",
                                j.catalog, j.schema
                            ))),
                        )
                        .await?;
                    }
                    m
                }
                None => {
                    let m = match self.derive_adoption(&target).await {
                        Ok(m) => m,
                        Err(e) => return Ok(Err(refused(e))),
                    };
                    if let Some(why) = unusable_name(&j.catalog, &j.schema, &m) {
                        return Ok(Err(refused(why)));
                    }
                    save_adoption_marker(d.pool, j.deployment, &self.claim, j.environment, &m)
                        .await?;
                    m
                }
            };
            let a = match adopt(d.sql, &target, &j.schema, &marker, d.retry, self).await {
                Ok(a) => a,
                Err(WapError::Lost) => return Err(sqlx::Error::RowNotFound),
                // The claim could not be asked: leave the deployment be; it is taken up again
                // when the heartbeat is old instead of being failed for a database blip.
                Err(WapError::Database(m)) => return Err(sqlx::Error::Protocol(m)),
                Err(e) => {
                    return Ok(Err(Stop {
                        kind: Some("adopt_failed"),
                        ..stop("writing", "adopt_failed", e.to_string())
                    }))
                }
            };
            // Every recorded table (renamed now or resumed from the release schema) keeps its
            // published name. The adopted flag, the views map and the ledger row are written
            // in one transaction guarded by this worker's claim; the marker is removed there.
            let views: serde_json::Map<String, Value> = a
                .renamed
                .iter()
                .chain(a.resumed.iter())
                .map(|t| {
                    (
                        format!("{}.{}", j.schema, t.name),
                        Value::String(t.schema.clone()),
                    )
                })
                .collect();
            record_adoption(
                d.pool,
                j.deployment,
                &self.claim,
                j.environment,
                j.release,
                &a,
                &Value::Object(views),
            )
            .await?;
        }
        self.event("write_started", None).await?;
        let carry = Carry {
            machine: self,
            failed: AtomicBool::new(false),
        };
        let built = match d.builder.write(j, &carry).await {
            Ok(b) => b,
            Err(e) => {
                return Ok(Err(Stop {
                    kind: carry
                        .failed
                        .load(Ordering::Relaxed)
                        .then_some("copy_failed"),
                    ..Stop::new("writing", "build_failed", e)
                }))
            }
        };
        self.alive().await?;
        sqlx::query(
            "UPDATE dbt.deployments SET run_id = $2, \
             wap = wap || jsonb_build_object('models_rebuilt', $3::int, 'models_reused', $4::int) \
             WHERE id = $1",
        )
        .bind(j.deployment)
        .bind(built.run_id)
        .bind(built.rebuilt)
        .bind(built.reused)
        .execute(d.pool)
        .await?;

        // ── auditing ────────────────────────────────────────────────────────
        self.phase("auditing").await?;
        let audit = match d.builder.audit(j).await {
            Ok(a) => a,
            Err(e) => return Ok(Err(stop("auditing", "audit_error", e))),
        };
        let count =
            |f: &dyn Fn(&str) -> bool| audit.tests.iter().filter(|t| f(&t.status)).count() as i32;
        let (passed, skipped) = (
            count(&|s| s == "pass" || s == "success"),
            count(&|s| s == "skipped"),
        );
        let failed = audit.tests.len() as i32 - passed - skipped;
        let summary = DbtWapAudit {
            passed,
            failed,
            skipped,
            tests: audit
                .tests
                .iter()
                .map(|t| DbtWapAuditTest {
                    name: t.name.clone(),
                    status: t.status.clone(),
                    model: t.model.clone(),
                })
                .collect(),
        };
        sqlx::query("UPDATE dbt.deployments SET wap = jsonb_set(wap, '{audit}', $2) WHERE id = $1")
            .bind(j.deployment)
            .bind(serde_json::to_value(&summary).unwrap_or_default())
            .execute(d.pool)
            .await?;
        if failed > 0 || skipped > 0 {
            let names: Vec<&str> = audit
                .tests
                .iter()
                .filter(|t| t.status != "pass" && t.status != "success")
                .map(|t| t.name.as_str())
                .take(5)
                .collect();
            return Ok(Err(Stop {
                phase: "auditing",
                error: "audit_failed",
                kind: Some("audit_failed"),
                detail: line(&names.join(", ")),
            }));
        }
        self.event("audit_passed", None).await?;

        // ── publishing ──────────────────────────────────────────────────────
        let plan: Vec<(String, String)> = built
            .models
            .iter()
            .map(|m| {
                (
                    format!("{}.{}", m.schema, m.name),
                    j.release_schema(&m.schema),
                )
            })
            .collect();
        self.open_publishing(&plan).await?;
        self.phase("publishing").await?;
        let started = Utc::now();
        self.event("publish_started", None).await?;
        if let Err(s) = self.publish(&plan).await? {
            return Ok(Err(s));
        }
        self.finish(&release_schemas, &plan, started).await
    }

    /// A rollback: grant again if needed, then point the published views at the schemas the
    /// target release had them at. Nothing is built or audited, and no data is touched.
    async fn rollback(&self) -> R<Result<(), Stop>> {
        let j = &self.job;
        let d = self.deps;
        let stop = |phase, error, detail: String| Stop {
            phase,
            error,
            kind: None,
            detail: line(&detail),
        };
        // To the release already running: take the rerun back, to the views it replaced.
        let views: Option<Value> = sqlx::query_scalar(
            "SELECT CASE WHEN me.from_release_id = me.release_id THEN \
               (SELECT wap->'views_before' FROM dbt.deployments \
                 WHERE environment_id = $1 AND status = 'active' AND kind = 'redeploy') \
             ELSE \
               (SELECT wap->'views_after' FROM dbt.deployments \
                 WHERE environment_id = $1 AND release_id = $2 AND id <> $3 \
                   AND status IN ('active','superseded') AND wap ? 'views_after' \
                 ORDER BY requested_at DESC, id DESC LIMIT 1) \
             END FROM dbt.deployments me WHERE me.id = $3",
        )
        .bind(j.environment)
        .bind(j.release)
        .bind(j.deployment)
        .fetch_optional(d.pool)
        .await?
        .flatten();
        let Some(Value::Object(map)) = views else {
            return Ok(Err(stop(
                "granting",
                "release_data_gone",
                "no published state recorded".into(),
            )));
        };
        let mut schemas: Vec<String> = map
            .values()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect();
        schemas.sort();
        schemas.dedup();
        self.store(json!({"schemas": schemas})).await?;
        for s in &schemas {
            let r = d
                .guard
                .protect(&CiSchemaRequest {
                    workspace_id: j.workspace,
                    engine_database_id: j.database,
                    catalog: j.catalog.clone(),
                    schema: s.clone(),
                    run_as: j.run_as.clone(),
                })
                .await;
            if let Err(e) = r {
                let code = if e.starts_with(GRANT_NOT_EFFECTIVE) {
                    GRANT_NOT_EFFECTIVE
                } else {
                    "grant_failed"
                };
                return Ok(Err(stop("granting", code, e)));
            }
        }
        self.event("grants_effective", None).await?;
        let plan: Vec<(String, String)> = map
            .iter()
            .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
            .collect();
        self.open_publishing(&plan).await?;
        self.phase("publishing").await?;
        let started = Utc::now();
        self.event("publish_started", None).await?;
        if let Err(s) = self.publish(&plan).await? {
            return Ok(Err(s));
        }
        self.finish(&schemas, &plan, started).await
    }

    /// Pins the release once every view is published, then collects. The GC never fails the
    /// deployment.
    async fn finish(
        &self,
        schemas: &[String],
        published: &[(String, String)],
        started: chrono::DateTime<Utc>,
    ) -> R<Result<(), Stop>> {
        let j = &self.job;
        let d = self.deps;
        let repo = ReleaseRepo::new(egret_metastore::Db {
            pool: d.pool.clone(),
        });
        self.alive().await?;
        let (ws, notes) = match repo
            .finish_wap(j.project, j.deployment, schemas, published)
            .await
        {
            Ok(x) => x,
            Err(_) => {
                return Ok(Err(Stop {
                    phase: "publishing",
                    error: "publish_failed",
                    kind: None,
                    detail: "could not pin the release".into(),
                }))
            }
        };
        sqlx::query("UPDATE dbt.deployments SET wap = wap || $2 WHERE id = $1")
            .bind(j.deployment)
            .bind(json!({"publish": DbtWapPublish {
                started_at: Some(started), finished_at: Some(Utc::now()),
                views: published.len() as i32 }}))
            .execute(d.pool)
            .await?;
        self.event("publish_finished", None).await?;
        for n in notes {
            self.emit(ws, n.action, n.resource_type, n.id, n.detail);
        }
        let gc = collect(
            d.pool,
            d.sql,
            d.guard,
            d.audit,
            &GcEnv {
                workspace: j.workspace,
                project: j.project,
                environment: j.environment,
                database: j.database,
                catalog: j.catalog.clone(),
                run_as: j.run_as.clone(),
            },
        )
        .await;
        let (state, kind, detail) = match gc {
            Ok(o) if o.failed.is_empty() => (DbtWapGcState::Done, "gc_done", None),
            Ok(o) => (
                DbtWapGcState::Failed,
                "gc_failed",
                Some(line(&o.failed[0].1)),
            ),
            Err(e) => (
                DbtWapGcState::Failed,
                "gc_failed",
                Some(line(&e.to_string())),
            ),
        };
        sqlx::query("UPDATE dbt.deployments SET wap = jsonb_set(wap, '{gc}', $2) WHERE id = $1")
            .bind(j.deployment)
            .bind(serde_json::to_value(state).unwrap_or_default())
            .execute(d.pool)
            .await?;
        self.event(kind, detail).await?;
        Ok(Ok(()))
    }

    /// Moves to `phase` (a heartbeat too) and audits the change.
    async fn phase(&self, phase: &'static str) -> R<()> {
        let n = sqlx::query(
            "UPDATE dbt.deployments SET phase = $2, updated_at = now(), \
             wap = jsonb_set(wap, '{heartbeat}', to_jsonb(now()::text)) \
             WHERE id = $1 AND status = 'deploying' AND wap->>'claim' = $3",
        )
        .bind(self.job.deployment)
        .bind(phase)
        .bind(&self.claim)
        .execute(self.deps.pool)
        .await?
        .rows_affected();
        if n == 0 {
            return Err(sqlx::Error::RowNotFound);
        }
        self.emit(
            self.job.workspace,
            "dbt_deployment:phase",
            "dbt_deployment",
            self.job.deployment,
            json!({"actor": "system", "project_id": self.job.project,
                   "environment_id": self.job.environment, "phase": phase}),
        );
        Ok(())
    }

    async fn event(&self, kind: &str, detail: Option<String>) -> R<()> {
        sqlx::query(
            "UPDATE dbt.deployments SET wap = jsonb_set(wap, '{events}', \
             COALESCE(wap->'events', '[]'::jsonb) || $2), updated_at = now() \
             WHERE id = $1 AND wap->>'claim' = $3",
        )
        .bind(self.job.deployment)
        .bind(json!([{"kind": kind, "at": Utc::now().to_rfc3339(), "detail": detail}]))
        .bind(&self.claim)
        .execute(self.deps.pool)
        .await?;
        Ok(())
    }

    async fn fail(&self, mut s: Stop) -> R<()> {
        let base = line(&s.detail);
        s.detail = base;
        let mut missing_now: Option<Vec<String>> = None;
        if let Ok(Some(missing)) = self.restore_adoption_views().await {
            if missing.is_empty() {
                s.detail = format!("{} Every published name is readable.", s.detail);
            } else {
                s.detail = format!(
                    "{} Published names still missing: {}",
                    s.detail,
                    missing.join(", ")
                );
                missing_now = Some(missing);
            }
        }
        let n = sqlx::query(
            "UPDATE dbt.deployments SET status = 'failed', failed_phase = $2, phase = NULL, \
             error = $3, finished_at = now(), updated_at = now() \
             WHERE id = $1 AND status = 'deploying' AND wap->>'claim' = $4",
        )
        .bind(self.job.deployment)
        .bind(s.phase)
        .bind(s.error)
        .bind(&self.claim)
        .execute(self.deps.pool)
        .await?
        .rows_affected();
        if n == 0 {
            return Ok(());
        }
        if let Some(k) = s.kind {
            self.event(k, Some(s.detail.clone())).await?;
        } else if let Some(missing) = missing_now {
            self.event(
                "adoption_unrestored",
                Some(format!(
                    "Published names still missing: {}",
                    missing.join(", ")
                )),
            )
            .await?;
        }
        self.emit(
            self.job.workspace,
            "dbt_deployment:phase",
            "dbt_deployment",
            self.job.deployment,
            json!({"actor": "system", "project_id": self.job.project,
                   "environment_id": self.job.environment, "failed_phase": s.phase,
                   "error": s.error, "detail": s.detail}),
        );
        Ok(())
    }

    fn emit(&self, ws: Uuid, action: &str, resource_type: &str, id: Uuid, detail: Value) {
        if let Some(sink) = self.deps.audit {
            sink.emit(egret_audit::AuditEvent::Mutation {
                actor: None,
                impersonator: None,
                workspace_id: Some(ws),
                action: action.into(),
                resource_type: resource_type.into(),
                resource_id: Some(id.to_string()),
                detail,
            });
        }
    }
}

/// `d.wap` as the API shows it; `None` when the deployment is not a WAP one.
pub(crate) fn wap_dto(v: &Value, number: i32) -> Option<DbtDeploymentWap> {
    let schemas: Vec<String> = serde_json::from_value(v.get("schemas")?.clone()).ok()?;
    let at = |k: &str| {
        v.get(k)
            .and_then(Value::as_str)
            .and_then(|s| s.parse().ok())
    };
    let int = |k: &str| v.get(k).and_then(Value::as_i64).unwrap_or(0) as i32;
    let suffix = match v.get("build").and_then(Value::as_i64) {
        Some(b) => format!("__r{number}_{b}"),
        None => format!("__r{number}"),
    };
    Some(DbtDeploymentWap {
        schema_suffix: suffix,
        schemas,
        grants_ready_at: at("grants_ready_at"),
        models_rebuilt: int("models_rebuilt"),
        models_reused: int("models_reused"),
        audit: v
            .get("audit")
            .and_then(|a| serde_json::from_value(a.clone()).ok()),
        publish: v
            .get("publish")
            .and_then(|a| serde_json::from_value(a.clone()).ok()),
        gc: v
            .get("gc")
            .and_then(|a| serde_json::from_value(a.clone()).ok())
            .or_else(|| {
                // Published but not collected yet.
                v.get("publish").map(|_| DbtWapGcState::Pending)
            }),
    })
}

pub(crate) fn phase_events(v: &Value) -> Vec<DbtDeploymentPhaseEvent> {
    v.get("events")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|e| serde_json::from_value(e.clone()).ok())
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_database_error_at_the_claim_check_is_neither_lost_nor_a_failed_view() {
        assert_eq!(
            view_move_error(WapError::Database("connection reset".into())),
            ViewMoveError::Database("connection reset".into())
        );
        assert_eq!(view_move_error(WapError::Lost), ViewMoveError::Lost);
        assert_eq!(
            view_move_error(WapError::Engine("Table exists".into())),
            ViewMoveError::Failed("the engine refused the statement: Table exists".into())
        );
    }
}
