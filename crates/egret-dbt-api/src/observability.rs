//! dbt Studio P4.5: Health, Catalog, Freshness and data diff in CI.
//!
//! The shapes below are what `openapi.json` and the generated frontend client are built from.
//! Health, Catalog and a node's history, tests and lineage are real (P4.5-B). The freshness list,
//! check and snippet, and data diff are real too: none answers 501. The
//! `dbt_alert` schedule type lives in `egret-automation-api` (`DbtAlertCondition`). See
//! `drafts/p4.5-api-contract.md`.

use std::collections::BTreeMap;

use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::changes::{DbtCheckStatus, DbtCiBaseline};
use crate::pipeline::{
    DbtEnvRef, DbtModelRunStatus, DbtPartitionCell, DbtRerunState, DbtResourceType, DbtRunModel,
};
use crate::types::DbtLineageDto;

// ── Shared ──────────────────────────────────────────────────────────────────

/// Where a node stands in an environment, from its latest build, its tests and its freshness.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtNodeHealth {
    Ok,
    /// The latest build failed.
    Failing,
    TestsFailing,
    TestsWarn,
    /// Past its freshness `error_after` or `warn_after`.
    Late,
    Unknown,
    /// In the release but never built in this environment.
    NotRun,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtFreshnessStatus {
    Fresh,
    Warn,
    Error,
    Unknown,
    NotConfigured,
}

/// How the last load of a node is measured.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtFreshnessMeasure {
    /// dbt's `loaded_at_field` of a source.
    LoadedAtField,
    /// The finish time of the model's last successful build.
    LastSuccess,
    /// `SELECT max(column)` on the published table.
    MaxColumn,
}

/// What has a freshness policy: a source, or a model (`config.meta.egret.freshness`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtFreshnessResourceType {
    Source,
    Model,
}

/// The freshness rule of a node and where it is written, for `[Edit in Studio]`.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtFreshnessPolicy {
    pub warn_after_s: Option<i64>,
    pub error_after_s: Option<i64>,
    pub measure: DbtFreshnessMeasure,
    /// `loaded_at_field`, or the column of `max_column`.
    pub column: Option<String>,
    pub file: String,
    pub line: Option<i32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtFreshnessDto {
    pub unique_id: String,
    pub name: String,
    pub resource_type: DbtFreshnessResourceType,
    pub status: DbtFreshnessStatus,
    pub policy: Option<DbtFreshnessPolicy>,
    /// When the newest data arrived.
    pub last_loaded_at: Option<DateTime<Utc>>,
    pub lag_s: Option<i64>,
    pub checked_at: Option<DateTime<Utc>>,
    pub check_run_id: Option<Uuid>,
    /// One line, no paths: why `status` is `unknown`.
    pub error: Option<String>,
}

/// One day of a node's or a project's history.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtTrendPoint {
    pub day: NaiveDate,
    pub runs: i32,
    pub failed: i32,
    pub duration_s: Option<f64>,
    pub rows: Option<i64>,
}

