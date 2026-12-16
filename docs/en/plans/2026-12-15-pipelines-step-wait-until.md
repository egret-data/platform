# Pipeline `wait_until` (R1.5 G3, PR 10) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add the `wait.object` sensor, `soft_fail` on the four sensors, and a measured answer to "does a wait hold a worker".

**Architecture:** `wait.object` is a new engine kind next to `wait.sql` in `egret-dbt` (`pipeline_wait.rs`, same `poll()` helper). It reaches storage through a port (`ObjectProbe`) implemented in `egret-bin` with `egret-controlplane::storage_scope`. `soft_fail` is decided where a step result is mapped to a status, in both runtimes.

**Tech Stack:** Rust (`egret-dbt-api`, `egret-dbt`, `egret-bin`, `egret-controlplane`), utoipa/openapi, orval, React/TypeScript, vitest, Playwright.

**Spec:** `docs/en/specs/2026-12-15-pipelines-step-wait-until-design.md` (the shared BE/FE format: params, codes, messages, `params_schema`). Where this plan and the spec differ, the spec wins; say so in the PR.

Base: `feat/pipelines-step-wait-until` from `2551ddca`. Needs PR 5a (already in the stack).

## Global Constraints

- Build and test wrapper: `systemd-run --user --scope -p MemoryMax=14G -p MemoryHigh=12G -- rtk cargo …`, always with a `timeout`. `CARGO_BUILD_JOBS=8`, `CARGO_TARGET_DIR=/home/viethq/.cache/egret-target`. **One Rust build at a time** across all bots.
- Own Postgres container for DB tests (never the shared one); remove it at the end.
- TDD: a failing test first, seen failing, then the code.
- **At least 2 mutations of your own** per task, besides the listed ones: change the code, show the test dies, restore. List them in the PR body.
- QA (Egret QA) reviews after every task. **Stop after each commit** and report SHA; do not start the next task before Lead says so.
- Never edit generated files by hand (`openapi.json`, `frontend/src/api/generated/**`): regenerate.
- Never push. Conventional Commits, `Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>`.
- Do not touch `wait.time`; do not change a message or code of `wait.sql`, `wait.http`, `wait_asset`. Their existing tests stay green and unedited.

## Who does what (`docs/en/guides/bot-task-routing.md` section 2)

| Task | Owner | Model | Why |
|---|---|---|---|
| 1 Contract + pure validation | Backend DS | any (DeepSeek ok) | mechanical, spec gives every string |
| 2 `wait.object` executor + authz | **Backend DS 2 on Sonnet** | **Sonnet** | security (authorization, path traversal, secrets never leaving) and a new port crossing crates |
| 3 `soft_fail` + skipped path | **Backend DS 2 on Sonnet** | **Sonnet** | multi-module design (two runtimes, step statuses), hard-to-reproduce ordering bugs |
| 4 Load spike | **Backend DS 2 on Sonnet** | **Sonnet** | hard-to-reproduce concurrency; decides a design |
| 4b LoopUntil rework | not planned | Sonnet | only if Task 4 says so and Lead approves |
| 5 Frontend | Frontend DS | any | form and summaries from the spec |
| 6 Docs + screenshots | Frontend DS | any | |
| 7 Whole-branch checks | Backend DS | any | |

DeepSeek is fine for 1, 5, 6, 7. Do not give 2, 3 or 4 to it.

## Security flags and Review Focus (for QA)

