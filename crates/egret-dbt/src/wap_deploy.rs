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
use uuid::Uuid;

use crate::ci_guard::{wap_build_schema_name, wap_schema_name, CiSchemaGuard, CiSchemaRequest};
use crate::release_store::ReleaseRepo;
use crate::wap_adopt::{adopt, create_view, ident, record_adoption, Retry, WapSql, WapTarget};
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

/// The seam to the dbt pod.
#[async_trait::async_trait]
pub trait WapBuilder: Send + Sync {
    /// The published schemas the build writes to (each gets a `__r<n>` twin).
    async fn schemas(&self, job: &DeployJob) -> Result<Vec<String>, String>;
    /// `dbt build --select state:modified+ --defer …` into the `__r<n>` schemas.
    async fn write(&self, job: &DeployJob) -> Result<BuildOut, String>;
    /// The tests of the build: every node must pass.
    async fn audit(&self, job: &DeployJob) -> Result<AuditOut, String>;
}

pub struct DeployDeps<'a> {
    pub pool: &'a PgPool,
    pub sql: &'a dyn WapSql,
    pub guard: &'a dyn CiSchemaGuard,
    pub builder: &'a dyn WapBuilder,
    pub audit: Option<&'a egret_audit::AuditSink>,
    pub retry: Retry,
}

type R<T> = Result<T, sqlx::Error>;

const LOAD: &str = "\
SELECT p.workspace_id, d.project_id, d.environment_id, d.release_id, r.number, \
       p.engine_database_id, e.target_catalog, e.target_schema, e.run_as_principal, e.wap, d.kind, \
       d.wap \
  FROM dbt.deployments d \
  JOIN dbt.projects p ON p.id = d.project_id \
  JOIN dbt.releases r ON r.id = d.release_id \
  JOIN dbt.environments e ON e.id = d.environment_id \
 WHERE d.id = $1";

/// Runs the deployment from `granting` to the end. A deployment that is not `deploying` with a
/// phase, or that another worker already holds, is left alone.
pub async fn drive(deps: &DeployDeps<'_>, deployment: Uuid) -> R<()> {
    let claimed: Option<Uuid> = sqlx::query_scalar(
        "UPDATE dbt.deployments SET wap = jsonb_set(wap, '{heartbeat}', to_jsonb(now()::text)) \
         WHERE id = $1 AND status = 'deploying' AND phase IS NOT NULL \
           AND NOT (wap ? 'heartbeat') RETURNING id",
    )
    .bind(deployment)
    .fetch_optional(deps.pool)
    .await?;
    if claimed.is_none() {
        return Ok(());
    }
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
    ): Row = sqlx::query_as(LOAD)
        .bind(deployment)
        .fetch_one(deps.pool)
        .await?;
    let build = dep_wap.get("build").and_then(Value::as_i64);
    let job = DeployJob {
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
        build,
        full: kind == "redeploy",
    };
    let m = Machine { deps, job };
    m.run().await
}

/// Drives every WAP deployment nobody holds yet, and fails the ones whose worker died
/// (`error: worker_lost`: no phase change for `lost_after`). Returns how many were driven.
pub async fn drive_due(
    deps: &DeployDeps<'_>,
    only_workspace: Option<Uuid>,
    lost_after: std::time::Duration,
) -> R<usize> {
    let lost = sqlx::query(
        "UPDATE dbt.deployments d SET status = 'failed', failed_phase = d.phase, phase = NULL, \
         error = 'worker_lost', finished_at = now(), updated_at = now() \
         FROM dbt.projects p WHERE p.id = d.project_id AND d.status = 'deploying' \
           AND d.phase IS NOT NULL AND d.wap ? 'heartbeat' \
           AND d.updated_at < now() - make_interval(secs => $1) \
           AND ($2::uuid IS NULL OR p.workspace_id = $2)",
    )
    .bind(lost_after.as_secs_f64())
    .bind(only_workspace)
    .execute(deps.pool)
    .await?
    .rows_affected();
    if lost > 0 {
        tracing::warn!(
            count = lost,
            "write-audit-publish deployments lost their worker"
        );
    }
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT d.id FROM dbt.deployments d JOIN dbt.projects p ON p.id = d.project_id \
         WHERE d.status = 'deploying' AND d.phase IS NOT NULL AND NOT (d.wap ? 'heartbeat') \
           AND ($1::uuid IS NULL OR p.workspace_id = $1) ORDER BY d.updated_at LIMIT 10",
    )
    .bind(only_workspace)
    .fetch_all(deps.pool)
    .await?;
    for id in &ids {
        drive(deps, *id).await?;
    }
    Ok(ids.len())
}

struct Machine<'a, 'b> {
    deps: &'a DeployDeps<'b>,
    job: DeployJob,
}

/// Why the machine stopped: the phase, the code in `error` and a line for the timeline.
struct Stop {
    phase: &'static str,
    error: &'static str,
    kind: Option<&'static str>,
    detail: String,
}

fn line(s: &str) -> String {
    s.lines().next().unwrap_or("").chars().take(300).collect()
}