// ── Health ──────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtHealthState {
    Ok,
    Degraded,
    Failing,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtHealthPipelines {
    pub failing: i32,
    pub total: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtHealthTests {
    pub failing: i32,
    pub warn: i32,
    pub total: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtHealthFreshnessCounts {
    pub error: i32,
    pub warn: i32,
    pub configured: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtHealthBuildTime {
    pub today_s: f64,
    pub median_14d_s: Option<f64>,
    pub change_pct: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtHealthProjectRow {
    pub project_id: Uuid,
    pub name: String,
    pub env: DbtEnvRef,
    pub health: DbtHealthState,
}

/// The four cards of the dbt Home, over every project the caller can read.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtHealthSummary {
    /// `production` or the `env_kind` that was asked for.
    pub env_kind: String,
    pub day: NaiveDate,
    /// The workspace time zone `day` is counted in.
    pub timezone: String,
    pub pipelines: DbtHealthPipelines,
    pub tests: DbtHealthTests,
    pub freshness: DbtHealthFreshnessCounts,
    pub build_time: DbtHealthBuildTime,
    pub projects: Vec<DbtHealthProjectRow>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtHealthTotals {
    pub runs: i32,
    pub failed_runs: i32,
    pub models_built: i32,
    pub tests_passed: i32,
    pub tests_failed: i32,
    pub tests_warn: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtHealthFailureKind {
    BuildError,
    TestFail,
    TestWarn,
}

/// The run and release a node started failing in.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtHealthFailingSince {
    pub run_id: Uuid,
    pub at: DateTime<Utc>,
    pub release_id: Option<Uuid>,
}

/// One failing node (one row per test: `attached_node` groups them under their model in the UI).
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtHealthFailure {
    pub unique_id: String,
    pub name: String,
    pub resource_type: DbtResourceType,
    pub kind: DbtHealthFailureKind,
    /// The model or source a test checks.
    pub attached_node: Option<String>,
    pub count_today: i32,
    pub last_error_short: Option<String>,
    pub last_run_id: Uuid,
    pub failing_since: Option<DbtHealthFailingSince>,
    pub pipeline: Option<String>,
    pub rerun: DbtRerunState,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtHealthPartitionRow {
    pub pipeline: String,
    /// The last 7 days.
    pub cells: Vec<DbtPartitionCell>,
    /// Why the pipeline reads as failing: its latest finished run in this environment, when that
    /// run ended in `error` or `timed_out` within the last 7 days. `null` otherwise.
    #[serde(default)]
    pub last_run_failed: Option<DbtHealthLastRunFailed>,
}

/// The run behind a failing pipeline on the Health page.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtHealthLastRunFailed {
    pub run_id: Uuid,
    pub status: DbtHealthLastRunStatus,
    pub finished_at: DateTime<Utc>,
    /// The first line of the run's error, at most 300 characters, without paths or tokens;
    /// `null` when the run recorded none.
    pub error_short: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtHealthLastRunStatus {
    Error,
    TimedOut,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtSlowModel {
    pub unique_id: String,
    pub name: String,
    pub duration_s: f64,
    pub median_14d_s: Option<f64>,
    pub change_pct: Option<f64>,
    /// Duration per day, the last 14 days; `null` for a day without a build.
    pub trend: Vec<Option<f64>>,
}

/// The Health page of one project in one environment on one day.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtProjectHealth {
    pub env: DbtEnvRef,
    /// `null`, with empty lists, when the environment has no release yet.
    pub release_id: Option<Uuid>,
    pub day: NaiveDate,
    pub timezone: String,
    /// `day` is older than the history kept: the lists are empty because of it.
    pub truncated_by_retention: bool,
    pub totals: DbtHealthTotals,
    /// At most 5.
    pub failures_preview: Vec<DbtHealthFailure>,
    pub failures_total: i32,
    /// Not-fresh first, at most 20.
    pub freshness: Vec<DbtFreshnessDto>,
    pub freshness_total: i32,
    pub partitions: Vec<DbtHealthPartitionRow>,
    /// At most 10.
    pub slowest: Vec<DbtSlowModel>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtHealthFailurePage {
    pub items: Vec<DbtHealthFailure>,
    pub next_cursor: Option<String>,
    pub truncated_by_retention: bool,
}

// ── Catalog ─────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtCatalogLastBuild {
    pub status: DbtModelRunStatus,
    pub at: DateTime<Utc>,
    pub run_id: Uuid,
    pub duration_s: Option<f64>,
    pub rows: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtCatalogTestCounts {
    pub total: i32,
    pub failing: i32,
    pub warn: i32,
}

/// One node of the catalog, from the manifest of the pinned release and the latest results.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtCatalogItem {
    pub unique_id: String,
    pub name: String,
    pub resource_type: DbtResourceType,
    pub package: String,
    pub path: Option<String>,
    /// The published schema, never `__r<n>`.
    pub schema: Option<String>,
    pub materialized: Option<String>,
    /// `meta.owner` or `group.owner.email`, as text.
    pub owner: Option<String>,
    pub group: Option<String>,
    pub tags: Vec<String>,
    /// The first folder under `models/`.
    pub layer: Option<String>,
    pub has_contract: bool,
    pub access: Option<String>,
    pub health: DbtNodeHealth,
    pub last_build: Option<DbtCatalogLastBuild>,
    pub tests: DbtCatalogTestCounts,
    pub freshness: DbtFreshnessStatus,
    /// Duration per day, the last 7 days; `null` for a day without a build.
    pub trend_7d: Vec<Option<f64>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtCatalogPage {
    pub items: Vec<DbtCatalogItem>,
    pub next_cursor: Option<String>,
    pub release_id: Option<Uuid>,
    pub env: DbtEnvRef,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtCatalogColumn {
    pub name: String,
    pub data_type: Option<String>,
    pub description: Option<String>,
    /// Names of the tests on the column.
    pub tests: Vec<String>,
}

/// The table `[Open table]` opens.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtPublishedTable {
    pub catalog: String,
    pub schema: String,
    pub table: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtCatalogLast7d {
    pub runs: i32,
    pub success_pct: Option<f64>,
    pub median_duration_s: Option<f64>,
    pub last_rows: Option<i64>,
}

/// One node with its columns and the last 7 days.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtCatalogNode {
    #[serde(flatten)]
    pub item: DbtCatalogItem,
    pub description: Option<String>,
    pub grain: Option<String>,
    pub unique_key: Option<Vec<String>>,
    pub partition: Option<String>,
    pub original_file_path: Option<String>,
    pub raw_sql_path: Option<String>,
    pub columns: Vec<DbtCatalogColumn>,
    pub published_table: Option<DbtPublishedTable>,
    pub last_7d: DbtCatalogLast7d,
    /// `false`: the node is not in the release being looked at; only its history is left.
    pub in_release: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtHistoryRelease {
    pub release_id: Uuid,
    pub deployed_at: DateTime<Utc>,
}

/// Runs and Cost tab of a node.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtNodeHistory {
    /// Per day, for the Cost chart (cost is build time).
    pub points: Vec<DbtTrendPoint>,
    /// Per run, newest first.
    pub runs: Vec<DbtRunModel>,
    pub next_cursor: Option<String>,
    /// The vertical lines of the chart.
    pub releases: Vec<DbtHistoryRelease>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtTestSeverity {
    Error,
    Warn,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtTestHistoryPoint {
    pub run_id: Uuid,
    pub at: DateTime<Utc>,
    pub status: DbtModelRunStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtNodeTest {
    pub unique_id: String,
    pub name: String,
    pub column_name: Option<String>,
    /// `unique`, `not_null`, `relationships`, `accepted_values` or a custom test name.
    pub test_type: String,
    pub severity: DbtTestSeverity,
    pub last: Option<DbtRunModel>,
    /// At most 30.
    pub history: Vec<DbtTestHistoryPoint>,
    /// The compiled SQL is in `GET .../runs/{run}/artifacts/manifest.json` of `last.run_id`.
    pub compiled_sql_available: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtNodeTests {
    pub items: Vec<DbtNodeTest>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtFreshnessPoint {
    pub at: DateTime<Utc>,
    pub lag_s: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtNodeFreshness {
    pub current: DbtFreshnessDto,
    pub points: Vec<DbtFreshnessPoint>,
}

/// The lineage of a release around one node, with the health of each node in it.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtCatalogLineage {
    pub lineage: DbtLineageDto,
    /// By `unique_id`.
    pub health: BTreeMap<String, DbtNodeHealth>,
}

// ── Freshness ───────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtFreshnessPage {
    pub items: Vec<DbtFreshnessDto>,
    pub next_cursor: Option<String>,
}

/// Body of `POST .../environments/{env}/freshness/check`.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtFreshnessCheckRequest {
    /// `unique_id`s to check; `null` is every source that has a policy.
    #[serde(default)]
    pub select: Option<Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtFreshnessCheckResponse {
    /// A run of `kind=freshness`; it shows in Runs.
    pub run_id: Uuid,
}

/// Body of `POST .../freshness/snippet`. Nothing is written.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtFreshnessSnippetRequest {
    pub node: String,
    /// Seconds, like `DbtFreshnessPolicy`; `null` for none. The generated YAML
    /// uses dbt's `{count, period}` (whole days, else whole hours, minutes, seconds).
    #[serde(default)]
    pub warn_after_s: Option<i64>,
    #[serde(default)]
    pub error_after_s: Option<i64>,
    pub measure: DbtFreshnessMeasure,
    #[serde(default)]
    pub column: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtSnippetAction {
    Insert,
    Replace,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtFreshnessSnippet {
    pub path: String,
    pub line: Option<i32>,
    pub yaml: String,
    pub action: DbtSnippetAction,
}

// ── Data diff in CI ─────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtDataDiffResult {
    Changed,
    Unchanged,
    Skipped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtDataDiffSkipReason {
    NoBaselineTable,
    View,
    NewModel,
    TooLarge,
    TimedOut,
    Error,
    /// For this caller every compared column is masked, so no value can be compared and the
    /// counts that remain show no change either way. The model is neither changed nor unchanged.
    Masked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DbtDataDiffWarning {
    RowsRemoved,
    ColumnRemoved,
    TypeChanged,
    DuplicateKeys,
    Filtered,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtDataDiffRows {
    pub before: Option<i64>,
    pub after: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtDataDiffKeys {
    pub added: i64,
    pub removed: i64,
    pub changed: i64,
    pub unchanged: i64,
    pub duplicate_after: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtDataDiffTypeChange {
    pub column: String,
    pub before: String,
    pub after: String,
}

/// Counts for one column. `masked`: a mask or row filter applies to the caller, so the numbers
/// are `null`.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtDataDiffColumn {
    pub name: String,
    pub changed_rows: Option<i64>,
    pub changed_pct: Option<f64>,
    pub masked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtDataDiffModel {
    pub unique_id: String,
    pub name: String,
    pub result: DbtDataDiffResult,
    pub skip_reason: Option<DbtDataDiffSkipReason>,
    pub rows: DbtDataDiffRows,
    /// `unique_key`, or `meta.egret.diff.primary_key`.
    pub primary_key: Option<Vec<String>>,
    /// `null` when the model has no key.
    pub keys: Option<DbtDataDiffKeys>,
    pub columns_added: Vec<String>,
    pub columns_removed: Vec<String>,
    pub type_changes: Vec<DbtDataDiffTypeChange>,
    pub columns: Vec<DbtDataDiffColumn>,
    pub warnings: Vec<DbtDataDiffWarning>,
    /// `meta.egret.diff.filter` that was applied.
    pub filter: Option<String>,
    pub elapsed_ms: i64,
}

/// What the data diff check of a CI run found. Only counts are stored, never row values. The
/// status is `passed`, `skipped` or `errored`: never `failed` (it does not block merge unless
/// `data-diff` is in `required_checks`).
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtDataDiff {
    pub ci_run_id: Uuid,
    pub head_sha: String,
    pub status: DbtCheckStatus,
    pub baseline: Option<DbtCiBaseline>,
    pub compared: i32,
    pub changed: i32,
    pub skipped: i32,
    pub models: Vec<DbtDataDiffModel>,
}

/// The `data_diff_summary` block of the change request plan, for the merge box.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DbtDataDiffSummary {
    pub ci_run_id: Uuid,
    pub status: DbtCheckStatus,
    pub compared: i32,
    pub changed: i32,
    pub skipped: i32,
}
