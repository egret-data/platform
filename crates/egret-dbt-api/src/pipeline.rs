//! dbt Studio P4.4: unified Pipelines, partitions, backfills, pools and the workspace Runs list.
//!
//! All routes are implemented. A pipeline
//! is `pipelines/<name>.yml` in the dbt repository; the copy that runs is the one stamped into
//! the release an environment pins. See `drafts/p4.4-api-contract.md`.

use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::deploy::{DbtDeploymentType, DbtRunStatus};
use crate::release::DbtUserRef;

/// `Issue.code` values of `POST .../pipelines/validate` (stable; not HTTP error codes).
pub mod issue_codes {
    pub const NAME_MISMATCH: &str = "name_mismatch";
    pub const NAME_INVALID: &str = "name_invalid";
    pub const STEP_ID_DUPLICATE: &str = "step_id_duplicate";
    pub const STEP_ID_UNKNOWN_AFTER: &str = "step_id_unknown_after";
    pub const CYCLE: &str = "cycle";
    pub const TRIGGER_INVALID_CRON: &str = "trigger_invalid_cron";
    pub const TIMEZONE_INVALID: &str = "timezone_invalid";
    pub const PARTITION_REQUIRED_FOR_ASSET_TRIGGER: &str = "partition_required_for_asset_trigger";
    pub const ASSET_UNKNOWN: &str = "asset_unknown";
    /// G2: a condition node's `all` or `any` has no children.
    pub const ASSET_CONDITION_EMPTY: &str = "asset_condition_empty";
    /// G2: an asset trigger has neither `asset` nor `condition`.
    pub const ASSET_TRIGGER_EMPTY: &str = "asset_trigger_empty";
    /// G2: a condition is nested deeper than the limit.
    pub const ASSET_CONDITION_TOO_DEEP: &str = "asset_condition_too_deep";
    /// G2: a condition has more leaves than the limit.
    pub const ASSET_CONDITION_TOO_LARGE: &str = "asset_condition_too_large";
    /// G2: a condition node names more than one of `asset`/`all`/`any`, or `params.asset` and
    /// `params.condition` are both set.
    pub const ASSET_CONDITION_AMBIGUOUS: &str = "asset_condition_ambiguous";
    pub const POOL_UNKNOWN: &str = "pool_unknown";
    pub const FULL_REFRESH_IN_CODE: &str = "full_refresh_in_code";
    /// A selector that parses but matches no model (an error; `selector_invalid` is bad syntax).
    pub const SELECTOR_NO_MATCH: &str = "selector_no_match";
    pub const SELECTOR_INVALID: &str = "selector_invalid";
    /// Warning: MVP runs the steps one after the other even where `after` allows parallel.
    pub const STEPS_SERIALIZED: &str = "steps_serialized";
    /// Warning: no manifest for the ref yet, so selectors were not counted.
    pub const MANIFEST_UNAVAILABLE: &str = "manifest_unavailable";
    pub const LIMIT_EXCEEDED: &str = "limit_exceeded";
    /// A `notify` step's `to` is not a member of the workspace (an email must be the address of
    /// a member who holds a grant in it; checked where the workspace is known).
    pub const RECIPIENT_NOT_MEMBER: &str = "recipient_not_member";
    pub const YAML_SYNTAX: &str = "yaml_syntax";
    /// R1.5: the step type is declared but nothing runs it in this build yet.
    pub const KIND_NOT_SUPPORTED: &str = "kind_not_supported";
    /// R1.5: the step type runs on the Workflows engine only, and the environment's
    /// `engine_runtime` switch is off.
    pub const ENGINE_RUNTIME_REQUIRED: &str = "engine_runtime_required";
    /// R1.5: a `sql.query` / `wait.sql` step names a connection the workspace does not have.
    pub const CONNECTION_UNKNOWN: &str = "connection_unknown";
    /// R1.5 (G3): a `wait.object` step names a storage connection the workspace does not have.
    pub const LOCATION_UNKNOWN: &str = "location_unknown";
    /// R1.5 (G3): the caller may not read storage, or the key is under a system prefix.
    pub const LOCATION_NOT_PERMITTED: &str = "location_not_permitted";
    /// R1.5 (G3): an object key is not a plain key relative to the connection's prefix.
    pub const KEY_INVALID: &str = "key_invalid";
    /// R1.5: the author of the file may not use the connection the step names.
    pub const CONNECTION_NOT_PERMITTED: &str = "connection_not_permitted";
    /// R1.5: the host of an `http.request` / `wait.http` step or a `notify` webhook is refused by
    /// the egress guard.
    pub const HOST_NOT_ALLOWED: &str = "host_not_allowed";
    /// R1.5: `script.container` is off for the workspace (`workflow_containers`) or the author
    /// lacks `pipeline:script`.
    pub const SCRIPT_DISABLED: &str = "script_disabled";
    /// R1.5: the image of a `script.container` step is not on the workspace's allowlist.
    pub const IMAGE_NOT_ALLOWED: &str = "image_not_allowed";
    /// The author of the file lacks the permission the step needs (`pipeline:run_operation` for
    /// `dbt.run_operation`). `path` is `steps[i].type`.
    pub const PERMISSION_DENIED: &str = "permission_denied";
    /// A `dbt.run_operation` step names a macro the project's `egret.yml` does not list under
    /// `run_operations`. `path` is `params.macro`.
    pub const MACRO_NOT_ALLOWED: &str = "macro_not_allowed";
    /// R1.5: a non-dbt step states no `params.timeout_s`.
    pub const TIMEOUT_REQUIRED: &str = "timeout_required";
    /// R1.5 (G16): a step param holds a `{{ ... }}` template that cannot be rendered: bad syntax,
    /// an unknown variable, a variable the pipeline cannot supply (`partition` on a pipeline
    /// with no partition, `params.x` that is not an input) or `outputs.<step>.<key>` of a step
    /// that does not run before this one; also a parameter of a non-dbt step that is missing or not
    /// valid (the message names it). `path` points at the param.
    pub const PARAM_INVALID: &str = "param_invalid";
    /// R1.5 (G4): a `retry` policy is outside its bounds or has an inconsistent backoff
    /// (`path` is `retry.<key>` or `steps[i].retry.<key>`).
    pub const RETRY_INVALID: &str = "retry_invalid";
    /// R1.5 (G16): the scheme, host or port of an `http.request` url holds a template, or the
    /// rendered url would call another origin than the file wrote. A template is for the path and
    /// the query only.
    pub const HTTP_URL_ORIGIN_TEMPLATED: &str = "http_url_origin_templated";
    /// R1.5 (G16): a variable (`{{ params.x }}`, `{{ ds }}`) sits inside a list or an object param
    /// such as `headers`, which the run does not render. Only `secret()` is allowed there. `path`
    /// points at the entry (`steps[0].params.headers.X-Region`).
    pub const TEMPLATE_NOT_RENDERED_HERE: &str = "template_not_rendered_here";
    /// R1.5: the step calls `secret()`, or a `notify` webhook names a signing secret, and the
    /// author of the file lacks `workflow:use_secrets`.
    pub const SECRET_NOT_PERMITTED: &str = "secret_not_permitted";
    /// Warning: a `notify` step on `slack` and the workspace has no Slack app.
    pub const SLACK_NOT_CONFIGURED: &str = "slack_not_configured";
}

