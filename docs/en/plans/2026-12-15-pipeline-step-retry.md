# Pipeline step retry (G4, PR 11a) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A pipeline file can set `retry` on a step, or once for the whole pipeline. A failed step then waits and runs again through the workflow engine's own per-task retry.

**Architecture:**
- Two new optional fields carry the policy: `retry` on `DbtPipelineSpec` and on `DbtPipelineStepDto`. `check` validates them.
- `flow_steps` resolves each step's effective policy into `PipelineFlowStep.retry`. `pipeline_source_engine` writes it as a Kestra-style `retry:` block on that step's `RunStep` task.
- Nothing new runs at execution time. The engine already retries tasks, and `RunStep` already passes `attempt` through.

**Tech Stack:** Rust (serde, utoipa, sqlx tests), React/TS (vitest, Testing Library), orval.

**Spec:** `docs/en/specs/2026-12-15-pipeline-step-retry-design.md`

## Global Constraints

- **Bounds and defaults:**
  - `attempts` is 0..=5 and counts retries after the first try.
  - `delay_s` is 1..=3600, default 60.
  - `backoff` is `constant` | `exponential`, default `constant`.
  - `max_delay_s` is `delay_s`..=86400, required with `exponential` and refused with `constant`.
- Validation uses one code, `retry_invalid`, exported as `code::RETRY_INVALID = "retry_invalid"`. Paths are `retry.<key>` and `steps[i].retry.<key>`. Messages are copied verbatim from the spec's Validation table.
- A step's own `retry` replaces the pipeline's whole. `attempts: 0` means no retry.
- Engine YAML:
  - `maxAttempts` = `attempts + 1`;
  - `interval: PT{delay_s}S`;
  - exponential also writes `maxInterval: PT{max_delay_s}S` and `delayFactor: 2.0`.
- `DbtPipelineRetry` uses `#[serde(deny_unknown_fields)]`.
- Not in this PR:
  - no `dbt retry`;
  - no backfill override;
  - no new migration or route;
  - nothing in `dbt-image/`, `argv.rs` or `deploy_validate.rs`.
- Conventional Commits. No push, no PR, no issue closing (Lead does those).
- Build and test commands:
  - wrap heavy commands as `systemd-run --user --scope -p MemoryMax=14G -p MemoryHigh=12G -- …`;
  - set `CARGO_BUILD_JOBS=8`;
  - only one bot builds Rust at a time (`pgrep -a rustc`);
  - DB tests need `export DATABASE_URL=postgres://egret:<pw>@localhost:55432/egret_test (container `lead-pg`)`.

## Review Focus

1. **A step with `retry: { attempts: 0 }` under a pipeline default:** the step must not retry, and the YAML has no `retry:` on it. Test in Task 2.
2. **`on_failure: continue` together with retry:** the step retries first, and only then does `allowFailure` let the chain go on. Test in Task 2, end-to-end.
3. **A file printed back from the editor (`strip_defaults` / `to_yaml`):** `retry` keeps the keys the user wrote and does not spell out defaults the user did not write. Test in Task 1 (round trip).
4. **The form clearing "Retries":** the step's `retry` key is removed so the pipeline default applies again. It must not save `attempts: null` or `0`. Test in Task 3.
5. **YAML with `max_delay_s` but no `backoff`:** this is constant backoff, so it is refused, not silently ignored. Test in Task 1.

---

### Task 1: Retry types and validation

**Files:**
- Modify: `crates/egret-dbt-api/src/pipeline.rs`: the `code` module (near `PARAM_INVALID`, ~:65), `DbtPipelineStepDto` (~:446) and `DbtPipelineSpec` (~:504).
- Modify: `crates/egret-dbt/src/pipeline_spec.rs`: `check` (~:439), plus a new `fn check_retry`.
- Test: `crates/egret-dbt/src/pipeline_spec.rs` `mod tests` (~:977), using the existing helpers `good()`, `step()` and `codes_of()`.

**Interfaces:**
- Produces, in `egret_dbt_api::pipeline`:
  ```rust
  #[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, ToSchema)]
  #[serde(rename_all = "snake_case")]
  pub enum DbtRetryBackoff { #[default] Constant, Exponential }

  #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
  #[serde(deny_unknown_fields)]
  pub struct DbtPipelineRetry {
      pub attempts: u8,
      #[serde(default = "default_retry_delay_s")] pub delay_s: u32,        // 60
      #[serde(default)] pub backoff: DbtRetryBackoff,
      #[serde(default, skip_serializing_if = "Option::is_none")] pub max_delay_s: Option<u32>,
  }
  // on DbtPipelineSpec and DbtPipelineStepDto:
  #[serde(default, skip_serializing_if = "Option::is_none")] pub retry: Option<DbtPipelineRetry>,
  pub const RETRY_INVALID: &str = "retry_invalid"; // in `code`
  ```
  Doc comments copy the spec's key table. They become the openapi descriptions.
