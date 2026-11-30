# Workflow purge tasks (PurgeExecutions / PurgeStorage / PurgeFlows) — package #14a design

**Status:** approved 2026-11-29. Measured against Kestra `96893b589`.
**Roadmap:** egret-workflow Kestra-parity, package **#14a** (the Purge family, carved out of
roadmap item #14 "Purge*/TemplatedTask"; **#14b** = TemplatedTask, separate). `PurgeTask` is
a Java *interface* (a namespace-filter mixin), not a task type — out of scope. PurgeLogs,
PurgeCurrentExecutionFiles, PurgeFiles and PurgeKV are already implemented in egret.
**Base:** #13 (PR #922) and #13b (PR #923) are now squash-merged into `main`; #14a was rebased
`--onto origin/main c77de6460` and sits atop `main` at BASE `57ae8c7b9` (one docs commit).
The PR targets the default branch (`main`).

> **Measurement correction (Task 0, 2026-11-30):** two primitives this spec first named do not
> exist as described. (1) PurgeStorage: `storage/prune.rs` is a *retention-based,
> workspace-wide* execution pruner with no namespace/flow filter, no last-modified-of-file
> window and no dry-run — PurgeStorage must build its own `FileStore`-listing scan. (2)
> PurgeFlows: this spec first read Kestra's PurgeFlows as "delete soft-deleted flow revisions",
> which is wrong — Kestra PurgeFlows *prunes old revision history* of live flows, keeping the
> latest `keepAmount`. egret has no such primitive. **User decision 2026-11-30: implement true
> Kestra parity** (prune old `flow_versions`, keep latest N) — see D9. §2.3, §2.4, §3.2, §3.3,
> §6, §7 below are updated to match.

## 1. Goal

Honour three task TYPES egret currently refuses with `unknown_task_type`, so a flow can
trigger maintenance purges on demand:

- **`io.kestra.plugin.core.execution.PurgeExecutions`** — delete executions (and their logs,
  metrics, storage) matching a namespace/flow/date/state filter, in batches.
- **`io.kestra.plugin.core.storage.PurgeStorage`** — delete execution storage files by
  last-modified date, with a dry-run mode.
- **`io.kestra.plugin.core.flow.PurgeFlows`** — prune old flow *revision history*, keeping the
  latest `keepAmount` revisions of each flow (default 1).

Each is a `RunnableTask` returning deletion counts.

## 2. Measurement (Kestra `96893b589`)

### 2.1 PurgeExecutions — `execution/PurgeExecutions.java`

Fields (all `Property<…>`): `namespace?`, `flowId?`, `startDate?`, **`endDate` (required)**,
`states?: List<State.Type>`, `purgeExecution=true`, `purgeLog=true`, `purgeMetric=true`,
`purgeStorage=true`, `batchSize=100`. `run()` ACL-checks the namespace
(`allowAllNamespaces` when `namespace` is null, else `allowNamespace`), then delegates to
`ExecutionService.purge(purgeExecution, purgeLog, purgeMetric, purgeStorage, tenant,
namespace, flowId, startDate, endDate, states, batchSize)` → `PurgeResult`. Output:
`{ executionsCount, taskOutputsCount, logsCount, storagesCount, metricsCount }`.

### 2.2 PurgeStorage — `storage/PurgeStorage.java`

A `SystemTask`. Fields: `namespace?`, `flowId?`, after/before last-modified dates, `dryRun`
("only report what would be deleted"). Deletes execution storage files in the last-modified
window. Output: counts of subtrees scanned / files deleted.

### 2.3 PurgeFlows — `flow/PurgeFlows.java`

Prunes **old revision history**, not trashed flows. For each flow matched by the namespace
*prefix* (+ optional `flowId`), it deletes the older rows in `flow_versions`, keeping the most
recent `behavior.keepAmount` revisions (`Property<Version>`, default `keepAmount=1`, `@NotNull`)
via `flowRepository.deleteRevisions(...)` (`PurgeFlows.java:97`). The current/live revision is
never removed. Output: **`size` (`Long`)** — "The number of purged flow revisions".
(egret has no `deleteRevisions` primitive today — it only INSERTs and lists versions, so
`flow_versions` grows unbounded. See D9.)

