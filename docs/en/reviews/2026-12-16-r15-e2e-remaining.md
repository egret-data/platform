# R1.5 e2e (remaining steps) and review of #1232 / #1228 — 2026-12-16

Stack: `main` ff2720659 (image built from a tree identical to batch `13b7e0615`), docker compose project
`egret-qa`, demo-dbt overlay, Trino demo, project `jaffle-shop`, env `qa`. StarRocks image
`ghcr.io/egret-data/egret-starrocks-allin1:4.2.0-egret.2@sha256:36ea4228…3605a0` (server reports `4.2.0-b7e1090`).

## Results

| Step | Result | Evidence |
|---|---|---|
| `wait.http` | pass | run `226e17e0…`, step `http_ready` success on attempt 1 |
| `wait.object`, SA without `storage:read` | fail, as designed | runs `bdd07da4…`, `447fe3f5…`: `error: location_not_permitted`, `failed: null`, step error, op cancelled |
| `wait.object`, SA `svc_dbt_default_qa` given platform role `data_steward` | pass | run `226e17e0…` status success, `obj_ready` success → by-design: run-as SA needs platform `storage:read` |
| `dbt.run_operation` allowlisted | pass | same run, step `op` success, log `QA_OP_RAN msg=hello n=3` |
| `dbt.run_operation` not allowlisted | pass (refused) | validate `macro_not_allowed` at `steps[0].params.macro`; `POST …/runs` → `422 macro_not_allowed`, no run created |
| `script.container` | pass | run `7cddf94c…` success, attempt 1; docker container created with label `egret.io/execution-id=<run>`; image outside `allowed-images` → `image_not_allowed`, run refused `409 pipeline_invalid`. Stdout `QA_SCRIPT_OK` was **not** read back (SSE log stream returned only `end`) |
| StarRocks, driver + gate on the pinned image | partial pass | `cargo test -p egret-dbt --lib -- --include-ignored starrocks` with `EGRET_TEST_STARROCKS=127.0.0.1:19030`: 50 passed, incl. 6 `starrocks_live_*` (select-only account, caps, drop schema, column types, slow statement) |
| StarRocks, full path (engine registered via JWT/TLS, dbt project on StarRocks, pipeline run) | **not checked** | too much harness to stand up in the time box (JWKS-trusting FE, TLS, engine + run-as account); RAM was not the blocker |

Not verified: the other three `wait.object` codes live (only `location_not_permitted` reproduced); the #1232 UI
on a live stack (stack runs main FE).

Harness workarounds (not product defects): the stub cert baked into the rebuilt image did not match the stub
container's cert, so a self-signed cert was generated and trusted in the egret container; the egret container
ran as root with the host docker CLI/socket and `workflow.container_runner=docker`, a placeholder
`plugin_host.image`, `plugin_configurations` allowed-images `alpine:*`, and workspace feature `workflow_containers` on.

## Findings

### F1 (M, docs) `script.container` docs example is rejected by the validator
Repro: validate the docs example (`POST /dbt/projects/{id}/pipelines/validate`). `timeout_s` is at step level and
the docs say the default is 600. Result: `timeout_required` at `steps[0].params.timeout_s` ("needs `timeout_s` (at
most 3600)"). Accepted only with `timeout_s` inside `params`. The docs also need to name `commands` (a list of 1–50
lines), since `script` gives `param_invalid` ("`script` is not a parameter of `script.container`").
Fix: correct the docs example and drop the "default 600" claim, or implement the default.

### F2 (L) Release listing marks a pipeline with a refused macro as `ok`
Repro: allowlist `qa_op` in `egret.yml`, `POST …/policy/reload`, commit `pipelines/qa_refused.yml` calling
`qa_unlisted`, create a release. `GET …/pipelines?ref=release:2` shows `qa_refused ok`, `compiled.errors: []`.
Validate and Run now do refuse it, so nothing runs; but the list says `ok`. The docs line 238 lists
`macro_not_allowed` among the findings that make a pipeline `invalid`, which reads as if it applied to releases too.
Fix: apply the policy at release compile, or say in the docs that it is only checked on validate/save/plan/run.

### F3 (L) Pipelines in a release cannot be compiled against the allowlist before `policy/reload`
Repro: fresh project; before `policy/reload` even a listed macro is refused with `macro_not_allowed` because the
project policy is not loaded. Only after the manual reload does `run_operations` appear. Not documented as a step.

