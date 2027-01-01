//! Everything behind dbt jobs and pipelines that runs without a request: the workflow engine's
//! installs and loops, the ports its dbt tasks call, the hidden flows, and dbt's own loops.
//!
//! `main` builds the dbt state and calls [`start`]; it wires none of this itself. That is what
//! `tests/hidden_dbt_wiring.rs` relies on: a loop or an install missing here is red there, and
//! [`Started::loops`] is compared with a written list.

use std::sync::Arc;
use std::time::Duration;

use crate::dbt_notify::{DbtNotifier, SlackSender, SlackTokens, StepTransport};
use egret_dbt::{DbtState, JobExecutor};
use egret_metastore::Db;
use egret_workflow::worker::handlers::{dbt_engine_run, dbt_run_job, dbt_run_pipeline};
use tokio_util::sync::CancellationToken;

/// How often the reconcilers compare hidden flows with their jobs and pipelines, after a first
/// pass at start.
const RECONCILE_EVERY: Duration = Duration::from_secs(300);

/// What [`start`] needs from the composition root.
pub struct Parts {
    pub db: Db,
    pub workflow: egret_config::WorkflowConfig,
    /// The workflow engine's execution files live in this store, under
    /// `workflow.storage.prefix`.
    pub object_store: Arc<dyn egret_storage::ObjectStore>,
    pub bucket: String,
    pub secrets_crypto: Option<egret_secrets::Crypto>,
    /// Where `secret()` in a flow reads: the execution's workspace, never a global one.
    pub workflow_secrets: Arc<dyn egret_workflow::runners::secrets::SecretSource>,
    pub query: Arc<dyn egret_query_api::QueryExecPort>,
    /// Built by the caller, its `jobs` bare. [`start`] gives the runner its limits, its
    /// write-audit-publish wiring, its notifications and its step types, and the state the
    /// hidden flows and the script step.
    pub dbt: DbtState,
    pub max_concurrent_runs: usize,
    pub history_retention_days: u32,
    /// How mail, Slack messages and webhooks leave the process.
    pub transport: Arc<dyn StepTransport>,
    pub slack: Arc<dyn SlackSender>,
    pub slack_tokens: Arc<dyn SlackTokens>,
    /// The pipeline step types, without the script step.
    pub steps: egret_dbt::step_exec::StepRegistry,
    /// `None` with `dbt.job_executor = none`: queued runs wait.
    pub executor: Option<Arc<dyn JobExecutor>>,
    pub smtp: egret_automation::deliver::smtp_config::SmtpConfigRepo,
    /// This process's identity for dbt sessions and commands.
    pub replica: egret_dbt::Replica,
    pub removed_user_sweep_minutes: u64,
    /// Stops the workflow loops and the sweepers.
    pub shutdown: CancellationToken,
}

pub struct Started {
    pub dbt: DbtState,
    pub runtime: egret_workflow::runtime::RuntimeHandle,
    /// Every loop started and every port installed, by name.
    pub loops: Vec<&'static str>,
}

/// Call once per process, before the router is built: publishing a flow and rendering one read
/// what this installs.
pub async fn start(parts: Parts) -> anyhow::Result<Started> {
    let Parts {
        db,
        workflow,
        object_store,
        bucket,
        secrets_crypto,
        workflow_secrets,
        query,
        mut dbt,
        max_concurrent_runs,
        history_retention_days,
        transport,
        slack,
        slack_tokens,
        steps,
        executor,
        smtp,
        replica,
        removed_user_sweep_minutes,
        shutdown,
    } = parts;
    let mut loops = Vec::new();

    let runtime = workflow_runtime(
        &db,
        &workflow,
        egret_workflow::storage::FileStore {
            store: object_store,
            bucket,
            prefix: workflow.storage.prefix.clone(),
            caps: egret_workflow::storage::Caps::from(&workflow.storage),
            retention_days: workflow.storage_retention_days,
        },
        secrets_crypto,
        workflow_secrets,
        query,
        shutdown.clone(),
        &mut loops,
    )
    .await?;

    // The script step exists only with a container runner, which `handlers_for` installs.
    let mut steps = steps;
    if let Some(port) = egret_workflow::script_step::current() {
        dbt.script = Some(port.clone());
        steps = steps.with_script(port, Arc::new(dbt.secrets.clone()));
    }
    let notifier = DbtNotifier {
        smtp: smtp.clone(),
        policy: dbt.egress_policy.clone(),
        resolver: dbt.resolver.clone(),
        slack_tokens,
        slack,
        transport: transport.clone(),
    };
    dbt.jobs = dbt
        .jobs
        .clone()
        .with_max_concurrent(max_concurrent_runs)
        .with_history_retention(i64::from(history_retention_days))
        .with_wap_opt(executor.clone().map(|exec| wap_wiring(&db, &dbt, exec)))
        // A `notify` step's secret: who may use it, asked at send time, and the vault.
        .with_notify_access(
            Arc::new(egret_dbt::step_exec::PdpStepAccess {
                pdp: dbt.pdp.clone(),
                db: db.clone(),
            }),
            Arc::new(dbt.secrets.clone()),
        )
        .with_notifier(Arc::new(notifier))
        .with_step_registry(steps);
    dbt.flows = Some(Arc::new(egret_workflow::managed::HiddenJobFlows::new(
        db.clone(),
    )));
    dbt.pipeline_flows = Some(Arc::new(egret_workflow::managed::HiddenPipelineFlows::new(
        db.clone(),
    )));

    if let Some(manager) = dbt.studio.clone() {
        studio_loops(
            &db,
            manager,
            replica,
            removed_user_sweep_minutes,
            &mut loops,
        )
        .await;
    }
    dbt_loops(&db, &dbt, executor, smtp, transport, &shutdown, &mut loops);

    Ok(Started {
        dbt,
        runtime,
        loops,
    })
}

