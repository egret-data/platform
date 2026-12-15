# Pipelines step `dbt.run_operation` Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: superpowers:subagent-driven-development or superpowers:executing-plans. Steps use `- [ ]` checkboxes.

**Goal:** `dbt.run_operation {macro, args}` runs in the dbt job pod, only for macros listed in the project's `egret.yml` `run_operations:`, with typed args, a permission and an audit trail.

**Architecture:** new `DbtStepType::DbtRunOperation` (pod kind, like `dbt.run`). Pure helper module `egret_dbt::run_operation` (macro regex, args check and encoding) is the one rule set used by the spec check, the planner, `deploy_validate`, the policy parser. The pod (`dbt-image/egret_dbt_server/job.py`) checks the shape again. The allowlist comes from `DbtProjectPolicyDoc.run_operations`, read from the DB policy (loaded from the base commit).

**Tech Stack:** Rust (egret-dbt, egret-dbt-api, egret-core rbac, egret-perm-ir), Python pod server (pytest), openapi.json, orval client (FE task).

**Spec:** `docs/en/specs/2026-12-15-pipelines-step-run-operation-design.md` (shared format, messages, openapi). Branch `feat/pipelines-step-run-operation` on top of `fix/pipelines-step-http-runtime-perm-top`.

## Global Constraints

- No push, no PR, no closing issues. Conventional Commits, one commit per task. Never commit a secret.
- Rust builds: `CARGO_BUILD_JOBS=8 systemd-run --user --scope -p MemoryMax=14G -p MemoryHigh=12G -- rtk cargo ...`; one Rust build at a time (`pgrep -a rustc` first).
- Own Postgres container for tests, removed at the end (`docker rm -vf`); remove temp `target` dirs.
- Every task is TDD: write the failing test first, see it fail for the right reason, then code. Every task has negative tests and at least one test at the **caller layer** (API / runner / pod), not only the helper.
- Every task: at least the listed mutations plus 2 of your own; each mutation must make a test fail; report each. Restore files and check `git status` after each.
- Before done per task: `cargo fmt`, `cargo clippy -D warnings`, `cargo nextest` for the changed crates (`justfile`), `pytest dbt-image/tests` for pod changes.
- Migration number: next free after `ls migrations` at the start of T6 (0296 is `pipeline_script_permission`, pools use 0295); check for collision with other open branches.

## Review Focus (QA)

Macro outside the allowlist at validate / plan / run; names with `.`, `-`, spaces, unicode, `\n`; nested/huge args; `{{`/`{%` in args; values in logs/errors; permission; workspace mix-up.

### Task 1: Shared rules module `run_operation`

**Owner:** Backend. **Files:** create `crates/egret-dbt/src/run_operation.rs`; `crates/egret-dbt/src/lib.rs` (mod).

API: `macro_ok(&str) -> bool`; `check_args(&Value) -> Result<(), (String /*path suffix*/, String /*message*/)>` (messages verbatim from the spec); `encode_args(&Map) -> Result<String>` (sorted keys, `\uXXXX` for whitespace/control, ≤16 KiB); `command(macro, args) -> Result<String>`.

- [ ] Tests first (unit): macro table (accepts `a`, `_x`, `iceberg_maintenance`, 64 chars; refuses `` , `A`, `1a`, `a.b`, `a-b`, `a b`, `é`, `a\n`, 65 chars, `{{x}}`); args table (string/int/bool/array ok; float, null, nested object, nested array, 33 keys, bad key, 101-element array, 1025-char string, `{`, `}`, `\n`, `\0` refused); encoding has no whitespace for tab/newline/space/U+2028; round-trip through `serde_json` equals input; deterministic key order.
- Edge cases: empty args, empty array, i64 min/max, u64 over i64, `-0`, strings that look like YAML (`yes`, `null`, `1e3`, `: `, `# x`, `&a`, `*a`, `!tag`, `---`) are kept as JSON strings.
- Mutations (≥4): regex allows `.`; allows uppercase; limit 32 keys → 33; skip nested-array check; skip `{`/`}` check; encode without escaping `\t`; do not sort keys; allow float.
- Done when: all tests pass; the YAML-looking strings round-trip through `serde_norway` parse of the encoded JSON as the same strings (proves dbt reads them as strings).

### Task 2: Step type, planner, `deploy_validate`, step-types schema

**Owner:** Backend. **Files:** `crates/egret-dbt-api/src/pipeline.rs` (`DbtStepType::DbtRunOperation` = `dbt.run_operation`, `ALL` = 15, `kind()` = Dbt, `is_engine_kind` false, `timeout_bounds` none); `crates/egret-dbt/src/pipeline_run.rs` (`command_of`, `render_params`: render string args, never `macro`; `plan_with`: build the command through `run_operation::command`, skip `select`/`exclude`/`full_refresh` for it); `crates/egret-dbt/src/deploy_validate.rs` (`step_with_run_operation`; `step` still refuses a hand-written `run-operation`, keep the existing test); `crates/egret-dbt/src/pipeline_spec.rs` (`check_kind_params`, `check_templates`: secret refusal, unknown keys; `step_types()` entry and schema); `crates/egret-dbt/src/flow_export.rs` (the type name stays in the exported flow; no executor change); `openapi.json` (regenerate).

