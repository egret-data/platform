# Pipelines step `dbt.run_operation` (R1.5 G8)

Status: design, 2026-12-15. Owner: Egret Backend. Plan: `docs/en/plans/2026-12-15-pipelines-step-run-operation.md`.
Source: `docs/en/plans/2026-12-13-r1.5-airflow-migration-plan.md` G8, and the `DbtRunOperationOperator` row.

## Problem

Airflow + Cosmos projects call `dbt run-operation <macro> --args '{...}'` for cleanups, Iceberg
maintenance and branch rebuilds. A pipeline cannot do it today: `deploy_validate::step` refuses
`run-operation` on purpose (a macro runs arbitrary SQL with the job's warehouse credentials).

## Decision

1. A new step type `dbt.run_operation` runs in the **dbt job pod**, like `dbt.run` (not an engine
   kind: `is_engine_kind` is false, no `engine_runtime` needed). The pod runs
   `dbt run-operation <macro> --args <json>`.
2. The macro must be listed in the project's `egret.yml` under `run_operations:`. The file is read
   from the base commit and is a protected path, so adding a macro goes through review and the merge
   gate. A pipeline file cannot add to the list.
3. The allowlist is checked **three times**: when a pipeline is validated/saved, when a run is
   planned (run now, schedule, backfill) and again by the runner right before the pod step starts
   (the policy may have changed since the plan). The pod checks the macro **shape**, not the list.
4. `args` is a flat object: each value is a string, an integer, a boolean, or an array of those
   (no nesting, no float, no null). It is encoded by Egret into one whitespace-free JSON argv element
   (same trick as `--vars`: `deploy_validate::vars_arg`), never through a shell, never through YAML or
   Jinja written by a person.
5. Creating or editing a file with this step needs the new permission `pipeline:run_operation`
   (like `pipeline:script`), through the Cedar/perm catalog, audited.

## Out of scope

- A `pkg.macro` namespace (v1 allows project macros by bare name only), a wildcard in the list.
- Reading macro output (`dbt run-operation` prints to the log; step `outputs` is empty).
- Engine-run dbt without a pod, `--target`, `--vars` on this step (the run's variables still go to
  `--vars` as for other dbt steps, except that `run-operation` does not take `--select`).

## Shared format (fixed before Backend and Frontend start)

Step in a pipeline file:

```yaml
- id: iceberg_maintenance
  type: dbt.run_operation
  params:
    macro: iceberg_maintenance          # required
    args:                               # optional, default {}
      retention_days: 7
      tables: [orders, customers]
      dry_run: false
      day: "{{ partition }}"            # string values may use {{ var }} templates
```

Rules (one source of truth, `egret_dbt::run_operation`; the JSON Schema in `GET .../step-types` repeats them):

| Field | Rule |
|---|---|
| `macro` | string, `^[a-z_][a-z0-9_]{0,63}$`. No `.`, no `-`, no space, no uppercase, no template. Must be in `run_operations`. |
| `args` | object, at most 32 keys, key `^[A-Za-z_][A-Za-z0-9_]{0,63}$` |
| value | string (≤ 1024 chars), integer (i64), boolean, or array (≤ 100) of those. Float, null, object, array in array are refused. |
| string value | after rendering: no `{` or `}`, no control char, (a leading `-` is fine: the value is inside JSON, never a bare argv word) |
| secret | `secret()` is refused anywhere in `macro` or `args` |
| whole `--args` | at most 16 KiB after encoding |
| other keys | none (`additionalProperties: false`); no `select`, `exclude`, `timeout_s` |

Rendered strings may use the same templates as other steps; the rendered result is checked again.

The command stored on the run step and sent to the pod is:

```text
run-operation <macro> --args <json>
```

`<json>` is compact JSON with keys sorted, every whitespace or control character written `\uXXXX`
(it stays one token for `split_whitespace` in `deploy_validate`, `process_exec` and `job.py`).
With no args the command is `run-operation <macro>` (no `--args`).

`egret.yml`:

```yaml
run_operations:
  - iceberg_maintenance
  - rebuild_branch_orders
```

Rule: at most 100 entries, each matching the macro regex, no duplicates, no empty list entry. An
invalid entry makes the whole file invalid (the last valid policy stays, existing behaviour).
Absent key = empty list = every `dbt.run_operation` is refused.

## openapi changes (exact)

- `DbtStepType` enum: add `dbt.run_operation` (after `script.container`; `DbtStepType::ALL` is 15).
- `GET .../step-types`: new entry `type: dbt.run_operation`, `kind: dbt`, `label: "dbt run-operation"`,
  `enabled: true`, `requires: ["pipeline:run_operation"]`, `params_schema` as the table above.
- `DbtProjectPolicyDoc`: new `run_operations: string[]` (default `[]`, required in responses).
- New pipeline issue code `macro_not_allowed` (validate/save, field path `params.macro`); new error
  code `macro_not_allowed` (422) from run now / backfill when the plan refuses.
- `GET .../projects/{id}/policy` stays on `dbt:cr:read` (unchanged). Every role that holds
  `dbt:develop` (`ws_editor`, `ws_admin`) also holds `dbt:cr:read` (migration 0267), so the macro
  list reaches everyone who can author; `ws_viewer` has neither and cannot author. The FE shows
  free text, without the list, when the policy call answers 403.
- Permission catalog: `pipeline:run_operation` (no new route).
- No new route. Frontend: add `dbt.run_operation` to the step palette and build the form from
  `params_schema`; read `policy.run_operations` to offer the macro list and to show
  "not in egret.yml" before saving.

## Validation (verbatim messages; `code` is `param_invalid` unless noted)

| When | Path | Message |
|---|---|---|
| macro missing / not a string | `params.macro` | `macro is required` |
| macro not matching regex | `params.macro` | `macro must be a plain macro name: lowercase letters, digits and _ (no package prefix)` |
| macro not in allowlist, code `macro_not_allowed` | `params.macro` | `macro is not listed in run_operations of egret.yml` |
| unknown key | `params.<k>` | `` `<k>` is not a parameter of `dbt.run_operation` `` |
| `args` not an object | `params.args` | `args must be an object` |
| too many keys | `params.args` | `args has at most 32 keys` |
| bad key | `params.args` | `an args name must be letters, digits and _` |
| bad value type | `params.args.<k>` | `an args value must be a string, an integer, a boolean or a list of those` |
| `{` or `}` in string | `params.args.<k>` | `an args value cannot hold { or }` |
| control char in string | `params.args.<k>` | `an args value cannot hold a control character` |
| string too long | `params.args.<k>` | `an args string is at most 1024 characters` |
| secret() | `params.macro` / `params.args.<k>` | `secret() cannot be used in a run_operation` |
| over 16 KiB | `params.args` | `args are over 16 KiB` |

Errors name the field and the rule, never the value (a value can come from `secret()`-adjacent
templates or run variables).

## Security

- **Allowlist**: `egret.yml` from the base commit only; checked at validate, plan and run time.
  A macro added by a change request is not allowed until that request is merged.
- **Injection**: `--args` is one argv element built from a typed value (never a format of the
  user's text); macro name is regex-checked in Rust (`deploy_validate::step`), in `job.py`
  (`build_args`) and in the policy parser. `--args` cannot be written by hand: a hand-written
  `run-operation` step in a job is still refused (`deploy_validate::step` keeps refusing it; the pipeline
  planner builds the command itself with `run_operation::command` and never goes through it).
- **Leaks**: logs and errors carry the macro name and arg **names**, not values. The pod log is
  dbt's own; `secret()` is refused so no secret can reach the arguments.
- **Permission**: `pipeline:run_operation` on create/edit (validate returns `permission_denied`
  info the same way as `pipeline:script`), audited as `pipeline.save`.
- **Workspace**: the policy is looked up by the run's project, which belongs to the run's workspace;
  a macro allowed in another workspace's project is not allowed here.

## When it fires

Run now, schedule, backfill (`backfill` may use it with a partition variable) and the engine path
for a pipeline that is otherwise engine-driven: the step stays a pod step (planned as for `dbt.run`).
A refused plan makes no run. A step failing in dbt (macro raises) ends the step `failed` with the
dbt exit message; `on_failure` works as for other steps.