// ── Shared ──────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtEnvRef {
    pub id: Uuid,
    pub name: String,
    pub deployment_type: DbtDeploymentType,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtWaitKind {
    Pool,
    Asset,
}

/// Why a `queued` run has not started.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtRunWaiting {
    pub kind: DbtWaitKind,
    /// The pool, or the asset key, it waits for.
    pub name: String,
    /// 1-based place in the queue of the pool; `null` for an asset.
    pub position: Option<i32>,
    /// `YYYY-MM-DD` of the asset partition waited for; `null` for a pool.
    pub partition: Option<String>,
    pub since: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtRunKind {
    #[default]
    Job,
    Pipeline,
    /// A source-freshness check ("Check now"): it belongs to no job.
    Freshness,
}

/// What the run was started with. `vars` hold values, never audited; whoever may not run
/// pipelines sees the names with `null` values.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtRunInputs {
    #[schema(value_type = Object)]
    pub vars: serde_json::Value,
    pub full_refresh: bool,
    pub partition: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtModelRunStatus {
    Success,
    Error,
    Skipped,
    Warn,
    Pass,
    Fail,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtResourceType {
    Model,
    Test,
    Seed,
    Snapshot,
    /// A source, for freshness (P4.5).
    Source,
}

/// One node of `run_results.json`; empty until the run has results. `status` is `success`,
/// `error`, `skipped` or `warn` for models, seeds and snapshots, `pass`, `fail`, `warn` or
/// `error` for tests.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtRunModel {
    pub unique_id: String,
    /// Matched by the `model` filter of `GET /dbt/runs`.
    pub name: String,
    pub resource_type: DbtResourceType,
    pub status: DbtModelRunStatus,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    pub duration_s: Option<f64>,
    pub rows: Option<i64>,
    pub error_short: Option<String>,
    // P4.5: where the node ran, so a model's history can be read across runs.
    pub run_id: Uuid,
    pub environment_id: Uuid,
    pub release_id: Option<Uuid>,
    /// A test: the model or source it checks.
    pub attached_node: Option<String>,
    /// A column test: the column.
    pub column_name: Option<String>,
    /// A test: how many rows failed.
    pub failures: Option<i64>,
    /// The pipeline the run belongs to, when it is a pipeline run.
    pub pipeline: Option<String>,
    /// `YYYY-MM-DD` of the partition, when the run is for one.
    pub partition_key: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtRunFailKind {
    Model,
    Test,
    AssetTimeout,
    PoolTimeout,
    Infra,
    Timeout,
}

/// Who or what started a run. Replaces `DbtTriggeredBy` (kept for old clients) on the new DTOs.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtRunTrigger {
    pub kind: DbtRunRowTrigger,
    /// Set when `kind` is `user`.
    pub user: Option<DbtUserRef>,
    /// The asset key, when `kind` is `asset`.
    pub asset: Option<String>,
}

/// Progress of a running run.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtRunProgress {
    pub step_label: Option<String>,
    pub models_done: i32,
    pub models_total: Option<i32>,
}

/// Since which release a pipeline fails in an environment.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtFailingSince {
    pub release_number: i32,
    pub since: DateTime<Utc>,
}

/// Where a failed run broke. `message` is the first line of the dbt error, redacted, at most 300
/// characters, with no absolute path.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtRunFailed {
    pub kind: DbtRunFailKind,
    /// The step type, e.g. `dbt.build`.
    pub step_type: Option<DbtStepType>,
    pub step_id: Option<String>,
    pub step_label: Option<String>,
    pub model: Option<String>,
    pub message: String,
    pub file: Option<String>,
    pub line: Option<i32>,
    pub at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtRerunBlock {
    NotFailed,
    ReleaseNotActive,
    ArtifactExpired,
    Running,
}

/// Whether `POST .../runs/{run}/rerun` would accept this run.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtRerunState {
    pub can: bool,
    pub reason: Option<DbtRerunBlock>,
}

// ── Pipeline spec (the file, as JSON) ───────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtPartitionKind {
    Daily,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtPipelinePartition {
    pub kind: DbtPartitionKind,
    /// IANA time zone the day boundary is cut in.
    pub timezone: String,
    pub start: NaiveDate,
    /// The dbt variable that carries the partition key (`YYYY-MM-DD`) to every dbt step:
    /// `var('<partition_var>')`. `^[a-z][a-z0-9_]{0,62}$`; default `egret_partition`. It may not
    /// be the name of an `inputs` entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partition_var: Option<String>,
}

/// G2 asset condition: a leaf, or an AND (`all`) / OR (`any`) of conditions. Serialized in the
/// YAML sugar form: `asset: marts.orders`, `all: [...]`, `any: [...]`.
#[derive(Debug, Clone, PartialEq, Eq, ToSchema)]
#[schema(rename_all = "snake_case", no_recursion)]
pub enum AssetCondition {
    Asset(String),
    All(Vec<AssetCondition>),
    Any(Vec<AssetCondition>),
}