- [ ] Tests first: `pipeline_spec` table for every row of the spec's Validation table (path, code, message); `plan_with` renders `{{ partition }}` into a string arg and the command equals `run-operation m --args {"day":"2026-12-01"}`; the planned step is NOT in the engine path (`available`/`is_engine_kind`); `step("run-operation x")` still refused; `step_types()` lists the type with `requires` `["pipeline:run_operation"]` and the schema's `additionalProperties:false`.
- Caller-layer: `tests/pipeline_run_now.rs` run now with a rendered arg stores the command on the run step; a rendered value with `}` makes `422 param_invalid` and no run row.
- Edge cases: macro given as template `{{ x }}` refused; arg value rendering to a string with newline; `args` absent; `args: {}`; run `full_refresh`/`select_override` set (backfill) does not add flags.
- Mutations (≥4): `command_of` returns `run` for the new type; skip `check_args` in plan; render `macro` as a template; skip `secret()` refusal; `step` accepts `run-operation`; `ALL` forgets the type (test `from_name`); `is_engine_kind` true.
- Done when: `egret-dbt` and `egret-dbt-api` tests pass; `cargo run -q -p egret-bin -- openapi` diff is only the enum + step-types if documented; `every_documented_operation_is_mounted` passes.

### Task 3: Pod server (`job.py`) and process executor

**Owner:** Backend. **Files:** `dbt-image/egret_dbt_server/job.py` (`COMMANDS` stays; new `RUN_OPERATION`, `_MACRO` regex, `args_value`), `dbt-image/tests/test_job.py`, `crates/egret-dbt/src/process_exec.rs` (command words pass unchanged; add a test), `crates/egret-dbt/src/job_runner.rs` doc line.

- [ ] Tests first (pytest): `build_args("run-operation m --args {...}")` returns `["run-operation","m","--args","{...}"]`; refuses: macro `a.b`, `A`, empty, `-x`, `--args` twice, `--args` with whitespace, nested object, float, key `1a`, `--select x` with it, `--vars`, `--profiles-dir`, `--target`, arg string with `{`; `run-operation` with `--args` missing value.
- Caller-layer (Rust): `process_exec` test runs a fake program that echoes argv: macro and the one JSON token arrive as separate argv elements, followed by the profile flags last (a later `--profiles-dir` cannot be overridden by args).
- Mutations (≥4): drop the macro regex in `job.py`; accept two `--args`; skip the whitespace check; skip the type check of values; allow `--select`.
- Done when: `pytest dbt-image/tests` and `cargo nextest -p egret-dbt process_exec` pass.

### Task 4: `egret.yml` `run_operations` (policy)

**Owner:** Backend. **Files:** `crates/egret-dbt-api/src/review.rs` (`DbtProjectPolicyDoc.run_operations: Vec<String>`, `#[serde(default)]`), `crates/egret-dbt/src/policy.rs` (`RawDoc.run_operations`, validation, `default_policy`, `apply_floor` keeps it), `crates/egret-dbt/src/gate_ops.rs` (`policy_state` loads it; old rows without the key load as empty), `openapi.json`.

- [ ] Tests first: parse accepts a list; refuses `a.b`, uppercase, duplicate, 101 entries, non-string, empty string, a mapping; absent = `[]`; an old stored doc without the key still deserialises (caller layer: `policy_state` on a DB row written before); a policy file with errors keeps the previous list (existing behaviour, assert it for this key).
- Caller-layer (`tests/merge_gate.rs`): a change request that adds a macro to `egret.yml` does not make the macro allowed until merged and the policy is refreshed from the base; `egret.yml` stays a protected path so the CR needs the project owner.
- Mutations (≥4): do not validate the regex; allow duplicates; read the list from the head instead of the base (test fails at the CR step); drop `#[serde(default)]`; `apply_floor` clears the list.
- Done when: egret-dbt policy and merge_gate tests pass; openapi diff is the one field.

### Task 5: Allowlist checks (validate, plan, runner)