### 2.4 egret delete / prune infrastructure that already exists

- `worker::delete::delete_execution(pool, fs: Option<&FileStore>, req: DeleteRequest) ->
  Result<Result<Deleted, DeleteRefused>>` with `DeleteRequest { workspace: Uuid, id: Uuid,
  delete_storage: bool }` and `Deleted { namespace, flow_key, state, executions: u64,
  files: i64, detached: u64 }`. It screens non-terminated executions (refuses), deletes the
  execution row + task_runs + logs (cascade) + files (when `delete_storage`), and retries on
  deadlock. `DeleteRefused` enumerates the refusals.
- `logs::repo::delete_for_execution(...)` (`logs/repo.rs:296`) — delete an execution's logs
  alone, keeping the execution.
- `bulk::resolve_ids_by_query(&executions, ws, &filter) -> ids` (`bulk.rs:56`) and
  `execution_filter(q) -> ExecutionFilter` (`routes.rs:2166`) — the namespace/flow/date/state
  filter → matching execution ids, reused from the bulk-delete route.
- `storage/prune.rs` — a **retention-based, workspace-wide** pruner (terminal loop roots older
  than `retention_days`); it has **no** namespace/flow filter, **no** last-modified-of-file
  window and **no** dry-run, so PurgeStorage cannot reuse its scan. The only reusable bits are
  `own_prefix` (`prune.rs:524`, `pub(crate)`) and `parse_last_modified` (`prune.rs:780`, private
  — expose it). PurgeStorage builds its own `FileStore`-listing scan over the namespace/flow
  prefix (§3.2).
- `FlowRepo::purge(ws, id) -> FlowRow` (`repo.rs:767`) — hard-deletes an *already-trashed*
  (`deleted_at IS NOT NULL`) flow, cascading its versions. This is **not** what Kestra PurgeFlows
  does (revision-history prune), so PurgeFlows does not use it; it needs new keep-latest-N DML
  over `workflow.flow_versions` (D9). `FlowRepo::list(ws, &ListFilter{namespace,..})`
  (`repo.rs:546`) enumerates flows in a namespace (**exact** match; Kestra uses a prefix —
  a documented divergence or a small prefix query).
- Unknown task types are **refused** (`unknown_task_type`, `spec/validate.rs` +
  `spec/registry.rs`); honouring a type means registering it + a handler + schema allow-list
  + a census row (the ~7-place new-task-type footprint).

### 2.5 egret has no metrics subsystem

