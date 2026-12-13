//! The CI runner: drives a queued run of a change request through its five checks
//! (`parse`, `lint`, `impact`, `slim-build`, `tests`) in one ephemeral pod, through the same
//! `JobExecutor` seam as jobs.
//!
//! Order of safety: the CI schema is fenced with the perm-* guard (`protect`, which returns only
//! when the deny and the allow are effective on the engine) BEFORE anything that builds runs. If
//! `protect` fails the build checks are `errored` and no build runs.
//!
//! Baseline (what `impact` diffs against and what the build defers to): the release of the defer
//! environment, with the manifest compiled at the release's commit and cached in
//! `dbt.release_manifests`. A release without one is compiled lazily. If that compile fails the
//! build is a full build without defer, and `impact` says so at warning level.

use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use egret_core::{Error, Result};
use egret_dbt_api::ci_codes as codes;
use egret_dbt_api::{DbtCiBaseline, DbtPlanDto};
use egret_metastore::Db;
use serde_json::{json, Value};
use sqlx::FromRow;
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::ci_guard::{CiSchemaGuard, CiSchemaRequest};
use crate::ci_status::StatusOutbox;
use crate::ci_store::CHECKS;
use crate::engine::{DbtEngineTokens, EngineDirectory};
use crate::job_runner::{with_defer, JobExecutor, StepEnd};
use crate::plan;
use crate::run_store::RunPlanRow;

fn internal(e: sqlx::Error) -> Error {
    tracing::error!(error = %e, "ci runner: database error");
    Error::Internal(e.into())
}

/// A run whose driver has not beaten for this long is reaped.
const DEAD_AFTER_S: i64 = 120;
const BEAT: Duration = Duration::from_secs(15);
const LOG_CAP: usize = 256 * 1024;

/// Said on the `impact` check when a catalog-level mask or row filter exists.
const MASKS_WARNING: &str = "catalog-level masks affect CI results";

#[derive(Clone)]
pub struct CiRunner {
    db: Db,
    exec: Arc<dyn JobExecutor>,
    guard: Arc<dyn CiSchemaGuard>,
    tokens: Arc<dyn DbtEngineTokens>,
    engines: EngineDirectory,
    outbox: StatusOutbox,
    audit: egret_audit::AuditSink,
    /// Reads the counts of the `data-diff` check; without it that check is `errored` when on.
    engine_sql: Option<Arc<dyn crate::engine_sql::EngineSql>>,
    owner: String,
    timeout: Duration,
}

/// A custom check as queued with the run.
#[derive(FromRow)]
struct CustomCheck {
    name: String,
    command: String,
    timeout_s: i32,
    needs_engine: bool,
}