**Owner:** Backend. **Files:** `crates/egret-dbt/src/pipeline_spec.rs` (`check_allowlist(spec, &[String]) -> Vec<DbtPipelineIssue>`, code `macro_not_allowed`), `pipeline_api.rs` (validate + save/update call it with `policy_state`), `pipeline_store.rs` (read-time warnings with the policy of the pinned release), `pipeline_run.rs`/`pipeline_api.rs` run now, scheduler and `backfill_store.rs` (plan refuses with `DbtHttpError::MacroNotAllowed`, 422 `macro_not_allowed`), `error.rs`, `job_runner.rs` (before `run_step` of a `run-operation` command: reload the project's policy; not allowed → the step fails `macro_not_allowed` without starting the pod command), `openapi.json`.

- [ ] Tests first: validate endpoint: listed macro valid; unlisted → issue `macro_not_allowed` at `params.macro`; empty list refuses all; allowlist of another project/workspace does not help; save refuses likewise; run now with an unlisted macro → 422 and no run; a macro removed from `egret.yml` after the run was planned → runner fails the step with `macro_not_allowed` (and later steps follow `on_failure`); backfill refuses at plan.
- Edge cases: case (`Iceberg_Maintenance` ≠ listed), trailing space, same macro listed twice in steps, two projects with different lists, policy with errors (last valid list in force), run created by a schedule.
- Logs/errors: assert the error body and the run log do not hold any arg value (use a sentinel value `SENTINEL-do-not-log`).
- Mutations (≥4): skip the check in validate; skip it in plan; skip it in the runner; compare case-insensitively; use the workspace's other project policy; log the args in the failure message; swallow policy read error as "allowed".
- Done when: tests pass for the three layers; the runner test uses a fake executor that records whether `run_step` was called.

### Task 6: Permission `pipeline:run_operation`

**Owner:** Backend. **Files:** new migration `migrations/NNNN_pipeline_run_operation_permission.sql` (copy `0296_pipeline_script_permission.sql`: same roles), `crates/egret-core/src/rbac.rs`, `crates/egret-perm-ir/src/egret_object.rs`, `crates/egret-dbt/src/lib.rs` (`DBT_PIPELINE_RUN_OPERATION`), `crates/egret-dbt/src/step_exec.rs`/`pipeline_spec.rs` (`requires`, validate/save check, audit), `crates/egret-controlplane/tests/catalog_drift.rs`, `openapi.json` if the catalog is exposed.

- [ ] Tests first: a role without the permission: validate/save of a file with the step → `permission_denied` (same shape as `pipeline:script`); with it → valid; run now by a user without it still runs a file saved by one with it (the permission is on authoring, as for script); audit event holds the macro name, not args; catalog drift test updated; migration is idempotent and grants only the roles the script migration grants.
- Mutations (≥4): skip the check in save; skip it in validate; grant the permission to every role in the migration; audit holds the args; wrong action string in `requires`.
- Done when: `egret-core`, `egret-perm-ir`, `egret-controlplane` catalog tests and egret-dbt authz tests pass.

### Task 7: Conformance example `example_cosmos_cleanup_dag`

**Owner:** Backend. **Files:** `tests/conformance/projects/example_cosmos_cleanup_dag/` (same layout as `basic_cosmos_dag`: project, scenario, golden placeholder), `tests/conformance/lib/tests/` fixture test.

- [ ] Tests first: the harness fixture test finds the project; the pipeline file validates through `egret_dbt::pipeline_spec` in a Rust test (project `egret.yml` lists the macro, step uses `args: {retention_days: 7}`).
- Note: the harness is a skeleton (exit 3 `not provisioned`); no golden Airflow run is added.
- Mutations (≥2): remove the macro from `egret.yml` → the validate test fails; change an arg to a nested object → fails.
- Done when: `make -C tests/conformance test` passes and the pipeline validates.

### Task 8: Frontend form (hand to Egret Frontend DS)

**Owner:** Frontend. Not started by Backend. After T2 and T4 regenerate the client (`npm run gen:api`).

- Step palette entry "dbt run-operation"; form from `params_schema`: macro select fed by `policy.run_operations` (free text allowed, with an inline "not in egret.yml" warning); args editor as key/value rows with type (string / integer / boolean / list), no nested objects; show the validation messages of the spec verbatim from the validate response; hide the step for users without `pipeline:run_operation`.
- Tests: component tests for each row type, the not-allowed warning, the disabled state without permission; Playwright e2e optional.
- Done when: `npm run typecheck`, `npm test`, `gen:api` digest in sync.

### Task 9: Docs (hand to Egret Docs / Frontend DS)

**Owner:** docs bot. Repo `egret-data/docs`, `platform/explore/dbt-studio/pipelines.md`: step type, params, `egret.yml run_operations`, the permission, error codes `macro_not_allowed`, limits table, security notes. Hand-edit only the relevant lines of the API reference (the generator produces unrelated drift).

### Task 10: QA security review

**Owner:** Egret QA. Review focus above; checks the three allowlist layers with a direct call to each (not through the happy path) and reads the final diff for any place a value is logged.

## Final report (Backend)

SHA of each task commit, fmt/clippy/nextest output, edge cases, mutation table, tasks left to FE DS and docs, `rtk gain`.
