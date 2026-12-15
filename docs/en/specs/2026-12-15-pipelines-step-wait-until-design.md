# Pipeline `wait_until`: object sensor, soft fail, and the worker question (R1.5 G3, PR 10): design

Status: draft for Lead, 2026-12-15. Plan: `docs/en/plans/2026-12-15-pipelines-step-wait-until.md`.
Base: branch `feat/pipelines-step-wait-until`, cut from `2551ddca` (the R1.5 stack top, which already holds PR 2 `wait.time` and PR 4 `wait.sql` / `wait.http`, branch `feat/pipelines-step-wait-sensors`, `e593c1c9`).
Roadmap: `docs/en/plans/2026-12-13-r1.5-airflow-migration-plan.md`, G3 (section 4) and PR 10 (section 8: BE 2 d, FE 1 d, QA 0.5 d, needs PR 5a).

## What exists, what is missing

The roadmap wrote G3 as one step `wait_until {check: sql|http|object|asset, interval, timeout, soft_fail}` compiled to the engine's `LoopUntil`. Since then PR 2 and PR 4 shipped most of it as separate step types. Do not build it twice.

| Roadmap check | Today (on `2551ddca`) | Where |
|---|---|---|
| time | `wait.time {duration_s \| until, timezone, timeout_s}` | `step_wait.rs` |
| `sql` | `wait.sql {connection, catalog, sql, interval_s, timeout_s}` | `pipeline_wait.rs` `WaitSqlStep` |
| `http` | `wait.http {url, headers?, expect?, json_path?, json_equals?, interval_s, timeout_s}` | `pipeline_wait.rs` `WaitHttpStep` |
| `asset` | `wait_asset {asset, partition?, timeout_s 60..172800}`, a native step (not an engine kind), polled by `pipeline_assets::wait` | `pipeline_assets.rs`, `job_runner_engine.rs` ~:149 |
| `object` | **missing** | |
| `soft_fail` | **missing**: a sensor that times out ends `timed_out` and the run fails | |
| no worker held while waiting | **not true**: "v1 holds a worker for the whole wait" (`pipeline_wait.rs` header); `interval_s` is at least 30 | |

So PR 10 is three things: **(A)** the `object` sensor, **(B)** `soft_fail` on every sensor, **(C)** measure the worker question and fix it only if it is real. Nothing else changes: `wait.time`, `wait.sql`, `wait.http`, `wait_asset` keep their params, codes and messages exactly.

## Decision

1. **No umbrella type.** There is no `wait_until` step type. The family stays `wait.time`, `wait.sql`, `wait.http`, `wait_asset`, and gains **`wait.object`**. An umbrella would give two spellings for the same sensor and would need a migration of files that PR 4 already made valid. "`wait_until`" stays the name of the feature (PR 10, G3, the docs page "Waiting for something"). See Decisions.
2. **`wait.object`** checks one object, or a prefix, in a **storage connection of the workspace**, through the same key rules the Storage browser uses (`egret-controlplane/src/storage_scope.rs`).
3. **`soft_fail`** (boolean, default `false`) on `wait.sql`, `wait.http`, `wait.object` and `wait_asset`. Only a **timeout** is softened. A probe that fails for another reason (bad connection, refused host, `permission`) stays an error.
4. **Worker**: measure first (Task 4). Rework to a probe-per-iteration `LoopUntil` only if the measurement says a wait costs a slot that other runs need.

## Shared format (fixed before Backend and Frontend start)

This section is the one both bots point to. Messages and codes are verbatim.

### `wait.object` params

