//! `egret-dbt`: the dbt Studio router (every route is real; none answers 501 except the
//! planning contract stubs declared in slice A10 T1).
//!
//! Gating, in the order a request meets it:
//! 1. session authentication (`WsContext`);
//! 2. the `dbt` workspace feature (default OFF, `egret-workspace::features`): `403 feature_disabled`;
//! 3. the handler's permission: `dbt:read` (see projects), `dbt:develop` (own session, edit,
//!    preview, run in the personal schema) or `dbt:manage` (create, edit and delete projects).

mod alert_deadline;
pub mod alert_port;
mod argv;
pub mod backfill;
mod backfill_store;
#[doc(hidden)]
pub use backfill_store::insert_error as backfill_insert_error;
mod branch_list;
mod change_api;
mod change_inbox;
mod change_store;
mod ci;
mod ci_api;
mod ci_cleanup;
mod ci_guard;
mod ci_status;
mod ci_store;
mod cr_api;
mod cr_conversation;
pub mod data_diff;
pub mod delivery;
mod deploy_api;
mod deploy_gate;
mod deploy_store;
mod deploy_validate;
mod design_api;
mod design_store;
mod engine;
mod engine_sql;
mod engine_sql_starrocks;
mod env_access;
mod external_asset_api;
pub mod external_asset_store;
pub mod freshness;
mod freshness_ops;
mod gate;
mod gate_ops;
mod gate_store;
pub mod history_store;
mod observability;
mod observability_api;
mod pipeline_api;
mod pipeline_assets;
pub mod pipeline_bind;
pub mod pipeline_notify;
pub mod pipeline_run;
mod pipeline_soft_fail;
pub mod pipeline_spec;
pub mod pipeline_sql;
pub mod pipeline_state;
pub mod pipeline_store;
pub mod pipeline_template;
pub mod pipeline_wait;
pub mod planning;
mod policy;
mod pr_list;
mod review_api;
mod review_store;
mod reviewers;
mod rollout;
#[doc(hidden)]
pub use rollout::pointer;
pub mod run_operation;
pub mod step_exec;
pub mod step_http;
pub mod step_issues;
pub mod step_run_operation;
pub mod step_script;
pub mod step_wait;

/// Called after a release is made, off the request: it can prepare things (the baseline
/// manifest) and never decides whether the release exists.
#[async_trait::async_trait]
pub trait ReleaseHook: Send + Sync {
    async fn release_created(&self, project: uuid::Uuid, release: uuid::Uuid);
}

/// A partition of an external asset was published (G2).
#[derive(Debug, Clone)]
pub struct AssetPublished {
    pub project_id: uuid::Uuid,
    pub environment_id: uuid::Uuid,
    /// The external asset (`ext.` first).
    pub asset: String,
    /// `""` for an asset without partitions.
    pub partition_key: String,
    /// The user or service account that published it.
    pub published_by: uuid::Uuid,
}

/// What evaluating the asset triggers after a publication did: the runs that started and, when
/// a listener failed, the failure message. A failed listener does not undo runs another started.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AssetPublishOutcome {
    pub started_runs: Vec<uuid::Uuid>,
    pub error: Option<String>,
}