/// What a step runs: a dbt command (with its index) or a custom check command (with its limit).
enum StepKind<'a> {
    Dbt(usize, &'a str),
    /// The command, its limit, and whether the check asked for the engine (`needs_engine`).
    Custom(&'a str, Duration, bool),
}

/// Every form of a secret a script could print to get around a plain replace: the text, reversed,
/// base64 (standard and URL-safe, padded or not), hex, percent-encoded, and, for a JWT, each of
/// its dot-separated parts in the same forms. Longest first, so a part never leaves a rest of the
/// whole behind. Parts under 8 characters are left alone: they would mask ordinary text.
fn secret_forms(secret: &str) -> Vec<String> {
    use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
    use base64::Engine as _;
    fn forms(s: &str, out: &mut Vec<String>) {
        let b = s.as_bytes();
        out.push(s.to_string());
        out.push(s.chars().rev().collect());
        out.push(STANDARD.encode(b));
        out.push(STANDARD_NO_PAD.encode(b));
        out.push(URL_SAFE.encode(b));
        out.push(URL_SAFE_NO_PAD.encode(b));
        out.push(hex::encode(b));
        out.push(hex::encode_upper(b));
        out.push(b.iter().map(|c| format!("%{c:02X}")).collect());
    }
    let mut out = vec![];
    if secret.len() >= 8 {
        forms(secret, &mut out);
        for part in secret.split('.').filter(|p| p.len() >= 8) {
            if part != secret {
                forms(part, &mut out);
            }
        }
    }
    out.sort_by_key(|f| std::cmp::Reverse(f.len()));
    out.dedup();
    out.retain(|f| f.len() >= 8);
    out
}

fn mask_secret(line: &str, forms: &[String]) -> String {
    let mut s = line.to_string();
    for f in forms {
        if s.contains(f.as_str()) {
            s = s.replace(f.as_str(), "***");
        }
    }
    s
}

#[derive(FromRow)]
struct Loaded {
    id: Uuid,
    project_id: Uuid,
    cr_id: Uuid,
    cr_number: i32,
    head_sha: String,
    schema_name: String,
    workspace_id: Uuid,
    repo_url: String,
    default_branch: String,
    subdirectory: String,
    engine_database_id: Uuid,
    env_id: Option<Uuid>,
    env_catalog: Option<String>,
    env_version: Option<String>,
    env_vars: Option<Value>,
    run_as: Option<String>,
    no_baseline: Option<String>,
    vars: Option<Value>,
    defer_release: Option<Uuid>,
}

/// How one check ended.
struct Outcome {
    status: &'static str,
    summary: String,
    counts: Option<Value>,
    log: String,
}

impl Outcome {
    fn new(status: &'static str, summary: impl Into<String>) -> Self {
        Self {
            status,
            summary: summary.into(),
            counts: None,
            log: String::new(),
        }
    }
    fn with_log(mut self, log: String) -> Self {
        self.log = log;
        self
    }
}

impl CiRunner {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        db: Db,
        exec: Arc<dyn JobExecutor>,
        guard: Arc<dyn CiSchemaGuard>,
        tokens: Arc<dyn DbtEngineTokens>,
        engines: EngineDirectory,
        outbox: StatusOutbox,
        audit: egret_audit::AuditSink,
        timeout: Duration,
    ) -> Self {
        Self {
            db,
            exec,
            guard,
            tokens,
            engines,
            outbox,
            audit,
            engine_sql: None,
            owner: format!("ci-{}", Uuid::new_v4().simple()),
            timeout,
        }
    }

    /// The engine the `data-diff` check counts rows through (as the environment's run-as account).
    pub fn with_engine_sql(mut self, sql: Arc<dyn crate::engine_sql::EngineSql>) -> Self {
        self.engine_sql = Some(sql);
        self
    }

    /// Claims queued runs (at most each project's `max_concurrent` running) and drives them in
    /// the background. Cheap; called from a timer and after a run is queued.
    pub async fn tick(self: &Arc<Self>) -> Result<usize> {
        let mut n = 0;
        while let Some(id) = self.claim_next(None).await? {
            n += 1;
            let me = self.clone();
            tokio::spawn(async move {
                if let Err(e) = me.execute(id).await {
                    tracing::error!(run = %id, error = %e, "ci run could not be driven");
                }
            });
        }
        Ok(n)
    }

    /// queued -> running for the oldest run whose project is under its `max_concurrent`.
    pub async fn claim_next(&self, only: Option<Uuid>) -> Result<Option<Uuid>> {
        let mut tx = self.db.pool.begin().await.map_err(internal)?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('dbt-ci-slots', 0))")
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
        let id: Option<Uuid> = sqlx::query_scalar(
            "UPDATE dbt.ci_runs SET status = 'running', started_at = now(), claimed_by = $1, \
                    heartbeat_at = now() \
              WHERE id = (SELECT r.id FROM dbt.ci_runs r \
                    LEFT JOIN dbt.ci_settings s ON s.project_id = r.project_id \
                   WHERE r.status = 'queued' AND ($2::uuid IS NULL OR r.project_id = $2) \
                     AND (SELECT count(*) FROM dbt.ci_runs x WHERE x.project_id = r.project_id \
                           AND x.status = 'running') < COALESCE(s.max_concurrent, 2) \
                   ORDER BY r.queued_at, r.id LIMIT 1 FOR UPDATE OF r SKIP LOCKED) \
              RETURNING id",
        )
        .bind(&self.owner)
        .bind(only)
        .fetch_optional(&mut *tx)
        .await
        .map_err(internal)?;
        tx.commit().await.map_err(internal)?;
        Ok(id)
    }

    /// Runs that lost their driver (a replica died) end `errored`, and their pod is removed.
    pub async fn reap(&self) -> Result<usize> {
        let rows: Vec<(Uuid, Option<String>)> = sqlx::query_as(
            "UPDATE dbt.ci_runs SET status = 'errored', finished_at = now(), \
                    error = 'the runner that drove this run stopped' \
              WHERE status = 'running' AND claimed_by <> $1 \
                AND heartbeat_at < now() - make_interval(secs => $2) \
              RETURNING id, pod_ref",
        )
        .bind(&self.owner)
        .bind(DEAD_AFTER_S as f64)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)?;
        for (id, pod) in &rows {
            if let Some(p) = pod {
                self.exec.stop(p).await;
            }
            sqlx::query(
                "UPDATE dbt.ci_checks SET status = 'errored', finished_at = now() \
                  WHERE run_id = $1 AND status IN ('queued','running')",
            )
            .bind(id)
            .execute(&self.db.pool)
            .await
            .map_err(internal)?;
        }
        Ok(rows.len())
    }

    async fn load(&self, id: Uuid) -> Result<Option<Loaded>> {
        sqlx::query_as(
            "SELECT r.id, r.project_id, r.cr_id, cr.number AS cr_number, r.head_sha, r.schema_name, \
                    p.workspace_id, p.repo_url, p.default_branch, p.subdirectory, p.engine_database_id, \
                    e.id AS env_id, e.target_catalog AS env_catalog, e.dbt_version AS env_version, \
                    e.env_vars, e.run_as_principal AS run_as, s.no_baseline, s.vars, \
                    (SELECT de.release_id FROM dbt.environments de \
                      WHERE de.id = COALESCE(s.defer_environment_id, \
                            (SELECT pe.id FROM dbt.environments pe WHERE pe.project_id = r.project_id \
                               AND pe.deployment_type = 'production'))) AS defer_release \
               FROM dbt.ci_runs r \
               JOIN dbt.change_requests cr ON cr.id = r.cr_id \
               JOIN dbt.projects p ON p.id = r.project_id \
               LEFT JOIN dbt.ci_settings s ON s.project_id = r.project_id \
               LEFT JOIN dbt.environments e ON e.id = COALESCE(r.environment_id, s.environment_id) \
              WHERE r.id = $1",
        )
        .bind(id)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)
    }

    async fn cancelled(&self, run: Uuid) -> bool {
        sqlx::query_scalar("SELECT cancel_requested FROM dbt.ci_runs WHERE id = $1")
            .bind(run)
            .fetch_one(&self.db.pool)
            .await
            .unwrap_or(false)
    }

    /// Whether a mask or row filter without a schema (the whole catalog), or on a tag, could
    /// reach the CI schema. Compile cannot exempt the run-as account on exactly `ci_*` (a
    /// schema-less rule has no schema level to carve out), so the run says so instead.
    async fn catalog_masks_reach_ci(&self, catalog: &str) -> bool {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM perm.rules r WHERE r.kind IN ('mask','row_filter') AND ( \
                 r.selector_kind = 'tag' \
                 OR (r.schema_name IS NULL AND r.catalog_id IN \
                       (SELECT id FROM registry.catalogs WHERE name = $1))))",
        )
        .bind(catalog)
        .fetch_one(&self.db.pool)
        .await
        .unwrap_or(false)
    }

    async fn set_check(&self, l: &Loaded, name: &str, o: &Outcome) {
        let log = redact_cap(&o.log);
        let _ = sqlx::query(
            "UPDATE dbt.ci_checks SET status = $3, summary = $4, counts = $5, \
                    log = NULLIF($6, ''), finished_at = now(), started_at = COALESCE(started_at, now()) \
              WHERE run_id = $1 AND name = $2",
        )
        .bind(l.id)
        .bind(name)
        .bind(o.status)
        .bind(&o.summary)
        .bind(&o.counts)
        .bind(log)
        .execute(&self.db.pool)
        .await;
        let state = match o.status {
            "passed" | "skipped" => "success",
            "failed" => "failure",
            "cancelled" => "error",
            _ => "error",
        };
        self.outbox
            .enqueue(
                l.project_id,
                Some(l.id),
                &l.head_sha,
                &format!("egret/ci/{name}"),
                state,
                &o.summary,
            )
            .await;
    }

    async fn mark_running(&self, l: &Loaded, name: &str) {
        let _ = sqlx::query(
            "UPDATE dbt.ci_checks SET status = 'running', started_at = now() WHERE run_id = $1 AND name = $2",
        )
        .bind(l.id)
        .bind(name)
        .execute(&self.db.pool)
        .await;
    }

    fn emit(&self, l: &Loaded, action: &str, detail: Value) {
        self.audit.emit(egret_audit::AuditEvent::Mutation {
            actor: None,
            impersonator: None,
            workspace_id: Some(l.workspace_id),
            action: action.into(),
            resource_type: "dbt_ci_run".into(),
            resource_id: Some(l.id.to_string()),
            detail,
        });
    }

    fn plan_row(&self, l: &Loaded, run_id: Uuid) -> RunPlanRow {
        let mut vars = l.env_vars.clone().unwrap_or(json!({}));
        if let (Some(o), Some(Value::Object(extra))) = (vars.as_object_mut(), l.vars.clone()) {
            for (k, v) in extra {
                o.insert(k, v);
            }
        }
        RunPlanRow {
            id: run_id,
            project_id: l.project_id,
            workspace_id: l.workspace_id,
            job_id: Some(Uuid::nil()),
            freshness: false,
            environment_id: l.env_id.unwrap_or_default(),
            git_ref: None,
            env_git_ref: None,
            release_id: None,
            pinned_sha: None,
            steps: vec![],
            timeout_s: self.timeout.as_secs() as i32,
            generate_docs: false,
            target_catalog: l.env_catalog.clone().unwrap_or_default(),
            target_schema: l.schema_name.clone(),
            dbt_version: l.env_version.clone().unwrap_or_default(),
            env_vars: vars,
            run_as_principal: l.run_as.clone().unwrap_or_default(),
            engine_database_id: l.engine_database_id,
            repo_url: l.repo_url.clone(),
            default_branch: l.default_branch.clone(),
            subdirectory: l.subdirectory.clone(),
            defer_environment_id: None,
            defer_job_id: None,
        }
    }

    /// One dbt command in the pod, with a fresh run-as token; returns how it ended and its log.
    async fn step(
        &self,
        l: &Loaded,
        plan: &RunPlanRow,
        pod: &str,
        idx: usize,
        command: &str,
        deadline: Instant,
    ) -> (StepEnd, String) {
        self.step_as(l, plan, pod, StepKind::Dbt(idx, command), deadline)
            .await
    }

    /// A step of either kind, with a fresh run-as token; returns how it ended and its log.
    async fn step_as(
        &self,
        l: &Loaded,
        plan: &RunPlanRow,
        pod: &str,
        kind: StepKind<'_>,
        deadline: Instant,
    ) -> (StepEnd, String) {
        let mut remaining = deadline.saturating_duration_since(Instant::now());
        // A custom check's token lives for the check's own limit, not for the rest of the run.
        if let StepKind::Custom(_, limit, _) = &kind {
            remaining = remaining.min(*limit);
        }
        if remaining.is_zero() {
            return (StepEnd::TimedOut, String::new());
        }
        // A custom check that did not ask for the engine gets no token and no profile: none is
        // minted at all.
        let wants_engine = !matches!(kind, StepKind::Custom(_, _, false));
        let (engine, token) = if wants_engine {
            let ident = match self
                .tokens
                .mint_service(&plan.run_as_principal, remaining.as_secs().max(1))
                .await
            {
                Ok(i) => i,
                Err(_) => {
                    return (
                        StepEnd::Failed(
                            "principal_inactive: the run-as principal cannot be used".into(),
                        ),
                        String::new(),
                    )
                }
            };
            match self
                .engines
                .profile(
                    plan.workspace_id,
                    plan.engine_database_id,
                    &plan.target_catalog,
                    &plan.target_schema,
                    &ident,
                )
                .await
            {
                Ok(e) => (e, ident.token.clone()),
                Err(_) => {
                    return (
                        StepEnd::Failed("the project's engine was not found".into()),
                        String::new(),
                    )
                }
            }
        } else {
            (Value::Null, String::new())
        };
        let (tx, mut rx) = mpsc::unbounded_channel::<(String, String)>();
        let forms = secret_forms(&token);
        let drain = tokio::spawn(async move {
            let mut log = String::new();
            while let Some((_, line)) = rx.recv().await {
                if log.len() < LOG_CAP {
                    log.push_str(&mask_secret(&line, &forms));
                    log.push('\n');
                }
            }
            log
        });
        // A cancel interrupts the running step.
        let watch = {
            let me = self.clone();
            let (run, pod) = (l.id, pod.to_string());
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    let _ =
                        sqlx::query("UPDATE dbt.ci_runs SET heartbeat_at = now() WHERE id = $1")
                            .bind(run)
                            .execute(&me.db.pool)
                            .await;
                    if me.cancelled(run).await {
                        me.exec.cancel(&pod).await;
                        return;
                    }
                }
            })
        };
        let end = match kind {
            StepKind::Dbt(idx, command) => {
                self.exec
                    .run_step(pod, idx, command, &engine, remaining, tx)
                    .await
            }
            StepKind::Custom(run, _, _) => {
                self.exec.run_custom(pod, run, &engine, remaining, tx).await
            }
        };
        watch.abort();
        let log = drain.await.unwrap_or_default();
        (end, log)
    }

    async fn store(&self, run: Uuid, name: &str, bytes: &[u8]) {
        let _ = sqlx::query(
            "INSERT INTO dbt.ci_artifacts (run_id, name, content) VALUES ($1,$2,$3) \
             ON CONFLICT (run_id, name) DO UPDATE SET content = EXCLUDED.content",
        )
        .bind(run)
        .bind(name)
        .bind(bytes)
        .execute(&self.db.pool)
        .await;
    }

    /// Compiles and keeps the manifest of a release just made, so a change request deferring to
    /// it finds its baseline ready. `false` when it could not (no CI environment, the compile
    /// failed): the first run that needs it then compiles it, as before.
    pub async fn compile_release(&self, project: Uuid, release: Uuid) -> bool {
        let cached: Option<i32> =
            sqlx::query_scalar("SELECT 1 FROM dbt.release_manifests WHERE release_id = $1")
                .bind(release)
                .fetch_optional(&self.db.pool)
                .await
                .ok()
                .flatten();
        if cached.is_some() {
            return true;
        }
        let l: Option<Loaded> = sqlx::query_as(
            "SELECT $3::uuid AS id, p.id AS project_id, $3::uuid AS cr_id, 0 AS cr_number, \
                    rel.sha AS head_sha, 'ci_' || substr(replace(p.id::text,'-',''),1,8) || '_0' AS schema_name, \
                    p.workspace_id, p.repo_url, p.default_branch, p.subdirectory, p.engine_database_id, \
                    e.id AS env_id, e.target_catalog AS env_catalog, e.dbt_version AS env_version, \
                    e.env_vars, e.run_as_principal AS run_as, s.no_baseline, s.vars, NULL::uuid AS defer_release \
               FROM dbt.releases rel JOIN dbt.projects p ON p.id = rel.project_id \
               JOIN dbt.ci_settings s ON s.project_id = p.id \
               JOIN dbt.environments e ON e.id = s.environment_id \
              WHERE rel.id = $1 AND p.id = $2",
        )
        .bind(release)
        .bind(project)
        .bind(Uuid::nil())
        .fetch_optional(&self.db.pool)
        .await
        .ok()
        .flatten();
        let Some(l) = l else {
            return false;
        };
        let plan = self.plan_row(&l, Uuid::new_v4());
        let deadline = Instant::now() + self.timeout;
        match self.compile(&l, &plan, &l.head_sha, deadline).await {
            Some(m) => {
                self.cache_manifest(project, release, &m).await;
                true
            }
            None => false,
        }
    }

    /// The baseline release, its commit and its manifest (compiled now when it has none).
    async fn baseline(
        &self,
        l: &Loaded,
        plan: &RunPlanRow,
        deadline: Instant,
    ) -> (Option<(DbtCiBaseline, Vec<u8>)>, Option<&'static str>) {
        let Some(rel) = l.defer_release else {
            return (None, Some("no_release"));
        };
        let row: Option<(i32, String, Option<Uuid>)> = sqlx::query_as(
            "SELECT number, sha, manifest_artifact_id FROM dbt.releases WHERE id = $1 AND project_id = $2",
        )
        .bind(rel)
        .bind(l.project_id)
        .fetch_optional(&self.db.pool)
        .await
        .ok()
        .flatten();
        let Some((number, sha, _)) = row else {
            return (None, Some("no_release"));
        };
        let label = format!("Release {number}");
        let cached: Option<Vec<u8>> =
            sqlx::query_scalar("SELECT content FROM dbt.release_manifests WHERE release_id = $1")
                .bind(rel)
                .fetch_optional(&self.db.pool)
                .await
                .ok()
                .flatten();
        let bl = DbtCiBaseline {
            release_id: rel,
            release_label: label,
        };
        if let Some(m) = cached {
            return (Some((bl, m)), None);
        }
        match self.compile(l, plan, &sha, deadline).await {
            Some(m) => {
                self.cache_manifest(l.project_id, rel, &m).await;
                (Some((bl, m)), None)
            }
            None => (None, Some("compile_failed")),
        }
    }

    pub async fn cache_manifest(&self, project: Uuid, release: Uuid, m: &[u8]) {
        let id: Option<Uuid> = sqlx::query_scalar(
            "INSERT INTO dbt.release_manifests (project_id, release_id, content) VALUES ($1,$2,$3) \
             ON CONFLICT (release_id) DO UPDATE SET content = EXCLUDED.content RETURNING id",
        )
        .bind(project)
        .bind(release)
        .bind(m)
        .fetch_optional(&self.db.pool)
        .await
        .ok()
        .flatten();
        if let Some(id) = id {
            let _ = sqlx::query("UPDATE dbt.releases SET manifest_artifact_id = $2 WHERE id = $1")
                .bind(release)
                .bind(id)
                .execute(&self.db.pool)
                .await;
        }
    }

    /// `dbt parse` at `sha` in a pod of its own; `None` when it does not produce a manifest.
    async fn compile(
        &self,
        l: &Loaded,
        plan: &RunPlanRow,
        sha: &str,
        deadline: Instant,
    ) -> Option<Vec<u8>> {
        let mut p = plan.clone();
        p.id = Uuid::new_v4();
        let started = self.exec.start(&p, sha).await.ok()?;
        let (end, _) = self
            .step(l, &p, &started.pod_ref, 0, "parse", deadline)
            .await;
        let out = match end {
            StepEnd::Success => self.exec.artifact(&started.pod_ref, "manifest.json").await,
            _ => None,
        };
        self.exec.stop(&started.pod_ref).await;
        out.filter(|m| plan::parse_manifest(m).is_ok())
    }

    /// Drives a claimed run to its end. Errors here are the runner's own (database); a failing
    /// check is a result, not an error, and a status that cannot be sent never fails the run.
    pub async fn execute(&self, id: Uuid) -> Result<()> {
        let Some(l) = self.load(id).await? else {
            return Ok(());
        };
        let beat = {
            let (db, run) = (self.db.clone(), id);
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(BEAT).await;
                    let _ =
                        sqlx::query("UPDATE dbt.ci_runs SET heartbeat_at = now() WHERE id = $1")
                            .bind(run)
                            .execute(&db.pool)
                            .await;
                }
            })
        };
        let (status, error) = self.drive(&l).await;
        beat.abort();
        sqlx::query(
            "UPDATE dbt.ci_runs SET status = $2, error = $3, finished_at = now() \
              WHERE id = $1 AND status = 'running'",
        )
        .bind(id)
        .bind(status)
        .bind(&error)
        .execute(&self.db.pool)
        .await
        .map_err(internal)?;
        self.emit(
            &l,
            "dbt_ci_run:finish",
            json!({"status": status, "cr": l.cr_number}),
        );
        Ok(())
    }

    async fn drive(&self, l: &Loaded) -> (&'static str, Option<String>) {
        for c in CHECKS {
            self.outbox
                .enqueue(
                    l.project_id,
                    Some(l.id),
                    &l.head_sha,
                    &format!("egret/ci/{c}"),
                    "pending",
                    "queued",
                )
                .await;
        }
        if l.env_id.is_none() || l.run_as.is_none() {
            let msg = coded(
                codes::CI_ENVIRONMENT_MISSING,
                "the project has no environment to run CI in",
                "create an environment for the project and pick it as the CI environment in the \
                 project's CI settings, then Rerun CI",
            );
            self.skip_rest(l, 0, "errored", &msg).await;
            return ("errored", Some(msg));
        }
        let deadline = Instant::now() + self.timeout;
        let plan = self.plan_row(l, l.id);
        self.mark_running(l, "parse").await;
        let started = match self.exec.start(&plan, &l.head_sha).await {
            Ok(s) => s,
            Err(e) => {
                self.exec.abandon(&plan).await;
                let msg = coded(
                    codes::CI_SESSION_START_FAILED,
                    &format!(
                        "the CI session could not be started ({})",
                        first_line(&e).chars().take(300).collect::<String>()
                    ),
                    "check that dbt Studio's launcher is running and has capacity, then Rerun CI",
                );
                self.skip_rest(l, 0, "errored", &msg).await;
                return ("errored", Some(msg));
            }
        };
        let _ = sqlx::query("UPDATE dbt.ci_runs SET pod_ref = $2 WHERE id = $1")
            .bind(l.id)
            .bind(&started.pod_ref)
            .execute(&self.db.pool)
            .await;
        let out = self.checks(l, &plan, &started.pod_ref, deadline).await;
        self.exec.stop(&started.pod_ref).await;
        self.close_data_diff(l, out.0).await;
        out
    }

    /// Marks `CHECKS[from..]` with `status`.
    async fn skip_rest(&self, l: &Loaded, from: usize, status: &'static str, why: &str) {
        for c in &CHECKS[from..] {
            self.set_check(l, c, &Outcome::new(status, why)).await;
        }
        if from == 0 {
            // Nothing ran at all: the custom checks did not either.
            for c in self.custom_checks(l.id).await {
                self.set_check(l, &c.name, &Outcome::new(status, why)).await;
            }
        }
    }

    /// The built-in checks, then the run's custom checks (those only after every built-in
    /// check passed or was skipped for a benign reason: a broken project says nothing new).
    async fn checks(
        &self,
        l: &Loaded,
        plan: &RunPlanRow,
        pod: &str,
        deadline: Instant,
    ) -> (&'static str, Option<String>) {
        let (status, why) = self.builtin_checks(l, plan, pod, deadline).await;
        let customs = self.custom_checks(l.id).await;
        if customs.is_empty() {
            return (status, why);
        }
        if status != "passed" {
            let (st, msg) = match status {
                "cancelled" => ("cancelled", "cancelled"),
                _ => ("skipped", "a built-in check did not pass"),
            };
            for c in &customs {
                self.set_check(l, &c.name, &Outcome::new(st, msg)).await;
            }
            return (status, why);
        }
        let mut result = ("passed", None);
        for (i, c) in customs.iter().enumerate() {
            self.mark_running(l, &c.name).await;
            let (end, log) = self
                .step_as(
                    l,
                    plan,
                    pod,
                    StepKind::Custom(
                        &c.command,
                        Duration::from_secs(c.timeout_s as u64),
                        c.needs_engine,
                    ),
                    deadline,
                )
                .await;
            let o = match end {
                StepEnd::Success => Outcome::new("passed", format!("{} passed", c.name)),
                StepEnd::Failed(w) => {
                    Outcome::new("failed", w.lines().next().unwrap_or("failed").to_string())
                }
                StepEnd::TimedOut => Outcome::new(
                    "errored",
                    format!("{} timed out after {}s", c.name, c.timeout_s),
                ),
                StepEnd::Cancelled => Outcome::new("cancelled", "cancelled"),
            }
            .with_log(log);
            let (st, msg) = (o.status, o.summary.clone());
            self.set_check(l, &c.name, &o).await;
            match st {
                "cancelled" => {
                    for rest in &customs[i + 1..] {
                        self.set_check(l, &rest.name, &Outcome::new("cancelled", "cancelled"))
                            .await;
                    }
                    return ("cancelled", None);
                }
                "failed" if result.0 == "passed" => result = ("failed", Some(msg)),
                "errored" if result.0 != "errored" => result = ("errored", Some(msg)),
                _ => {}
            }
        }
        result
    }

    /// The custom checks queued with this run, in name order.
    async fn custom_checks(&self, run: Uuid) -> Vec<CustomCheck> {
        sqlx::query_as(
            "SELECT name, command, timeout_s, needs_engine FROM dbt.ci_checks \
              WHERE run_id = $1 AND kind = 'custom' AND status = 'queued' ORDER BY name",
        )
        .bind(run)
        .fetch_all(&self.db.pool)
        .await
        .unwrap_or_default()
    }

    async fn builtin_checks(
        &self,
        l: &Loaded,
        plan: &RunPlanRow,
        pod: &str,
        deadline: Instant,
    ) -> (&'static str, Option<String>) {
        let mut failed = false;

        // parse
        let (end, log) = self.step(l, plan, pod, 0, "parse", deadline).await;
        let manifest = self.exec.artifact(pod, "manifest.json").await;
        if let Some(m) = &manifest {
            self.store(l.id, "manifest.json", m).await;
        }
        let parsed = manifest
            .as_deref()
            .and_then(|m| plan::parse_manifest(m).ok());
        match (&end, &parsed) {
            (StepEnd::Success, Some(h)) => {
                let mut o = Outcome::new("passed", format!("{} nodes", h.built())).with_log(log);
                o.counts = Some(json!({"nodes": h.built()}));
                self.set_check(l, "parse", &o).await;
            }
            (StepEnd::Cancelled, _) => {
                self.skip_rest(l, 0, "cancelled", "cancelled").await;
                return ("cancelled", None);
            }
            (StepEnd::TimedOut, _) => {
                let msg = timed_out();
                self.skip_rest(l, 0, "errored", &msg).await;
                return ("errored", Some(msg));
            }
            (e, _) => {
                let why = match e {
                    StepEnd::Failed(w) => {
                        w.lines().next().unwrap_or("dbt parse failed").to_string()
                    }
                    _ => "dbt parse produced no manifest".to_string(),
                };
                self.set_check(
                    l,
                    "parse",
                    &Outcome::new("failed", why.clone()).with_log(log),
                )
                .await;
                self.skip_rest(l, 1, "skipped", "parse failed").await;
                return ("failed", Some(why));
            }
        }
        let head = parsed.unwrap();
        let head_bytes = manifest.unwrap();

        // lint
        self.mark_running(l, "lint").await;
        match plan::lint(&head_bytes) {
            Ok((models, errors, warnings)) => {
                let mut log = errors
                    .iter()
                    .map(|e| format!("error: {e}"))
                    .collect::<Vec<_>>();
                log.extend(warnings.iter().map(|w| format!("warning: {w}")));
                let status = if errors.is_empty() {
                    "passed"
                } else {
                    "failed"
                };
                failed |= !errors.is_empty();
                let mut o = Outcome::new(
                    status,
                    format!("{} errors, {} warnings", errors.len(), warnings.len()),
                )
                .with_log(log.join("\n"));
                o.counts = Some(
                    json!({"models": models, "errors": errors.len(), "warnings": warnings.len()}),
                );
                self.set_check(l, "lint", &o).await;
            }
            Err(e) => {
                failed = true;
                self.set_check(l, "lint", &Outcome::new("failed", e)).await;
            }
        }

        // impact
        self.mark_running(l, "impact").await;
        if self.cancelled(l.id).await {
            self.skip_rest(l, 2, "cancelled", "cancelled").await;
            return ("cancelled", None);
        }
        let (base, why) = self.baseline(l, plan, deadline).await;
        let base_m = base
            .as_ref()
            .and_then(|(_, m)| plan::parse_manifest(m).ok());
        let dto: DbtPlanDto = plan::build_plan(
            &l.head_sha,
            base.as_ref().map(|(b, _)| b.clone()),
            base_m.as_ref(),
            &head,
        );
        if let Ok(b) = serde_json::to_vec(&dto) {
            self.store(l.id, "plan.json", &b).await;
        }
        let rebuild = dto.models.iter().filter(|m| m.rebuild).count();
        let breaking = dto
            .models
            .iter()
            .filter(|m| m.breaking == egret_dbt_api::DbtBreaking::Yes)
            .count();
        if let Some((b, _)) = &base {
            let _ = sqlx::query("UPDATE dbt.ci_runs SET baseline_release_id = $2 WHERE id = $1")
                .bind(l.id)
                .bind(b.release_id)
                .execute(&self.db.pool)
                .await;
        }
        let impact_summary = match why {
            None => format!("{rebuild} to rebuild, {breaking} breaking"),
            Some("compile_failed") => {
                "no baseline, full build (the baseline release could not be compiled)".into()
            }
            Some(_) => "no baseline, full build".into(),
        };
        let masked = self.catalog_masks_reach_ci(&plan.target_catalog).await;
        let impact_summary = if masked {
            format!("{impact_summary}; warning: {MASKS_WARNING}")
        } else {
            impact_summary
        };
        let mut o = Outcome::new("passed", impact_summary);
        o.counts =
            Some(json!({"rebuild": rebuild, "breaking": breaking, "models": dto.models.len()}));
        if why.is_some() {
            o.log = "warning: no baseline".into();
        }
        if masked {
            if !o.log.is_empty() {
                o.log.push('\n');
            }
            o.log.push_str(&format!(
                "warning: {MASKS_WARNING}: a mask or row filter on the whole catalog (or on a \
                 tag) also applies to the CI service account, so the CI schema's data, tests \
                 and previews can differ from production"
            ));
        }
        self.set_check(l, "impact", &o).await;

        // slim-build and tests need the fence first
        if failed {
            self.skip_rest(l, 3, "skipped", "lint failed").await;
            return ("failed", Some("lint failed".into()));
        }
        let no_baseline_skip =
            why == Some("no_release") && l.no_baseline.as_deref().unwrap_or("skip") == "skip";
        if no_baseline_skip {
            self.skip_rest(l, 3, "skipped", "no baseline release (settings: skip)")
                .await;
            return ("passed", None);
        }
        let to_build = base.is_none() || rebuild > 0;
        if !to_build {
            self.skip_rest(l, 3, "skipped", "nothing to rebuild").await;
            return ("passed", None);
        }
        self.mark_running(l, "slim-build").await;
        let req = CiSchemaRequest {
            workspace_id: l.workspace_id,
            engine_database_id: l.engine_database_id,
            catalog: plan.target_catalog.clone(),
            schema: l.schema_name.clone(),
            run_as: plan.run_as_principal.clone(),
        };
        if let Err(e) = self.guard.protect(&req).await {
            let msg = explain_fence_failure(&e, &plan.target_catalog);
            tracing::warn!(run = %l.id, error = %e, "ci: protect failed, no build runs");
            self.emit(
                l,
                "dbt_ci_schema:protect_failed",
                json!({"schema": l.schema_name}),
            );
            self.set_check(l, "slim-build", &Outcome::new("errored", msg.clone()))
                .await;
            self.set_check(
                l,
                "tests",
                &Outcome::new("skipped", "the build did not run"),
            )
            .await;
            return ("errored", Some(msg));
        }
        self.emit(l, "dbt_ci_schema:protect", json!({"schema": l.schema_name}));
        let _ = sqlx::query(
            "UPDATE dbt.change_requests SET schema_name = $2, schema_state = 'active', ci_stale = false, \
                    drop_attempts = 0, drop_next_at = NULL WHERE id = $1",
        )
        .bind(l.cr_id)
        .bind(&l.schema_name)
        .execute(&self.db.pool)
        .await;

        let state = match &base {
            Some((_, m)) => match self.exec.put_state(pod, m).await {
                Ok(d) => Some(d),
                Err(e) => {
                    let msg = coded(
                        codes::CI_BASELINE_UNAVAILABLE,
                        &format!(
                            "the baseline release's state could not be staged into the CI \
                             session ({})",
                            first_line(&e)
                        ),
                        "check that the defer environment still has its release, then Rerun CI",
                    );
                    self.set_check(l, "slim-build", &Outcome::new("errored", msg.clone()))
                        .await;
                    self.set_check(
                        l,
                        "tests",
                        &Outcome::new("skipped", "the build did not run"),
                    )
                    .await;
                    return ("errored", Some(msg));
                }
            },
            None => None,
        };
        let sel = if state.is_some() {
            " --select state:modified+"
        } else {
            ""
        };
        let dir = state.clone().unwrap_or_default();
        let cmd = |c: &str| {
            let base = format!("{c}{sel}");
            if state.is_some() {
                with_defer(&base, &dir)
            } else {
                base
            }
        };
        let (end, log) = self.step(l, plan, pod, 1, &cmd("run"), deadline).await;
        let r = self.step_outcome(end, log, "build");
        let ok = r.status == "passed";
        let cancelled = r.status == "cancelled";
        self.set_check(l, "slim-build", &r).await;
        if cancelled {
            self.set_check(l, "tests", &Outcome::new("cancelled", "cancelled"))
                .await;
            return ("cancelled", None);
        }
        if !ok {
            self.set_check(
                l,
                "tests",
                &Outcome::new("skipped", "the build did not pass"),
            )
            .await;
            return (
                if r.status == "failed" {
                    "failed"
                } else {
                    "errored"
                },
                Some(r.summary),
            );
        }
        if let Some(rr) = self.exec.artifact(pod, "run_results.json").await {
            self.store(l.id, "run_results.json", &rr).await;
        }
        self.mark_running(l, "tests").await;
        let (end, log) = self.step(l, plan, pod, 2, &cmd("test"), deadline).await;
        let r = self.step_outcome(end, log, "tests");
        let st = r.status;
        let msg = r.summary.clone();
        self.set_check(l, "tests", &r).await;
        match st {
            "passed" => {
                self.data_diff(l, plan, base.as_ref(), &head_bytes, deadline)
                    .await;
                ("passed", None)
            }
            "cancelled" => ("cancelled", None),
            "failed" => ("failed", Some(msg)),
            _ => ("errored", Some(msg)),
        }
    }

    /// A `data-diff` check no step reached (the run stopped before the tests): not a pass, not
    /// an error of its own.
    async fn close_data_diff(&self, l: &Loaded, run_status: &str) {
        let queued: Option<String> = sqlx::query_scalar(
            "SELECT status FROM dbt.ci_checks WHERE run_id = $1 AND name = 'data-diff'",
        )
        .bind(l.id)
        .fetch_optional(&self.db.pool)
        .await
        .ok()
        .flatten();
        if matches!(queued.as_deref(), Some("queued" | "running")) {
            let (st, why) = if run_status == "cancelled" {
                ("cancelled", "cancelled")
            } else {
                ("skipped", "an earlier check did not pass")
            };
            self.set_check(l, "data-diff", &Outcome::new(st, why)).await;
        }
    }

    /// The `data-diff` check: counts what the CI build changed in each rebuilt model against the
    /// baseline release's table. Off by default; never `failed` (a difference is information).
    async fn data_diff(
        &self,
        l: &Loaded,
        plan: &RunPlanRow,
        base: Option<&(DbtCiBaseline, Vec<u8>)>,
        head: &[u8],
        deadline: Instant,
    ) {
        use crate::data_diff as dd;
        let name = "data-diff";
        let policy: egret_dbt_api::DbtDataDiffPolicy = sqlx::query_scalar::<_, Option<Value>>(
            "SELECT doc #> '{checks,data_diff}' FROM dbt.project_policy WHERE project_id = $1",
        )
        .bind(l.project_id)
        .fetch_optional(&self.db.pool)
        .await
        .ok()
        .flatten()
        .flatten()
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();
        if !policy.enabled {
            let o = Outcome::new("skipped", "data diff is off (checks.data_diff.enabled)");
            return self.set_check(l, name, &o).await;
        }
        self.mark_running(l, name).await;
        let Some((baseline, base_m)) = base else {
            let o = Outcome::new("skipped", "no baseline release to compare with");
            return self.set_check(l, name, &o).await;
        };
        let Some(sql) = self.engine_sql.clone() else {
            let o = Outcome::new(
                "errored",
                coded(
                    codes::CI_ENGINE_UNREADABLE,
                    "the engine cannot be read from CI, so the data diff cannot run",
                    "turn the data diff off in egret.yml (checks.data_diff.enabled: false) and \
                     ask an administrator to check that this server can query the engine",
                ),
            );
            return self.set_check(l, name, &o).await;
        };
        let rr: Option<Vec<u8>> = sqlx::query_scalar(
            "SELECT content FROM dbt.ci_artifacts WHERE run_id = $1 AND name = 'run_results.json'",
        )
        .bind(l.id)
        .fetch_optional(&self.db.pool)
        .await
        .ok()
        .flatten();
        let built: Vec<String> = rr
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .and_then(|v| v.get("results").and_then(Value::as_array).cloned())
            .unwrap_or_default()
            .iter()
            .filter(|r| {
                matches!(
                    r.get("status").and_then(Value::as_str),
                    Some("success" | "pass")
                )
            })
            .filter_map(|r| r.get("unique_id").and_then(Value::as_str).map(String::from))
            .collect();
        let (Ok(head_m), Ok(base_v)) = (
            serde_json::from_slice::<Value>(head),
            serde_json::from_slice::<Value>(base_m),
        ) else {
            let o = Outcome::new(
                "errored",
                coded(
                    codes::CI_MANIFEST_UNREADABLE,
                    "the head or baseline manifest could not be parsed",
                    "Rerun CI; if it repeats, the baseline release's manifest is damaged, so \
                     redeploy the baseline",
                ),
            );
            return self.set_check(l, name, &o).await;
        };
        if built.iter().all(|b| !b.starts_with("model.")) {
            let o = Outcome::new("skipped", "the build changed no model");
            return self.set_check(l, name, &o).await;
        }
        // The check has its own clock, inside what is left of the run's.
        let own = Instant::now() + Duration::from_secs(policy.timeout_s as u64);
        let input = dd::Input {
            dialect: dd::Dialect::Trino,
            workspace: l.workspace_id,
            database: l.engine_database_id,
            catalog: &plan.target_catalog,
            ci_schema: &l.schema_name,
            run_as: &plan.run_as_principal,
            policy: &policy,
            head: &head_m,
            base: &base_v,
            built: &built,
        };
        let computed = dd::compute(sql.as_ref(), &input, own.min(deadline)).await;
        let (compared, changed, skipped) = dd::counts(&computed.models);
        let diff = egret_dbt_api::DbtDataDiff {
            ci_run_id: l.id,
            head_sha: l.head_sha.clone(),
            status: egret_dbt_api::DbtCheckStatus::Passed,
            baseline: Some(baseline.clone()),
            compared,
            changed,
            skipped,
            models: computed.models,
        };
        let stored = dd::Stored {
            diff,
            targets: computed.targets,
        };
        if let Ok(b) = serde_json::to_vec(&stored) {
            self.store(l.id, "data_diff.json", &b).await;
        }
        let mut o = Outcome::new(
            "passed",
            format!("{compared} compared, {changed} changed, {skipped} skipped"),
        );
        o.counts = Some(json!({"compared": compared, "changed": changed, "skipped": skipped}));
        self.set_check(l, name, &o).await;
    }

    fn step_outcome(&self, end: StepEnd, log: String, what: &str) -> Outcome {
        match end {
            StepEnd::Success => Outcome::new("passed", format!("dbt {what} passed")).with_log(log),
            StepEnd::Failed(w) => Outcome::new(
                "failed",
                w.lines().next().unwrap_or("dbt failed").to_string(),
            )
            .with_log(log),
            StepEnd::TimedOut => Outcome::new("errored", timed_out()).with_log(log),
            StepEnd::Cancelled => Outcome::new("cancelled", "cancelled").with_log(log),
        }
    }

    /// Test and operator helper: when the run was last beaten.
    pub async fn last_beat(&self, run: Uuid) -> Option<DateTime<Utc>> {
        sqlx::query_scalar("SELECT heartbeat_at FROM dbt.ci_runs WHERE id = $1")
            .bind(run)
            .fetch_one(&self.db.pool)
            .await
            .ok()
            .flatten()
    }
}