| key | type | rule |
|---|---|---|
| `location` | string | **required**. The `name` of a storage connection the workspace may read (see Authorization). 1-128 chars, no `{{`. |
| `key` | string | **required**. An object key relative to the connection's key prefix, at most 1024 chars. Ends with `/` = a prefix (done when at least one object lies under it). May hold run variables (`{{ ds }}`, see Edge cases); never `secret()`. |
| `min_size_bytes` | integer | optional, 1 to 1099511627776 (1 TiB). Object mode only (refused when `key` ends with `/`). Done only when the object is at least that large. Default: any size, including 0. |
| `interval_s` | integer | **required**, 30 to 86400, at most `timeout_s` (same as `wait.sql`). |
| `timeout_s` | integer | **required**, 1 to the same bound as `wait.sql` (`timeout_bounds`). |
| `soft_fail` | boolean | optional, default `false`. |

`additionalProperties: false`. YAML:

```yaml
steps:
  - id: landing_ready
    type: wait.object
    params:
      location: raw-landing
      key: "orders/{{ ds }}/_SUCCESS"
      interval_s: 60
      timeout_s: 14400
      soft_fail: true
  - id: build
    type: dbt.build
    after: [landing_ready]
```

JSON in `DbtPipelineStepDto.params` (what the editor sends and `GET …/pipelines/{name}` returns):

```json
{ "location": "raw-landing", "key": "orders/{{ ds }}/_SUCCESS",
  "interval_s": 60, "timeout_s": 14400, "soft_fail": true }
```

The step-types list entry for `wait.object` (`GET /api/ws/{workspace}/dbt/pipelines/step-types`, `params_schema`), exact:

```json
{
  "type": "object",
  "required": ["location", "key", "interval_s", "timeout_s"],
  "properties": {
    "location": {"type": "string", "minLength": 1, "maxLength": 128,
                 "description": "name of a storage connection of the workspace"},
    "key": {"type": "string", "minLength": 1, "maxLength": 1024,
            "description": "an object key under the connection's prefix; a key ending in / is a prefix and is done when anything lies under it. May use run variables such as {{ ds }}"},
    "min_size_bytes": {"type": "integer", "minimum": 1, "maximum": 1099511627776,
                       "description": "objects only: done when the object is at least this large"},
    "interval_s": {"type": "integer", "minimum": 30, "maximum": 86400,
                   "description": "seconds between two probes; at most timeout_s"},
    "timeout_s": {"type": "integer", "minimum": 1},
    "soft_fail": {"type": "boolean", "default": false,
                  "description": "when the wait times out, skip this step and the steps after it instead of failing the run"}
  },
  "additionalProperties": false
}
```

(`timeout_s` is built with the same `timeout` value the other schemas use, `pipeline_spec.rs` ~:872; copy its `maximum` from there, do not invent one.)

`soft_fail` is added, with the same description and `"default": false`, to the `params_schema` of `wait.sql`, `wait.http`, and (as a property, it is not an engine kind) to the `wait_asset` entry. The step-type entry's `label` for `wait.object` is **Wait for a file**. Its `requires` list is `["engine_runtime", "storage_access"]` (`step_exec::requires`, `storage_access` is new, like `connection_access`).

### Behaviour of a sensor, all four kinds (unchanged unless stated)

- A probe asks; yes ends the step `success` with `outputs {polls, waited_s}` (no key, no size, no listing: only counts).
- `timeout_s` passes: `timed_out` (unchanged), **or with `soft_fail: true`: `skipped`** (new, below).
- A probe that fails for a reason that may pass (storage unreachable, 5xx) is retried; three in a row end the step with `error` and the last reason, **as `wait.sql` does** (`TRIES = 3`).
- A reason that will not pass ends the step `error` at once (see the code table).
- The run is cancelled: the future is dropped; the step ends `cancelled`; nothing is sent after that.

### `soft_fail`: what `skipped` means