/// Runs `fut` while touching the deployment's heartbeat every minute: a build or audit that
/// takes longer than `lost_after` is still alive, never declared `worker_lost`.
async fn heartbeat_while<F, T>(pool: &PgPool, deployment: Uuid, fut: F) -> T
where
    F: std::future::Future<Output = T>,
{
    tokio::pin!(fut);
    let mut ticker = tokio::time::interval_at(
        tokio::time::Instant::now() + std::time::Duration::from_secs(60),
        std::time::Duration::from_secs(60),
    );
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            out = &mut fut => return out,
            _ = ticker.tick() => {
                let _ = sqlx::query(
                    "UPDATE dbt.deployments SET updated_at = now(), \
                     wap = jsonb_set(wap, '{heartbeat}', to_jsonb(now()::text)) \
                     WHERE id = $1 AND status = 'deploying'",
                )
                .bind(deployment)
                .execute(pool)
                .await;
            }
        }
    }
}

/// Carries the tables that build on their previous contents into a rerun's fresh build schema
/// before the full build runs: incremental models (`is_incremental()` must start from their
/// rows, not from nothing) and snapshots (their history must continue). The source is the
/// release schema the published views point at now. Other models are rebuilt from scratch.
async fn carry_history_tables(deps: &DeployDeps<'_>, j: &DeployJob) -> Result<(), String> {
    let manifest: Option<Vec<u8>> = sqlx::query_scalar(
        "SELECT content FROM dbt.release_manifests WHERE project_id = $1 AND release_id = $2",
    )
    .bind(j.project)
    .bind(j.release)
    .fetch_optional(deps.pool)
    .await
    .map_err(|e| e.to_string())?;
    let Some(manifest) = manifest else {
        return Ok(());
    };
    let v: Value = serde_json::from_slice(&manifest).map_err(|_| "manifest.json is not JSON")?;
    let Some(nodes) = v.get("nodes").and_then(Value::as_object) else {
        return Ok(());
    };
    let views: Value = sqlx::query_scalar(
        "SELECT COALESCE(wap->'views', '{}'::jsonb) FROM dbt.environments WHERE id = $1",
    )
    .bind(j.environment)
    .fetch_one(deps.pool)
    .await
    .map_err(|e| e.to_string())?;
    let target_schema = j.release_schema(&j.schema);
    let target = j.target();
    let mut sources: std::collections::HashMap<String, Vec<String>> =
        std::collections::HashMap::new();
    for n in nodes.values() {
        let kind = n.get("resource_type").and_then(Value::as_str).unwrap_or("");
        let incremental =
            n.pointer("/config/materialized").and_then(Value::as_str) == Some("incremental");
        if !(kind == "snapshot" || (kind == "model" && incremental)) {
            continue;
        }
        let name = n
            .get("alias")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .or_else(|| n.get("name").and_then(Value::as_str))
            .unwrap_or("");
        let Some(src) = views
            .get(format!("{}.{name}", j.schema))
            .and_then(Value::as_str)
        else {
            continue;
        };
        if src == target_schema {
            continue;
        }
        sources
            .entry(src.to_string())
            .or_default()
            .push(name.to_string());
    }
    for (src, names) in sources {
        let tables = deps.sql.tables_in(&target, &src).await?;
        for name in names {
            if !tables.iter().any(|t| t.eq_ignore_ascii_case(&name)) {
                continue;
            }
            let (Ok(cat), Ok(old), Ok(new), Ok(tbl)) = (
                ident(&j.catalog),
                ident(&src),
                ident(&target_schema),
                ident(&name),
            ) else {
                return Err(format!("refusing to copy {src}.{name}"));
            };
            let sql = format!("CREATE TABLE {cat}.{new}.{tbl} AS SELECT * FROM {cat}.{old}.{tbl}");
            deps.sql
                .execute(&target, &sql)
                .await
                .map_err(|e| format!("could not carry {name} into the rerun: {e}"))?;
        }
    }
    Ok(())
}