/// `<code>: <what happened>. Fix: <what to do>`: one line, the shape every CI error text takes.
fn coded(code: &str, what: &str, fix: &str) -> String {
    format!("{code}: {what}. Fix: {fix}")
}

fn first_line(s: &str) -> &str {
    s.lines().next().unwrap_or("")
}

fn timed_out() -> String {
    coded(
        codes::CI_TIMED_OUT,
        "the run did not finish within the CI time limit of 30 minutes",
        "split the change into smaller ones or narrow what it rebuilds, then Rerun CI",
    )
}

/// The text of a CI schema fence failure: a stable code, what happened and the way out. The
/// guard's own wording (`ci_guard`) is matched, not shown: it is written for operators' logs.
fn explain_fence_failure(e: &str, catalog: &str) -> String {
    let line = first_line(e);
    let low = line.to_lowercase();
    if e.starts_with(crate::ci_guard::GRANT_NOT_EFFECTIVE) {
        coded(
            codes::GRANT_NOT_EFFECTIVE,
            "the CI schema could not be fenced yet: the engine has not loaded its access policy in time, so the build did not start",
            "Rerun CI; if it repeats, check that the engine's Ranger plugin is running and reaching egret",
        )
    } else if low.contains("is not attached to the engine") {
        coded(
            codes::CI_CATALOG_NOT_ATTACHED,
            &format!(
                "the CI schema could not be fenced because catalog `{catalog}` is not attached to \
                 the CI engine"
            ),
            &format!(
                "attach `{catalog}` to the engine (in the engine's catalog settings), or set the \
                 CI environment's target catalog to a catalog that is attached, then Rerun CI"
            ),
        )
    } else if low.contains("run-as account does not exist") {
        coded(
            codes::CI_RUN_AS_MISSING,
            "the CI schema could not be fenced because the CI environment's service account does not exist on the engine",
            "open the CI environment and save it again so egret provisions its service account, then Rerun CI",
        )
    } else if low.contains("belongs to another workspace") {
        coded(
            codes::CI_ENGINE_WRONG_WORKSPACE,
            "the CI schema could not be fenced because the engine belongs to another workspace",
            "point the project at a database of this workspace",
        )
    } else if low.contains("ranger-enforced")
        || low.contains("access-control profile")
        || low.contains("external engine")
        || low.contains("access control is")
    {
        coded(
            codes::CI_ENGINE_NOT_FENCEABLE,
            "the CI schema could not be fenced because this engine cannot enforce a deny on it \
             (CI needs an engine whose access control is Ranger, and every engine sharing the catalog must be Ranger too)",
            "run CI on a Ranger-enforced engine (give the engine an access-control profile), or detach the catalog from engines that are not",
        )
    } else {
        coded(
            codes::CI_SCHEMA_NOT_FENCED,
            &format!("the CI schema could not be fenced ({line})"),
            "Rerun CI; if it repeats, ask an administrator to check the engine's access-control service and the egret logs",
        )
    }
}