#[allow(clippy::too_many_arguments)]
async fn workflow_runtime(
    db: &Db,
    cfg: &egret_config::WorkflowConfig,
    files: egret_workflow::storage::FileStore,
    secrets_crypto: Option<egret_secrets::Crypto>,
    workflow_secrets: Arc<dyn egret_workflow::runners::secrets::SecretSource>,
    query: Arc<dyn egret_query_api::QueryExecPort>,
    shutdown: CancellationToken,
    loops: &mut Vec<&'static str>,
) -> anyhow::Result<egret_workflow::runtime::RuntimeHandle> {
    // Installed process-wide BEFORE the runtime and the router, because `read()` runs inside
    // `settle`, which none of its entry points can hand a store to
    // (`egret_workflow::storage`'s module doc).
    if egret_workflow::storage::install(Arc::new(files)).is_err() {
        anyhow::bail!("the workflow file store was installed twice");
    }
    // KI-112: a workflow's SECRET inputs are sealed with the secret store's own key. Then the
    // executions stored before migration 0203 get their clear-text SECRET values masked.
    if let Some(crypto) = secrets_crypto {
        if !egret_workflow::secret_inputs::install(crypto) {
            anyhow::bail!("the workflow SECRET-input cipher was installed twice");
        }
    }
    let masked = egret_workflow::secret_inputs::backfill(&db.pool)
        .await
        .map_err(|e| anyhow::anyhow!("masking stored SECRET inputs: {e}"))?;
    if masked > 0 {
        tracing::info!(executions = masked, "masked SECRET inputs stored in clear");
    }
    // no-silent-stall §4.1: the task types this deployment's worker runs, from the same
    // configuration `handlers_for` builds the handlers from below.
    if egret_workflow::runtime::install_served(egret_workflow::runtime::served_for(cfg)).is_err() {
        anyhow::bail!("the workflow's served task types were installed twice");
    }
    // W9b: namespace-file lookups at render time run on their own connection.
    if egret_workflow::storage::nsfiles::install_db((*db.pool.connect_options()).clone()).is_err() {
        anyhow::bail!("the namespace file database options were installed twice");
    }

    // Which handlers run is `handlers_for`'s decision. A Kubernetes configuration egret refuses
    // (or no cluster client) stops the process here rather than starting without the containers
    // the operator asked for.
    let (handlers, _) =
        egret_workflow::runtime::handlers_for(cfg, db.pool.clone(), workflow_secrets, query)
            .await
            .map_err(|e| anyhow::anyhow!("workflow.container_runner: {e}"))?;
    // The claim loop, the reaper and the schedule loop, each behind its own gate
    // (`worker_enabled`, `scheduler_enabled`), and with the worker on the log writer and the
    // pruners. No leader election: see `egret_workflow::runtime`'s module doc.
    let runtime = egret_workflow::runtime::spawn_with_logs(
        db.pool.clone(),
        handlers,
        egret_workflow::RuntimeConfig {
            enabled: cfg.worker_enabled,
            tick_interval: Duration::from_secs(cfg.tick_interval_secs),
            batch: cfg.batch,
            max_concurrent_runs: cfg.max_concurrent_runs,
            reaper_interval: Duration::from_secs(cfg.reaper_interval_secs),
            working_timeout: Duration::from_secs(cfg.working_timeout_s),
            container_default_timeout: Duration::from_secs(cfg.container_default_timeout_s),
            kill_poll: Duration::from_millis(cfg.kill_poll_ms),
            shutdown_drain: egret_workflow::runtime::DEFAULT_SHUTDOWN_DRAIN,
            scheduler_enabled: cfg.scheduler_enabled,
            trigger_interval: Duration::from_secs(cfg.trigger_interval_secs),
            log_limits: egret_workflow::logs::LogLimits {
                run_max_lines: cfg.log_run_max_lines,
                run_max_bytes: cfg.log_run_max_bytes,
            },
            // Saturated at i32::MAX days. NOT "for ever": above about 2.4 million days
            // `now() - make_interval(days => n)` is out of Postgres's timestamp range, and every
            // prune pass fails (and is logged). `0` is the way to keep lines for ever.
            log_retention_days: i32::try_from(cfg.log_retention_days).unwrap_or(i32::MAX),
        },
        shutdown.clone(),
    );
    loops.extend_from_slice(runtime.started());

    // Three hourly sweepers of the file store, on every replica with a store, worker or not:
    // staging objects a crash left behind, `_wd/{block}/` snapshots (workflow debt D6) and
    // expired KV entries (W9c spec §11). Two sweeps of one row are harmless.
    if let Some(fs) = egret_workflow::storage::current() {
        egret_workflow::storage::nsfiles::staging::spawn_staging_sweeper(
            db.pool.clone(),
            fs.clone(),
            egret_workflow::storage::nsfiles::staging::StagingSweepConfig::default(),
            shutdown.clone(),
        );
        loops.push("workflow-staging-sweeper");
        egret_workflow::storage::wd_sweep::spawn_wd_sweeper(
            db.pool.clone(),
            fs.clone(),
            egret_workflow::storage::wd_sweep::WdSweepConfig::default(),
            shutdown.clone(),
        );
        loops.push("workflow-wd-sweeper");
        egret_workflow::storage::kv::sweep::spawn_kv_expiry_sweeper(
            db.pool.clone(),
            fs.clone(),
            Default::default(),
            shutdown,
        );
        loops.push("workflow-kv-sweeper");
    }
    Ok(runtime)
}

