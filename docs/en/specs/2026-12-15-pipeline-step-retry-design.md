# Pipeline step retry (R1.5 G4, PR 11a) — design

Status: approved by Lead, 2026-12-15. Plan: `docs/en/plans/2026-12-15-pipeline-step-retry.md`.
Parent: `docs/en/plans/2026-12-13-r1.5-airflow-migration-plan.md`, G4 and PR 11.

## Why

In Airflow, people set `retries` and `retry_delay` on a task. A network blip or a busy warehouse
fails the task, it waits and runs again, and nobody gets paged. Egret pipelines have nothing like
it today: a failed step fails the run. To move a DAG over, people need the same setting on a step.

## Decisions (brainstorm, 2026-12-15)

| Question | Options | Chosen | Why |
|---|---|---|---|
| Where retry lives | inside `params` / a step field | **step field `retry`**, next to `on_failure` | It applies to every step type. `params` is checked per type and refuses unknown keys. |
| Pipeline-wide default | none / `retry` on the pipeline | **`retry` on the pipeline**, a step's own `retry` replaces it whole | One line covers a 20-step DAG. Replacing the whole policy, not merging fields, is simple to explain. |
| Duration format | ISO text / seconds | **seconds** (`delay_s`, `max_delay_s`) | Same as `timeout_s`, the only duration in the file today. |
| How a dbt step reruns | whole step command / `dbt retry` | **whole step command** in PR 11a. `dbt retry` moves to PR 11b. | `dbt retry` needs a new command in the dbt image allowlist, `argv.rs` and `deploy_validate.rs`, plus per-step `run_results.json` when steps run in parallel. That is gate work for a Sonnet bot. Rerunning the whole step is already correct: dbt models are idempotent. |
| Backfills default to 0 retries | now / later | **later** (follow-up issue) | The engine flow is one static flow per pipeline and environment, shared by every run. A per-run override needs engine support. Backfill runs use the same policy for now. |
| How it runs | our own loop / engine `retry:` | **engine `retry:`** on each `RunStep` task | The engine already has Kestra-style retry, tested on `Dag` children. RunStep already passes `attempt`, and `job_run_steps.attempt` already stores it. |

## The file

```yaml
retry:                 # pipeline default, optional
  attempts: 2
  delay_s: 60
steps:
  - id: build
    type: dbt.build
    retry:             # replaces the pipeline default for this step
      attempts: 3
      delay_s: 30
      backoff: exponential
      max_delay_s: 600
  - id: notify_team
    type: notify
    retry: { attempts: 0 }   # this step never retries
```

| Key | Type | Default | Bounds | Meaning |
|---|---|---|---|---|
| `attempts` | integer | (required) | 0..=5 | Retries **after** the first try. 0 means no retry. |
| `delay_s` | integer | 60 | 1..=3600 | Wait before the first retry. |
| `backoff` | `constant` \| `exponential` | `constant` | – | `exponential` doubles the wait each time. |
| `max_delay_s` | integer | none | `delay_s`..=86400 | Cap on the wait. Only with `exponential`, where it is required. |

Unknown keys inside `retry` are refused.

## Validation (`check`)

One new code, `retry_invalid`. Paths are `retry.<key>` for the pipeline and `steps[i].retry.<key>`
for a step. Examples:

| Input | Code | Path | Message |
|---|---|---|---|
| `attempts: 6` | `retry_invalid` | `steps[0].retry.attempts` | `` `attempts` is 0 to 5 (retries after the first try) `` |
| `delay_s: 0` | `retry_invalid` | `steps[0].retry.delay_s` | `` `delay_s` is 1 to 3600 seconds `` |
| `backoff: exponential` without `max_delay_s` | `retry_invalid` | `steps[0].retry.max_delay_s` | `` `exponential` needs `max_delay_s` `` |
| `max_delay_s` with `constant` | `retry_invalid` | `steps[0].retry.max_delay_s` | `` `max_delay_s` only goes with `backoff: exponential` `` |
| `max_delay_s` < `delay_s` | `retry_invalid` | `steps[0].retry.max_delay_s` | `` `max_delay_s` is at least `delay_s` and at most 86400 `` |
| `retry: { attempts: 1, tries: 2 }` | parse error (unknown field) | – | from serde `deny_unknown_fields` |

## API (openapi)

- New schema `DbtPipelineRetry`:
  - `attempts: integer (uint8)`;
  - `delay_s: integer (uint32), default 60`;
  - `backoff: DbtRetryBackoff`, default `constant`;
  - `max_delay_s: integer (uint32), nullable`.
- New enum `DbtRetryBackoff`: `constant` | `exponential`.
- `DbtPipelineSpec.retry` and `DbtPipelineStepDto.retry`, both `DbtPipelineRetry`, optional (nullable).
- No new route. `DbtRunStepDto.attempts` already exists and Run detail already shows "Attempt N"
  when N > 1.

## Compile to the engine

`flow_steps` resolves each step's policy: the step's `retry`, else the pipeline's `retry`, else
none. A policy with `attempts: 0` is the same as none. The flow YAML then gets, on that step's
`RunStep` task:

```yaml
          retry:
            type: constant            # or exponential
            interval: PT60S           # delay_s
            maxAttempts: 3            # attempts + 1: the engine counts the first try
            # exponential only:
            maxInterval: PT600S       # max_delay_s
            delayFactor: 2.0
```

`allowFailure: true` (`on_failure: continue`) still applies after the last attempt fails.

## UI

The step form in the pipeline editor gets a "Retry" group for every step type:
- **Retries** (0–5, empty means "use the pipeline default"), **Wait (seconds)**;
- **Grow wait**, a checkbox that sets `backoff: exponential`; when ticked, **Longest wait (seconds)**.

The pipeline-level default is set in YAML only, like `on_overlap`. The docs say so.

## Docs (egret-data/docs)

`platform/explore/dbt-studio/pipelines.md` gets a new "Retry a step" section with:
- the YAML example and the key table above;
- that retries need the environment's engine runtime switch on, and are ignored on the old runner;
- that a dbt step reruns its whole command;
- a screenshot of the Retry group in the step form.

## Out of scope (follow-ups)

- PR 11b: dbt steps retry with `dbt retry`, so only failed and skipped nodes rerun.
- Backfills default to 0 retries.
- A warning in the editor when the environment's engine runtime is off.