fn redact_cap(s: &str) -> String {
    if s.len() <= LOG_CAP {
        return s.to_string();
    }
    let mut end = LOG_CAP;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n… (log truncated)", &s[..end])
}

#[async_trait::async_trait]
impl crate::ReleaseHook for CiRunner {
    async fn release_created(&self, project: Uuid, release: Uuid) {
        let _ = self.compile_release(project, release).await;
    }
}

#[cfg(test)]
mod mask_tests {
    use super::{mask_secret, secret_forms};
    use base64::Engine as _;

    const JWT: &str = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJzdmMifQ.c2lnbmF0dXJlLXBhcnQ";

    #[test]
    fn every_form_a_script_can_print_is_masked() {
        let forms = secret_forms(JWT);
        let rev: String = JWT.chars().rev().collect();
        let b64 = base64::engine::general_purpose::STANDARD.encode(JWT);
        let url = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(JWT);
        let hexed = hex::encode(JWT);
        let pct: String = JWT.bytes().map(|c| format!("%{c:02X}")).collect();
        let payload = JWT.split('.').nth(1).unwrap();
        let sig_rev: String = JWT.split('.').nth(2).unwrap().chars().rev().collect();
        for shown in [JWT, &rev, &b64, &url, &hexed, &pct, payload, &sig_rev] {
            let line = format!("token is {shown} ok");
            let out = mask_secret(&line, &forms);
            assert_eq!(out, "token is *** ok", "{shown}");
        }
        // Ordinary text and short parts are left alone.
        assert_eq!(mask_secret("nothing here", &forms), "nothing here");
        assert!(secret_forms("short").is_empty());
        assert!(secret_forms("").is_empty());
    }
}