A grep for a workflow metrics table/type finds nothing: egret does not record per-execution
metrics yet (that is roadmap #15). So `purgeMetric` has nothing to delete.

## 3. Architecture

Three new handlers under `crates/egret-workflow/src/worker/handlers/`, each registered the
standard way (the 7-place footprint). **No new delete machinery** — each wraps existing
primitives.

### 3.1 PurgeExecutions (`worker/handlers/purge_executions.rs`)

Render the filter fields, build an `ExecutionFilter` (namespace/flowId/startDate/endDate/
states) the way `execution_filter` does, `resolve_ids_by_query` the matching ids, then loop
in `batchSize` chunks. The 4 toggles map onto egret primitives:

- `purgeExecution && purgeStorage` → `delete_execution(DeleteRequest { delete_storage: true })`.
- `purgeExecution && !purgeStorage` → `delete_execution(DeleteRequest { delete_storage: false })`.
  (Logs cascade with the execution either way.)
- `!purgeExecution && purgeLog` → `logs::delete_for_execution(id)` only (execution kept).
- `!purgeExecution && purgeStorage` → delete the execution's files only (execution kept) —
  Task 0 pins the files-only primitive (the private `delete_prefix` at `delete.rs:406` or an
  exposed equivalent).
- `purgeMetric` → **no-op** (no metrics subsystem; `metricsCount` always 0).

A `DeleteRefused` for a non-terminated execution is **skipped** (not counted, not an error),
matching that egret never deletes a running execution. Output counts accumulate from each
`Deleted`: `executionsCount += executions`, `storagesCount += files`, `logsCount` from the
logs path, `taskOutputsCount` = task_runs removed with the executions (egret stores task
outputs in `task_runs`), `metricsCount = 0`.

### 3.2 PurgeStorage (`worker/handlers/purge_storage.rs`)

Build a `FileStore`-listing scan over the namespace/flowId storage prefix, filtering objects by
`parse_last_modified` within the `[startDate, endDate]` window (there is no reusable `prune.rs`
scan — see §2.4). `dryRun` (default **true**, matching Kestra) reports counts without deleting;
otherwise delete via the file store. Output (`PurgeStorage.java:149-167`): `scannedCount`,
`purgedCount`, `deletedFilesCount` (the last is **0** when `dryRun`). `endDate` is `@NotNull`;
`startDate`/`namespace`/`flowId` optional; `flowId` requires `namespace`.

### 3.3 PurgeFlows (`worker/handlers/purge_flows.rs`)

Prune old revision history to match Kestra (D9). For each flow matched by the namespace filter
(+ optional `flowId`), delete the rows in `workflow.flow_versions` beyond the newest `keepAmount`
(default 1), **never** deleting the flow's current/live revision. This is new keep-latest-N DML
over an existing table (permitted: Task 0 proved no primitive exists). Output: `size` (`Long`)
= total revisions deleted. Task 0 pins the `flow_versions` schema (revision ordering column, the
current-version marker) the implementer anchors the DELETE on.

### 3.4 Authorization

Kestra's per-namespace ACL (`allowNamespace`/`allowAllNamespaces`) maps to egret's
**workspace boundary**: the task runs inside its execution's workspace and can only purge that
workspace's executions/storage/flows. `resolve_ids_by_query` and the delete/purge primitives
are already workspace-scoped (`ws: Uuid`), so a flow cannot purge another workspace. A
cross-namespace purge within the same workspace is allowed, consistent with egret's model.

### 3.5 Reconcile

The three types move from refused (`unknown_task_type`) to honoured census rows. Register
each (registry + handler + schema allow-list), regenerate `property-treatment.json`, recount
`spec/schema/README.md`. The census moves **once**, in the reconcile task; the handler tasks
do not touch `keys.rs`/`measure.rs`/`property-treatment.json`.

## 4. Decisions

- **D1** #14a = PurgeExecutions + PurgeStorage + PurgeFlows. `PurgeTask` (interface) and the
  four already-implemented purges are out of scope; TemplatedTask is #14b.
- **D2** Reuse existing delete/filter primitives where they exist (PurgeExecutions wraps
  `delete_execution`/`resolve_ids_by_query`/`delete_for_execution`). Task 0 proved two are
  missing, so two exceptions stand: PurgeStorage builds a new `FileStore`-listing scan (no new
  SQL — file store only), and PurgeFlows adds new keep-latest-N DML over `flow_versions` (D9).
- **D3** `purgeMetric` is a no-op (egret has no metrics yet → #15); `metricsCount` is always 0.
  Documented divergence.
- **D4** `taskOutputsCount` counts the `task_runs` removed with the executions (egret stores
  task outputs in `task_runs`, not a separate store).
- **D5** Kestra's namespace ACL maps to egret's workspace boundary (§3.4); a purge is confined
  to its own workspace.
- **D6** A non-terminated execution is skipped (never deleted), not an error — egret never
  deletes a running execution.
- **D7** Migration-free (confirmed by Task 0). All work is DML on existing tables
  (`executions`, `task_logs`, `flow_versions`, …) + file store; no schema change.
- **D8** Census moves once (reconcile task).
- **D9** (2026-11-30, user decision) PurgeFlows implements **true Kestra parity**: prune old
  `flow_versions` keeping the latest `keepAmount` (default 1), never deleting the live revision.
  The spec's first reading ("delete soft-deleted flow revisions" via `repo::purge`) was a
  misread of Kestra and is rejected. This adds new keep-latest-N SQL — permitted because Task 0
  proved no `deleteRevisions` primitive exists. It also fills a real egret gap (`flow_versions`
  currently grows unbounded — nothing ever prunes it).

## 5. Task 0 — load-bearing measurement

1. **Delete/filter primitives:** confirm the exact signatures and workspace-scoping of
   `worker::delete::delete_execution`, `DeleteRequest`/`Deleted`/`DeleteRefused`,
   `bulk::resolve_ids_by_query`, `execution_filter`/`ExecutionFilter`, and
   `logs::repo::delete_for_execution`. Pin the files-only delete primitive for the
   `!purgeExecution && purgeStorage` case (`delete.rs:406 delete_prefix` or an exposed one).
2. **ExecutionFilter fields:** confirm it carries namespace, flowId, a start/end date range,
   and states, and how a date string renders into it (so PurgeExecutions' `startDate`/
   `endDate`/`states` map cleanly). Confirm `endDate` required semantics.
3. **PurgeStorage scan:** (Task 0 result: no reusable `prune.rs` scan) the `FileStore` listing
   API + `own_prefix`/`parse_last_modified` to enumerate objects in a last-modified window by
   namespace/flow, and how a dry-run counts without deleting.
4. **PurgeFlows:** (Task 0 result: no `deleteRevisions` primitive) the `workflow.flow_versions`
   schema — the revision-ordering column and the current/live-version marker — so a keep-latest-N
   DELETE can prune old revisions without touching the live one (D9).
5. **7-place footprint:** the exact places a new task type is registered (per the
   `egret-workflow-new-task-type-footprint` memory — registry, handler dispatch, schema
   allow-list, census, etc.), for all three types.
6. **Census + migration:** the post-#13b census baseline; where the three refused types are
   recorded; the `unknown_task_type` → honoured lift; the migration verdict (expect free).
   Record a BASE commit.

## 6. Testing

- **PurgeExecutions:** deletes executions (+ their logs/files) matching the filter within
  `batchSize`, leaves non-matching; `purgeExecution:false, purgeLog:true` deletes only logs
  and keeps the execution; `purgeStorage:false` keeps files; `metricsCount == 0`; a
  non-terminated execution in range is skipped; counts are accurate.
- **PurgeStorage:** `dryRun:true` reports counts and deletes nothing; `dryRun:false` deletes
  files in the last-modified window; files outside the window survive.
- **PurgeFlows:** old revisions beyond `keepAmount` are deleted; the newest `keepAmount`
  revisions and the live revision survive; `keepAmount:2` keeps two; a flow with ≤ `keepAmount`
  revisions is untouched; `size` equals the number deleted.
- **Workspace boundary:** a purge never touches another workspace's data.
- **Census golden** regenerated: the three types flip refused → honoured.
- Scoped runs include `--test worker --test routes --test execution_timestamps`.

## 7. Divergences (to document in egret-data/docs)

- `purgeMetric` is a no-op until egret has metrics (#15); `metricsCount` is always 0.
- `taskOutputsCount` = `task_runs` removed (egret stores task outputs in `task_runs`).
- Namespace ACL is a workspace boundary (§3.4): a purge is confined to its own workspace;
  cross-namespace within the workspace is allowed.
- Partial toggles (`purgeExecution:false`) use the logs-only / files-only paths rather than a
  single `ExecutionService.purge`, but the observable effect matches Kestra.
- PurgeExecutions filters on execution `created_at` (half-open, `until` exclusive), whereas
  Kestra matches on execution end-date (inclusive); document the window semantics.
- Namespace matching is **exact** in egret's `ListFilter`/`ExecutionFilter` where Kestra uses a
  prefix; PurgeFlows/PurgeStorage/PurgeExecutions document exact-namespace behaviour (or add a
  prefix variant where cheap — `ExecutionFilter` already has `namespace_prefix`).