impl Machine<'_, '_> {
    async fn run(&self) -> R<()> {
        match self.phases().await? {
            Ok(()) => Ok(()),
            Err(stop) => self.fail(stop).await,
        }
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
        sqlx::query("UPDATE dbt.deployments SET wap = wap || $2 WHERE id = $1")
            .bind(j.deployment)
            .bind(json!({"schemas": release_schemas}))
            .execute(d.pool)
            .await?;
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
            // First deployment of the environment: its tables move into this release's schema
            // and the published names become views (the caller confirmed with `confirm_adopt`).
            let tables = match d.sql.tables_in(&target, &j.schema).await {
                Ok(t) => t,
                Err(e) => return Ok(Err(stop("writing", "adopt_failed", e))),
            };
            let a = match adopt(d.sql, &target, &j.schema, j.number, &tables, d.retry).await {
                Ok(a) => a,
                Err(e) => return Ok(Err(stop("writing", "adopt_failed", e.to_string()))),
            };
            record_adoption(d.pool, j.environment, j.release, &a).await?;
            let seeded: serde_json::Map<String, Value> = tables
                .iter()
                .map(|t| (format!("{}.{t}", j.schema), Value::String(a.schema.clone())))
                .collect();
            sqlx::query(
                "UPDATE dbt.environments SET wap = jsonb_set(wap, '{views}', $2) WHERE id = $1",
            )
            .bind(j.environment)
            .bind(Value::Object(seeded))
            .execute(d.pool)
            .await?;
        }
        self.event("write_started", None).await?;
        if j.full {
            if let Err(e) = carry_history_tables(d, j).await {
                return Ok(Err(stop("writing", "build_failed", e)));
            }
        }
        let built = match heartbeat_while(d.pool, j.deployment, d.builder.write(j)).await {
            Ok(b) => b,
            Err(e) => return Ok(Err(stop("writing", "build_failed", e))),
        };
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
        let audit = match heartbeat_while(d.pool, j.deployment, d.builder.audit(j)).await {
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
        self.phase("publishing").await?;
        let started = Utc::now();
        self.event("publish_started", None).await?;
        let mut published = Vec::new();
        for m in &built.models {
            let (base, name) = match (ident(&m.schema), ident(&m.name)) {
                (Ok(b), Ok(n)) => (b, n),
                _ => {
                    return Ok(Err(stop(
                        "publishing",
                        "bad_model",
                        format!("refusing {}.{}", m.schema, m.name),
                    )))
                }
            };
            let target_schema = j.release_schema(base);
            if let Err(e) = create_view(
                d.sql,
                &target,
                &j.catalog,
                base,
                &target_schema,
                name,
                d.retry,
            )
            .await
            {
                return Ok(Err(stop("publishing", "publish_failed", e.to_string())));
            }
            let key = format!("{base}.{name}");
            if let Err(e) = ReleaseRepo::new(egret_metastore::Db {
                pool: d.pool.clone(),
            })
            .record_published_view(j.deployment, &key, &target_schema)
            .await
            {
                return Ok(Err(stop(
                    "publishing",
                    "publish_failed",
                    format!("could not record the published view: {e:?}"),
                )));
            }
            published.push((key, target_schema));
        }
        self.finish(&release_schemas, &published, started).await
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
        let views: Option<Value> = sqlx::query_scalar(
            "SELECT wap->'views_after' FROM dbt.deployments \
              WHERE environment_id = $1 AND release_id = $2 AND id <> $3 \
                AND status IN ('active','superseded') AND wap ? 'views_after' \
              ORDER BY requested_at DESC, id DESC LIMIT 1",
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
        sqlx::query("UPDATE dbt.deployments SET wap = wap || $2 WHERE id = $1")
            .bind(j.deployment)
            .bind(json!({"schemas": schemas}))
            .execute(d.pool)
            .await?;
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
        self.phase("publishing").await?;
        let started = Utc::now();
        self.event("publish_started", None).await?;
        let target = j.target();
        let mut published = Vec::new();
        for (key, schema) in &map {
            let (Some((base, name)), Some(schema)) = (key.split_once('.'), schema.as_str()) else {
                continue;
            };
            let (Ok(base), Ok(name)) = (ident(base), ident(name)) else {
                return Ok(Err(stop(
                    "publishing",
                    "bad_model",
                    format!("refusing {key}"),
                )));
            };
            if let Err(e) =
                create_view(d.sql, &target, &j.catalog, base, schema, name, d.retry).await
            {
                return Ok(Err(stop("publishing", "publish_failed", e.to_string())));
            }
            if let Err(e) = ReleaseRepo::new(egret_metastore::Db {
                pool: d.pool.clone(),
            })
            .record_published_view(j.deployment, key, schema)
            .await
            {
                return Ok(Err(stop(
                    "publishing",
                    "publish_failed",
                    format!("could not record the published view: {e:?}"),
                )));
            }
            published.push((key.clone(), schema.to_string()));
        }
        self.finish(&schemas, &published, started).await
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
             WHERE id = $1 AND status = 'deploying'",
        )
        .bind(self.job.deployment)
        .bind(phase)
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
             COALESCE(wap->'events', '[]'::jsonb) || $2), updated_at = now() WHERE id = $1",
        )
        .bind(self.job.deployment)
        .bind(json!([{"kind": kind, "at": Utc::now().to_rfc3339(), "detail": detail}]))
        .execute(self.deps.pool)
        .await?;
        Ok(())
    }

    async fn fail(&self, s: Stop) -> R<()> {
        sqlx::query(
            "UPDATE dbt.deployments SET status = 'failed', failed_phase = $2, phase = NULL, \
             error = $3, finished_at = now(), updated_at = now() \
             WHERE id = $1 AND status = 'deploying'",
        )
        .bind(self.job.deployment)
        .bind(s.phase)
        .bind(s.error)
        .execute(self.deps.pool)
        .await?;
        if let Some(k) = s.kind {
            self.event(k, Some(s.detail.clone())).await?;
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
