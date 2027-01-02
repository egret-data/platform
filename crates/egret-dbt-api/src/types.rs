//! Request and response bodies. Every type derives `ToSchema`; field docs become the
//! OpenAPI descriptions the frontend client carries.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

// ── Projects ────────────────────────────────────────────────────────────────

/// Engine family a dbt project runs on (`query.databases.engine`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtEngineKind {
    Trino,
    #[serde(rename = "starrocks")]
    StarRocks,
}

impl DbtEngineKind {
    /// Map the `query.databases.engine` value; `None` for an engine name dbt does not know.
    pub fn from_engine_name(name: &str) -> Option<Self> {
        match name {
            "trino" => Some(Self::Trino),
            "starrocks" => Some(Self::StarRocks),
            _ => None,
        }
    }

    /// The engine name as stored in `query.databases.engine`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Trino => "trino",
            Self::StarRocks => "starrocks",
        }
    }
}

/// A dbt project bound to a git repository.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtProjectDto {
    pub id: Uuid,
    pub name: String,
    /// HTTPS or SSH remote of the repository.
    pub repo_url: String,
    /// Protected branch: commits and pushes on it are refused (422 `protected_branch`).
    pub default_branch: String,
    /// Project root inside the repository; empty means the repository root.
    pub subdirectory: String,
    /// Folder of the DAG files inside the project.
    #[serde(default)]
    pub dags_folder: String,
    /// The environment of the project a try can run on: not production, and mapped to Airflow.
    #[serde(default)]
    pub try_environment_id: Option<Uuid>,
    /// Workspace secret holding the git credential (PAT or deploy key); `None` for a public repo.
    pub git_secret_id: Option<Uuid>,
    /// Registered engine connection the project runs against.
    pub engine_database_id: Uuid,
    /// Engine family of `engine_database_id` (`trino` or `starrocks`).
    pub engine_kind: DbtEngineKind,
    /// What the dbt adapter supports for this project's engine and connection profile, derived
    /// by the same function as `test-connection`.
    pub capabilities: DbtAdapterCapabilities,
    /// Catalog that holds each user's personal schema `dbt_<username>`.
    pub dev_catalog: String,
    /// dbt-core minor the session image runs, e.g. `1.10`.
    pub dbt_version: String,
    pub created_by: Option<Uuid>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// A workspace secret a project can use as its git credential. Never carries the value.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtGitSecretDto {
    pub id: Uuid,
    pub name: String,
    /// `token` (basic-auth: username + PAT) or `deploy_key` (ssh-auth).
    pub kind: String,
}

/// Create a git credential. The value is write-only: it is sealed and never returned.
#[derive(Clone, Deserialize, ToSchema)]
pub struct DbtCreateGitSecretRequest {
    /// Unique among the workspace's secrets.
    pub name: String,
    /// `token` (username + personal access token) or `deploy_key` (ssh private key).
    pub kind: String,
    /// Required for `token`; ignored for `deploy_key`.
    pub username: Option<String>,
    /// The token, or the private key.
    pub value: String,
}

impl std::fmt::Debug for DbtCreateGitSecretRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DbtCreateGitSecretRequest")
            .field("name", &self.name)
            .field("kind", &self.kind)
            .field("value", &"<redacted>")
            .finish()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtCreateProjectRequest {
    pub name: String,
    pub repo_url: String,
    /// Defaults to `main`.
    pub default_branch: Option<String>,
    pub subdirectory: Option<String>,
    pub git_secret_id: Option<Uuid>,
    pub engine_database_id: Uuid,
    pub dev_catalog: String,
    /// Defaults to the newest supported minor.
    pub dbt_version: Option<String>,
}

/// Every field is optional; absent fields are left unchanged.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
pub struct DbtUpdateProjectRequest {
    pub name: Option<String>,
    pub repo_url: Option<String>,
    pub default_branch: Option<String>,
    pub subdirectory: Option<String>,
    /// Replace the credential; to detach it send `clear_git_secret: true`.
    pub git_secret_id: Option<Uuid>,
    pub clear_git_secret: Option<bool>,
    pub engine_database_id: Option<Uuid>,
    pub dev_catalog: Option<String>,
    pub dbt_version: Option<String>,
    /// Folder of the DAG files inside the project; never empty.
    pub dags_folder: Option<String>,
}

/// Outcome of one probe of the connection test.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtProbeResult {
    pub ok: bool,
    /// Why the probe failed; absent when `ok`.
    pub error: Option<String>,
}