/// Run maintenance, the redeploy (write-audit-publish) schedules, the asset hook, the
/// reconcilers, CI, and the three ports the engine's dbt tasks call.
fn dbt_loops(
    db: &Db,
    d: &DbtState,
    executor: Option<Arc<dyn JobExecutor>>,
    smtp: egret_automation::deliver::smtp_config::SmtpConfigRepo,
    transport: Arc<dyn StepTransport>,
    shutdown: &CancellationToken,
    loops: &mut Vec<&'static str>,
) {
    d.jobs.spawn_maintenance(Duration::from_secs(5));
    loops.push("dbt-run-maintenance");

    // Mail for planning mentions, assignments and review requests (A10 T6).
    crate::dbt_plan_mail::spawn(
        crate::dbt_plan_mail::PlanMailer {
            db: db.clone(),
            pdp: d.pdp.clone(),
            smtp: smtp.clone(),
            transport: transport.clone(),
            // The address people use, the same one the git host calls.
            base_url: d.public_url.clone(),
            send_limit: crate::dbt_plan_mail::SEND_LIMIT,
            turn_budget: crate::dbt_plan_mail::TURN_BUDGET,
            pruned_at: Default::default(),
        },
        shutdown.child_token(),
    );
    loops.push("dbt-plan-mail");

    let notifier: Arc<dyn egret_dbt::WapScheduleNotifier> =
        Arc::new(crate::wap_schedule_notify::RedeployScheduleNotifier {
            db: db.clone(),
            smtp,
            transport,
        });
    let runner = egret_dbt::RedeployScheduleRunner::new(
        db.clone(),
        d.pdp.clone(),
        Some(notifier),
        Some(d.audit.clone()),
        egret_dbt::RedeployScheduleOptions::default(),
    );
    egret_dbt::spawn_redeploy_schedule_runner(runner, shutdown.child_token());
    loops.push("dbt-redeploy-schedules");

    let _ = d
        .asset_hook
        .set(Arc::new(egret_dbt::AssetTriggerEvaluator::new(
            d.jobs.clone(),
        )));
    loops.push("dbt-asset-hook");

    egret_dbt::spawn_cr_reconciler(d.clone(), RECONCILE_EVERY);
    loops.push("dbt-cr-reconciler");

    // What releases made earlier contain, and sets a late merge made old. No job executor.
    egret_dbt::delivery::worker::spawn(
        egret_dbt::delivery::worker::Worker {
            st: d.clone(),
            reader: Arc::new(egret_dbt::GitHistoryReader {
                tmp: std::env::temp_dir(),
            }),
        },
        shutdown.child_token(),
    );
    loops.push("dbt-release-contents");

    // CI: commit statuses, the runner, the schema cleaner. The runner and the cleaner run only
    // where an executor exists (`dbt.job_executor` is not `none`); queued runs wait otherwise.
    let outbox = egret_dbt::StatusOutbox::new(
        db.clone(),
        d.secrets.clone(),
        d.githosts.clone(),
        d.audit.clone(),
    )
    .with_public_url(&d.public_url);
    {
        let outbox = outbox.clone();
        tokio::spawn(async move {
            loop {
                if let Err(e) = outbox.tick().await {
                    tracing::warn!(error = %e, "ci status outbox tick failed");
                }
                tokio::time::sleep(Duration::from_secs(10)).await;
            }
        });
        loops.push("dbt-status-outbox");
    }
    if let Some(exec) = executor {
        ci_loop(db, d, exec, outbox);
        loops.push("dbt-ci-runner");
    }

    // The tasks of the hidden flows (`io.egret.dbt.*`) start runs through these ports.
    dbt_run_job::install(Arc::new(egret_dbt::ScheduledJobs::new(d.jobs.clone())));
    loops.push("dbt-run-job-port");
    dbt_run_pipeline::install(Arc::new(egret_dbt::ScheduledPipelines::new(
        d.jobs.clone(),
        db.clone(),
    )));
    loops.push("dbt-run-pipeline-port");
    // R1.5 PR 5a: the tasks of an engine-driven pipeline run (`engine_runtime` environments).
    dbt_engine_run::install(Arc::new(egret_dbt::ScheduledPipelines::new(
        d.jobs.clone(),
        db.clone(),
    )));
    loops.push("dbt-engine-run-port");

    if let Some(flows) = &d.pipeline_flows {
        // R1.5 PR 5b: manual, backfill and asset runs start on the engine where it is on.
        d.jobs.set_pipeline_flows(flows.clone());
        loops.push("dbt-engine-runs");
        egret_dbt::pipeline_flows::spawn_reconciler(db.clone(), flows.clone(), RECONCILE_EVERY);
        loops.push("dbt-pipeline-flow-reconciler");
    }
    if let Some(flows) = &d.flows {
        egret_dbt::spawn_reconciler(d.jobs.clone(), flows.clone(), RECONCILE_EVERY);
        loops.push("dbt-job-flow-reconciler");
    }
}