/// The trigger evaluator, called by the publish route **after** the partition is stored (G2).
///
/// Task 4 implements it: for every pipeline of the environment with an `asset` trigger whose
/// condition names `asset`, evaluate the condition for `partition_key` and start the pipeline once
/// per (pipeline, partition); the unique index `dbt_job_runs_one_asset_trigger_per_partition`
/// makes a second start fail, which the evaluator reads as "someone else started it". It answers
/// the ids of the runs it started, including when a listener fails, with the failure in `error`.
/// The route ignores `error` (the publication stands; it is logged), so the evaluator must be
/// safe to run again for the same publication.
#[async_trait::async_trait]
pub trait AssetPublishHook: Send + Sync {
    async fn published(&self, event: &AssetPublished) -> AssetPublishOutcome;
}
mod error;
mod git;
mod git_grants;
mod git_host_api;
pub mod githost;
mod invocation_store;
mod job_flows;
mod job_runner;
mod launcher;
pub mod pipeline_flows;
mod plan;
mod preview;
mod process_exec;
mod projects;
mod provisioner;
mod proxy;
mod release_api;
mod release_store;
mod repo_write;
mod webhook;
pub use release_store::{AuditNote, ReleaseRepo};
pub mod pool_store;
mod replica;
mod routes;
mod run_progress;
pub mod run_results;
mod run_store;
mod runs;
mod selector;
mod selector_source;
mod session_defer;
mod session_store;
mod sessions;
mod sessions_api;
mod store;
mod switch;
pub mod tls;
mod validate;
mod wap;
mod wap_adopt;
mod wap_build;
mod wap_carry;
pub mod wap_deploy;
mod wap_gc;
pub mod wap_schedule;
mod ws_runs;

pub use alert_port::DbtAlerts;
pub use change_api::dbt_webhook_router;
pub use change_store::ChangeRepo;
pub use ci::CiRunner;
pub use ci_cleanup::{CiCleaner, Dropped};
pub use ci_guard::{
    ci_schema_name, is_ci_schema_name, is_wap_schema_name, wap_schema_name, CiSchemaGuard,
    CiSchemaRequest, RangerCiGuard,
};
pub use ci_status::StatusOutbox;
pub use engine_sql::{
    engine_gate, require_runnable_engine, require_supported_engine, trino_base_tables_sql,
    EngineSql, Selected, TrinoEngineSql,
};
pub use engine_sql_starrocks::{AdaptiveEngineSql, StarRocksEngineSql};
pub use pool_store::PoolRepo;
pub use wap_adopt::{
    adopt as adopt_wap, record_adoption, save_adoption_marker, AdoptionMarker, AdoptionTable,
    Retry, WapAdopted, WapError, WapSql, WapTarget,
};
pub use wap_build::{PodWapBuilder, WAP_LIMIT_S};
pub use wap_gc::{collect as collect_wap_schemas, sweep_red_wap_schemas, GcEnv, GcOutcome};
pub use wap_schedule::runner::{
    spawn as spawn_redeploy_schedule_runner, tick_once as redeploy_schedule_tick,
    Runner as RedeployScheduleRunner, RunnerOptions as RedeployScheduleOptions,
    TickStats as RedeployScheduleTickStats, WapScheduleNotifier,
};

/// Attempts before a commit status is given up.
pub fn ci_status_max_attempts() -> i32 {
    ci_status::MAX_ATTEMPTS
}
pub use ci_store::CiRepo;
pub use cr_api::{reconcile_all, reconcile_project, spawn_cr_reconciler};
pub use engine::{
    Adapter, DbtEngineTokens, EngineDirectory, EngineIdentity, SERVICE_PRINCIPAL_PREFIX,
    STARROCKS_ADAPTER_PIN,
};
pub use error::{DbtApiError, DbtHttpError, DbtResult};
#[doc(hidden)]
pub use git::inspect_with;
pub use git::{
    read_graph_with, GitHistoryReader, HistoryReader, ReadError, ReadLimits, HISTORY_CLONE_PREFIX,
};
pub use git::{
    BranchProbe, CommitInspector, CommitMeta, CommitReport, GitBranchProbe, GitCommitInspector,
    GitCredential, GitSubdirectoryProbe, GitSubdirectoryProbeWithTimeout, InspectError,
    PipelineFile, SubdirectoryProbe,
};
pub use git_grants::{GitGrants, RepoGrants};
pub use invocation_store::{Finish, InvocationRepo};
pub use job_flows::{reconcile, remove_job, spawn_reconciler, sync_job, ScheduledJobs};
pub use job_runner::{
    artifact_content_type, orphan_pods, read_artifact_file, JobExecutor, JobRunner, Limits,
    LogLine, RunNotice, RunNotifier, Started, StepEnd, WapWiring, ARTIFACT_NAMES,
    CUSTOM_CHECKS_UNSUPPORTED, DEFAULT_KEEP_RUNS, DEFAULT_LEASE, INTERRUPT_GRACE,
    MAX_ARTIFACT_BYTES, MAX_LOG_BYTES, MAX_LOG_LINES, MAX_LOG_LINE_BYTES,
};
pub use launcher::{
    parse_volume_key, Adopted, DbtSessionLauncher, LaunchSpec, Launched, PersonalSchemaProvisioner,
    ProvisionRequest, SubprocessDbtLauncher, VolumeCleanup,
};
pub use pipeline_assets::AssetTriggerEvaluator;
pub use pipeline_flows::ScheduledPipelines;
pub use process_exec::ProcessJobExecutor;
pub use provisioner::RangerProvisioner;
pub use replica::{Replica, BEAT_EVERY};
pub use routes::{dbt_router, openapi, DbtState};
pub use run_store::{
    Bound, Created, Deferral, RunPlanRow, RunRepo, SecretValues, StateRow, Trigger,
};
pub use runs::{reclaim_orphans, Runs};
pub use session_store::SessionRepo;
pub use sessions::{ExternallyGrantedProvisioner, Runtime, SessionManager};
pub use store::ProjectRepo;
pub use validate::KNOWN_DBT_VERSIONS;
pub use webhook::Hooks;