- Fix every struct literal of `DbtPipelineSpec` and `DbtPipelineStepDto` in the workspace (`retry: None`). Find them with `codegraph callers` or `rg "DbtPipelineStepDto \{"`. Do not use `..Default::default()` unless the type already derives `Default`.

- [ ] **Step 1: Write the failing tests** in `pipeline_spec.rs` `mod tests`:
  - `retry_in_bounds_passes`: a step with `attempts 3, delay_s 30, exponential, max_delay_s 600` and a pipeline with `attempts 2`. Assert `check(..).errors` is empty.
  - `retry_out_of_bounds_is_refused`: a table of cases.
    - `attempts 6` gives `steps[0].retry.attempts`.
    - `delay_s 0` and `delay_s 3601` give `steps[0].retry.delay_s`.
    - `exponential` without `max_delay_s` gives `steps[0].retry.max_delay_s`.
    - `constant` with `max_delay_s 100` gives `steps[0].retry.max_delay_s` (Review Focus 5).
    - `exponential, delay_s 60, max_delay_s 30` gives `steps[0].retry.max_delay_s`.
    - `exponential, max_delay_s 86401` gives `steps[0].retry.max_delay_s`.
    - The same `attempts 6` on the pipeline gives `retry.attempts`.
    - Each case asserts exactly one error with code `retry_invalid` and that path.
  - `retry_unknown_key_is_a_parse_error`: `parse_yaml` of a step with `retry: { attempts: 1, tries: 2 }` returns an error whose text contains `tries`. (`parse_yaml`, pipeline_spec.rs:91).
  - `retry_round_trips_through_yaml` (Review Focus 3): a spec with step `retry: { attempts: 2 }`, printed with `to_yaml` and read back with `parse_yaml`.
    - Assert the result equals the original.
    - Assert the printed text contains `attempts: 2` and does not contain `backoff`. A defaulted `backoff: constant` is not printed, so extend `strip_defaults` with `(k == "backoff" && val.as_str() == Some("constant"))`.
    - `delay_s: 60` may print. State in the test comment what you chose.

- [ ] **Step 2: Run, expect FAIL** (does not compile: no `retry` field)
  `rtk cargo nextest run -p egret-dbt --lib pipeline_spec::tests::retry`

- [ ] **Step 3: Implement**
  - Add the types above and the `retry` fields.
  - Add `fn check_retry(r: &DbtPipelineRetry, at: &str, errors: &mut Vec<..>)`, where `at` is `"retry"` or `"steps[i].retry"`, so the path is `{at}.{key}`.
  - Call it from `check` for `spec.retry` and for each step.
  - Messages come verbatim from the spec. Report one error per field, in the order attempts → delay_s → max_delay_s.

- [ ] **Step 4: Run, expect PASS**
  `rtk cargo nextest run -p egret-dbt --lib pipeline_spec` (the whole module: existing tests stay green).

- [ ] **Step 5: Mutation check.** Remove the `max_delay_s` with `constant` branch and confirm `retry_out_of_bounds_is_refused` goes red. Restore the branch.

- [ ] **Step 6: Commit** `feat(dbt): retry policy on pipeline steps and pipeline default (G4)`

### Task 2: Compile the policy to the engine flow

**Files:**
- Modify: `crates/egret-dbt-api/src/ports.rs`: `PipelineFlowStep` (~:103). Remove the `TODO(PR 3, G16): retry` line.
- Modify: `crates/egret-dbt/src/pipeline_flows.rs`: `flow_steps` (~:51).
- Modify: `crates/egret-workflow/src/managed.rs`: `pipeline_source_engine` (~:377). Remove the retry TODO there.
- Test: `crates/egret-workflow/tests/engine_runtime_flow.rs`; and `crates/egret-dbt/src/pipeline_flows.rs` tests (create `#[cfg(test)] mod tests` if none).

**Interfaces:**
- Consumes `DbtPipelineRetry` and `DbtRetryBackoff` (Task 1).
- Produces, in `egret_dbt_api::ports`:
  ```rust
  #[derive(Debug, Clone, PartialEq, Eq)]
  pub struct PipelineFlowRetry {
      /// Total tries, the engine's `maxAttempts`: `attempts + 1`, always >= 2.
      pub max_attempts: u32,
      pub delay_s: u32,
      /// `Some(max_delay_s)` for exponential backoff (factor 2.0), `None` for constant.
      pub exponential_max_s: Option<u32>,
  }
  // on PipelineFlowStep:
  pub retry: Option<PipelineFlowRetry>,
  ```