/// Write-audit-publish deployments: the build and the tests run in the same pod executor as
/// jobs, as the environment's run-as account. Without an executor there is nothing to build
/// with, and a deployment of a WAP environment waits in `granting`.
fn wap_wiring(db: &Db, d: &DbtState, exec: Arc<dyn JobExecutor>) -> egret_dbt::WapWiring {
    let tokens = d.runs.tokens.clone();
    egret_dbt::WapWiring {
        sql: Arc::new(egret_dbt::AdaptiveEngineSql::new(
            egret_dbt::EngineDirectory::new(db.clone()),
            tokens.clone(),
        )),
        guard: Arc::new(egret_dbt::RangerCiGuard::new(
            db.clone(),
            Some(d.audit.clone()),
            // `grant_not_effective` after the engine has had this long to load the policy.
            Duration::from_secs(120),
        )),
        builder: Arc::new(egret_dbt::PodWapBuilder::new(
            db.clone(),
            exec,
            tokens,
            egret_dbt::EngineDirectory::new(db.clone()),
            // A large rerun builds for hours; the heartbeat, not this, finds a dead worker.
            Duration::from_secs(egret_dbt::WAP_LIMIT_S as u64),
        )),
        retry: egret_dbt::Retry::default(),
        lost_after: Duration::from_secs(15 * 60),
    }
}