- On timeout only: the step's row is `skipped` (the status the steps after a failed `stop` step already get), its reason is `wait_timed_out`, and `outputs` is `{"soft_failed": true, "polls": n, "waited_s": s}`.
- Every step that has it in its `after` chain is `skipped` too (reason `upstream_skipped`). A step that does not depend on it runs as usual.
- The run is **not** failed by a soft fail. If every other step succeeds the run ends `success`; its summary line lists the skipped steps. A `notify` step with `when: success` still sends.
- A `publish_assets` of a skipped step is not published.
- `soft_fail: true` together with `on_failure: continue` on the same step is allowed; `soft_fail` wins for a timeout, `on_failure` governs an error.
- A cancel while waiting is `cancelled`, never `skipped`. A timeout that happens because the **run's** budget ran out (not the step's `timeout_s`) is `timed_out` even with `soft_fail` (the run is over; there is nothing to continue).

### Codes

New issue codes in `issue_codes` (`crates/egret-dbt-api/src/pipeline.rs`):

| Code | Level | Where | Message |
|---|---|---|---|
| `location_unknown` | error | validate, release | `no storage connection of this workspace has this name` |
| `location_not_permitted` | error | validate, release | `you may not read this workspace's storage` |
| `key_invalid` | error (pure) | validate, release, plan | `key is a plain object key: no .. or empty segment, no backslash` |
| `param_invalid` (existing) | error | pure | see table below |

Pure checks of `wait.object` params (`pipeline_spec`), path `steps[i].params.<key>`, in this order:

| Case | Code | Message |
|---|---|---|
| `location` missing, blank or not a string | `param_invalid` | `location is the name of a storage connection` |
| `location` holds `{{` | `param_invalid` | `location is written as it is: no variable or secret here` |
| `key` missing, blank or not a string | `param_invalid` | `key is required` |
| `key` over 1024 chars | `limit_exceeded` | `key is at most 1024 characters` |
| `key` holds `secret(` | `param_invalid` | `a key cannot hold a secret` |
| `key` unrendered form breaks the key rules (`..`, empty segment, `\`, control char, leading `/`), after replacing each `{{ … }}` with `x` | `key_invalid` | the message above |
| `min_size_bytes` not an integer in range | `param_invalid` | `min_size_bytes is 1 to 1099511627776` |
| `min_size_bytes` with a `key` ending in `/` | `param_invalid` | `min_size_bytes needs an object key, not a prefix` |
| `interval_s` missing or out of range, or longer than `timeout_s` | `param_invalid` (same as `wait.sql`, `check_interval`) | unchanged |
| `soft_fail` present and not a boolean | `param_invalid` | `soft_fail is true or false` |
| any other key | `param_invalid` | `` `<key>` is not a parameter of wait.object `` |

`soft_fail` on `wait.sql`, `wait.http`, `wait_asset`: the same `soft_fail is true or false` check. On any **other** step type it is `param_invalid` with the unknown-parameter message already used for them (those schemas keep `additionalProperties: false`).

Run-time step errors (`job_run_steps.error`, one line, **never** a key, a bucket, an endpoint or the store's answer):

| Cause | Step status | `error` |
|---|---|---|
| the connection was deleted or renamed since release | `error` | `location_unknown` |
| the caller (run-as principal) may no longer read storage | `error` | `location_not_permitted` |
| the rendered key breaks the key rules | `error` | `key_invalid` |
| the key is in a prefix the platform owns (see Authorization) | `error` | `location_not_permitted` |
| three probes in a row failed | `error` | `storage_unavailable` |
| timeout, no soft fail | `timed_out` | none |
| timeout, soft fail | `skipped` | `wait_timed_out` |

## Authorization (the part that must not be guessed)

Storage connections are **global** rows (`storage.storage_connections`, no `workspace_id`; migration 0050 dropped it). A workspace reaches one through the file manager under `storage:read`, and through a warehouse (`catalog.warehouses.workspace_id` → `storage_conn_id`). A pipeline author must not be able to probe a connection another workspace owns, nor a prefix the platform itself writes to (query results, apps, workflow files).

Rules, in this order, at **validate and release** (errors) and again at **run time** (step `error`):

1. The connection exists (`location_unknown`). Lookup by `name` in `storage.storage_connections`.
2. The caller holds `storage:read` on the workspace (validate/release: the person; run time: the run-as principal, through the same PDP call as `StepAccess`, a new `may_read_storage(&StepCtx)` next to `may_use_secrets`). Any doubt is `false` (`location_not_permitted`).
3. The key goes through `storage_scope::scope_key` for that connection (relative to its key prefix, no traversal, also after percent-decoding), then through `SystemPrefixes`: a key under a prefix egret owns in the platform's bucket is refused for a caller who is not a platform admin. The run-as principal of a pipeline is a service account, never a platform admin, so a pipeline can **never** wait on a system prefix.
4. Only after 1 to 3 is a store opened and one `head` or `list` sent. The probe is read only (`head`, `list` with `max_keys 1`): never `get`, never a write.

The workspace-to-connection relation is Decision 2: only a storage connection bound to a warehouse of the workspace being run is probeable, together with the caller's `storage:read` and minus the system prefixes; no new table.

`egret-dbt` does not depend on `egret-controlplane`. It defines `trait ObjectProbe { async fn exists(&self, req: &ProbeRequest) -> Result<ProbeAnswer, ProbeError> }` and `egret-bin` implements it with the controlplane scope code and `S3Store` (same split as `WapSql`). `ProbeError` carries only a code (`LocationUnknown`, `NotPermitted`, `KeyInvalid`, `Unavailable`), never text from the store.

## Edge cases and places this goes wrong

These are binding for the tests (the plan repeats them per task).

- **Time zone and DST.**
  - Every timeout and interval is a monotonic duration (`Instant`, `tokio::time`), never a wall-clock difference. A DST change, an NTP step or a time-zone change cannot shorten or lengthen a wait. Test with `tokio::time::pause`.
  - `{{ ds }}` in a `key` is the partition day in the **pipeline's partition time zone** (`partition.timezone`), the same value `dbt.build` gets. Nothing in the object sensor reads the server's zone.
  - On the night the zone has 23 or 25 hours, the key for day D is still `D`; a daily pipeline has one key per partition, not per 24 hours. Test the keys for `2026-03-29` and `2026-10-25` in `Europe/Paris`.
  - `wait.time` is **not** touched. Its `until` already handles a skipped local time (DST gap, `step_wait.rs`); only its test list is re-run.
- **Timeout.** Three numbers, the smallest wins: the step's `timeout_s`, what is left of the run's budget (`plan.timeout_s`, `max_timeout`), and the 60 s `PROBE_LIMIT` for one probe. The last probe is never started past the deadline (`poll` returns `TimedOut` when `left` is zero). `interval_s` is cut to what is left, so the last sleep never overshoots. A probe in flight when the deadline passes is dropped.
- **Cancel while waiting.** `poll` is a future; cancel drops it, so the step ends within one scheduler tick, even inside a probe. The step row must end `cancelled`, `finished_at` set, and the fake store must see no call after the cancel. For `wait_asset` on the legacy `JobRunner` the check is `stopped()` between polls (`ASSET_POLL`); do not change that interval.
- **Retry.** G4 (PR 11) later wraps a step in a retry policy. A sensor's own timeout is **one** attempt's budget: a retried `wait.object` waits `timeout_s` again. `soft_fail` applies to the **last** attempt only (the step is not `skipped` while attempts remain). Out of scope here, but the code must not make it hard: `soft_fail` is decided where the step result is mapped (Task 3), not inside `poll`.
- **Limits on waiting.**
  - `timeout_s` is bounded by `timeout_bounds()` for each kind (do not copy numbers into new code), and by the environment's `max_timeout` at run time.
  - At most one probe in flight per waiting step; at most **50 concurrently waiting steps per workspace** are expected to work (the roadmap's load check). Nothing enforces the 50 in code: Task 4 measures and reports.
  - A prefix listing asks for 1 key (`max_keys 1`), so a prefix with millions of objects costs the same as one with one.
  - An object key may hold `{{ params.x }}` from a manual run; the key rules are checked **after** rendering, at plan time and again before each probe, so `../` in a run parameter cannot walk out of the connection's prefix.
- **A key that renders to something else mid-wait.** The key is rendered once, when the run is planned (`pipeline_run.rs`, rendered `params` stored in `job_run_steps.params`). It does not change while waiting, even if the clock passes midnight.
- **Soft fail and the graph.** The `skipped` propagation uses the step's `after` chain only; `publish_assets` and `notify` steps follow the rules above. A pipeline whose first step is a soft-failed wait and which has no other independent step ends the run `success` with every other step `skipped`. That is deliberate and must be visible in the run summary (Frontend, Task 5).
- **Never leaves the process.** The bucket, the endpoint, the key and the store's error text appear in no audit row, no log line, no step `error`, no `Debug` print. `ProbeError` has no `String`. The audit for the step is the existing `dbt.pipeline.step.wait` with `{step, type, status}`.
- **Two runtimes.** The engine runtime runs every engine kind through `engine_kind_step`. The legacy `JobRunner` (sequential) runs `wait_asset` inline. `wait.object` is an engine kind (like `wait.sql`): with the runtime off, validation says `engine_runtime_required` (existing behaviour; the plan tests it). `soft_fail` on `wait_asset` must work in **both** runtimes.

## The worker question (Task 4)

`wait.sql` and `wait.http` hold an engine worker for the whole wait (their module header says so). The roadmap (3.1) expected `LoopUntil` to avoid that and asked PR 10's first task to confirm it under 50 concurrent waits. Task 4 does this:

1. A test harness (`#[ignore]`, run by hand and in the nightly) that starts N pipelines of one `wait.object` step against a fake store that answers "not yet", for N = 10 and 50, in one workspace and in two, and records: runs that stay `running`, time to start the 50th, worker slots in use (the engine's own gauge), memory of the process, and how long a fresh unrelated `dbt.build` run waits to start.
2. A short report in the PR description: numbers, and one sentence: "a wait costs / does not cost a slot".
3. **Only if** a wait costs a slot that delays other runs: compile a wait into a `LoopUntil` of one short `RunStep` probe per iteration (`check_frequency.interval` = `interval_s`, `max_duration` = `timeout_s`, `fail_on_max_reached` = `!soft_fail`), so the worker is free between probes. That change is large (it touches `egret-workflow/src/managed.rs` and the step results) and is a **separate commit** that Lead approves before it starts. If the slot is not a problem, the report is the deliverable and the comment in `pipeline_wait.rs` is corrected to the measured fact.

## OpenAPI contract changes

No new route, no migration, no new table. `DbtStepType` gains one variant; the doc text of `DbtPipelineStepDto.params` gains `wait.object` and `soft_fail`.

1. `DbtStepType` (`crates/egret-dbt-api/src/pipeline.rs` ~:297-320): add `WaitObject`, serialised as `wait.object` (`as_str` ~:357-363, the `ALL` list ~:379-385, `kind()` → `DbtStepKind::Wait`, `timeout_bounds()` like `WaitSql`, `is_engine_kind()` true). **Check the existing serde rename pattern for `WaitSql` and copy it.**
2. `DbtPipelineStepDto` doc comment (~:441-444): add ``wait.object` `{location, key, min_size_bytes?, interval_s, timeout_s, soft_fail?}`` and `soft_fail?` to the `wait.sql`, `wait.http` and `wait_asset` entries.
3. `issue_codes`: `LOCATION_UNKNOWN`, `LOCATION_NOT_PERMITTED`, `KEY_INVALID` (consts, not in openapi).
4. **Step status `skipped` (found in Task 1, decided by Lead 2026-12-15).** The earlier claim that `skipped` exists for steps was wrong: a step's `status` used the run enum `DbtRunStatus` (`queued, waiting, running, success, error, cancelled, timed_out`), and the CHECK on `dbt.job_run_steps.status` (migration 0259) refuses `skipped`. Also `run_store::parse_status` read any unknown string as `queued`, so a stored `skipped` would have shown as queued.
   - `skipped` is a **step** status only. A run stays `success` when a `soft_fail` wait times out.
   - **Separate enum, not a new run value.** New `DbtRunStepStatus` (`queued, running, success, error, cancelled, timed_out, skipped`) is the type of `DbtRunStepDto.status`. `DbtRunStatus` is unchanged, so the runs list, its `status` filter, job `last_run` and the run's own status never offer or return `skipped`. A step never reads `waiting` (that is a run-only read value), so the step enum has no `waiting`.
   - Effect on Frontend: only the generated type of `DbtRunStepDto.status` changes (new schema `DbtRunStepStatus`; the run's `status` and the filters keep `DbtRunStatus`). `RunPage.tsx` indexes `RUN_STATUS_TONE`/`RUN_STATUS_LABEL` by a step status: it needs a step map with `skipped` (label "Skipped", neutral tone). The runs list needs no change.
   - Migration `0298_dbt_job_run_steps_skipped.sql` replaces the CHECK on `dbt.job_run_steps.status` with the same list plus `skipped`. No data change; `dbt.job_runs.status` keeps its CHECK. (0296 is R1.5, 0297 is G8.)
   - Task 3 writes `skipped`; this contract commit only makes it storable and readable.

Regenerate `openapi.json` and `frontend/src/api/generated/**` once, in Task 1, so Frontend starts from one commit.

## Frontend

- `wait.object` joins the **Wait** kind (`stepKinds.ts` `KIND_ORDER`, labels, `stepSummary`): label **Wait for a file**, summary `<location> / <key>` (the key is shown: it is a path the author wrote, not a secret; never the endpoint).
- A form for the params above (`location` as a select of the workspace's storage connections the caller may read, with a free-text fallback when the list call is refused, like `Signing secret` in G12), `soft_fail` as a checkbox **Skip the rest if this times out** on the four sensors.
- The run view shows a `skipped` step with the reason `wait_timed_out` as "Timed out, skipped" and the run summary line "N steps skipped".
- Issue texts for `location_unknown`, `location_not_permitted`, `key_invalid`.

## Decisions

1. **Name.** Keep the dotted family and add `wait.object`; there is no umbrella `wait_until` step type. (Lead, 2026-12-15.)
2. **Which storage connections may a workspace probe?** The strict option: only a storage connection bound to a warehouse of the workspace being run, plus the caller's `storage:read`, minus the platform's system prefixes. The PO may loosen this later.
3. **`soft_fail` semantics.** Airflow's meaning: only a timeout is softened → the step is `skipped`, dependent steps are `skipped`, and the run is `success`. `wait.time` has no `soft_fail`. (Lead, 2026-12-15.)

## Open questions

4. **Object `modified_after` / `newer_than`.** Airflow's `S3KeySensor` can check the object's last-modified. Proposal: not in v1 (partitioned keys with `{{ ds }}` cover the migration cases); add later if a conformance project needs it. Last-modified is a store clock, not ours, which adds a time-zone and skew class of bugs.
5. **Other stores.** The check supports what `egret-storage` supports (S3 compatible). GCS/Azure and SFTP are out of scope.
6. **Per-workspace cap on waiting steps.** Proposal: none in v1, report from Task 4. If Task 4 shows a slot is held, add `max_waiting_steps` (config) before raising `timeout_s` bounds.
7. **`soft_fail` on `wait.time`.** Proposal: no (a time wait cannot time out in the sense of failing; it ends `timed_out` only when `duration_s` exceeds `timeout_s`, which validation already refuses).