impl Serialize for AssetCondition {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut m = s.serialize_map(Some(1))?;
        match self {
            AssetCondition::Asset(name) => m.serialize_entry("asset", name)?,
            AssetCondition::All(items) => m.serialize_entry("all", items)?,
            AssetCondition::Any(items) => m.serialize_entry("any", items)?,
        }
        m.end()
    }
}

impl<'de> Deserialize<'de> for AssetCondition {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct ConditionVisitor;

        impl<'de> serde::de::Visitor<'de> for ConditionVisitor {
            type Value = AssetCondition;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("an asset condition: `asset: <name>`, `all: [...]` or `any: [...]`")
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Self::Value, A::Error> {
                let Some(key) = map.next_key::<String>()? else {
                    return Err(serde::de::Error::custom(
                        "an asset condition node is exactly one of `asset`, `all` and `any`",
                    ));
                };
                let out = match key.as_str() {
                    "asset" => AssetCondition::Asset(map.next_value()?),
                    "all" => AssetCondition::All(map.next_value()?),
                    "any" => AssetCondition::Any(map.next_value()?),
                    other => {
                        return Err(serde::de::Error::custom(format!(
                            "unknown asset condition key `{other}`; use `asset`, `all` or `any`"
                        )))
                    }
                };
                if map.next_key::<serde::de::IgnoredAny>()?.is_some() {
                    let _: serde::de::IgnoredAny = map.next_value()?;
                    return Err(serde::de::Error::custom(
                        "an asset condition node is exactly one of `asset`, `all` and `any`",
                    ));
                }
                Ok(out)
            }
        }

        d.deserialize_map(ConditionVisitor)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DbtPipelineTrigger {
    Schedule {
        /// Five fields.
        cron: String,
        timezone: String,
    },
    Asset {
        /// The single asset sugar form (same as `condition: {asset: <name>}`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        asset: Option<String>,
        /// G2 AND/OR condition; exactly one of `asset` and `condition` is set.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        condition: Option<AssetCondition>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub enum DbtStepType {
    #[serde(rename = "dbt.build")]
    DbtBuild,
    #[serde(rename = "dbt.run")]
    DbtRun,
    #[serde(rename = "dbt.test")]
    DbtTest,
    #[serde(rename = "dbt.seed")]
    DbtSeed,
    #[serde(rename = "dbt.snapshot")]
    DbtSnapshot,
    #[serde(rename = "dbt.source_freshness")]
    DbtSourceFreshness,
    #[serde(rename = "wait_asset")]
    WaitAsset,
    #[serde(rename = "notify")]
    Notify,
    /// R1.5: run a statement on one of the workspace's connections.
    #[serde(rename = "sql.query")]
    SqlQuery,
    /// R1.5: send one HTTP request through the egress guard.
    #[serde(rename = "http.request")]
    HttpRequest,
    /// R1.5: wait for a duration or a time of day.
    #[serde(rename = "wait.time")]
    WaitTime,
    /// R1.5: poll a query until it returns a row.
    #[serde(rename = "wait.sql")]
    WaitSql,
    /// R1.5: poll a URL until it answers as expected.
    #[serde(rename = "wait.http")]
    WaitHttp,
    /// R1.5 (G3): wait until an object or prefix exists in a storage connection.
    #[serde(rename = "wait.object")]
    WaitObject,
    /// R1.5: run commands in a container image the workspace allows.
    #[serde(rename = "script.container")]
    ScriptContainer,
    /// R1.5: run an allowlisted dbt macro (`dbt run-operation`) in the job pod.
    #[serde(rename = "dbt.run_operation")]
    DbtRunOperation,
}

/// What a step does, for grouping in the editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtStepKind {
    Dbt,
    Sql,
    Http,
    Wait,
    Script,
    Notify,
    Asset,
}

impl DbtStepKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Dbt => "dbt",
            Self::Sql => "sql",
            Self::Http => "http",
            Self::Wait => "wait",
            Self::Script => "script",
            Self::Notify => "notify",
            Self::Asset => "asset",
        }
    }
}