/// What the dbt adapter supports for the project's engine (and connection profile). These
/// flags describe the engine's SQL paths and apply only when `adapter_ready` is true for the
/// project.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DbtAdapterCapabilities {
    /// The engine profile can enforce a personal schema (`write, create, manage`): a session can
    /// start. True for a Trino connection with a Ranger profile; false for StarRocks and for
    /// non-Ranger profiles, where a session start answers 422 `personal_schema_unsupported`.
    pub personal_schema: bool,
    /// Write-audit-publish deployment and adoption are available (adoption moves tables into
    /// the release schema with `ALTER TABLE … RENAME`). True on Trino; false on StarRocks,
    /// where they are refused with 422 `wap_unsupported_engine`.
    pub write_audit_publish: bool,
    /// CI data diff builds and runs its SQL in the engine's dialect. True on Trino and StarRocks.
    pub data_diff: bool,
    /// Model preview builds and runs its SQL in the engine's dialect. True on Trino and
    /// StarRocks.
    pub preview: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtTestConnectionResponse {
    /// Clone dry-run (`git ls-remote`) with the project's credential.
    pub git: DbtProbeResult,
    /// Remote default branch, when the git probe succeeded.
    pub remote_default_branch: Option<String>,
    /// Engine reachable with the caller's own engine identity.
    pub engine: DbtProbeResult,
    /// Engine family of the project's connection.
    pub engine_kind: DbtEngineKind,
    /// The dbt adapter for this engine can be bound to projects: Trino and StarRocks.
    pub adapter_ready: bool,
    /// What the dbt adapter supports for this project's engine and connection profile. These
    /// flags describe the engine's SQL paths and are only usable when `adapter_ready` is true.
    pub capabilities: DbtAdapterCapabilities,
    /// The engine profile can enforce a personal schema (`write, create, manage`); false on OPA,
    /// embedded-catalog and iceberg-rest profiles, and on StarRocks, where a session start
    /// answers 422 `personal_schema_unsupported`. Kept for compatibility; equals
    /// `capabilities.personal_schema`.
    pub personal_schema_supported: bool,
}

// ── Session ─────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtSessionState {
    Starting,
    /// The pod is up; the personal-schema grant is being applied.
    Provisioning,
    Ready,
    Stopping,
    Stopped,
    Failed,
}

/// The caller's own dbt session for a project (one per user and project).
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtSessionDto {
    pub id: Uuid,
    pub project_id: Uuid,
    pub state: DbtSessionState,
    /// Current git branch of the working copy; `None` until the clone finished.
    pub branch: Option<String>,
    /// The caller's personal schema, e.g. `dbt_alice`.
    pub personal_schema: Option<String>,
    /// dbt-core version the session reports at runtime; `None` until `ready`.
    pub dbt_version: Option<String>,
    /// Set when `state` is `failed`. A working copy that cannot be opened as configured starts
    /// with its code: `subdirectory_not_found` or `default_branch_not_found`.
    pub error: Option<String>,
    /// A condition worth the user's attention on a `ready` session, code first. Today only
    /// `default_branch_pending: ...`: the project's default branch changed but uncommitted or
    /// untracked files stop the checkout, so the session stays on its current branch with the
    /// files untouched. Commit or discard them and restart the session. `null` otherwise.
    #[serde(default)]
    pub warning: Option<String>,
    pub started_at: DateTime<Utc>,
    pub last_activity_at: DateTime<Utc>,
    /// Absent until `ready`.
    pub git: Option<DbtGitSummaryDto>,
    /// What the session defers to (`POST .../session/defer`); `null` when it does not (and
    /// until the state step lands).
    #[serde(default)]
    pub defer: Option<crate::DbtSessionDeferDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtGitSummaryDto {
    pub branch: String,
    /// The branch is the project's protected default branch.
    pub protected_branch: bool,
    pub ahead: u32,
    pub behind: u32,
    /// Number of changed paths in the working tree.
    pub changed: u32,
}

// ── Files ───────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtFileKind {
    File,
    Dir,
}

/// Git status flag of a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub enum DbtGitStatusFlag {
    /// Modified.
    M,
    /// Added.
    A,
    /// Deleted.
    D,
    /// Untracked.
    #[serde(rename = "?")]
    Untracked,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtFileEntryDto {
    /// Path relative to the project root, `/`-separated, no leading slash.
    pub path: String,
    pub name: String,
    pub kind: DbtFileKind,
    /// Bytes; absent for directories.
    pub size: Option<u64>,
    /// Absent when the path is clean.
    pub git_status: Option<DbtGitStatusFlag>,
}