- In `pipeline_flows.rs`: `fn effective_retry(spec: &DbtPipelineSpec, step: &DbtPipelineStepDto) -> Option<PipelineFlowRetry>`. It takes the step's `retry`, else the spec's. `attempts == 0` gives `None`.

- [ ] **Step 1: Write the failing tests**
  - In `pipeline_flows.rs`, `effective_retry_prefers_the_step_and_zero_means_none`:
    - the pipeline has `attempts 2, delay_s 60` and step `a` has none, so `a` gets `max_attempts 3, delay_s 60, exponential_max_s None`;
    - step `b` has `attempts 0`, so it gets `None` (Review Focus 1);
    - step `c` has `attempts 1, exponential, delay_s 10, max_delay_s 100`, so it gets `max_attempts 2, delay_s 10, exponential_max_s Some(100)`;
    - with no pipeline retry and no step retry, the result is `None`.
  - In `engine_runtime_flow.rs`, `the_flow_writes_retry_only_on_steps_that_have_one` (sync, next to `the_flow_compiles_to_the_engine_only_when_the_switch_is_on`):
    - Build `spec(..)` with two steps, where step 0 has `retry: Some(PipelineFlowRetry{max_attempts:3, delay_s:60, exponential_max_s:Some(600)})` and step 1 has `None`.
    - Assert the YAML parses with the engine's flow model.
    - Assert step 0's task has `retry` = `Retry::Exponential` with `common.max_attempts == Some(3)`, `interval` PT60S, `max_interval` PT600S and `delay_factor == Some(2.0)`.
    - Assert step 1's task has no `retry`.
    - If the flow model is hard to reach from the test, assert on YAML text instead: step 0 has `maxAttempts: 3`, `interval: PT60S`, `maxInterval: PT600S` and `delayFactor: 2.0`, and step 1's block has no `retry:`.
  - In `engine_runtime_flow.rs`, `a_failed_attempt_is_retried_and_the_run_succeeds` (async, `#[sqlx::test(migrations = "../../migrations")]`):
    - Extend `Fake` with `flaky: Mutex<HashMap<String, u32>>`, meaning "step id → fail while `req.attempt <= n`".
    - Step `a` has `flaky = 1` and `retry {max_attempts 2, delay_s 1, exponential_max_s None}`.
    - Tick with a short sleep (the pattern of `a_steps_timeout_…`) until the execution ends.
    - Assert `calls` holds `a` twice, then `b`.
    - Assert the attempts seen by the fake for `a` are `[1, 2]`.
    - Assert the execution ends `SUCCESS` and `FinishRun` got a success end.
  - In `engine_runtime_flow.rs`, `retry_runs_out_then_continue_on_failure_goes_on` (Review Focus 2):
    - Step `a` always fails, with `retry max_attempts 2, delay_s 1` and `continue_on_failure: true`.
    - Assert `a` is called twice, then `b` runs.

- [ ] **Step 2: Run, expect FAIL**
  - `rtk cargo nextest run -p egret-dbt --lib pipeline_flows`
  - `rtk cargo nextest run -p egret-workflow --test engine_runtime_flow`

- [ ] **Step 3: Implement**
  - Add `PipelineFlowRetry` and the field, and fill `retry: None` wherever a `PipelineFlowStep` literal exists.
  - `flow_steps` sets `retry: effective_retry(spec, s)`.
  - `pipeline_source_engine` writes the block from the spec's "Compile to the engine" section after the `timeout` line and before `allowFailure`, indented like `timeout:` (10 spaces). Constant writes `type: constant`, `interval` and `maxAttempts`. Exponential adds `maxInterval` and `delayFactor: 2.0`.

- [ ] **Step 4: Run, expect PASS** (same two commands), plus `rtk cargo nextest run -p egret-workflow --test pipeline_managed` (unchanged behaviour).

- [ ] **Step 5: Mutation check.**
  - Write `maxAttempts: {attempts}` without the `+1`. `a_failed_attempt_is_retried_and_the_run_succeeds` must go red.
  - Make `effective_retry` ignore `attempts == 0`. `effective_retry_prefers_the_step_and_zero_means_none` must go red.
  - Restore both.

- [ ] **Step 6: Commit** `feat(dbt): compile step retry to the engine's per-task retry (G4)`

### Task 3: openapi, client and the step form