- A pipeline author must not probe a connection or prefix they could not browse (Task 2): check the rules in spec "Authorization", both at release and at run time, and that the system-prefix refusal cannot be bypassed with `%2e%2e`, `a//b`, `\`, a rendered run parameter, or a key ending in `/`.
- Nothing from the store (bucket, endpoint, key, error text) in logs, audit, `job_run_steps.error`, `outputs`, `Debug`.
- The probe is read-only: `head` / `list(max_keys 1)` only.
- `soft_fail` can only soften a timeout of the step's own `timeout_s`; never an `error`, never a cancel, never an exhausted run budget.
- Review Focus: tasks 2 and 3 line by line; Task 4 numbers and the claim.

---

## Task 1: Contract and pure validation

**Owner:** Backend DS. **Blocks:** everything else (regenerates openapi once).

**Files:**
- `crates/egret-dbt-api/src/pipeline.rs`: `DbtStepType` ~:297-320 (add `WaitObject`), `as_str` ~:357-363, `ALL` ~:379-385, `kind()`, `timeout_bounds()`, `is_engine_kind()`; `issue_codes` ~:20-80 (+3); `DbtPipelineStepDto` doc ~:441-444.
- `crates/egret-dbt/src/pipeline_spec.rs`: step-types `params_schema` ~:897-960 (new entry, and `soft_fail` in `wait.sql`, `wait.http`, `wait_asset`); per-step checks ~:324-360 (new `check_wait_object`, `soft_fail` check shared); `check_engine_kind` ~:198 (unchanged, only confirm it applies `timeout_bounds`).
- `crates/egret-dbt/src/step_exec.rs`: `available()` / `requires()`: `wait.object` → `engine_runtime`, `storage_access`.
- Generated: `openapi.json`, `frontend/src/api/generated/**` (regenerate with the repo's command; read `frontend/CLAUDE.md`).

**Edge cases the tests must cover** (one test each, in `pipeline_spec.rs` tests; assert code, path and the verbatim message):
- every row of the spec's "Pure checks" table, in the order listed (a spec with two faults reports the first row by order);
- `key` = `orders/{{ ds }}/_SUCCESS` ok; `{{ ds }}/../x` → `key_invalid` (placeholder replaced by `x` first); `a//b`, `a\b`, leading `/`, a control char, a lone `.` or `..` segment → `key_invalid`; percent-encoded `%2e%2e` segment → `key_invalid`;
- `key` exactly 1024 chars ok, 1025 → `limit_exceeded`; `key` of only `/` → invalid;
- `min_size_bytes` 0, -1, 1.5, "10", 1099511627777 → `param_invalid`; 1 and 1099511627776 ok; with a prefix key → `param_invalid`;
- `interval_s` 29, 30, 86400, 86401; `interval_s` > `timeout_s` (same code as `wait.sql`); `timeout_s` at `timeout_bounds` min−1, min, max, max+1;
- `soft_fail` `"true"`, `1`, `null` → `param_invalid`; on `wait.sql`, `wait.http`, `wait_asset` ok; on `dbt.build` → unknown-parameter message;
- the four existing sensors' old specs (no `soft_fail`) validate byte-identically to before (snapshot: the same issue list);
- step-types endpoint: `wait.object` listed once, schema equals the spec JSON exactly (compare as `serde_json::Value`), `requires` as in the spec; `wait.object` with the runtime off → `engine_runtime_required` (existing code);
- serde round-trip of `DbtStepType::WaitObject` ↔ `"wait.object"`; unknown string still rejected.

- [ ] **Step 1:** Write the failing tests above (they must fail to compile or fail).
- [ ] **Step 2:** Add the variant, codes, schema, `check_wait_object`, `check_soft_fail`.
- [ ] **Step 3:** `rtk cargo nextest run -p egret-dbt-api -p egret-dbt` green; `cargo fmt --check`; `cargo clippy -p egret-dbt-api -p egret-dbt --all-targets -- -D warnings`.
- [ ] **Step 4:** Regenerate openapi + client; `git diff --stat` shows only generated files plus the sources above; check whether a step-status enum lacks `skipped` (spec "OpenAPI contract changes" item 4). **If it does, stop and report to Lead.**
- [ ] **Step 5:** Mutations, then commit.

**Mutations (kill each by a test, show it):**
1. M1: `interval_s` check `>` → `>=` against `timeout_s`.
2. M2: drop the "replace `{{ … }}` with `x`" step before the key rules (a template with `..` slips through).
3. M3: `min_size_bytes` max 1099511627776 → ...777.
4. M4: `soft_fail` check accepts a string `"true"`.
5. M5: `key` length limit 1024 → 1025.
6. M6: `WaitObject` missing from `ALL` (not listed in step-types).
7. M7: `requires` for `wait.object` omits `storage_access`.
8. Two of your own.

**Commit:** `feat(dbt): wait.object step type, soft_fail param and validation`

---

## Task 2: `wait.object` executor and authorization

**Owner:** **Backend DS 2, Sonnet.** (security + two crates)

**Files:**
- `crates/egret-dbt/src/pipeline_wait.rs`: `WaitObjectStep` next to `WaitSqlStep`; the port `ObjectProbe`, `ProbeRequest`, `ProbeAnswer { Found, NotYet }`, `ProbeError { LocationUnknown, NotPermitted, KeyInvalid, Unavailable }` (no strings); reuse `poll()`, `check_interval`, `PROBE_LIMIT`, `TRIES = 3`.
- `crates/egret-dbt/src/step_exec.rs` ~:264: register the executor; `StepAccess`: new `may_read_storage(&StepCtx) -> bool` beside `may_use_secrets` (default `false`).
- `crates/egret-dbt/src/pipeline_release.rs` (or wherever `connection_issues()` is called; start from `pipeline_sql.rs` ~:109): `location_issues()` for release and validate: `location_unknown`, `location_not_permitted`, `key_invalid`.
- `crates/egret-bin/src/main.rs` ~:4326: wire the real probe and `may_read_storage`; new module `crates/egret-bin/src/pipeline_object_probe.rs` implementing `ObjectProbe` with `egret_controlplane::storage_scope::{scope_key, SystemPrefixes}` and `egret_storage::{S3Store, ObjectStore::head/list}`. Read `storage_scope.rs` and the Browse handler first and **call the same functions**; do not copy the rules.
- Tests: unit tests in `pipeline_wait.rs` with a fake `ObjectProbe`; DB/integration test in `egret-bin/tests/` against the own Postgres and an in-memory `ObjectStore` (look for an existing fake in `egret-storage`; if none, write a 20-line one in the test).

**Edge cases the tests must cover:**
- Found at once: `success`, `outputs {polls: 1, waited_s: 0}`; found on poll 3 (fake answers NotYet, NotYet, Found with `tokio::time::pause`): `polls: 3`, `waited_s` = 2 × interval; the test advances time, never sleeps.
- Never found: `timed_out` at exactly `timeout_s` (not before, not after); the last sleep is cut to the time left; no probe after the deadline.
- Probe in flight at the deadline is dropped; in flight longer than 60 s counts as one `Unavailable` try.
- 3 `Unavailable` in a row → `error` `storage_unavailable`; 2 then Found → success (the counter resets on a good answer, NotYet also resets it).
- `LocationUnknown` / `NotPermitted` / `KeyInvalid` from the port end the step `error` at once, **no retry**.
- Cancel (drop the future) at: before the first probe, inside a probe, during a sleep: no call after the drop, no panic, step `cancelled`.
- Key modes: `a/b.csv` → `head`; `a/b/` → `list(max_keys 1)`; the placeholder object whose key equals the prefix does not count; `min_size_bytes` 100: size 99 NotYet, 100 Found; size 0 with no min Found (empty `_SUCCESS` files are normal).
- Key rendered from a run parameter containing `../`, `%2e%2e`, `a//b`, `\`: **checked after rendering**, at plan and again at probe: `key_invalid`, and the fake store records zero calls.
- Key `…` under a system prefix (`engine.results_prefix`, `apps.storage.prefix`, `workflow.storage.prefix`): `location_not_permitted` for the run-as service account, even when the key is otherwise fine; and the same key in a connection that does **not** hold the platform bucket is fine.
- A connection with a `key_prefix`: the check is relative to it; a key cannot reach outside (`..` already refused, and the store request is built as `key_prefix + key` only after `scope_key`).
- Principal without `storage:read` → `location_not_permitted` at validate, release and run; the store is never opened (assert the opener was not called).
- Connection renamed or deleted between release and run → `error` `location_unknown`.
- A connection of another workspace is **not** probeable if the chosen rule (spec Open question 2) excludes it; test both: browsable-and-allowed, and not-browsable.
- Secrets: `secret(` in the key refused in Task 1; here assert that a probe error with a fake store message containing the bucket name and endpoint leaves **none** of those strings in the step `error`, the audit row, the captured tracing output, and `format!("{:?}", step_result)`.
- `wait.object` with the runtime off: step unavailable (Task 1 covers validate; here the runtime refuses to start it).
- Existing tests of `wait.sql`, `wait.http`, `wait_asset` unedited and green.

- [ ] **Step 1:** Read `storage_scope.rs`, the Browse and Download handlers, `pipeline_sql.rs` `connection_issues`, and `WaitSqlStep`; write a 10-line note in the PR description of which functions you reuse.
- [ ] **Step 2:** Failing unit tests with the fake port (all cases above that need no DB).
- [ ] **Step 3:** `WaitObjectStep`, the port, the registration. Green.
- [ ] **Step 4:** `location_issues` at release/validate, `may_read_storage`, the `egret-bin` implementation, the integration tests.
- [ ] **Step 5:** `fmt`, `clippy -D warnings`, `nextest -p egret-dbt -p egret-bin` (pipelines and storage filters, then the full crates once). Remove the Postgres container.
- [ ] **Step 6:** Mutations, then commit.

**Mutations:**
1. M1: skip `scope_key` when the key came from a param (a `../` reaches the store).
2. M2: drop the `SystemPrefixes` check.
3. M3: `may_read_storage` returns `true`.
4. M4: `list(max_keys 1)` → `list(max_keys 1000)`; or count the placeholder prefix object as found.
5. M5: `min_size_bytes` compared with `>` instead of `>=`.
6. M6: do not reset the failure counter after `NotYet`.
7. M7: deadline test uses `<` instead of `<=` (probe after deadline) or does not cut the last sleep.
8. M8: put the store's error text in `ProbeError::Unavailable` and into the step `error`.
9. M9: use wall-clock `SystemTime` instead of `Instant` for the timeout (test with `pause` plus a moved clock).
10. M10: `Unavailable` on the first try ends the step instead of retrying (and the reverse: `NotPermitted` is retried).
11. Two of your own.

**Commit:** `feat(dbt): wait.object sensor on a storage location`

---

## Task 3: `soft_fail` and the skipped path

**Owner:** **Backend DS 2, Sonnet.** (two runtimes, step statuses, ordering bugs)

**Files:** (start by reading how `on_failure: stop` produces `skipped`)
- `crates/egret-bin/src/job_runner_engine.rs`: `engine_kind_step` ~:332-390 where `StepOutput` is mapped; the `wait_asset` branch ~:149 (`ASSET_POLL`); the place steps after a failure are marked skipped.
- `crates/egret-bin/src/job_runner.rs` ~:1146: legacy runner `wait_asset`.
- `crates/egret-dbt/src/pipeline_wait.rs` and `pipeline_assets.rs`: the sensors report a timeout as `StepOutput::TimedOut`; do **not** add `Skipped` to `StepOutput` unless the read shows there is no other way. Preferred: the runtime maps `TimedOut` + `params.soft_fail == true` + "the step's own timeout, not the run budget" to a `SoftSkipped` result.
- `crates/egret-bin/src/backfill.rs:232`, `pipeline_run.rs:247`: other `wait_asset` users; confirm what they do with a soft fail (document, test).
- Run summary and audit: where the run's final status is computed.

**Edge cases the tests must cover:**
- Each of the four sensors: timeout with `soft_fail: true` → step `skipped`, `error = wait_timed_out`, `outputs {soft_failed: true, polls, waited_s}`; with `false` or absent → `timed_out` (unchanged).
- Dependents (`after` chain, also two levels deep and a diamond where one parent soft-failed and the other succeeded: skipped, since a parent is skipped) → `skipped`, reason `upstream_skipped`. An independent step still runs and succeeds; the run ends `success`.
- Run summary lists the skipped steps; a run with **only** soft-failed wait and skipped dependents ends `success`, not `failed`, not `skipped`.
- `soft_fail: true` + `on_failure: continue`: timeout → skipped; an `error` (e.g. `NotPermitted`) → `error`, continues.
- `soft_fail: true`, probe `error` → run fails as before (not softened).
- Cancel while waiting with `soft_fail: true` → `cancelled`, not skipped.
- Run-budget exhausted (run `timeout_s` smaller than the step's) with `soft_fail: true` → `timed_out`, the run `failed`/`timed_out` as before. Needs a test with step `timeout_s` 7200 and run budget 60 under `tokio::time::pause`.
- Step `timeout_s` equal to run remaining: define and test the tie (spec: the step's own timeout wins ⇒ softened). Say so in the PR if the code makes this awkward.
- A `publish_assets` after a soft-failed wait: skipped, nothing published. A `notify` with `when: success` after the run ends `success` with skips: sends; with `when: failure`: not sent.
- The same pipeline in the legacy `JobRunner` and in the engine runtime gives the same step statuses (one parameterised test, both runtimes).
- A retry of the run "from failed" (existing feature): `skipped` steps are **not** re-run as if they had succeeded, they run again (they were not successful). Test current behaviour and keep it.
- DB: `job_run_steps.status` accepts `skipped` with an `error` text (migration 0291 column); no migration needed. If the status check constraint rejects it, stop and report.
- `soft_fail` of a step in a pipeline **template** and of a partition backfill: each partition runs its own wait; one soft-failed partition does not skip another.

- [ ] **Step 1:** Read the code above; write in the PR description, in 10 lines, how `stop` skips today. **Stop and report to Lead if the design in the spec (skipped, run not failed) does not fit** (Open question 3).
- [ ] **Step 2:** Failing tests in both runtimes.
- [ ] **Step 3:** Implement the mapping once, in one helper both runtimes call.
- [ ] **Step 4:** `fmt`, `clippy -D warnings`, `nextest -p egret-dbt -p egret-bin` (pipelines filters, then the full crates once).
- [ ] **Step 5:** Mutations, then commit.

**Mutations:**
1. M1: soften any non-success (`error` too).
2. M2: soften when the run budget ran out.
3. M3: soften a `cancelled`.
4. M4: dependents not skipped (they run).
5. M5: a soft fail marks the run `failed`.
6. M6: the legacy runner ignores `soft_fail` (the two-runtime test must die).
7. M7: `outputs.soft_failed` missing or `false`.
8. M8: `soft_fail` read from a string `"true"` as true.
9. M9: skipped step counted as success for a `publish_assets`.
10. Two of your own.

**Commit:** `feat(dbt): soft_fail on wait steps skips the rest instead of failing the run`

---

## Task 4: Load spike, 50 concurrent waits

**Owner:** **Backend DS 2, Sonnet.** (hard to reproduce, decides a design)

**Files:**
- `crates/egret-bin/tests/pipeline_wait_load.rs` (new, `#[ignore]`): harness described in the spec "The worker question".
- `crates/egret-dbt/src/pipeline_wait.rs` header comment ("v1 holds a worker…"): rewrite to the measured fact.
- `docs/en/reviews/2026-12-15-wait-load-spike.md`: the numbers table and the verdict.

**Edge cases / scenarios the harness must cover:**
- N = 1, 10, 50, 200 waits in one workspace; 50 across 5 workspaces; interval 30 s with `tokio::time::pause` where possible (a virtual clock) **and** one real-time run of 10 waits for 2 minutes with `interval_s` 30 to catch what pause hides (timers, the DB heartbeat).
- A normal `dbt.build` run started while 50 waits are running: time to start it, compared with an idle system.
- Cancel all 50 at once: all end `cancelled` within a bound (say 5 s) and no slot is leaked (the slot gauge returns to baseline).
- Restart of the process with 50 waits running (existing orphan reaper): they end as the platform already ends orphaned steps; no wait is silently resumed twice.
- Fake store answering slowly (55 s) and failing (3 in a row) on some waits: the others are not delayed.
- Memory and DB connections: the number of DB connections used by 50 waits (a wait must not hold a connection while sleeping).

- [ ] **Step 1:** Write the harness; run N=10, then 50, then the rest. Record: slots in use, DB connections, RSS, start latency of the unrelated run, cancel latency.
- [ ] **Step 2:** Write the verdict: "a wait costs / does not cost a slot", with the numbers, in `docs/en/reviews/2026-12-15-wait-load-spike.md` and the PR description.
- [ ] **Step 3:** Fix the header comment. If the verdict is "costs a slot **and other runs are delayed**": **stop, report to Lead**, and do not start Task 4b.
- [ ] **Step 4:** Commit.

**Mutations:** the harness is the test; prove it can fail: (1) make `WaitObjectStep` hold a DB connection across the sleep, the connection check must go red; (2) make cancel not drop the probe future, the cancel bound must go red; (3) one of your own. Revert all.

**Commit:** `test(dbt): load spike for 50 concurrent wait steps`

**Task 4b (only if Lead approves after Task 4):** compile a sensor into a `LoopUntil` with one short probe per iteration (`egret-workflow` `models/task.rs` ~:655-705, `executor/plan.rs` ~:1610-1650, `managed.rs` ~:371), keeping spec behaviour (statuses, `soft_fail`, cancel, `outputs`). Its own plan and QA, Sonnet only. Not estimated here.

---

## Task 5: Frontend

**Owner:** Frontend DS. **Needs:** Task 1 (generated client). Can run in parallel with Tasks 2-3 against `fakePipelines.ts`.

**Files:**
- `frontend/src/routes/dbt/pipelines/stepKinds.ts`: `KIND_ORDER` (Wait), labels ~:89-91 (add `location: "Storage location"`, `key: "Object key or prefix (ends with /)"`, `min_size_bytes: "Minimum size (bytes)"`, `soft_fail: "Skip the rest if this times out"`), `FIRST` ~:100, `TEMPLATE_VARS` ~:211 (`key` takes run variables, `location` does not), `stepSummary` ~:195-208 (`<location> / <key>`), `ENGINE_ISSUE_TEXT` ~:46 (texts for `location_unknown`, `location_not_permitted`, `key_invalid`, written like the neighbours).
- `frontend/src/routes/dbt/pipelines/editorModel.ts`: default params for a new `wait.object` (`interval_s: 60`, `timeout_s: 14400`), `soft_fail` toggle on the four sensors, params round-trip (an absent `soft_fail` stays absent; `false` is not written).
- The step form component under `frontend/src/components/dbt/` (find where `wait.sql` renders its form): `location` select fed by the existing storage-connections list call (read-only, `storage:read`); free text when the call is refused; the checkbox.
- Run view: a `skipped` step with `error == "wait_timed_out"` shows "Timed out, skipped"; the run summary line "N steps skipped".
- `frontend/src/routes/dbt/pipelines/fakePipelines.ts`, `stepKinds.test.ts` ~:62-64, `frontend/src/components/dbt/__tests__/PipelineStepKinds.test.tsx`, new Playwright spec next to the existing pipeline e2e.
- Do not edit `frontend/src/api/generated/**`.

**Edge cases the tests must cover:**
- Summary: with location+key; with an empty key (draft) shows the placeholder like `wait.sql` does; a key of 200 chars is truncated in the summary, full in the field; a key with `{{ ds }}` shown as typed.
- Form: `interval_s` 29 / 30 / 86401 and `interval_s` > `timeout_s` show the server's issue text; `min_size_bytes` field hidden or disabled when the key ends with `/`; clearing `soft_fail` removes the key from the saved params.
- `location` list: empty list, 403 on the list call (free text), a stored location no longer in the list (kept and flagged, not silently dropped).
- Switching a step's type to or from `wait.object` drops params that are not in the new schema (existing behaviour for other kinds; copy its test).
- Issue texts render for each new code and an unknown code still falls back to the server message.
- Unsaved-changes guard and YAML view round-trip with `soft_fail: true`.
- The four existing sensor tests pass unedited.
- Playwright: create a pipeline with `wait.object`, save, reload, see the summary; a run fixture with a soft-failed step shows "Timed out, skipped" and the summary line. Console free of errors and warnings (the repo's e2e helper asserts it, check `frontend/AGENTS.md`).
- Accessibility: the checkbox has a label; the select has a label; keyboard order.

- [ ] **Step 1:** Read `frontend/AGENTS.md`, `frontend/CLAUDE.md`, and how `wait.sql` is wired (`rg "wait.sql" frontend/src`).
- [ ] **Step 2:** Failing vitest tests, then the code.
- [ ] **Step 3:** Playwright spec; run only the pipeline specs first, then the whole suite once.
- [ ] **Step 4:** `npm run lint` (eslint), `tsc --noEmit`, `vitest run`, Playwright, all through `rtk`.
- [ ] **Step 5:** Mutations, then commit.

**Mutations:**
1. M1: `soft_fail: false` written into the saved params.
2. M2: `key` removed from `TEMPLATE_VARS` (variable picker missing) or `location` added.
3. M3: summary shows only the key.
4. M4: min-size field shown for a prefix key.
5. M5: 403 on the location list renders an empty select instead of free text.
6. M6: `skipped` + `wait_timed_out` rendered as plain "Skipped".
7. M7: new issue text missing for one code (falls to raw code).
8. Two of your own.

**Commit:** `feat(frontend): wait.object step form and soft_fail toggle`

---

## Task 6: Docs and screenshots

**Owner:** Frontend DS. **Needs:** Tasks 1-5 merged in the branch.

**Files:**
- `egret-data/docs` repo, Platform section: the pipelines page "Waiting for something" (find the page that documents `wait.sql`; if none, add under the pipeline step reference): `wait.object` params table (copy from the spec, not from memory), `soft_fail` meaning with the Airflow mapping (`S3KeySensor` → `wait.object`, `soft_fail` → `soft_fail`), the authorization rule, the time-zone and DST note on `{{ ds }}`, the limits (interval 30..86400, timeout, 60 s probe), "a skipped run is a success".
- Screenshots: the step form for `wait.object` (light and dark if the repo does both), the `soft_fail` checkbox, a run with a "Timed out, skipped" step. Use Playwright against the dev stack with fake data containing no real bucket name or endpoint; check the image for any secret before commit.
- In this repo: `docs/en/` index line if the repo lists specs.
- Project CLAUDE.md rule: tick the Docs box in the PR template.

**Edge cases:** every param in the docs table matches the schema (a test or script that diffs the docs table against `params_schema` if one exists; otherwise a manual check line in the PR); links resolve; the examples validate: paste each YAML example into the validate endpoint (or a unit test) and record that it returned no issues; screenshots have no real hostnames.

- [ ] **Step 1:** Write the page; validate the YAML examples. **Step 2:** Retake screenshots. **Step 3:** Docs build/link check as the docs repo does. **Step 4:** Commit in each repo.

**Mutations (docs):** (1) change one default in the page and see the checker or review catch it; (2) one broken link; (3) one of your own. Or state "no checker exists" in the PR and rely on QA.

**Commit:** `docs(dbt): wait.object and soft_fail`

---

## Task 7: Whole-branch checks

**Owner:** Backend DS.

- [ ] `rtk cargo fmt --check`; `clippy --workspace --all-targets -- -D warnings`; `nextest` for the workspace once (wrapper, `timeout`, one build at a time).
- [ ] Frontend: eslint, `tsc`, vitest, all Playwright specs touching pipelines.
- [ ] `openapi.json` and the generated client regenerate to **no diff**.
- [ ] `git log --oneline 2551ddca..HEAD`: Conventional Commits, trailers, no push.
- [ ] No secret, no scratch file, no real bucket name in the diff (`git diff 2551ddca --stat` and a grep for `secret`, `AKIA`, `endpoint`).
- [ ] The three old sensors' tests are unedited (`git diff 2551ddca -- '*wait*'` shows only additions there plus the `soft_fail` code).
- [ ] Report to Lead: SHAs, test counts, Task 4 verdict, remaining open questions. Remove Postgres containers and temp dirs; run `rtk gain`.

## Estimate (roadmap: BE 2 d, FE 1 d, QA 0.5 d)

Task 1: 0.5 d; Task 2: 1 d; Task 3: 0.75 d; Task 4: 0.5 d; Task 5: 0.75 d; Task 6: 0.25 d; Task 7: 0.25 d. BE ≈ 2.75 d, which is over the roadmap's 2 d because of the Task 3 skipped path in two runtimes and the Task 4 spike (the roadmap counted neither). Task 4b is not included.

## Self-review

- Every spec code and message appears in Task 1 tests.
- The spec's "Edge cases" list maps to: time zone/DST (Task 2 clock tests, Task 5/6 docs), timeout (Tasks 2, 3), cancel (Tasks 2, 3, 4), retry (Task 3 rerun-from-failed), limits (Tasks 1, 4).
- Open questions 1 to 3 need an answer before Tasks 2 and 3 start; 4 to 7 do not block.