fn ci_loop(db: &Db, d: &DbtState, exec: Arc<dyn JobExecutor>, outbox: egret_dbt::StatusOutbox) {
    let tokens = d.runs.tokens.clone();
    let engine_sql = || {
        Arc::new(egret_dbt::AdaptiveEngineSql::new(
            egret_dbt::EngineDirectory::new(db.clone()),
            tokens.clone(),
        ))
    };
    let guard: Arc<dyn egret_dbt::CiSchemaGuard> = Arc::new(egret_dbt::RangerCiGuard::new(
        db.clone(),
        Some(d.audit.clone()),
        Duration::from_secs(30),
    ));
    let runner = Arc::new(
        egret_dbt::CiRunner::new(
            db.clone(),
            exec,
            guard.clone(),
            tokens.clone(),
            egret_dbt::EngineDirectory::new(db.clone()),
            outbox,
            d.audit.clone(),
            Duration::from_secs(30 * 60),
        )
        .with_engine_sql(engine_sql()),
    );
    let _ = d.release_hook.set(runner.clone());
    let cleaner = egret_dbt::CiCleaner::new(
        db.clone(),
        engine_sql(),
        guard,
        d.audit.clone(),
        d.ci_stale_days,
    );
    tokio::spawn(async move {
        let mut n = 0u64;
        loop {
            if let Err(e) = runner.tick().await {
                tracing::warn!(error = %e, "ci runner tick failed");
            }
            if n.is_multiple_of(6) {
                if let Err(e) = runner.reap().await {
                    tracing::warn!(error = %e, "ci reaper failed");
                }
                if let Err(e) = cleaner.sweep(None).await {
                    tracing::warn!(error = %e, "ci schema sweep failed");
                }
            }
            n += 1;
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    });
}

/// The dbt Studio sessions this process owns: adopt what a dead replica left, keep the lease,
/// sweep.
async fn studio_loops(
    db: &Db,
    m: Arc<egret_dbt::SessionManager>,
    replica: egret_dbt::Replica,
    removed_user_sweep_minutes: u64,
    loops: &mut Vec<&'static str>,
) {
    if let Err(e) = m.reconcile().await {
        tracing::warn!(error = %e, "dbt: session reconcile failed");
    }
    // Commands whose owner is gone have no watcher any more: cancel them at their pod (the
    // sessions were just adopted) and end the rows.
    let orphans = egret_dbt::InvocationRepo::new(db.clone()).owned_by(replica.id());
    match egret_dbt::reclaim_orphans(&orphans, &m, true).await {
        Ok(0) => {}
        Ok(n) => tracing::warn!(commands = n, "dbt: orphaned commands ended"),
        Err(e) => tracing::warn!(error = %e, "dbt: invocation reconcile failed"),
    }
    // The heartbeat has its own task: the sweeps below call the cluster and can run for longer
    // than the 30 s lease, which must not make a live replica look dead.
    tokio::spawn(async move {
        let mut t = tokio::time::interval(egret_dbt::BEAT_EVERY);
        loop {
            t.tick().await;
            if let Err(e) = replica.beat().await {
                tracing::warn!(error = %e, "dbt: replica heartbeat failed");
            }
        }
    });
    loops.push("dbt-replica-heartbeat");
    let removed_every = (removed_user_sweep_minutes * 2).max(1);
    tokio::spawn(async move {
        let mut t = tokio::time::interval(Duration::from_secs(30));
        let mut tick = 0u64;
        loop {
            t.tick().await;
            tick += 1;
            // Take over rows of a replica that stopped heart-beating.
            if let Err(e) = m.sweep().await {
                tracing::warn!(error = %e, "dbt: session sweep failed");
            }
            if let Err(e) = egret_dbt::reclaim_orphans(&orphans, &m, false).await {
                tracing::warn!(error = %e, "dbt: command sweep failed");
            }
            if tick.is_multiple_of(2) {
                match m.reap_idle().await {
                    Ok(0) => {}
                    Ok(n) => tracing::info!(reaped = n, "dbt: idle sessions stopped"),
                    Err(e) => tracing::warn!(error = %e, "dbt: idle reaper failed"),
                }
            }
            // Personal-schema grants of deleted or deactivated users.
            if tick.is_multiple_of(removed_every) {
                match m.reap_removed_users().await {
                    Ok((0, 0)) => {}
                    Ok((done, failed)) => tracing::info!(
                        revoked = done,
                        failed,
                        "dbt: removed users' personal schema grants swept"
                    ),
                    Err(e) => tracing::warn!(error = %e, "dbt: removed-user sweep failed"),
                }
            }
            // Every 10 minutes: working copies of projects that no longer exist.
            if tick.is_multiple_of(20) {
                match m.reap_orphan_volumes().await {
                    Ok(0) => {}
                    Ok(n) => tracing::info!(projects = n, "dbt: orphan working copies removed"),
                    Err(e) => tracing::warn!(error = %e, "dbt: orphan volume reaper failed"),
                }
            }
        }
    });
    loops.push("dbt-session-sweeper");
}