**Files:**
- Regenerate: `openapi.json`, with `cargo run -q -p egret-bin --bin egret -- openapi > openapi.json` from the repo root. The check is `committed_openapi_json_is_current` in `crates/egret-server/src/lib.rs`.
- Regenerate: `frontend/src/api/generated/**`, with `cd frontend && npm run gen:api` (never bare `orval`).
- Modify: `frontend/src/routes/dbt/pipelines/PipelineEditorPage.tsx`: `StepForm` (~:439). Add a Retry group shown for every step type.
- Modify: `frontend/src/routes/dbt/pipelines/editorModel.ts`: a new `setStepRetry(step, retry | undefined)` next to `setStep` and `setParam`.
- Test: `frontend/src/components/dbt/__tests__/PipelineEditor.test.tsx`.

**Interfaces:**
- Consumes the generated `DbtPipelineRetry` and `DbtRetryBackoff` from `frontend/src/api/generated/model`.
- Produces `setStepRetry(step: DbtPipelineStepDto, retry: DbtPipelineRetry | undefined): DbtPipelineStepDto`. `undefined` deletes the key; it does not set `null`.

- [ ] **Step 1: Write the failing tests** in `PipelineEditor.test.tsx`, following the file's existing render helpers:
  - `sets a retry on a step`:
    - type `3` in "Retries" and `30` in "Wait (seconds)", tick "Grow wait", and type `600` in "Longest wait (seconds)";
    - assert the YAML tab (or the saved spec the test already inspects) has `retry: {attempts: 3, delay_s: 30, backoff: exponential, max_delay_s: 600}` on that step.
  - `clearing Retries removes the step retry` (Review Focus 4):
    - start from a step with `retry: {attempts: 2}`, clear "Retries";
    - assert the step has no `retry` key at all: not `null`, not `attempts: 0`.
  - `longest wait shows only when Grow wait is ticked`: assert "Longest wait (seconds)" is absent until "Grow wait" is ticked.
  - `server retry errors show on the field`: the validate response returns `{path: "steps[0].retry.attempts", code: "retry_invalid", message: "…"}`, and the message shows under "Retries". Use the editor's existing problem/badge source; do not add a second one.

- [ ] **Step 2: Run, expect FAIL**
  `cd frontend && npx vitest run src/components/dbt/__tests__/PipelineEditor.test.tsx`

- [ ] **Step 3: Implement.**
  - Regenerate openapi.json and the client first.
  - Labels are exactly "Retry" (group), "Retries", "Wait (seconds)", "Grow wait" and "Longest wait (seconds)".
  - Inputs are `type="number"` with min and max from Global Constraints.
  - When "Retries" is empty, call `setStepRetry(step, undefined)`.

- [ ] **Step 4: Run, expect PASS.** Then run:
  - `cd frontend && npx tsc --noEmit && npm run lint`;
  - `npx vitest run src/components/dbt` (wrapped in systemd-run);
  - `rtk cargo nextest run -p egret-server committed_openapi_json_is_current`.

- [ ] **Step 5: Mutation check.** Make `setStepRetry(step, undefined)` set `retry: null`; `clearing Retries removes the step retry` must go red. Restore it.

- [ ] **Step 6: Commit** `feat(dbt): retry fields in the pipeline step form (G4)`

### Task 4: Whole-branch checks and docs

**Files:**
- In egret-data/docs, on a new branch `docs/pipeline-step-retry` from `origin/main`:
  - modify `platform/explore/dbt-studio/pipelines.md`;
  - add `static/img/platform/dbt-studio/pipeline-step-retry-light.png`.

- [ ] **Step 1:** run `rtk cargo fmt --all -- --check`, then `rtk cargo clippy -p egret-dbt-api -p egret-dbt -p egret-workflow -p egret-server --all-targets -- -D warnings`. Expect 0 warnings.
- [ ] **Step 2:** run `rtk cargo nextest run -p egret-dbt-api -p egret-dbt -p egret-workflow`, wrapped in systemd-run. Expect all to pass, and report the count.
- [ ] **Step 3:** write the docs section "Retry a step", with content as listed in the spec's Docs section.
  - The screenshot is of the step form with the Retry group filled in (light theme), taken from `just serve` or the Playwright pattern the repo already uses for docs screenshots.
  - Link the page to the existing "Run detail" text about "Attempt N".
- [ ] **Step 4:** commit in docs: `docs(pipelines): retry a step (G4)`.
- [ ] **Step 5:** report to Lead:
  - every SHA (platform and docs);
  - the output lines of Steps 1–2 and the vitest summary;
  - each mutation and its result;
  - anything not run, stated plainly;
  - `rtk gain`.