/// See `egret-core::rbac` for the catalog entries.
pub const DBT_READ: &str = "dbt:read";
pub const DBT_DEVELOP: &str = "dbt:develop";
pub const DBT_MANAGE: &str = "dbt:manage";
pub const DBT_ENVIRONMENT_READ: &str = "dbt:environment:read";
pub const DBT_ENVIRONMENT_MANAGE: &str = "dbt:environment:manage";
pub const DBT_ENVIRONMENT_SET_RUN_AS: &str = "dbt:environment:set_run_as";
pub const DBT_JOB_READ: &str = "dbt:job:read";
pub const DBT_JOB_MANAGE: &str = "dbt:job:manage";
pub const DBT_JOB_RUN: &str = "dbt:job:run";
pub const DBT_RUN_READ: &str = "dbt:run:read";
pub const DBT_RELEASE_READ: &str = "dbt:release:read";
pub const DBT_RELEASE_CREATE: &str = "dbt:release:create";
pub const DBT_DEPLOY: &str = "dbt:deploy";
pub const DBT_POLICY_MANAGE: &str = "dbt:policy:manage";
pub const DBT_CR_READ: &str = "dbt:cr:read";
pub const DBT_CR_CREATE: &str = "dbt:cr:create";
pub const DBT_CI_RUN: &str = "dbt:ci:run";
pub const DBT_CI_PREVIEW: &str = "dbt:ci:preview";
pub const DBT_REVIEW: &str = "dbt:review";
pub const DBT_MERGE: &str = "dbt:merge";
pub const DBT_GATE_OVERRIDE: &str = "dbt:gate:override";
pub const DBT_GATE_FLOOR: &str = "dbt:gate:floor";
pub const DBT_DESIGN_READ: &str = "dbt:design:read";
pub const DBT_DESIGN_WRITE: &str = "dbt:design:write";
pub const DBT_DESIGN_APPROVE: &str = "dbt:design:approve";
pub const DBT_PLAN_READ: &str = "dbt:plan:read";
pub const DBT_PLAN_WRITE: &str = "dbt:plan:write";
pub const DBT_PIPELINE_MANAGE: &str = "pipeline:manage";
pub const DBT_PIPELINE_BACKFILL: &str = "pipeline:backfill";
pub const DBT_PIPELINE_SCRIPT: &str = "pipeline:script";
/// Writes and releases pipelines with `dbt.run_operation` steps (`ws_admin` only).
pub const DBT_PIPELINE_RUN_OPERATION: &str = "pipeline:run_operation";
/// Publish a partition of an external asset (G2). `ws_admin` and `ws_editor` by default.
pub const DBT_ASSET_PUBLISH: &str = "dbt:asset:publish";
