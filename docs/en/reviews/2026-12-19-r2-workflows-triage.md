# R2 area 2 triage — Workflows KI rows

- Date: 2026-12-19 · Author: QA · Mode: read-only analysis (no build, no stack)
- KI source: egret-data/docs `platform/known-issues.md` @ origin/main (fetched 2026-12-19), section **Workflows** (rows KI-113 … KI-371).
- Code: platform `origin/main` @ `ad22082fb`.
- Prior input: `docs/en/reviews/2026-12-16-r2-baseline-workflows.md` (live API checks on a stack, 2026-12-16).
- Decision applied (PO default, plan open question 2): a row whose screen is removed is "closed by removal" without a fix.

## Counts

16 open rows (S2 5, S3 11 — matches the plan: S2 = 113, 114, 115, 116, 367).

| Class | Rows | n |
|---|---|---|
| Already fixed on main (docs row is stale) | 113, 115, 116, 118, 124 | 5 |
| Still real in the engine | 114 (narrowed to `checks`), 188, 363, 364, 365, 366, 367, 368, 369, 370, 371 | 11 |
| Closed by removal | none | 0 |
| Moved to Pipelines | none | 0 |

Why 0 closed-by-removal: all 16 rows are engine, deploy or plugin-host behaviour, not screen layout. The only UI-facing row (KI-366, empty **Metrics** tab) is a missing engine emission, not a layout bug. The Workflows screens still exist but are legacy read-only (`frontend/src/routes/workflows/*`; writes refused by `crates/egret-workflow/src/legacy_read_only.rs`, #1241, code `legacy_workflows_read_only`; routes redirect to Pipelines → Legacy workflows, #1207).
Why 0 moved: no Pipelines UI copy of these issues found; pipeline steps run on the same engine (#1191, #1224), so engine fixes carry over with no re-homing.

## Already fixed on main (propose moving to Resolved, docs PR only)

| KI | Sev | Evidence |
|---|---|---|
| KI-113 | S2 | Flow-level `finally:` / `afterExecution:` run: #759 (`827da4bbd`, "finally on every flowable and the flow"); `crates/egret-workflow/src/executor/mod.rs:11958` (test "flow's finally runs after success"), `graph/tests.rs:621`. Live: baseline 2026-12-16, execution logs `finally-ran`, `after-ran`. |
| KI-115 | S2 | `trigger.*` is bound in task renders: `worker/render.rs:844` (`cx.insert("trigger", …)`), Schedule record carries `date` at `scheduler/fire.rs:1622`. Live: baseline `sched-date=2026-12-16T02:19…`. |
| KI-116 | S2 | Inputs are checked in the shared start path, so API, schedule, webhook, flow-trigger and subflow starts all validate: `worker/claim.rs:5165` (`checked_inputs` inside `start_execution_in_with`, called from `scheduler/fire.rs:708`, `flow_trigger/process.rs:1090`, `worker/subflow.rs:538`). Commits #762 (`1a72e8274`), #763 (`aed095018`). Live: API start → 400 `Missing required input`. **Residual unverified:** a live test for schedule/webhook start with a bad input (baseline only did the API start). |
| KI-118 | S3 | JSON default parsed into an object: baseline `{{ inputs.cfg.a }}` → 5; typing in `inputs_check.rs` (`parse_type`, #762). Only JSON type was tried live. |
| KI-124 | S3 | #780 (`f623f65f7`): `errorLogs` (`runners/functions.rs:215`), `render` (`:211`), `min`/`max` (`:219-222`), `urlencode`/`base64encode`/`base64decode` (`runners/filters.rs:196-204`). Live: baseline outputs correct (errorLogs only on a no-error run). |

Action: one docs PR in egret-data/docs moves these five to **Resolved** with the PR refs above (Lead recount: Workflows open = 11 after this).

## Still real in the engine

Severity = suspected real severity (docs value in brackets if different). Owner: **Sonnet** = security / permission / migration / parser / executor semantics; **DS** = mechanical.

| KI | Sev | Evidence on main | Fix idea | Owner |
|---|---|---|---|---|
| KI-114 | S3 [S2] | `spec/validate.rs:178-190` `NOT_YET_ENFORCED`: `checks` "roadmap package #16 lifts it"; `models/flow.rs:315` Check is "data shape only". `quotas` is Kestra EE only (`validate.rs:182`). `sla`/`concurrency` already enforced (#929, #8). | Narrow the row to `checks`; move `quotas` to Known limitations (by design). Implement `checks` evaluation at start/end or keep the warning and document it. | Sonnet (new evaluator) |
| KI-188 | S3 | No `/workflows/` location in `frontend/nginx-prod.conf` (only `/api/`, `/data-api/`, `/oauth/`, `/ranger/`, `/catalog`, `.well-known`); no `/workflows` path in `deploy/helm/egret/templates/ingress.yaml` (paths `/auth`, `/data-api`, `/oauth`, `/ranger`, `/catalog`, `/`). Live baseline: GET 200 HTML, POST 405. | Add an opt-in `/workflows/v1/` proxy to nginx and Helm ingress gated by `workflow.webhooksEnabled`; drawer hint. Anonymous endpoint → exposure review. | Sonnet (security-adjacent) |
| KI-363 | S3 | `secret()` default resolves only in `claim.rs:4692 resolve_secret_defaults` on top-level starts; no fix commit after #913 (package 10a) for Subflow child (`worker/subflow.rs:538`), Replay (`worker/replay.rs`), Pause `onResume` (`worker/pause.rs:234`), Flow-trigger. | Call `resolve_secret_defaults` (prefetch + seal) in those four paths. | Sonnet (secrets) |
| KI-364 | S3 | `flow_trigger/process.rs:967-989`: a trigger `when:` with `secret()` is rendered through the prefetch; outage still skips the event rather than retrying. | Treat store outage as retryable (like `runIf`), not a skip. | Sonnet (data-loss path) |
| KI-365 | S3 | `worker/commands.rs:1886-1889` secret env via 0600 `--env-file`; visible with `docker inspect` (docker design). Kubernetes runner uses Secret. | Mitigation is docs + k8s runner; code option: mount secrets as tmpfs file. Probably reclassify as Known limitation. | Sonnet (secret exposure) |
| KI-366 | S3 | Only `worker/handlers/sql.rs` emits metrics (`grep` of `worker/handlers`). Infra exists (`worker/metric.rs`, #926/#927). | Per-handler emission sweep (duration for all tasks, counters for storage/http/script); add `metric.Publish`. | DS (mechanical, wide) |
| KI-367 | S2 [S3 in practice] | `sla.rs:290 max_duration_violation` returns the first violation; one `sla_deadline` column (`worker/claim.rs:1000-1030`, migration 0248). Shortest `NONE` clears the column. | Per-SLA deadline: store the next *non-NONE* deadline, or re-arm after a `NONE` breach. Migration if it moves to a table. | Sonnet (executor + migration) |
| KI-368 | S3 | Plugin-host KV bridge (#18a) checks `overwrite=false` against the start snapshot only. Not reproducible without a plugin host. | Re-check at write-back inside the transaction (`SELECT … FOR UPDATE` revision). | Sonnet (concurrency) |
| KI-369 | S3 | Same bridge: invalid KV key → generic "the plugin threw". | Map the key-validation error to the dedicated failure. | DS |
| KI-370 | S3 | Host renderer cannot tell rendered from unrendered; double render of literal `{{`. No shipped task hits it. | Raw passthrough marker (package for per-row templates). | Sonnet (renderer) |
| KI-371 | S3 | `secret()` inside host render → generic failure; host has no secret source. | Return a dedicated refusal code from the host render. | DS |

## Proposed batches (1 PR each)

| # | PR | Rows | Owner | Notes |
|---|---|---|---|---|
| B0 | docs (egret-data/docs): move 5 fixed rows to Resolved, narrow 114, move `quotas` to Known limitations | 113, 115, 116, 118, 124, 114 (part) | DS | Docs-only, no code. Do first so counts are honest. |
| B1 | `secret()` on every start path | 363, 364 | Sonnet | Cross-checks sealing (`secret_inputs`), no leak test, outage retry test. |
| B2 | Multi-SLA deadline | 367 | Sonnet | Migration if deadline moves; test with two SLAs, shortest `NONE`. |
| B3 | Webhook route exposure | 188 | Sonnet | nginx + Helm (+ demo edge `deploy/demo/edge.conf.template`); default OFF; docs. |
| B4 | `checks` evaluator | 114 | Sonnet | Largest; may be deferred (Pipelines does not use `checks`). |
| B5 | Metrics emission sweep | 366 | DS | One PR per handler family if large. |
| B6 | Plugin-host error mapping | 369, 371 | DS | No plugin host on the stack: unit tests only. |
| B7 | Plugin-host KV and render semantics | 368, 370 | Sonnet | Needs plugin host; unit tests only. |
| B8 | Docker secret env | 365 | Sonnet | Likely docs + Known limitations unless tmpfs is chosen. |

Suggested order: B0 → B1 → B2 → B3 → B5 → B6 → B8 → B7 → B4.

## Not verified here

- No stack, no cargo: every "still real" row is from code reading plus the 2026-12-16 live baseline; KI-363–371 were not reproduced.
- KI-116 schedule/webhook live start with bad input, KI-118 for non-JSON types, KI-124 `errorLogs()` on a failed run: unverified live.
- Whether Pipelines exposes a webhook trigger that relies on KI-188's route: not checked.
