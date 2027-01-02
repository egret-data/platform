/**
 * The wire shapes of the pipeline screens, typed by hand from the wave 1 plan.
 * Deleted when the generated client arrives: nothing here is the contract.
 */
export type AirflowSourceState =
  | "current" | "catching_up" | "late" | "starting" | "stopped" | "blocked" | "deleted" | "unmapped" | "none";

export type AirflowReleaseRef = { id: string; label: string };
export type AirflowPersonRef = { id: string; display_name: string };
export type AirflowNamed = { id: string; name: string };
export type AirflowIssueRef = { key: string; number: number; title: string };
export type AirflowTaskRef = { task_id: string; map_index: number };
export type AirflowRefusal = { code: string; message: string; details?: unknown };
export type AirflowMayAct = { allowed: boolean; refusal: AirflowRefusal | null };

export type AirflowFailureReason =
  | "query_time_limit" | "out_of_memory" | "evicted" | "pod_lost" | "execution_timeout"
  | "table_not_found" | "permission_denied" | "release_unavailable" | "stopped";

export type AirflowTaskState =
  | "none" | "scheduled" | "queued" | "running" | "success" | "failed" | "skipped" | "upstream_failed"
  | "up_for_retry" | "up_for_reschedule" | "deferred" | "restarting" | "removed" | "awaiting_input" | "unknown";

export type AirflowTaskKind = "dbt_model" | "dbt_test" | "dbt_other" | "sensor" | "mail" | "other";

export type AirflowRunState = "queued" | "running" | "success" | "failed" | "unknown";

export type AirflowRunSummary = {
  id: string;
  dag_id: string;
  kind: "scheduled" | "manual" | "pipeline" | "data" | "backfill" | "unknown";
  state: AirflowRunState;
  interrupted: boolean;
  stopping: boolean;
  is_try: boolean;
  run_after: string;
  started_at: string | null;
  ended_at: string | null;
  duration_s: number | null;
  release: AirflowReleaseRef | null;
  deleted_in_airflow: boolean;
};

export type AirflowRecentRun = {
  id: string;
  state: AirflowRunState;
  interrupted: boolean;
  duration_s: number | null;
  run_after: string;
  /** Not in the plan's shape: the server leaves tries out. Read so one that slips through is not drawn. */
  is_try?: boolean;
};

export type AirflowSwitchState = "on" | "off" | "off_after_run";

export type AirflowPipeline = {
  dag_id: string;
  project: AirflowNamed;
  environment: AirflowNamed;
  release: AirflowReleaseRef | null;
  switch: AirflowSwitchState;
  in_release: boolean;
  broken: boolean;
  schedule: string | null;
  owner: string | null;
  next_run_at: string | null;
  overdue_since: string | null;
  last_run: AirflowRunSummary | null;
  recent: AirflowRecentRun[];
  actions: { run: AirflowMayAct; switch: AirflowMayAct };
};

type Read = { as_of: string | null; source_state: AirflowSourceState };

export type AirflowPipelinePageData = Read & {
  counts: { all: number; failed: number; paused: number };
  items: AirflowPipeline[];
  next_cursor: string | null;
};

export type AirflowFailure = {
  task: AirflowTaskRef | null;
  display_name: string | null;
  tries: number | null;
  reason: AirflowFailureReason | null;
  message: string | null;
  stopped_by: AirflowPersonRef | null;
  did_not_run: { count: number; names: string[] };
  last_built: { unique_id: string; name: string; at: string } | null;
};

export type AirflowPipelineDetail = Read & {
  pipeline: AirflowPipeline;
  description: string | null;
  task_count: number | null;
  standing_runs: number;
  last_failure: { run: AirflowRunSummary; failure: AirflowFailure } | null;
  failing_tests: { unique_id: string; name: string; failures: number; since: string }[] | null;
  alerts: { id: string; name: string }[] | null;
  issue: AirflowIssueRef | null;
};

export type AirflowGridTask = {
  task_id: string;
  display_name: string;
  kind: AirflowTaskKind;
  operator: string | null;
  groups: string[];
  in_graph: boolean;
  has_copies: boolean;
};

export type AirflowGridRun = {
  run: AirflowRunSummary;
  failure: AirflowFailure | null;
  /** One letter per task, in the order of `tasks`. */
  states: string;
  /** Task index to the number of mapped copies. */
  copies: Record<string, number>;
  may_stop: AirflowMayAct;
};

export type AirflowGrid = Read & {
  tasks: AirflowGridTask[];
  runs: AirflowGridRun[];
  before: string | null;
  truncated: boolean;
};

export type AirflowPipelineTask = {
  task_id: string;
  display_name: string;
  kind: AirflowTaskKind;
  operator: string | null;
  groups: string[];
  has_copies: boolean;
  last: { run: string; state: AirflowTaskState; ended_at: string | null } | null;
  median_duration_s: number | null;
};

export type AirflowPipelineTasks = Read & { items: AirflowPipelineTask[] };

export type AirflowCode = {
  release: AirflowReleaseRef | null;
  path: string | null;
  text: string | null;
  truncated: boolean;
  missing?: "archive_gone" | "not_in_release" | null;
};

export type AirflowRunTask = {
  task_id: string;
  map_index: number;
  display_name: string;
  state: AirflowTaskState;
  try_number: number;
  duration_s: number | null;
};

export type AirflowRunDetail = Read & {
  run: AirflowRunSummary;
  project: AirflowNamed;
  environment: AirflowNamed;
  failure: AirflowFailure | null;
  tasks: AirflowRunTask[];
  task_total: number;
  next_cursor: string | null;
};

export type AirflowAction = {
  id: string;
  kind: "run" | "switch_on" | "switch_off" | "clear" | "stop";
  state: "sending" | "done" | "refused" | "unsure" | "not_done";
  code: string | null;
  message: string | null;
  run: string | null;
  requested_by: AirflowPersonRef;
  created_at: string;
  finished_at: string | null;
};