#[cfg(test)]
mod fence_text_tests {
    use super::{explain_fence_failure, timed_out};

    /// Every guard failure maps to a named code, says what happened and ends with a fix, in one
    /// line; the guard's own wording never reaches a person on its own.
    #[test]
    fn each_fence_failure_has_a_code_and_a_fix() {
        let cases = [
            (
                "catalog memory is not attached to the engine",
                "ci_catalog_not_attached",
                "attach `memory`",
            ),
            (
                "the CI environment's run-as account does not exist",
                "ci_run_as_missing",
                "save it again",
            ),
            (
                "CI schemas need a Ranger-enforced engine (this one uses opa)",
                "ci_engine_not_fenceable",
                "Ranger-enforced engine",
            ),
            (
                "the engine has no access-control profile",
                "ci_engine_not_fenceable",
                "Ranger",
            ),
            (
                "this database is on an external engine, which the CI/WAP schema guard does not support yet",
                "ci_engine_not_fenceable",
                "Ranger",
            ),
            (
                "the engine belongs to another workspace",
                "ci_engine_wrong_workspace",
                "database of this workspace",
            ),
            (
                "grant_not_effective: the CI schema's access policy was written but the engine has not loaded it yet",
                "grant_not_effective",
                "Rerun CI",
            ),
            ("database error", "ci_schema_not_fenced", "(database error)"),
        ];
        for (raw, code, needle) in cases {
            let m = explain_fence_failure(raw, "memory");
            assert!(m.starts_with(&format!("{code}: ")), "{raw} -> {m}");
            assert!(m.contains("could not be fenced"), "{m}");
            assert!(m.contains("Fix: "), "{m}");
            assert!(m.contains(needle), "{raw} -> {m}");
            assert_eq!(m.lines().count(), 1, "{m}");
        }
    }

    #[test]
    fn a_timeout_names_its_code_and_limit() {
        let m = timed_out();
        assert!(m.starts_with("ci_timed_out: "), "{m}");
        assert!(m.contains("30 minutes") && m.contains("Fix: "), "{m}");
    }
}