/// Flat listing; the client builds the tree. Directories are listed one level at a time unless
/// `recursive=true`.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtFileTreeDto {
    /// The listed directory (`""` for the project root).
    pub path: String,
    pub entries: Vec<DbtFileEntryDto>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtFileEncoding {
    Utf8,
    Base64,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtFileContentDto {
    pub path: String,
    pub content: String,
    pub encoding: DbtFileEncoding,
    pub size: u64,
    /// Hex SHA-256 of the bytes on disk; send it back as `base_sha256` when saving.
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtSaveFileRequest {
    pub content: String,
    /// Defaults to `utf8`.
    pub encoding: Option<DbtFileEncoding>,
    /// `sha256` of the version this edit started from. A mismatch answers 409 `file_changed`.
    /// Omit it to overwrite, or to create a new file.
    pub base_sha256: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtSaveFileResponse {
    pub path: String,
    pub sha256: String,
    pub size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtMoveFileRequest {
    pub from: String,
    pub to: String,
}

// ── Git ─────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtGitChangeDto {
    pub path: String,
    pub status: DbtGitStatusFlag,
    /// Staged in the index (commits take every staged path).
    pub staged: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtGitStatusDto {
    pub branch: String,
    pub upstream: Option<String>,
    pub protected_branch: bool,
    pub ahead: u32,
    pub behind: u32,
    pub changes: Vec<DbtGitChangeDto>,
}

/// Both sides of one file, for a side-by-side diff in the editor.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtGitDiffDto {
    pub path: String,
    pub status: DbtGitStatusFlag,
    /// `HEAD` version; absent for an added file.
    pub old_text: Option<String>,
    /// Working-tree version; absent for a deleted file.
    pub new_text: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtGitBranchDto {
    pub name: String,
    /// A remote-tracking branch (`origin/...`).
    pub remote: bool,
    pub current: bool,
    pub sha: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtGitBranchesDto {
    pub current: String,
    pub branches: Vec<DbtGitBranchDto>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
pub struct DbtGitPullRequest {
    /// Rebase instead of merge. Defaults to false.
    pub rebase: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtGitCommitRequest {
    pub message: String,
    /// Paths to commit; absent commits every change. Refused on the protected branch.
    pub paths: Option<Vec<String>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
pub struct DbtGitPushRequest {
    /// Create the upstream when the branch has none. Defaults to true.
    pub set_upstream: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtGitCheckoutRequest {
    pub branch: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtGitCreateBranchRequest {
    pub name: String,
    /// Start point; defaults to the current `HEAD`. The new branch is checked out.
    pub from: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtGitRevertRequest {
    /// Paths whose working-tree changes are discarded; absent reverts every change.
    pub paths: Option<Vec<String>>,
}

/// Result of a git action: the refreshed status plus, for a commit, the new sha.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtGitActionResponse {
    pub status: DbtGitStatusDto,
    /// Commit sha, set by `commit` only.
    pub sha: Option<String>,
    /// Human-readable git output (pull summary, pruned branches, ...).
    pub message: Option<String>,
}

// ── Preview and compile ─────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtPreviewRequest {
    /// Inline SQL (unsaved editor text accepted). One of `sql` or `path` is required.
    pub sql: Option<String>,
    /// A model or analysis file in the working copy; its saved content is compiled and run.
    pub path: Option<String>,
    /// Run only this part of the SQL; the full text still compiles.
    pub selection: Option<String>,
    /// Row cap. Defaults to 500, at most 10000.
    pub limit: Option<u32>,
}

/// Same `columns`/`rows` shape as SQL Lab results, so the frontend reuses the result grid.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtPreviewResponse {
    pub columns: Vec<egret_core::ColumnMeta>,
    /// Row-major cells aligned to `columns`.
    #[schema(value_type = Vec<Vec<Object>>)]
    pub rows: Vec<Vec<serde_json::Value>>,
    pub row_count: u64,
    /// The row cap cut the result.
    pub truncated: bool,
    /// The SQL dbt compiled and ran.
    pub compiled_sql: String,
    pub elapsed_ms: u64,
}

/// The models a preview said are not built (`upstream_not_built`, `details.missing`).
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtBuildUpstreamRequest {
    /// Names of models, seeds or snapshots, 1 to 50. Each is built with everything above it.
    pub models: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtCompileRequest {
    pub sql: Option<String>,
    pub path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtCompileResponse {
    pub compiled_sql: String,
}

// ── Invocations ─────────────────────────────────────────────────────────────

/// Allowlisted dbt commands. argv is built server-side; free-form shell is never accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtCommand {
    Build,
    Run,
    Test,
    Seed,
    Snapshot,
    Compile,
    Parse,
    Deps,
    Ls,
    DocsGenerate,
    Clean,
    Debug,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtStartInvocationRequest {
    pub command: DbtCommand,
    /// dbt node selection, e.g. `+orders_enriched` or `tag:daily`.
    pub select: Option<String>,
    /// Allowlisted flags (`full_refresh`, `fail_fast`, `threads`, `defer`, ...); unknown keys answer 400.
    #[schema(value_type = Option<Object>)]
    pub flags: Option<serde_json::Map<String, serde_json::Value>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtInvocationKind {
    Preview,
    Compile,
    Command,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtInvocationStatus {
    Queued,
    Running,
    Success,
    Error,
    Cancelled,
}

/// Node counts of a finished invocation, by result status.
#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
pub struct DbtInvocationSummaryDto {
    pub success: u32,
    pub error: u32,
    pub skipped: u32,
    pub warn: u32,
    pub pass: u32,
    pub fail: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtInvocationDto {
    pub id: Uuid,
    pub kind: DbtInvocationKind,
    /// The dbt argv that ran, for display.
    pub argv: Vec<String>,
    pub git_sha: Option<String>,
    pub status: DbtInvocationStatus,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub summary: Option<DbtInvocationSummaryDto>,
    /// Why the run ended in `error`, one line without paths or tracebacks (for example
    /// `stopped: the engine token expired`). `null` while running and on success or cancel.
    #[serde(default)]
    pub error: Option<String>,
    /// The environment this command deferred to; `null` when it did not defer.
    #[serde(default)]
    pub deferred_to: Option<Uuid>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtNodeResultDto {
    /// dbt unique id, e.g. `model.egret_sample.orders_enriched`.
    pub unique_id: String,
    pub name: String,
    pub resource_type: String,
    /// dbt status (`success`, `error`, `skipped`, `pass`, `fail`, `warn`).
    pub status: String,
    pub execution_time_s: f64,
    pub message: Option<String>,
    pub rows_affected: Option<i64>,
    pub compiled_sql: Option<String>,
}

/// An invocation with its per-node results (after completion).
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtInvocationDetailDto {
    #[serde(flatten)]
    pub invocation: DbtInvocationDto,
    pub results: Vec<DbtNodeResultDto>,
}

/// One line of a dbt log, as streamed by `GET .../logs` (`text/event-stream`, one event per
/// `DbtLogLineDto`; the stream ends with `event: end`).
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtLogLineDto {
    /// Monotonic per invocation; reconnect with `?after=<seq>`.
    pub seq: u64,
    pub ts: DateTime<Utc>,
    /// `debug`, `info`, `warn` or `error`.
    pub level: String,
    pub message: String,
}

// ── Manifest: lineage and index ─────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtLineageNodeDto {
    pub unique_id: String,
    pub name: String,
    /// `model`, `source`, `seed`, `snapshot`, `test`, `exposure`, ...
    pub resource_type: String,
    pub path: Option<String>,
    /// Path of the defining file relative to the repository (dbt `original_file_path`), so the
    /// editor can open the node's file. `None` for nodes with no file (e.g. some sources).
    pub original_file_path: Option<String>,
    pub materialized: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtLineageEdgeDto {
    /// Upstream node `unique_id`.
    pub from: String,
    /// Downstream node `unique_id`.
    pub to: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtLineageDto {
    pub nodes: Vec<DbtLineageNodeDto>,
    pub edges: Vec<DbtLineageEdgeDto>,
    /// The manifest was older than the working copy (not re-parsed yet).
    pub stale: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtIndexColumnDto {
    pub name: String,
    pub data_type: Option<String>,
    pub description: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtIndexNodeDto {
    pub unique_id: String,
    pub name: String,
    pub resource_type: String,
    pub path: Option<String>,
    pub schema: Option<String>,
    pub columns: Vec<DbtIndexColumnDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtIndexMacroDto {
    pub name: String,
    /// Package that defines it (`dbt`, `egret`, or the project's own).
    pub package: String,
    pub path: Option<String>,
    pub arguments: Vec<String>,
}

/// Names for editor autocomplete.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtManifestIndexDto {
    /// Models, seeds, snapshots and sources.
    pub nodes: Vec<DbtIndexNodeDto>,
    pub macros: Vec<DbtIndexMacroDto>,
}

// ── Lint and format ─────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtLintRequest {
    /// Unsaved editor text; when absent the saved file at `path` is linted.
    pub sql: Option<String>,
    pub path: String,
    /// Apply sqlfluff fixes and return the fixed text.
    pub fix: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtLintDiagnosticDto {
    pub rule: String,
    pub message: String,
    /// 1-based.
    pub line: u32,
    /// 1-based.
    pub column: u32,
    pub end_line: Option<u32>,
    pub end_column: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtLintResponse {
    pub diagnostics: Vec<DbtLintDiagnosticDto>,
    /// Fixed text; set only when the request asked for `fix`.
    pub fixed_sql: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtFormatRequest {
    pub sql: Option<String>,
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtFormatResponse {
    pub formatted: String,
    /// The formatter output equals the input.
    pub unchanged: bool,
}