impl DbtStepType {
    /// The `type` as written in a file and stored on a run step.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::DbtBuild => "dbt.build",
            Self::DbtRun => "dbt.run",
            Self::DbtTest => "dbt.test",
            Self::DbtSeed => "dbt.seed",
            Self::DbtSnapshot => "dbt.snapshot",
            Self::DbtSourceFreshness => "dbt.source_freshness",
            Self::WaitAsset => "wait_asset",
            Self::Notify => "notify",
            Self::SqlQuery => "sql.query",
            Self::HttpRequest => "http.request",
            Self::WaitTime => "wait.time",
            Self::WaitSql => "wait.sql",
            Self::WaitHttp => "wait.http",
            Self::WaitObject => "wait.object",
            Self::ScriptContainer => "script.container",
            Self::DbtRunOperation => "dbt.run_operation",
        }
    }

    pub fn from_name(s: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|t| t.as_str() == s)
    }

    pub const ALL: [Self; 16] = [
        Self::DbtBuild,
        Self::DbtRun,
        Self::DbtTest,
        Self::DbtSeed,
        Self::DbtSnapshot,
        Self::DbtSourceFreshness,
        Self::WaitAsset,
        Self::Notify,
        Self::SqlQuery,
        Self::HttpRequest,
        Self::WaitTime,
        Self::WaitSql,
        Self::WaitHttp,
        Self::WaitObject,
        Self::ScriptContainer,
        Self::DbtRunOperation,
    ];

    pub fn kind(self) -> DbtStepKind {
        match self {
            Self::DbtBuild
            | Self::DbtRun
            | Self::DbtTest
            | Self::DbtSeed
            | Self::DbtSnapshot
            | Self::DbtSourceFreshness
            | Self::DbtRunOperation => DbtStepKind::Dbt,
            Self::WaitAsset => DbtStepKind::Asset,
            Self::Notify => DbtStepKind::Notify,
            Self::SqlQuery => DbtStepKind::Sql,
            Self::HttpRequest => DbtStepKind::Http,
            Self::WaitTime | Self::WaitSql | Self::WaitHttp | Self::WaitObject => DbtStepKind::Wait,
            Self::ScriptContainer => DbtStepKind::Script,
        }
    }

    /// A step type the Workflows engine runs without a dbt pod (R1.5): it needs the
    /// environment's `engine_runtime` switch on.
    pub fn is_engine_kind(self) -> bool {
        matches!(
            self,
            Self::SqlQuery
                | Self::HttpRequest
                | Self::WaitTime
                | Self::WaitSql
                | Self::WaitHttp
                | Self::WaitObject
                | Self::ScriptContainer
        )
    }

    /// `(default, maximum)` of `params.timeout_s` in seconds, for the R1.5 types. A file must
    /// state `timeout_s` itself (`timeout_required`); the default is what the editor fills in.
    pub fn timeout_bounds(self) -> Option<(i64, i64)> {
        Some(match self {
            Self::SqlQuery => (300, 3_600),
            Self::HttpRequest => (60, 600),
            Self::WaitTime | Self::WaitSql | Self::WaitHttp | Self::WaitObject => (3_600, 172_800),
            Self::ScriptContainer => (600, 3_600),
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtStepOnFailure {
    #[default]
    Stop,
    Continue,
}

/// How the wait between retries grows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtRetryBackoff {
    /// The wait stays at `delay_s` before every retry.
    #[default]
    Constant,
    /// The wait doubles with every retry (factor 2), capped at `max_delay_s`.
    Exponential,
}

fn default_retry_delay_s() -> u32 {
    60
}

/// Retry policy for a pipeline step or a pipeline default.
///
/// `attempts` counts retries after the first try (0..=5). `delay_s` is 1..=3600 seconds
/// (default 60). `backoff` is `constant` (default) or `exponential`; `exponential` requires
/// `max_delay_s` (`delay_s`..=86400) and `constant` refuses it. Unknown keys are refused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct DbtPipelineRetry {
    /// Retries after the first try: 0 to 5. 0 means no retry.
    #[schema(value_type = u8, minimum = 0, maximum = 5)]
    pub attempts: i64,
    /// Wait before the first retry in seconds: 1 to 3600. Default 60.
    #[serde(default = "default_retry_delay_s")]
    pub delay_s: u32,
    /// Wait growth: `constant` (default) or `exponential` (doubles each retry).
    #[serde(default)]
    pub backoff: DbtRetryBackoff,
    /// Cap on the wait in seconds (`delay_s` to 86400). Required with `exponential`,
    /// refused with `constant`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_delay_s: Option<u32>,
}

/// One step. `params` by type: `dbt.*` `{select?, exclude?, vars?, full_refresh?,
/// pass_partition?}` (a `true` `full_refresh` in a file is refused; `pass_partition` sets the dbt
/// var `partition_date`), `wait_asset` `{asset, partition? "same"|"previous" (default "same"),
/// timeout_s 60..172800, soft_fail?}`, `notify` `{channel "email"|"slack"|"webhook", to? (email, slack),
/// url? and secret? (webhook), message?, when? "failure"|"success"|"always"}`;
/// wait.sql `{..., soft_fail?}`, wait.http `{..., soft_fail?}`, and wait.object
/// `{location, key, min_size_bytes?, interval_s, timeout_s, soft_fail?}`.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtPipelineStepDto {
    /// `^[a-z][a-z0-9_]{0,40}$`, unique in the pipeline.
    pub id: String,
    pub label: Option<String>,
    #[serde(rename = "type")]
    pub step_type: DbtStepType,
    #[schema(value_type = Object)]
    #[serde(default)]
    pub params: serde_json::Value,
    /// Steps that must finish first. MVP runs steps in topological order, one at a time.
    #[serde(default)]
    pub after: Vec<String>,
    /// What to do when this step fails; the steps after it are `skipped` on `stop`.
    #[serde(default)]
    pub on_failure: DbtStepOnFailure,
    /// Retry policy for this step; replaces the pipeline's `retry` whole.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry: Option<DbtPipelineRetry>,
    /// Assets this step publishes when it succeeds.
    #[serde(default)]
    pub publish_assets: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtPipelineOverlap {
    #[default]
    Skip,
    Queue,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtPipelineNotifyTarget {
    pub channel: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
pub struct DbtPipelineNotify {
    #[serde(default)]
    pub on_failure: Vec<DbtPipelineNotifyTarget>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtInputType {
    String,
    Int,
    Bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtPipelineInput {
    pub name: String,
    #[serde(rename = "type")]
    pub input_type: DbtInputType,
    #[schema(value_type = Option<Object>)]
    pub default: Option<serde_json::Value>,
}

/// `pipelines/<name>.yml` as JSON.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtPipelineSpec {
    /// `^[a-z][a-z0-9_]{0,62}$`, equal to the file name.
    pub name: String,
    pub description: Option<String>,
    pub partition: Option<DbtPipelinePartition>,
    #[serde(default)]
    pub triggers: Vec<DbtPipelineTrigger>,
    /// A workspace pool; unknown names fail validation (`pool_unknown`).
    pub pool: Option<String>,
    #[serde(default)]
    pub on_overlap: DbtPipelineOverlap,
    /// Default retry policy for steps that do not set their own `retry`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry: Option<DbtPipelineRetry>,
    pub notify: Option<DbtPipelineNotify>,
    #[serde(default)]
    pub inputs: Vec<DbtPipelineInput>,
    /// 1 to 30 steps.
    pub steps: Vec<DbtPipelineStepDto>,
}

/// A validation finding. `code` is stable (see [`issue_codes`]).
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtPipelineIssue {
    /// Path in the spec, e.g. `steps[2].params.select`.
    pub path: String,
    /// The step the finding belongs to, to jump to it.
    pub step_id: Option<String>,
    pub line: Option<i32>,
    /// With `line`, for a YAML error.
    pub column: Option<i32>,
    /// A fix to offer, e.g. `fct_revenue` or `Asia/Ho_Chi_Minh`.
    pub suggestion: Option<String>,
    pub code: String,
    pub message: String,
}

// ── Pipelines: list, detail, validate, convert ──────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtPipelineStatus {
    Ok,
    Failing,
    Running,
    Paused,
    NotDeployed,
    Invalid,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtPipelineSource {
    /// `release:<n>` or `branch:<name>`.
    #[serde(rename = "ref")]
    pub git_ref: String,
    pub sha: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtPipelineTriggerInfo {
    /// `schedule` or `asset`.
    pub kind: String,
    pub cron: Option<String>,
    pub timezone: Option<String>,
    pub asset: Option<String>,
    pub next_run_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtPipelineLastRun {
    pub id: Uuid,
    pub status: DbtRunStatus,
    pub finished_at: Option<DateTime<Utc>>,
    pub partition: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtPartitionStatus {
    Ready,
    Running,
    Queued,
    Failed,
    Missing,
    WaitingAsset,
}

/// One cell of the partition strip on a list row.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtPartitionCell {
    pub key: String,
    pub status: DbtPartitionStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtPipelineError {
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtPipelineListItem {
    pub name: String,
    pub path: String,
    pub description: Option<String>,
    pub source: DbtPipelineSource,
    pub triggers: Vec<DbtPipelineTriggerInfo>,
    pub partition: Option<DbtPipelinePartition>,
    pub pool: Option<String>,
    /// For the requested `env`; without `env` only `not_deployed`, `invalid` or `ok`.
    pub status: DbtPipelineStatus,
    pub release_id: Option<Uuid>,
    /// The newest run of the pipeline in `env` (queued and running included). `null` without
    /// `env`, when the pipeline is not deployed there or has no run there, or when the caller
    /// lacks `dbt:run:read`.
    pub last_run: Option<DbtPipelineLastRun>,
    /// The 14 newest partitions; empty when the pipeline has none.
    pub partition_summary: Vec<DbtPartitionCell>,
    /// Set when `status` is `invalid`.
    pub error: Option<DbtPipelineError>,
    /// The design of the project that names this pipeline: `approved` before `in_review` before
    /// `draft` before `rejected`, then the newest. `null` when none.
    #[serde(default)]
    pub design: Option<crate::designs::DbtDesignRefDto>,
    /// `failing` (in the requested `env`), `deployed` (in a release and ok, running or paused),
    /// `in_review`, `designing`; `null` otherwise. Never `failing` without `env`.
    #[serde(default)]
    pub stage: Option<crate::designs::DbtPipelineStage>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtPipelineSummary {
    pub failing: i32,
    pub running: i32,
    pub paused: i32,
    pub missing_partitions_7d: i32,
    pub backfills_running: i32,
}

/// One page of pipelines, by name. Pass `next_cursor` as `cursor` for the next page.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtPipelinePage {
    pub items: Vec<DbtPipelineListItem>,
    pub next_cursor: Option<String>,
    pub summary: DbtPipelineSummary,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtPipelineCompiled {
    pub release_id: Uuid,
    pub compiled_at: DateTime<Utc>,
    /// The hidden flow, for the Advanced link only.
    pub flow_ref: Option<String>,
    pub errors: Vec<DbtPipelineIssue>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtPipelineEnvState {
    pub env: DbtEnvRef,
    pub release_id: Option<Uuid>,
    pub status: DbtPipelineStatus,
    pub paused: bool,
    pub paused_by: Option<DbtUserRef>,
    pub paused_at: Option<DateTime<Utc>>,
}

/// Next and last firing of `spec.triggers[index]` in the requested environment.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtPipelineTriggerStatus {
    pub index: i32,
    pub next_run_at: Option<DateTime<Utc>>,
    pub last_fired_at: Option<DateTime<Utc>>,
}

/// The pool of a pipeline for one environment type.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtPipelinePoolState {
    pub name: String,
    pub slots: i32,
    pub used: i32,
    pub waiting: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtPipelineDetail {
    pub name: String,
    pub path: String,
    #[serde(rename = "ref")]
    pub git_ref: String,
    /// Blob sha of the file, to guard a later overwrite.
    pub sha: String,
    pub spec: DbtPipelineSpec,
    pub source_yaml: String,
    /// The file has comments that a form edit would drop.
    pub has_comments: bool,
    pub compiled: Option<DbtPipelineCompiled>,
    pub envs: Vec<DbtPipelineEnvState>,
    /// For `env` when given, else for the first environment of `envs`.
    pub triggers_status: Vec<DbtPipelineTriggerStatus>,
    pub pool: Option<DbtPipelinePoolState>,
}

/// Exactly one of `spec` and `yaml`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
pub struct DbtValidatePipelineRequest {
    pub spec: Option<DbtPipelineSpec>,
    pub yaml: Option<String>,
    /// Where selectors are counted: `release:<n>` or `branch:<name>`.
    #[serde(rename = "ref")]
    pub git_ref: Option<String>,
    pub env: Option<Uuid>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtGraphNode {
    pub id: String,
    #[serde(rename = "type")]
    pub step_type: DbtStepType,
    pub label: String,
    /// Run order (1-based): topological, ties in file order.
    pub order: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtGraphEdge {
    pub from: String,
    pub to: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtPipelineGraph {
    pub nodes: Vec<DbtGraphNode>,
    pub edges: Vec<DbtGraphEdge>,
    /// Steps in a row really run in parallel. `false` in the MVP.
    pub parallel: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtSelectorUnit {
    Models,
    Tests,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtSelectorMatch {
    pub count: i32,
    /// `models` or `tests`.
    pub unit: DbtSelectorUnit,
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtValidatePipelineResponse {
    pub valid: bool,
    pub errors: Vec<DbtPipelineIssue>,
    pub warnings: Vec<DbtPipelineIssue>,
    pub graph: DbtPipelineGraph,
    /// By step id; `null` (with a `manifest_unavailable` warning) when the ref has no manifest.
    pub selector_matches: Option<BTreeMap<String, DbtSelectorMatch>>,
}

/// Exactly one of `spec` (to yaml) and `yaml` (to spec).
#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
pub struct DbtConvertPipelineRequest {
    pub spec: Option<DbtPipelineSpec>,
    pub yaml: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtConvertPipelineResponse {
    /// Set when the request carried a `spec`.
    pub yaml: Option<String>,
    /// Set when the request carried `yaml` that parsed.
    pub spec: Option<DbtPipelineSpec>,
    /// The yaml had comments. The form editor must go read-only: a round trip drops them.
    pub has_comments: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtStepTypeDto {
    #[serde(rename = "type")]
    pub step_type: DbtStepType,
    pub label: String,
    /// JSON Schema of `params`.
    #[schema(value_type = Object)]
    pub params_schema: serde_json::Value,
    /// What the step does, for grouping.
    pub kind: DbtStepKind,
    /// What must be on for the step to run, each one of `engine_runtime`, `connection_access`,
    /// `storage_access`, `workflow_containers`, `pipeline:script`.
    pub requires: Vec<String>,
    /// Whether this build runs the step type. A file with a disabled type is refused with
    /// `kind_not_supported`.
    pub enabled: bool,
    /// Why `enabled` is false (an issue code); absent when it is true.
    #[serde(default)]
    pub disabled_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtStepTypeList {
    pub items: Vec<DbtStepTypeDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtSelectorModel {
    pub unique_id: String,
    pub name: String,
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtSelectorPreview {
    pub count: i32,
    /// At most 50.
    pub models: Vec<DbtSelectorModel>,
    pub truncated: bool,
    pub source: DbtPipelineSource,
}

// ── Run now, partitions, pause, rerun ───────────────────────────────────────

/// Body of `POST .../environments/{env}/pipelines/{name}/runs`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
pub struct DbtRunPipelineRequest {
    /// `YYYY-MM-DD`; required when the pipeline has a partition, refused when it has none.
    pub partition: Option<String>,
    /// On `production` needs `confirm` equal to the pipeline name. Never set by a trigger.
    pub full_refresh: Option<bool>,
    /// Only keys the pipeline declares in `inputs`; at most 16 KB.
    #[schema(value_type = Option<Object>)]
    pub vars: Option<serde_json::Value>,
    pub confirm: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtPartitionDto {
    pub key: String,
    pub status: DbtPartitionStatus,
    pub run_id: Option<Uuid>,
    pub release_id: Option<Uuid>,
    pub finished_at: Option<DateTime<Utc>>,
    pub duration_s: Option<f64>,
    pub error_short: Option<String>,
    pub backfill_id: Option<Uuid>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtDateRange {
    pub from: NaiveDate,
    pub to: NaiveDate,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtPartitionPipeline {
    pub name: String,
    pub partition: DbtPipelinePartition,
}

/// At most 400 keys; a `missing` key is generated, not stored.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtPartitionList {
    pub items: Vec<DbtPartitionDto>,
    pub range: DbtDateRange,
    pub pipeline: DbtPartitionPipeline,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
pub struct DbtPausePipelineRequest {
    /// At most 200 characters.
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtPipelinePauseState {
    pub paused: bool,
    pub paused_by: Option<DbtUserRef>,
    pub paused_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtRerunFrom {
    /// `dbt retry`: only what failed, on the same release.
    Failed,
    Start,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtRerunRequest {
    pub from: DbtRerunFrom,
    pub full_refresh: Option<bool>,
}

// ── Workspace Runs ──────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtRunRowKind {
    Pipeline,
    Job,
    Backfill,
    Ci,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtRunRowTrigger {
    User,
    Schedule,
    Asset,
    Backfill,
    Api,
    Webhook,
}

/// Progress of a backfill row.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtRunRowChildren {
    pub done: i32,
    pub total: i32,
    pub failed: i32,
    pub running: i32,
}

/// One row of the workspace Runs table: a pipeline or job run, a backfill, or a CI run.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtRunRowDto {
    pub kind: DbtRunRowKind,
    pub id: Uuid,
    pub project_id: Uuid,
    pub project_name: String,
    /// Pipeline or job name; `CR #n` for CI.
    pub name: String,
    pub env: Option<DbtEnvRef>,
    pub schema: Option<String>,
    /// `ci_runs` is mapped: `passed` to `success`, `failed` and `errored` to `error`,
    /// `superseded` to `cancelled`; the original is in `raw_status`.
    pub status: DbtRunStatus,
    /// The status before mapping; `null` for job and pipeline runs. For `ci` it is the CI
    /// status (`passed`, `failed`, `errored`, `superseded`). For `backfill` it is the
    /// backfill's own status (`awaiting_approval`, `active`, `cancelled`, `rejected`): a
    /// `rejected` backfill shows `status = error` with the reason in `error`, and `raw_status`
    /// tells it apart from a failed one.
    pub raw_status: Option<String>,
    /// Only while `running`.
    pub progress: Option<DbtRunProgress>,
    pub waiting: Option<DbtRunWaiting>,
    pub partition: Option<String>,
    /// Only on `kind = backfill`: the whole range.
    pub range: Option<DbtDateRange>,
    pub release_id: Option<Uuid>,
    /// The number of the release; the client writes `#12`.
    pub release_number: Option<i32>,
    pub triggered_by: DbtRunTrigger,
    /// The backfill a child run belongs to.
    pub parent_id: Option<Uuid>,
    /// Only on `kind = backfill`.
    pub children: Option<DbtRunRowChildren>,
    pub error_short: Option<String>,
    pub failed_model: Option<String>,
    pub queued_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    pub duration_s: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtRunSourceKind {
    Pipeline,
    Job,
    Backfill,
    Ci,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtRunSourceStatus {
    Ok,
    Error,
    Forbidden,
}

/// How each source of the union answered. A failed source is a field here, never a 5xx.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtRunSource {
    pub source: DbtRunSourceKind,
    pub status: DbtRunSourceStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtHiddenRuns {
    /// CI runs that match the other filters but are not in `kind`; `null` when the CI source is
    /// `forbidden` or `error`.
    pub ci: Option<i32>,
}

/// One page of the workspace Runs list, newest queued first.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtWorkspaceRunPage {
    pub items: Vec<DbtRunRowDto>,
    /// Opaque; an unusable one is refused with 400 `invalid_cursor`.
    pub next_cursor: Option<String>,
    pub sources: Vec<DbtRunSource>,
    /// First page only, and only when `kind` leaves CI out.
    pub hidden: Option<DbtHiddenRuns>,
}

// ── Backfills ───────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtBackfillMode {
    /// Skips a partition that already succeeded on this release (`already_built`); a partition
    /// whose `wait_asset` upstream is not published is `blocked` (`asset_not_ready`) and gets no
    /// run.
    Missing,
    /// Every partition of the range (the default).
    #[default]
    All,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtBackfillPlanRequest {
    /// Environment id.
    pub env: Uuid,
    pub from: NaiveDate,
    pub to: NaiveDate,
    /// Default `all`.
    #[serde(default)]
    pub mode: DbtBackfillMode,
    pub select_override: Option<String>,
    pub full_refresh: Option<bool>,
    /// Default 1; at most the pool's slots for this environment type, else 8.
    pub max_parallel: Option<i32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtPlanAction {
    Build,
    Skip,
    Blocked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtPlanReason {
    AlreadyBuilt,
    AssetNotReady,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtEstimateBasis {
    LastRuns,
    None,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtBackfillPlanSummary {
    pub partitions_total: i32,
    pub partitions_build: i32,
    pub partitions_skip: i32,
    pub partitions_blocked: i32,
    /// Models the selector matches (8).
    pub models_count: i32,
    /// `models_count` times `partitions_total` (56).
    pub model_runs_total: i32,
    /// `model_runs_build + model_runs_skipped + model_runs_blocked == model_runs_total`; a
    /// `blocked` partition is all Blocked, a `skip` partition all Skip.
    pub model_runs_build: i32,
    pub model_runs_skipped: i32,
    pub model_runs_blocked: i32,
    pub estimate_s: Option<i64>,
    /// Runs the estimate is the median of (the last 5 successful ones).
    pub estimate_runs: i32,
    /// The parallelism the estimate assumes.
    pub max_parallel: i32,
    pub estimate_basis: DbtEstimateBasis,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtBackfillPlanModel {
    pub unique_id: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtPlanBlockedBy {
    pub asset: String,
    pub partition: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtPlanPartition {
    pub key: String,
    pub action: DbtPlanAction,
    pub reason: Option<DbtPlanReason>,
    pub blocked_by: Option<DbtPlanBlockedBy>,
    /// Indexes into `models` that this partition skips.
    pub skip_models: Vec<i32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtPlanPool {
    pub name: String,
    pub free: i32,
    pub total: i32,
    pub waiting: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtPlanWarning {
    /// `pool_contended`, `prod_write`, `full_refresh` or `release_changes_soon`.
    pub code: String,
    pub message: String,
}

/// The preview of a backfill. Nothing has run. `plan_token` is an HMAC over the request and the
/// state it was computed from, good for 15 minutes.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtBackfillPlan {
    pub plan_token: String,
    pub expires_at: DateTime<Utc>,
    pub release_id: Uuid,
    pub summary: DbtBackfillPlanSummary,
    pub models: Vec<DbtBackfillPlanModel>,
    pub partitions: Vec<DbtPlanPartition>,
    pub pool: Option<DbtPlanPool>,
    /// Production and more than one partition to build: waits for approval.
    pub needs_approval: bool,
    /// Production: `confirm` must equal the pipeline name.
    pub confirm_required: bool,
    pub warnings: Vec<DbtPlanWarning>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtCreateBackfillRequest {
    /// Environment id.
    pub env: Uuid,
    pub from: NaiveDate,
    pub to: NaiveDate,
    /// Default `all`.
    #[serde(default)]
    pub mode: DbtBackfillMode,
    pub select_override: Option<String>,
    pub full_refresh: Option<bool>,
    pub max_parallel: Option<i32>,
    pub plan_token: String,
    pub confirm: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtBackfillStatus {
    AwaitingApproval,
    Queued,
    Running,
    Paused,
    Succeeded,
    PartiallyFailed,
    Failed,
    Cancelled,
    Rejected,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtBackfillPartitionStatus {
    Queued,
    Running,
    Success,
    Error,
    Cancelled,
    Skipped,
    Blocked,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtBackfillProgress {
    pub total: i32,
    pub done: i32,
    pub failed: i32,
    pub running: i32,
    pub queued: i32,
    pub skipped: i32,
    pub blocked: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtBackfillPartition {
    pub key: String,
    pub status: DbtBackfillPartitionStatus,
    pub run_id: Option<Uuid>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    pub duration_s: Option<f64>,
    pub error_short: Option<String>,
    /// Why a `skipped` or `blocked` partition got no run; `null` otherwise.
    pub reason: Option<DbtPlanReason>,
    /// The `wait_asset` partition a `blocked` one is waiting for.
    pub blocked_by: Option<DbtPlanBlockedBy>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtBackfillApproval {
    pub required: bool,
    pub needed: i32,
    pub approved: i32,
    /// Who rejected it; `null` unless the backfill is `rejected`.
    pub rejected_by: Option<DbtUserRef>,
    /// The reason the rejecter gave; `null` unless the backfill is `rejected`.
    pub reject_reason: Option<String>,
    /// When it was rejected; `null` unless the backfill is `rejected`.
    pub rejected_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtBackfillPool {
    pub name: String,
    pub free: i32,
    pub total: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtBackfillDto {
    pub id: Uuid,
    pub project_id: Uuid,
    pub pipeline: String,
    pub env: DbtEnvRef,
    pub release_id: Uuid,
    pub status: DbtBackfillStatus,
    pub range: DbtDateRange,
    pub mode: DbtBackfillMode,
    pub select_override: Option<String>,
    pub full_refresh: bool,
    pub max_parallel: i32,
    /// What was decided when the backfill was created: `total` partitions, of which `skipped`
    /// and `blocked` got no run (runs created = `total - skipped - blocked`).
    pub progress: DbtBackfillProgress,
    /// Always on `GET .../backfills/{id}`; on the list only with `include=partitions`.
    pub partitions: Option<Vec<DbtBackfillPartition>>,
    pub approval: Option<DbtBackfillApproval>,
    pub pool: Option<DbtBackfillPool>,
    pub created_by: DbtUserRef,
    pub created_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
}

/// One page of backfills, newest first.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtBackfillPage {
    pub items: Vec<DbtBackfillDto>,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
pub struct DbtCancelBackfillRequest {
    /// Also cancel the runs that are running now (default: let them finish).
    pub include_running: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtRejectBackfillRequest {
    /// 1 to 1000 characters.
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtRerunFailedResponse {
    /// Partitions queued again.
    pub queued: i32,
}

// ── Pools ───────────────────────────────────────────────────────────────────

/// Slots by environment type: `deployment_type` has only two values, environment names are free.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtPoolSlots {
    pub production: i32,
    pub staging: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtPoolPipelineRef {
    pub project_id: Uuid,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtPoolDto {
    /// `^[a-z][a-z0-9_]{0,40}$`.
    pub name: String,
    pub description: Option<String>,
    /// 1 to 256 for each type; outside it is `slots_invalid`.
    pub slots: DbtPoolSlots,
    /// Runs holding a slot now.
    pub used: DbtPoolSlots,
    /// Runs waiting for a slot of this pool (status `waiting`).
    pub waiting: DbtPoolSlots,
    /// From the releases the environments pin.
    pub pipelines: Vec<DbtPoolPipelineRef>,
    pub updated_at: DateTime<Utc>,
}

/// One run of a pool. In `queue` it waits for a slot and `position` is its 1-based place in line;
/// in `holders` it holds a slot and `position` is the 1-based order in which the slots were taken.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtPoolQueueItem {
    pub run_id: Uuid,
    pub project_id: Uuid,
    /// Pipeline name.
    pub pipeline: String,
    /// The environment type whose slots it waits for.
    pub deployment_type: DbtDeploymentType,
    /// Queue: 1-based place in line (same as `waiting.position` on the run). Holders: 1-based order the slots were taken.
    pub position: i32,
    pub since: DateTime<Utc>,
}

/// A pool with the runs queued for it: what `GET .../pools/{name}` returns.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtPoolDetail {
    #[serde(flatten)]
    pub pool: DbtPoolDto,
    /// Runs holding a slot now (`used`), oldest first. Left out unless the caller also has `dbt:run:read`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub holders: Option<Vec<DbtPoolQueueItem>>,
    /// Runs waiting for a slot, in queue order. Left out unless the caller also has `dbt:run:read`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue: Option<Vec<DbtPoolQueueItem>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtPoolList {
    pub items: Vec<DbtPoolDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtCreatePoolRequest {
    pub name: String,
    pub description: Option<String>,
    pub slots: DbtPoolSlots,
}

/// Absent fields stay as they are. Lowering `slots` below `used` is allowed.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
pub struct DbtUpdatePoolRequest {
    pub description: Option<String>,
    pub slots: Option<DbtPoolSlots>,
}

// ── R1.5 PR 7: the report of a workspace's own workflows, and their export as pipelines ─────────

/// `reasons[].code` of the legacy-flow report (stable). A flow with any reason is not exported.
pub mod legacy_codes {
    /// The flow's source is not valid YAML or not a flow.
    pub const SOURCE_INVALID: &str = "source_invalid";
    /// A flow-level key with no pipeline equivalent (`inputs`, `outputs`, `concurrency`, ...).
    pub const FLOW_PROPERTY_UNSUPPORTED: &str = "flow_property_unsupported";
    /// `errors`, `finally` or `afterExecution` handlers.
    pub const ERROR_HANDLERS_UNSUPPORTED: &str = "error_handlers_unsupported";
    /// A trigger that is not a `Schedule` (webhook, flow, polling, ...).
    pub const TRIGGER_UNSUPPORTED: &str = "trigger_unsupported";
    /// A `Schedule` with an option a pipeline trigger has no field for.
    pub const TRIGGER_OPTION_UNSUPPORTED: &str = "trigger_option_unsupported";
    /// A task type with no pipeline step type.
    pub const TASK_TYPE_UNSUPPORTED: &str = "task_type_unsupported";
    /// A flowable (`Parallel`, `If`, `Switch`, `Subflow`, loops, `Pause`, ...): steps run one after
    /// the other only.
    pub const FLOWABLE_UNSUPPORTED: &str = "flowable_unsupported";
    /// A task key with no equivalent (`runIf`, `taskRunner`, an unknown property, ...).
    pub const PROPERTY_UNSUPPORTED: &str = "property_unsupported";
    /// `retry:` on a task.
    pub const RETRY_UNSUPPORTED: &str = "retry_unsupported";
    /// `{{ ... }}` other than `secret('NAME')` in a header or the body, anywhere else at all.
    pub const TEMPLATE_UNSUPPORTED: &str = "template_unsupported";
    /// A value the step type does not accept (a method, a duration, an image, a command, ...).
    pub const VALUE_UNSUPPORTED: &str = "value_unsupported";
    /// `egret.sql` keeps the rows (`fetchType` other than `NONE`); `sql.query` keeps none.
    pub const SQL_ROWS_UNSUPPORTED: &str = "sql_rows_unsupported";
    /// The `database` of an `egret.sql` task is no connection of the workspace.
    pub const CONNECTION_UNKNOWN: &str = "connection_unknown";
}

/// Why a flow cannot become a pipeline.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtLegacyReason {
    /// One of `legacy_codes`.
    pub code: String,
    pub message: String,
    /// Where in the flow, e.g. `tasks[2]`, `tasks[2].retry` or `triggers[0]`.
    pub path: String,
    /// The task the reason belongs to, when it belongs to one.
    pub task_id: Option<String>,
}

/// One workflow of the workspace that a person wrote (egret's own flows are left out).
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtLegacyFlow {
    pub id: Uuid,
    pub namespace: String,
    pub flow_id: String,
    /// False when the flow says `disabled: true`.
    pub enabled: bool,
    /// True when `POST .../export` returns a draft for it.
    pub mappable: bool,
    /// The pipeline name an export would use; null when not mappable.
    pub pipeline_name: Option<String>,
    /// Empty when `mappable`.
    pub reasons: Vec<DbtLegacyReason>,
    /// Facts that do not stop an export: a disabled task left out, a catalog to fill in.
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtLegacyFlowReport {
    pub total: i32,
    pub mappable: i32,
    pub not_mappable: i32,
    pub flows: Vec<DbtLegacyFlow>,
    /// True when the workspace has more flows than the report lists.
    pub truncated: bool,
}

/// A draft pipeline for one flow. Nothing is stored and the flow is not touched.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtLegacyFlowExport {
    pub id: Uuid,
    pub mappable: bool,
    pub reasons: Vec<DbtLegacyReason>,
    pub notes: Vec<String>,
    /// The draft as `pipelines/<name>.yml`; null when not mappable.
    pub yaml: Option<String>,
    pub spec: Option<DbtPipelineSpec>,
    /// What `validate` says about the draft (a `catalog` still to fill in, a cron, a limit).
    /// The draft is a starting point: it can be invalid.
    pub errors: Vec<DbtPipelineIssue>,
    pub warnings: Vec<DbtPipelineIssue>,
}