## Review #1232 (wait.object run errors) — DUYỆT

- Branch `fix/pipelines-wait-object-run-errors` @ 932505189, docs#264 @ e628364.
- Unknown code stays raw, empty/null shows nothing, docs link only for `location_not_permitted`.
- Dropping the duplicate alert hides nothing: it is dropped only for pipeline runs with status `error`/`timed_out`,
  where `FailedBanner` shows `failed.message || run.error`. Job runs and cancelled/other pipeline runs keep the alert.
- Docs anchor `#storage-permissions-for-waitobject` resolves (heading "Storage permissions for `wait.object`");
  the `location_not_permitted` and `storage_unavailable` texts match the docs.
- vitest: 3 target files 57 tests green; `components/dbt/__tests__` 53 files 1038 tests green.
- Mutations: M1 hide alert for every pipeline run → **survived** (L, test gap: no test for a cancelled pipeline run
  or a job run with an error); M2 docs URL for any known code → caught; M3 `known` always true → caught; M4 restore
  the old `run.failed` condition (duplicate alert) → caught.
- L: the `key_invalid` sentence differs in wording from the backend message (pre-existing).

## Review #1228 (Pipelines list `last_run`) — CẦN SỬA (one M, rest L)

Branch `fix/pipelines-list-last-run` @ e7c7a6cb9, docs @ 6e94168. All 7 integration tests and the unit test pass.

- **M, RBAC**: the list is gated by `dbt:read` (`pipeline_api.rs:60`) but the runs list is gated by `dbt:run:read`
  (`DBT_RUN_READ`, `lib.rs:189`). `last_run` returns run id, status, `finished_at` and partition to a caller who has
  `dbt:read` but not `dbt:run:read`. Fix: fill `last_run` only when the caller has `dbt:run:read` (otherwise `null`),
  and add a test with a role that has `dbt:read` only. Workspace and project scope are correct: the project is
  resolved by workspace first, and an environment from another project is `404`.
- **L, performance**: the only usable index is `dbt_job_runs_pipeline (project_id, pipeline_name, partition_key,
  queued_at DESC)`; it does not carry `environment_id` or give the order, so the `DISTINCT ON` reads every run of
  the page's pipelines and sorts them. Measured on a rolled-back scratch table, 400k runs (25 pipelines on the page
  × 10k runs): 232 ms, 250k rows read, external sort on disk. Cheap with hundreds of runs, grows linearly. A new
  index alone does not help (the planner kept the bitmap scan); with
  `CREATE INDEX ON dbt.job_runs (project_id, environment_id, pipeline_name, queued_at DESC, id DESC) WHERE
  pipeline_name IS NOT NULL` and a `LATERAL (… ORDER BY queued_at DESC, id DESC LIMIT 1)` per name the same query ran
  in 0.27 ms. Recommend: not blocking now, file a follow-up before runs per pipeline reach the thousands.
- **L, behaviour**: a pipeline whose newest run is from a release later rolled back still shows that run, as long as
  the pipeline exists in the release now deployed. That matches "newest run in this env" and the docs, but is worth a
  sentence in the docs. A pipeline not deployed in the env (`not_deployed`) gets `last_run: null` even if it has
  older runs there; the docs do not say so (it only says `null` when no run or no `env`). Deleted/renamed
  pipelines: the query is limited to the names on the page, so a deleted name shows nothing and a rename starts empty.
- **L, test gap**: mutation M4 (ignore `deployed_in_env`) survived all 7 tests; there is no test for a `not_deployed`
  pipeline with past runs.
- Mutations: M1 drop the environment filter → caught; M2 drop the workspace filter → survives the integration tests
  (redundant guard, the project is already workspace-scoped) but caught by the unit test; M3 `queued_at ASC` →
  caught; M4 → **survived**; M5 drop the `id` tie-break → caught.
- Docs text matches the code: `failing`, `running`, `backfills_running` stay `0`; `paused` and
  `missing_partitions_7d` are counted (`summary_of`); `last_run` is `null` without `env`. Add the `not_deployed` and
  `dbt:run:read` notes.
- Not done: the optional rebuild of the e2e stack from this branch and a look at the Pipelines list.
