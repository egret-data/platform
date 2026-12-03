# Workflow engine: Kestra parity roadmap

**Goal (user, 2026-10-19):** egret's workflow engine does what Kestra OSS's engine does, except where egret diverges for security (§3.1). Every gap is either scheduled as a package in §2 or listed in §3 with the reason it stays. Nothing sits in an unscheduled "later" bucket any more, and no refusal is permanent unless §3 says why.

**Status:**
- **Revised 2026-10-19.** The user set the goal above and reopened the decided refusals: `Pause` `tasks:`/`errors:`/`behavior:`/`onPause:`, `AllowFailure` block `retry:`, plugin triggers (W5b §11), and `Loop` STORE/AUTO `outputs:` (the 2026-10-03 ruling).
- **First approved 2026-10-18.** Measured that day on `feat/workflow-kestra-executor-tasks` (main `a2850644` + group C2 in progress) against the Kestra checkout `data-portal/kestra` at `96893b589` (2.0.0-SNAPSHOT, the programme's pin). Both measurements read code and oracle files only (no cargo, no docker). The evidence, with `file:line` for every row, is in Appendix A (oracle corpus) and Appendix B (feature surface).

**As of (2026-10-18, C2 final review):** the appendices are the 2026-10-18 measurement, taken while C2 was in progress.

**Programme spec:** `docs/en/specs/2026-09-01-workflow-programme-design.md`. Every W-package in its §9 has merged. This roadmap orders what comes after group C (`docs/en/specs/2026-10-18-workflow-core-tasks-design.md`) and the debt package (`docs/en/specs/2026-10-19-workflow-debt-design.md`).

## 1. Where egret stands

**Oracle corpus** (Kestra's own test flows, `crates/egret-workflow/oracle-exec/`), on main after the debt package (#698). Source: `cargo test -p egret-workflow --test executor` (the ratchet printout and the census constants in `oracle-exec/driver.rs`), and `PUBLISHED_BUT_REFUSED` in `src/executor/mod.rs`:

| | 2026-10-18 | 2026-10-19 |
|---|---|---|
| corpus flows | 351 | 351 |
| published and live on egret (`LIVE`) | 281 | **295** |
| compared against Kestra's golden | 301 | 301 |
| match the golden | 217 | **228** |
| mismatch, baselined with a cause | 84 | **73** |
| refused at publish by validation (`VALIDATE_REFUSED`) | 27 | **25** |
| Kestra runs them, egret refuses (`PUBLISHED_BUT_REFUSED`) | 18 | **6**: 3 `Pause` properties, 1 `AllowFailure` block `retry:`, 1 templated Subflow `namespace:`, 1 Flow-trigger `dependsOn` entry with only some keys |

**Note, 2026-10-26 (package #1 "No silent drops", in review: PR #756, row #1 is marked done only after merge).** Measured on the package's branch, rebased onto main `28fb8693`. Source: the ratchet printout of `cargo test -p egret-workflow --test executor -- --nocapture` and the constants in `oracle-exec/driver.rs`. Mismatch, baselined with a cause: **72** (the 2026-10-19 column says 73; `invalids/invalid-property` is now counted as refused, through a save-time group, spec Q1 (b)). Ratchet: **301 / 72 / 72 / 0** (golden / mismatching / baselined / broken), so 229 match the golden (`sixteen_banked` asserts (301, 229, 72)). `LIVE` stays **295** (`driver.rs:853`) and `VALIDATE_REFUSED` stays **25** (`driver.rs:979`): the package's spec predicted 294 and 26, but `invalids/invalid-property` is a name-contest loser (it shares `id: duplicate` with `invalids/duplicate`) and `publish_corpus` never files it. `UNKNOWN_TYPE_REFUSED` 21 (`driver.rs:931`) and `PUBLISHED_BUT_REFUSED` 6 are unchanged. The rows above stay as the 2026-10-18 and 2026-10-19 record.

**Note, 2026-10-27 (package #2a "End hooks, part A", built on `feat/workflow-end-hooks`, PR #2a in review).** Ratchet measured with the same command: **301 / 60 / 60 / 0**, so 241 match (`sixteen_banked` asserts (301, 241, 60)). `LIVE` 295, `VALIDATE_REFUSED` 25, `UNKNOWN_TYPE_REFUSED` 21 unchanged. Twelve entries banked: nine `finally:` entries, `valids/finally-loop` and `-loop-parallel`, and `invalids/loop-switch-failed` (the list is in the end-hooks spec §7.1 as-built note). `valids/task-runif-taskswithstate` stays baselined: its `runIf` uses Pebble's `empty` test (renderer, package #5). The by-cause split above was not re-derived.

In the 2026-10-18 count of 84, C2 accounted for 12 entries. The other 72, by cause: `finally:` 11, `afterExecution:` 9, renderer divergences 8, `sla: MAX_DURATION` 5, `Loop` own `outputs:` 5, timing/poller latency 4, order pairs a clockless driver cannot reach 4, invalid flows over-accepted 4, unattributed `Loop` divergences 4, `Pause` 3, flow `outputs:`/SECRET 3, `WorkingDirectory`+`runIf` 3, Subflow retry 2, missing Pebble functions 2, single causes 4, deliberate 1.

**Feature surface** (Kestra 2.0 OSS, beyond the corpus; Appendix B has the evidence):
- **Core tasks:** 49. C2 is done, so 41 are supported, 11 of them only partly. 8 are missing: `http.Request`, `http.Download`, `http.SseRequest`, `PurgeExecutions`, `PurgeFlows`, `PurgeStorage`, `metric.Publish`, `TemplatedTask`. *(2026-10-28, #4 built: the three http tasks are served, so 44 are supported and 5 missing.)*
- **Silent drops, the worst class:**
  - flow-level `finally:` and `afterExecution:` are parsed and never planned;
  - `finally:` is dropped on every flowable except `AllowFailure`;
  - `stopAfter` and `retry.warningOnRetry` are parsed and have no effect;
  - the Subflow and input keys egret does not model are dropped;
  - unknown properties on core tasks are ignored.
  No warning names any of them.
- **Registered but unserved:** `egret.sql`, `egret.dataapi.call`, `egret.dataset.refresh`, `egret.report.send`, `core.http`, `core.slack`. *(2026-10-28, #4 built: `egret.sql` is served on every deployment; `core.http`, `core.slack` and `egret.dataset.refresh` are no longer rows; `egret.dataapi.call` and `egret.report.send` are deferred and still refused as `task_type_not_served`.)*
- **Inputs:** none of `required`, type, `values`, `validator`, min/max or date bounds is checked at manual, API, webhook or flow-trigger start.
- **Triggers:**
  - missing: `ScheduleOnDates`, `http.Trigger`, plugin triggers;
  - refused: Schedule `when:`, webhook `wait`/`returnOutputs`.
- **Execution operations:**
  - present: start, list, get, graph, logs, files, kill, resume (no inputs) and whole-execution replay;
  - missing: restart in place, replay from a task, change-status, pause, delete, labels API, bulk operations, live streaming, the expression-eval endpoint.
- **Expressions:**
  - refused: `render`/`renderOnce`/`errorLogs`/`subflow`;
  - missing: `max`/`min`, ten Pebble filters, the `null`/`empty`/`map`/`json` tests;
  - `secret()` resolves only in `kestra.*` plugin tasks.
- **Plugins:** `RunnableTask`s from 3 jars (9 JDBC classes) only.
- **Runners:** `WorkingDirectory` runs on both the Docker and Kubernetes runners (#17b).
- **Docker runner properties (decided in #17a, 2026-12-01).** `taskRunner` on the Docker runner honours only the resource knobs (`cpu`, `memory.*` except `kernelMemory`, `shmSize`, `killGracePeriod`, `delete`, `pullPolicy`), each bounded by the operator's `workflow.docker.max_resources`. These stay refused because they hand the author the host: `privileged` (full host takeover), `host` (another Docker daemon), `networkMode` (`host`/`container:` break network isolation), `extraHosts` (aliases internal names, SSRF), `deviceRequests` (host device and GPU passthrough), `volumes` (a host bind mount is the host filesystem; Kestra itself gates it off by default), `portBindings` (host ports, no use for a batch task), `config`/`credentials` (registry secrets and daemon config belong to the operator), `user` (any uid, root included; egret controls the identity a task runs as). The Docker runner is development and test only (the chart refuses it in production), so none of this is deferred: it is the design.
- **Python `uv` binary download (#17d):** `uvAutoInstallEnabled`, `uvInstallerVersion` and `uvInstallerSha256` stay refused. They make a task download and run a package-manager installer binary, which is a supply-chain decision egret does not take inside a task. `dependencies:` is honoured with pip only (`pip install --index-url <workflow.python_index_url> --target $WORKING_DIR/.pydeps`), so egress is one operator-controlled index; direct references, URLs and paths in a spec are refused because they would bypass it.

## 2. Order

Each package goes through the usual flow: spec (or a spec section) → plan → subagent-driven build → final review → gate → PR → merge.
- **Sizes:** S ≈ one task, M ≈ one package, L ≈ more than one package.
- **"Banks":** the oracle's upper bound from Appendix A. The ratchet measures the real number.
- **"Lifts":** the refusals and silent drops a package turns into Kestra behaviour.

**Rule 1: a refusal is a placeholder.** Every refusal or warning a package adds names the package in this table that lifts it. Package #1 adds them only for keys whose package is not next. Flow `finally:`/`afterExecution:` go straight to #2, so a flow that publishes today is not refused for one package and then accepted again.

**Rule 2: re-check after #2.** The sweep's premise, "a terminal execution has no live work", holds only while egret runs no `afterExecution:` (debt spec D15). #2 must re-check it.

*Correction, 2026-10-27 (spec `2026-10-26-workflow-end-hooks-design.md`, false premise 2).* The premise is written in the doc comment of `sweep_decision` (`worker/commands.rs`), not in debt spec D15 (the `LoopUntil` superseded-container rule). It was already false before #2: an `Exit` with `SUCCESS`, `WARNING`, `FAILED` or `CANCELLED` leaves siblings running in a terminal execution. #2a runs no post-terminal work, so it did not change the answer; #2b Task B5 re-checks the `_wd` sweep and the pruner for `afterExecution:`.

| # | Package | Scope (what it lifts) | Banks | Size |
|---|---|---|---|---|
| 0 | **Group C2** — done, #693 (`78c182ab`) | `SetVariables`, `UnsetVariables`, `Labels` | 11 of 12 | M |
| — | **Debt package** — done, #696 (`92c0a66a`) and #698 (`071973c9`) | Kill and `WorkingDirectory` follow-ups; C2 caps and ordering; `LoopUntil` task-run ids; publish refs scoped to the workspace (2 over-refusals lifted) | 0 (LIVE +2) | M |
| 1 | **No silent drops** | A named refusal or warning, naming the package that lifts it, for every parsed-but-ignored key except flow `finally:`/`afterExecution:`. That covers flowable `finally:` outside #2's reach, `stopAfter` (#11), `retry.warningOnRetry` (#13), the Subflow keys (#12), the input keys (#3), and unknown properties on core tasks, which Kestra's schema refuses (aligns Appendix B §8 item 15). Also fix the stale "345" figures in `driver.rs` | 0 (correctness) | S |
| 2 | **End hooks** | Flow-level `finally:` and `afterExecution:`. `finally:` on every flowable: Sequential, Parallel, If, Switch, Dag, Loop, LoopUntil, Pause. `Loop errors:`. Re-check the sweep's premise (Rule 2) | ~20 upper, 14–15 strict | M |
| 3 | **Inputs checked at start** — **done**: a merged (#762), b built (PR in review; marked merged after it merges) | `required`, type coercion errors, SELECT/MULTISELECT `values`/`allowCustomValue`, STRING `validator`, INT/FLOAT min/max, date/time bounds, ARRAY items, SECRET/URI/EMAIL/YAML/ION type checks, at manual, API, webhook and flow-trigger start. The `validate inputs` endpoint | a few invalids | M |
| 4 | **HTTP and the unserved platform tasks** — built (PR in review, `feat/workflow-http`) | `http.Request`, `http.Download`, `http.SseRequest` as worker handlers with an egress policy. Decide and wire `egret.sql` (needs a `QueryExecPort`) and the other `egret.*`/`core.*` rows, or remove the rows | 0 | M |
| 5 | **Renderer parity** — **done**: a and b built 2026-10-29 (#5a `feat/workflow-renderer`, #5b `feat/workflow-renderer-b` stacked on it; both PRs in review; marked merged after both merge). Banked 15: a 301 / 40 / 40 / 0, b 301 / 35 / 35 / 0; expression baseline 107 → 102 of 1 800. Designed 2026-10-28 (spec `2026-10-28-workflow-renderer-design.md`; two PRs, #5a operators and render context, #5b names; `subflow()` moved to #12; premises corrected in spec §2.2) | Division by zero (the `restart-*` Infinity case), undefined `taskrun.value`, number-vs-string comparison, `??` on a missing root. `render`/`renderOnce`, `errorLogs`, `subflow`, `max`/`min`. The ten missing filters and four missing tests. `escape` strategies `js`/`css`/`url_param`. Lazy chained comparisons, BigDecimal arithmetic, `{{ task.type }}` on a flowable | ~8–10 (measured: 11 strict, 15 upper) | M |
| 6 | **`Loop` own `outputs:`** — **done**: built 2026-10-29 (`feat/workflow-loop-outputs`, one PR with `Loop` retry and flow-level `outputs:`; PR in review; marked merged after it merges). Banked 10: 301 / 35 / 35 / 0 → 301 / 25 / 25 / 0. Spec `2026-10-29-workflow-loop-outputs-design.md` §7 | A `Loop`'s `outputs:` evaluated at its end, including STORE/AUTO (reopened). Name the cause of the 4 unattributed `Loop` entries first | 3 (+ up to 4) | M |
| 7 | **Execution operations** | Restart failed tasks in place, replay from a chosen task (with inputs and a revision choice), change-status and task-run state, pause, delete (with logs and storage), labels API. Resume with `onResume` inputs, and resume-validate. Logs follow (SSE), download and delete. Execution follow (SSE), the expression-eval endpoint, export/distinct/average-duration/latest. Then every `by-ids`/`by-query` bulk operation | 0 (operability) | L |
| 8 | **Flow `concurrency:`** | `limit` with QUEUE/CANCEL/FAIL, unqueue and force-run | few | M |
| 9 | **`Pause` and `AllowFailure` in full** (reopened) | `Pause` `tasks:`, `errors:`, `behavior:`, `onPause:`, `onResume:`. `AllowFailure` block `retry:` | 4 refused → live | M |
| 10 | **`secret()` everywhere** | `secret()` in script env, Log, inputs, `runIf`, triggers and http tasks, by injecting the value (env from a Kubernetes Secret, or a file mount) rather than rendering it into the pod spec. This replaces Appendix B §8 item 3's confinement with Kestra's reach | 0 | M–L |
| 11 | **Triggers in full** | Schedule `when:` with the date functions, `stopAfter`, `ScheduleOnDates`, `http.Trigger`. Synchronous webhooks: `wait`, `returnOutputs`, `responseContentType`, `responseCode`. Trigger `labels` on Schedule and Webhook. Flow-trigger `dependsOn` entries with only some keys (the `listener-namespace-condition` refusal). Trigger unlock/restart where egret's claim model needs one | 1 refused → live | M |
| 12 | **Subflow in full** | `revision`, `labels`, `inheritLabels`, `scheduleDate`, `restartBehavior`. A templated `namespace:`/`flowId:` resolved at run time (the `task-flow-dynamic` refusal). Subflow retry (2 baselined). The `subflow()` Pebble function (moved from #5, user decision 2026-10-28) | 1 refused + 2 | M |
| 13 | **Task properties** | `retry.warningOnRetry`, `logLevel`, `logToFile`, `taskCache` on every task kind | 0 | S–M |
| 14 | **Missing core tasks** | `PurgeExecutions`, `PurgeFlows`, `PurgeStorage`, `TemplatedTask`. `PurgeLogs.purgeNonExecutionLogs` | 0 | S each |
| 15 | **Metrics** | A metric store, `metric.Publish`, `Assert` metrics, the metrics API, and the plugin host's `metric()` writing real metrics | 0 | L |
| 16 | **`sla: MAX_DURATION` and `checks:`** | Both, with the harness time model they need | 5 | M–L |
| 17 | **Runners and script languages** | `WorkingDirectory` on Kubernetes. Python `dependencies:`/uv/`packageManager`/`pythonVersion` (#17d: `dependencies` honoured with pip, 2026-12-01; the uv/`packageManager`/`pythonVersion`/cache properties are kept refused, §3.1/§3.2). node, R, Julia, Ruby, Go and the other Kestra script plugins. Docker options: done in #17a (resource knobs honoured, the rest kept by design, §3.1/§3.2). `targetOS` (refused today) | 0 | M + S–M each |
| 18 | **Plugin host in full** (plugin triggers reopened) | Polling and realtime plugin triggers: **#18d is decomposed** — **18d-1** (host `evaluate-trigger` capability for polling triggers) is **done** (the host can evaluate a polling plugin trigger once and return fired?/outputs, but this does **not** make any trigger fire in production); **18d-2** (scheduler integration) is decomposed: **18d-2a** (production host invocation: `evaluate_trigger` runs the host through the production `TaskRunner` seam, plus a process-wide `Arc<KestraRuntime>` install-handle so the scheduler can reach a runner) is **done**, but still makes no trigger fire in production; **18d-2b** (scheduler drive) is **done** (2026-12-03): polling plugin triggers now **fire in production** — served + gated at save (a `kestra.<FQCN>` polling trigger validates + is gated like a plugin task, realtime refused), a `PluginTrigger` scheduler `TriggerKind`, `fire_due` drives the out-of-lock host poll (interval from the spec, 120s-bounded `evaluate_trigger`, `failOnTriggerError`, `runtime_current()`-None → skip), a `fired` marker starts an execution with `trigger.*` = the outputs (every `system.*` label dropped), `when:`/`stopAfter`/`allowConcurrent` honoured; **backfill and `conditions:` are out** (native gaps); #18c now serves the admitted JDBC triggers as polling while realtime stays refused; **realtime** plugin triggers are refused/deferred to a future package (the one-shot host cannot hold a long-lived stream). Flowable and dynamic-result plugin tasks (18c done: refused by name at save through the catalog `excluded` map; no admitted jar is flowable, so the refusal stays capability-ahead). The `RunContext` gaps (exit code 4, #18a). Deferred and per-row rendering (#18b; raw-passthrough deferred — no JDBC consumer). More plugin jars (done for the four lean OSS JDBC dialects, mariadb, redshift, vertica and druid, since #18e; the proprietary-driver dialects oracle, db2, hana, sybase, actianvector and as400, the embedded-engine ones duckdb, sqlite and access, and the heavy or exotic ones pinot, arrow-flight and dremio were deferred by decision). **Realtime plugin triggers are the only remaining #18 work** (a future package; the one-shot host cannot hold a long-lived stream). | 0 | L |
| 19 | **Flow API** — **DONE 2026-12-03** | All six built (branch `feat-workflow-19-flow-api`): validate task/trigger (`/validate/{task,trigger}`), export (`/export/by-{query,ids}` → zip), bulk enable/disable/delete (`/{enable,disable,delete}/by-{ids,query}`), delete-revisions (`/{id}/revisions`, protects the live version — FK is `ON DELETE SET NULL`), search + replace (`/source`, `/source/replace[/preview]`), import (`/import`, multi-doc YAML). **Deliberate egret divergences from Kestra:** bulk/replace/import use egret's 7f ALL-OR-NOTHING (400 + `invalids`) not Kestra's per-item counts / `skipped[]` (import adds a `failOnError=false` mode that imports the good docs and lists the bad); apply is sequential / non-transactional (a concurrent save mid-batch can leave a partial write, reported in `failed`); export is `application/zip` (not octet-stream); ids are egret UUIDs, not `{namespace,id}` tuples; enable/disable rewrite the top-level `disabled:` source line, and replace/import write the DRAFT (no publish); validate is JSON-only, `workflow:manage`, and a trigger is validated without flow context (as Kestra); delete-revisions ignores a non-existent revision (204). **Deferred follow-ups:** zip import (re-importing the export zip — no zip crate added), `/source/replace/line`, Kestra `scope`/paging/`editable`, search's per-object read filter (matches `list_flows`), and the export's binary openapi schema for a frontend blob download. | 0 | M |
| 20 | **Remaining non-security divergences** — **DONE 2026-12-03** | Appendix B §8 items 8, 9 and 12 resolved after measuring Kestra `96893b589` (user-approved dispositions; detail in the §8 "Decided, 2026-12-03" note). **8** (soft-deleted nsfile history) **KEPT** — Kestra hides it (404) but egret's readable history is non-destructive/audit; **9a+9b** (flow-trigger window cascade-on-delete + expired-window-replaced) **KEPT** — Kestra orphans the window / drops the event nondeterministically, egret's is safe; **12** (kill on a terminal execution) **ALIGNED** cascade-aware — 409 with `cascade=false`, 202 with `cascade=true` (default; state untouched, live descendants killed), §3.1 carve-outs unchanged. 8/9 pinned by existing R1/D1 tests (no code); 12 is the only code. Every other §8 item was already placed: 1, 2 and 4–7 in §3.1; 10, 11, 14 and 16 in §3.2; 3 in #10 (its KV half in §3.1); 13 in #14 and #15; 15 in #1 | 0 | S each |

**Expected after #2:** the baseline falls from 73 to about 52.

**Split, 2026-10-27 (spec `2026-10-26-workflow-end-hooks-design.md`, D1 and Q1: yes).** Row #2 is two PRs and the row above is not edited.
- **#2a (built, PR in review):** `finally:` on every flowable except `Pause`, the flow's own `finally:`, and `errors:`/`finally:` on `Loop`, `LoopUntil` and `WorkingDirectory`. Measured: 12 banks, baseline 72 to **60** (the table above expected 13 and about 14 to 15 strict; `task-runif-taskswithstate` did not bank, renderer cause, #5).
- **#2b (not built):** flow `afterExecution:`, the post-terminal phase and the kill divergence (§3.1). Expected 8 banks, to 52 (spec §7.1 expected 51 from 59; from 60 it is 52).
- **`Pause` `finally:` moved to #9** (spec D14, Q5: yes). It is refused naming #9 until then.

**Row #2 done, 2026-10-28 (#2b built on `feat/workflow-end-hooks-b`, stacked on PR #759 = #2a; PR #2b in review; the row is marked merged only after both PRs merge).** Measured with `cargo test -p egret-workflow --test executor -- --nocapture`: ratchet **301 / 52 / 52 / 0**, `(301, 249, 52)`. `LIVE` 295, `VALIDATE_REFUSED` 25, `UNKNOWN_TYPE_REFUSED` 21 unchanged.
- **Row #2 in all:** 20 banks, baseline 72 to **52** (#2a 12, #2b 8), against "~20 upper, 14–15 strict" in the row and "about 52" under the table.
- **#2b banked all 8 expected:** `valids/after-execution-error`, `-finally`, `-flowable`, `flow-concurrency-queue-after-execution`, `flow-concurrency-queue-killed-after-execution`, `restart-with-after-execution`, `sleep-long`, `sleep-long-after-execution-flowable`.
- **Not banked, owned elsewhere:** `valids/after-execution` (flow `outputs:`, #6, note 6), `valids/pause-errors-finally-after-execution` (#9), `valids/task-runif-taskswithstate` (#5, note 10).
- **Built besides the banks:** the post-terminal phase never writes the execution; a parent hears its child once its `afterExecution:` is done; `Pause` and `LoopUntil`/`WaitFor` inside `afterExecution:` refused naming #9, `Exit` naming #20, a `retry:` there warned naming #13; Rule 2 (below); the kill divergences (§3.1); the execution pages follow after-runs (bounded to 30 minutes after the end).

**Row #3a done, 2026-10-28 (#3a built on `feat/workflow-inputs`; PR #3a in review; the row is marked merged only after both #3a and #3b merge; the row above is not edited).** Spec `2026-10-28-workflow-inputs-design.md`, section "As built". Measured with `cargo test -p egret-workflow --test executor -- --nocapture`: ratchet **301 / 50 / 50 / 0**, `(301, 251, 50)` (from 301 / 52 / 52 / 0). `LIVE` 295, `VALIDATE_REFUSED` 25, `UNKNOWN_TYPE_REFUSED` 21 unchanged.
- **Banked 2:** `invalids/inputs-with-multiple-constraint-violations` at the new `Seam::Start` and `invalids/inputs-bad-validator-syntax` at `Seam::Save`.
- **Built:** one checker (`inputs_check`) called from `start_execution_in_on` before the secret split and for a Subflow child; the coerced value is stored; five save-time findings (unknown `dependsOn`, `dependsOn` cycle, `defaults` with `prefill`, FILE `defaults` scheme, a `validator` that does not compile).
- **Was pending, built in #3b (below):** the validate endpoint (`POST .../executions/validate`) and the run form.
- **Divergences from Kestra, recorded:**
  - BOOL is strict: anything but `true`/`false` is refused (Kestra turns it into `false`).
  - FLOAT `NaN`/`Infinity` are refused (they break JSON storage).
  - The refusal is HTTP 400 with `{"error": ...}` (Kestra: 422); a webhook answers 400 with the message.
  - Flow-trigger starts are not checked (Kestra does not check them either; the row said "flow-trigger" and that is dropped).
  - A SELECT checks `values` only when `required` (Kestra's quirk, kept).
  - `jsonSchema` stays unchecked and keeps its `not_honoured` warning (no JSON Schema crate in the tree; follow-up).
  - A disabled-by-`dependsOn` input with a `defaults` still gets the default at render.

**Row #3b done, 2026-10-28 (#3b built on `feat/workflow-inputs-b`; PR in review; with #3a merged as #762, row #3 is done and is marked merged after the #3b PR merges).** Spec `2026-10-28-workflow-inputs-design.md`, §8 "As built (#3b)". The oracle ratchet is unchanged by #3b (301 / 50 / 50 / 0).
- **Built:** `POST /api/ws/{ws}/workflows/flows/{id}/executions/validate` (always 200; every input with its errors; SECRET `value` masked as `******`; no execution, upload or audit record; `WF_MANAGE`), and the run form: Run asks validate first and falls back to the start on any validate failure, errors are placed per input (also per line of the start's 400), client checks for `min`/`max`/`after`/`before`/SELECT/MULTISELECT, `validator` shown but evaluated only by the server. `BackfillDialog` sends `BOOL`, not `BOOLEAN`.
- **Remaining gaps in row #3:** `jsonSchema` (no JSON Schema crate), FORM and REUSABLE_INPUTS, templated (`{{ }}`) defaults (not validated at start). Open UI follow-ups (validate on change, SELECT custom value, `required` against `dependsOn`, `renderError` display) are in spec §8.

**Row #5a built, 2026-10-29 (`feat/workflow-renderer`, Tasks A1–A8; PR in review; row #5 is marked done only after #5b, and merged only after both PRs merge; the row above is not edited beyond its status).** Spec `2026-10-28-workflow-renderer-design.md`, §6.1 "As built". Measured with `cargo test -p egret-workflow --test executor` and `--test oracle`:
- **Executor ratchet 301 / 50 / 50 / 0 → 301 / 40 / 40 / 0**, `(301, 261, 40)`; `LIVE` 295, `VALIDATE_REFUSED` 25, `UNKNOWN_TYPE_REFUSED` 21 unchanged. **Banked 10** (the row said ~8–10; the design 8 strict, 10 with A6's two): `valids/loopuntil-failed-flowable` (strict comparison), `restart-child`, `restart-parent`, `restart-loop`, `restart-parent-loop` (Kestra's integer arithmetic, `/ 0` fails), `webhook-plaintext` (`??` through a missing chain), `if-in-flowable`, `task-runif-workingdirectory` (`equals`, `contains`), `all-flowable`, `disable-flowable` (`taskrun.value` absent).
- **Expression oracle 1 336 → 1 493 entries, 129 → 107 baselined:** 26 old entries banked (the design forecast 14) and 157 probe entries added, of which 4 stay as recorded divergences (D2 Integer vs Long ×2, D6 non-path `??`, `~` printing `True`). The 107 are 103 old lines + those 4.
- **Built:** strict relational comparison and left-associative chains; Pebble's `+ - * / %` (Long, Double, BigDecimal at `DECIMAL128`, string and list operands) and unary minus; `??`/`???` through a missing chain with a lazy right side; `equals`, `contains`, `..`, strict `and`/`or`; the `taskrun` context as Kestra's (`value`/`parentId`/`iteration` only when set, `parentId` a UUID) and `task.type` as written on every kind.
- **Release note** (behaviour change for stored flows): in the spec §6.1 and the PR description. **Not banked, owned by #5b:** `valids/task-runif-taskswithstate` (the `empty` test), `variables` (`render()`), `errors` (`errorLogs()`), possibly `loop-object`, `loop-object-in-list` (`is json`).

**Row #5 done, 2026-10-29 (#5b built on `feat/workflow-renderer-b`, Tasks B1–B9, stacked on #5a; PR in review; the row is marked merged only after both PRs merge).** Spec `2026-10-28-workflow-renderer-design.md`, §6.2 "As built (#5b)". Measured with `cargo test -p egret-workflow --test executor` and `--test oracle`:
- **Executor ratchet 301 / 40 / 40 / 0 → 301 / 35 / 35 / 0**, `(301, 266, 35)`; `LIVE` 295, `VALIDATE_REFUSED` 25, `UNKNOWN_TYPE_REFUSED` 21 unchanged. **Banked 5:** `valids/task-runif-taskswithstate` (`is empty`; note 10 below is closed), `loop-object`, `loop-object-in-list` (`is json`), `variables` (`render()`), `errors` (`errorLogs()`). Row #5 in all: **15 banked** (#5a 10, #5b 5), the survey's upper bound; every "possible" entry moved.
- **Expression oracle 1 493 → 1 800 entries, 107 → 102 baselined:** 8 old entries banked (the seven test entries and `filter-escape-js-strategy`); 260 probes added by B1 and 47 `render()`/`renderOnce()` probes by B6. The 102 are 95 old lines + 4 recorded divergences of #5a + 3 of #5b (`function-min-classname-long`, D2 Integer vs Long; `filter-nl2br`, `filter-nl2br-no-escaping`, D14 multi-line string literal).
- **Built:** the tests `null`, `empty`, `map`, `json` and Pebble's `even`/`odd`/`iterable`; `max`/`min`; the ten Pebble core filters (`numberformat` on a port of `DecimalFormat`, `en` locale pinned); `escape`'s `js`, `json`, `css`, `url_param` strategies from unbescape; `render()`/`renderOnce()` (depth 16, `secret()` never resolved in rendered text, forbidden roots carried in, at most 1 000 nested passes per render); `errorLogs()` on the worker (25 lines, 1 s wait).
- **`subflow()` moved to row #12** "Subflow in full" (user decision Q1, 2026-10-28); its refusal now names #12. Release note and known differences: spec §6.2, and the PR description of #5b.

**Row #4 built, 2026-10-28 (`feat/workflow-http`, Tasks C1–C7; PR in review; the row is marked merged only after it merges; the row above is not edited).** Spec `2026-10-28-workflow-http-design.md`, §5 "As built". Measured with `cargo test -p egret-workflow --test executor`: ratchet **301 / 50 / 50 / 0**, unchanged, as the row's "0" expected. `LIVE` 295, `VALIDATE_REFUSED` 25, `UNKNOWN_TYPE_REFUSED` 21 unchanged.
- **Built:** `io.kestra.plugin.core.http.Request`, `Download` and `SseRequest` as worker handlers on every deployment, with Kestra's aliases `io.kestra.plugin.fs.http.Request`/`Download`; `secret()` resolves on the three (pulled forward from #10, user Q2); one egress guard in the new crate `egret-egress`, shared with alert webhooks (§3.1); config `workflow.http.{allow_hosts, max_download_bytes, max_sse_events, max_redirects, connect_timeout_secs}`.
- **The six unserved rows:** `egret.sql` wired and served on every deployment (`database:` takes a connection UUID only for now); `core.http`, `core.slack` and `egret.dataset.refresh` removed (a flow naming one gets one `unknown_task_type` error with a hint); `egret.dataapi.call` and `egret.report.send` deferred, still refused as `task_type_not_served`. `TASK_TYPES` is 40 rows.
- **Refused, recorded (spec D4):** `options.proxy`, `options.ssl.insecureTrustAllCertificates`, `options.auth.type: DIGEST`, `encryptBody`, and a `uri` with userinfo.
- **Divergences from Kestra, recorded (spec D6–D8):** `Request` body cap 1 MiB (Kestra 19 MiB); a `Download` cap (Kestra none); `SseRequest` fails on a status of 400 or more, stops at `max_sse_events` and bounds the stream (16 MiB) and its output (1 MiB); JQ is `jaq`, so jackson-jq's `$.field` does not parse.
- **Known limitations** (spec §5): the editor schema still offers the refused `options`; a whole-map template for `headers`/`formData`/`params` fails at run; outputs are not masked (Kestra parity).
- **Moved elsewhere:** `http.Trigger` stays in #11; a per-workspace allowlist, a deployment egress proxy, `egret.dataapi.call`/`egret.report.run` and a `run_as` column are recorded follow-ups (spec §4).

**Row #6 done, 2026-10-29 (`feat/workflow-loop-outputs`, Tasks T0, A1–A6, B1–B4, Z; one PR, in review; the row is marked merged only after it merges; the row above is not edited beyond its status).** Spec `2026-10-29-workflow-loop-outputs-design.md`, §7 "As built". Measured with `cargo test -p egret-workflow --test executor`:
- **Executor ratchet 301 / 35 / 35 / 0 → 301 / 25 / 25 / 0**, `(301, 276, 25)`; `LIVE` 295, `VALIDATE_REFUSED` 25, `UNKNOWN_TYPE_REFUSED` 21 unchanged. **Banked 10** (the row said 3 + up to 4; the spec 8 upper, 6 strict): `valids/loop-outputs-failed-render`, `loop-outputs`, `if-in-parallel`, `loop-outputs-auto`, `loop-outputs-store` (`Loop` outputs, STORE/AUTO included), `retry-flowable-parallel` (a `Loop`'s `retry:` inherited by each iteration), `flow-with-outputs-failed`, `after-execution` (flow-level `outputs:`, note 6 below is closed), `subflow-secret-output-child`, `subflow-secret-output-parent` (not predicted: the oracle's egret has no master key, like Kestra's harness, so both fail as in Kestra).
- **Scope grew (user Q1, Q2):** flow-level `outputs:` (`{{ execution.outputs }}`, a `Subflow`'s `outputs.<id>.outputs`, a Flow trigger's `trigger.outputs` in its `inputs:`, `outputs` on the execution API, SECRET outputs sealed and masked) and `Loop` `retry:` inheritance went into the same PR. Migration `0214_workflow_execution_outputs.sql` (D12's networked re-check of the number is owed before merge).
- **Corrections to this roadmap (spec §2.2, dated 2026-10-29):** a `Loop`'s `outputs:` are evaluated per iteration, not "at its end"; STORE did not need more of W9a, only one Ion file write per iteration; the 4 "unattributed `Loop` entries" were `if-in-flowable` (#5a), `loop-object` and `loop-object-in-list` (#5b) and `retry-flowable-parallel` (a `Loop`'s `retry:`, #6), none a `Loop`-outputs cause; Appendix A's "flow `outputs:` ... may be partly stale (inferred)" was not stale (nothing evaluated flow outputs); package #1 had recorded `Flow.outputs` and `Loop.retry` "honoured" though nothing ran them (`property-treatment.json` measures the save path only). Appendix A carries a dated note below its cause table.
- **egret-only limits and divergences** (spec §6): `Loop` outputs capped at 1 MiB per iteration and 16 MiB per `Loop`, flow outputs at 16 MiB per execution; FILE outputs confined to the execution's `Loop` family (§3.1); SECRET outputs refused under STORE; duplicate output ids refused inside a `Loop`; STORE file named `outputs.ion`; the parent flow's `outputs:` not evaluated inside a `Loop` iteration.
- **Bug fix besides the banks:** a failed flowable under an ancestor's or the flow's `retry:` no longer leaves its parent `RUNNING` forever (`retry::is_retried_kind`).

**Row #7, 2026-11-13:** split into 7a–7f (user decision); 7a (restart in place, task-run state, execution status) built on `feat/workflow-execution-ops`, PR in review. Spec `docs/en/specs/2026-11-13-workflow-execution-ops-restart-design.md` (§7 "As built"), plan `docs/en/plans/2026-11-13-workflow-execution-ops-restart.md`. Migration `0225_workflow_restart_attempt_number.sql`. Executor ratchet 301 / 25 / 25 / 0 unchanged.

**Row #7, 2026-11-14:** 7b (replay from a task run, replay on a chosen source with new inputs, restart on a source) built on `feat/workflow-replay-from-task`, PR pending. Spec `docs/en/specs/2026-11-14-workflow-replay-from-task-design.md` (§5 divergences, §7 "As built"), plan `docs/en/plans/2026-11-14-workflow-replay-from-task.md`. No migration. Breakpoints stay refused (`replay_breakpoints_unsupported`).

**Notes, 2026-11-15 (package 7c, `docs/en/specs/2026-11-15-workflow-pause-resume-design.md` Q1; the rows above are not edited).**
16. **#7:** 7c builds pause by hand (`POST …/pause`), resume with `onResume` inputs and resume-validate (`POST …/resume/validate`). Row #7's "pause" and "Resume with `onResume` inputs, and resume-validate" are 7c's.
17. **#9:** `Pause` `onResume` moved to 7c (user decision Q1, 2026-11-15). #9 keeps `Pause` `behavior:`, `onPause:`, `errors:` and `finally:` (still refused, `unsupported_pause_property`) and `AllowFailure` block `retry:`.

**Notes, 2026-11-16 (package 7d, `docs/en/specs/2026-11-16-workflow-delete-labels-logs-design.md`; the rows above are not edited).**
18. **#7:** 7d builds delete (`DELETE …/executions/{id}`, ended roots only, with dependents refused), the labels API (`POST …/executions/{id}/labels`, replacing the visible list, migration 0231 `labels_replaced`), the server log download (`GET …/executions/{id}/logs/download`) and log delete (`DELETE …/executions/{id}/logs`). Row #7's "delete (with logs and storage), labels API", "download and delete" are 7d's; logs follow (SSE) is still open.

**Notes, 2026-10-29 (package #6, spec §5 and §7; the rows above are not edited).**
13. **#11 gains: `trigger` bound in the fired flow's task renders.** #6 binds `trigger.outputs` only in a Flow trigger's `inputs:`; `worker::render` binds no `trigger` root for any trigger type, so `{{ trigger.outputs.x }}` (or `{{ trigger.date }}`) in a task of the fired flow still fails to render.
14. **KI-112 follow-up:** SECRET inputs are still revealed in a Flow trigger's render context (#6 masks the SECRET outputs there).
15. **Storage:** the pruner does not protect a `Subflow` child's published files while the parent still runs (#6, spec §2.2 item 14).

*Rule 2 as built, 2026-10-28 (#2b Task B5).* Rule 2 is closed. The orphan sweep's superseded rule, the storage pruner and the logs route's `complete` read `workflow.execution_is_idle` (migration 0210: terminal and no live run); the `_wd` sweep reads the block's own state. Two debts are recorded in the end-hooks spec §6 as-built: the `Exit`-sibling leak (row #20 below) and the `protected_set` cost (0.12 s to about 4 s per 100 000 executions, hourly; a cheaper form is named there).

**Notes, 2026-10-28 (package #2b, end-hooks spec D9, D12 and §6 as built; the rows above are not edited).**
11. **#20 gains:**
    - (a) **`Exit` inside `afterExecution:`** is refused at save and at start (`unsupported_after_execution_task`, naming #20): an `Exit` would set the state of an execution that has already ended. Kestra runs it; what it does there is not measured.
    - (b) **The `Exit`-sibling stuck run.** A non-`KILLED` `Exit` beside a flowable leaves a main-list flowable `RUNNING` (and a never-started leaf `CREATED`) for good, so the execution is never idle. Measured in `tests/exit_sibling_idle.rs`; identical before #2 (`1e0a3cf8`). Effects: the pruner never prunes that family; `protected_set` pins its readable set; a superseded kept container of it is never judged; the logs route's `complete` is never true; the frontend stops following it 30 minutes after the end (`AFTER_RUN_FOLLOW_MS`). Nothing is lost; data is kept. Recommended fix (option 1 of the spec's §6 note): a terminal execution keeps closing its main-list runs, creating and starting nothing. It needs a Kestra measurement first of the end state of a never-started sibling.
    - (c) Row #20's item 12 ("kill on a terminal execution answers 409: align with Kestra") now applies only to a terminal execution with no live `afterExecution:` run; with one, the kill is accepted on purpose (§3.1).
12. The `WorkingDirectory` V3 rule (a failed prepare or finish claim ends the block `FAILED` without its `errors`/`finally`) is already #17's, note 9; #2b did not change it.

**Notes, 2026-10-26 (package #1's spec §9, `docs/en/specs/2026-10-19-workflow-no-silent-drops-design.md`; the rows above are not edited).** Corrections 6 and 8 are under Appendix B §4 and §8, and 7 is in §4 below.
1. **#9:** `Pause` `tasks:` is not a Kestra property (`Pause.java:158`: its fields are `pauseDuration`, `behavior`, `onPause`, `onResume`, `errors`, `finally`). It is removed from #9's scope and stays refused permanently, as an unknown property (code `unsupported_pause_property`, kept). #9 also gains `LoopUntil` non-literal `checkFrequency`/`failOnMaxReached` (`unsupported_loop_until_property`; spec Q3).
2. **#11:** gains Schedule `allowConcurrent` (Kestra's default is `false` and locks the trigger until its execution ends, `TriggerScheduler.java:345-349`; egret never locks; package #1 warns only on an explicit `false`), `failOnTriggerError`, and Webhook `when`.
3. **#2:** gains `LoopUntil` `errors:`, `WorkingDirectory` `errors:` and `WorkingDirectory` `finally:` (all `AbstractBranch`). A version published before #2 holds them only in `snapshot.source`, so #2 must re-derive the plan from the source (spec §10).
   - *Correction, 2026-10-27: the `snapshot.source` premise is false* (end-hooks spec, false premise 1). No run reads the snapshot: a start runs the draft row's `flows.source`, copies it into `executions.source`, and every claim re-plans from that copy. Nothing needed re-deriving. The real hazard was the positional `task_ix`, handled by the index-stable plan (A3) and the A1 fixture. #2a also built `WorkingDirectory` `errors:`/`finally:` (Q4: default; Kestra's code appears never to start the WD `finally:`, treated as a bug).
4. **#3:** gains SELECT/MULTISELECT `isRadio` and `autoSelectFirst` as start-form hints, and SELECT/MULTISELECT `expression`.
5. **#17:** gains the script `outputFiles` `**` and `[...]` patterns (`worker/commands.rs:3108-3124`).

**Notes, 2026-10-27 (package #2, end-hooks spec §7.1, §9 and §4.1 as-built).**
6. **#6:** gains flow-level `outputs:` evaluation. `valids/after-execution` stays baselined because its `afterExecution:` renders `{{ execution.outputs.final }}` and egret never evaluates flow `outputs:` (`worker/render.rs:279-284`). *Closed 2026-10-29: #6 evaluates them and `after-execution` banked (Task B2).*
7. **#7:** when it builds restart in place it must remove the `errors`, `finally` and `afterExecution` runs, as Kestra's `ExecutionService` does (`ExS:339-351`). Latent today: `run_of` takes a task's first run, so an execution-level restart would read a stale end-hook run. *Closed 2026-11-13: 7a removes those runs (emptied, with renewed task-run ids) on restart.*
8. **#9:** owns `Pause` `finally:` (refused naming #9 until then).
9. **#17:** a `WorkingDirectory` block whose prepare or finish claim fails ends `FAILED` without running its `errors`/`finally` (the V3 rule, pinned by a test in `tests/working_dir_claims.rs`); revisit with the Kubernetes runner. *Closed 2026-12-01 (#17b): a WorkingDirectory child runs on the Kubernetes runner too (the snapshot is copied in and out, `tests/working_dir_claims.rs::a_kubernetes_child_runs_on_the_snapshot_and_its_copy_out_is_checked`); the V3 finish-claim rule is runner-agnostic and stays proven by the Return-child test `a_blocks_failed_finish_claim_runs_neither_errors_nor_finally`.*
10. **#5:** owns `valids/task-runif-taskswithstate` (Pebble `empty` test in `runIf`).

## 3. What stays different, and why

### 3.1 Security divergences (kept)

These stay because matching Kestra would open a cross-workspace hole, an SSRF, or an unbounded resource in a multi-tenant deployment. Kestra OSS is single-tenant.
- **Workspace features and allowlists:** containers and plugins sit behind workspace features, off by default, plus a global image and type allowlist (§8 item 1).
- **Runners:** the `Process` task runner is refused, and the chart refuses the Docker runner in production (§8 item 2). `WorkingDirectory` runs on both (#17b). The Kubernetes runner's identity, placement and security PodSpec keys (`namespace`, `serviceAccountName`, `nodeSelector`, `tolerations`, `affinity`, `hostNetwork`, `hostPath`, `securityContext`, `privileged`, `priorityClassName`, `volumes`) are **operator config, not author-settable**: they are refused by name at parse (`scripts::KUBERNETES_REFUSED`), because an author-set ServiceAccount, host mount, privileged container or placement would break a multi-tenant cluster's isolation. The Kubernetes runner is Enterprise-only in Kestra, so this is egret's posture, not a measured divergence.
- **`secret()` in KV values:** `secret()` inside a KV `Set`/`Put` value stays refused at publish, so a secret is never persisted in clear. The rest of §8 item 3 is lifted by #10.
- **`http()` in expressions:** refused, because it renders on the control plane (§8 item 4). The http tasks in #4 run on workers behind an egress policy.
- **http task egress (built in #4, user Q1, 2026-10-28).** Kestra's http tasks reach any address, follow redirects unvetted, and let the flow choose a proxy or trust every certificate. egret's run in the egret process, so they share its network position: every resolved address must be public unless the host is in `workflow.http.allow_hosts`, the vetted addresses are pinned, every redirect hop is vetted again, `Authorization`/`Proxy-Authorization`/`Cookie` are dropped across origins, no proxy is used, and `options.proxy`, trust-all, `DIGEST`, `encryptBody` and a `uri` with userinfo are refused (spec `2026-10-28-workflow-http-design.md` D1–D4).
- **`allowedFileExtensions`:** a FILE input's allowlist is enforced (§8 item 5).
- **Namespace confinement:** KV, namespace-file writes, `PurgeKV`, `PurgeFiles` and `PurgeLogs` are confined to the flow's own namespace and its children (§8 item 6).
- **Caps:** KV value size and density, number digits (§8 item 7), and `executions.variables`/`Labels` (debt D8, D9).
- **A kill stops `afterExecution:` runs (planned in #2b, user ruling Q3, 2026-10-27).** Kestra answers 409 to a kill of a terminal execution and force-executes the `afterExecution:` list after a kill. egret will accept the kill of a terminal execution that still has live after-tasks, move those runs to KILLING/KILLED through the existing kill path, and never change the execution's own final state, so a tenant cannot create a task that no one can kill. Not built in #2a: Part B Task B3.
  - *Built, 2026-10-28 (#2b, Task B3 and its fix round).* The kill of a terminal execution with a live run of its `afterExecution:` is accepted (202); the runs go `KILLING`/`KILLED` and the execution's state, history and `ended_at` are not written; no further after-task is created. Without a live after-run it is still `409 execution_terminated`; a phase kill that cannot apply yet (a root after-task `WorkingDirectory` mid-claim) is a retryable `409 kill_not_applied`. The audit `outcome` is the execution's own state plus `after_execution`.
- **A parent's kill cascade stops a terminal child's `afterExecution:` (built in #2b, controller decision under Q3, 2026-10-27).** Kestra's cascade skips terminal descendants (`ExecutionService.java:998-1000`). egret's cascade keeps a terminal descendant that has a live run and kills only its after-phase runs, never writing the child's state. Without it, killing a parent would leave a child's runaway after-task running. A child whose only live run is an `Exit` sibling is still skipped.
- **Workspace-scoped references:** publish resolves Subflow/`dependsOn` targets only in the caller's workspace (debt §5.1).

### 3.2 egret design kept, with no loss of Kestra behaviour

- **Draft/publish split** (§8 item 11).
- **Log lines** live in Postgres with retention rather than object storage (§8 item 16). This is a storage choice, not a behaviour.
- **A disabled `Dag` node** is dropped together with its edges, where Kestra hangs (§8 item 14). This is a Kestra bug that egret does not copy.
- **Publish freezing references** (§8 item 10). Re-state at #12's spec what remains of it after debt §5.1, where a target absent at publish freezes nothing and run time resolves by name.
- **Python `packageManager`, `pythonVersion`, `dependencyCacheEnabled` (#17d).** `packageManager` (PIP|UV) and `pythonVersion` select the `uv` toolchain egret does not run: dependencies are installed with pip only and Python is pinned by the task image (`containerImage`). `dependencyCacheEnabled` has nothing to key: egret runs one container or pod per attempt, so there is no persistent cache location. No Kestra behaviour is lost that pip + the image do not already give.
- **Docker runner properties with no seam (decided in #17a, 2026-12-01).** `entryPoint` (egret spends `--entrypoint` on the interpreter head; honouring it needs an argv rework, user ruling 2026-12-01: keep refused), `fileHandlingStrategy` (egret stages files with `docker cp`, never a bind mount or volume, and `MOUNT` would bind a worker directory egret has no concept of), `wait: false` (a run always attaches and collects outputs, so a detached run has no output path) and `resume: false` (egret always re-attaches by `(run, attempt)` name, the lease-takeover design). `kernelMemory` is refused for a different reason: current Docker removed `--kernel-memory`, so it is a Docker limitation, not an egret choice, and is not a §3 entry.

### 3.3 Not engine scope, or not OSS

- **Kestra Enterprise:** `quotas`, `workerSelector` (flow and task), `policyRefs`, FORM and REUSABLE_INPUTS inputs, the namespace-secrets API.
- **Product surfaces beside the engine:** dashboards and previews, blueprints, AI, MCP (including `McpToolTrigger`), Apps.
- **Check at #13's spec:** if Kestra OSS has `assets` (lineage) and the per-task plugin `version`, #13 takes them on; if they are Enterprise-only, they go here.

### 3.4 Harness limits

8 baselined entries: timing and poller latency, and order pairs a clockless driver cannot reach. These are limits of the oracle driver, not missing features. They stay baselined unless the driver gains a time model; #16 builds one and re-measures them.

## 4. Keeping this current

Re-measure when a package merges: the ratchet's printout gives the corpus counts, and `python3 handler_surface.py` gives the handler surface. Update §1, mark the package done in §2 with its PR, and leave the appendices as the dated record of 2026-10-18. When a package's spec finds a gap that no row names, add it to a row or to §3 with its reason. Never leave it unlisted.

**Note, 2026-10-26 (package #1, correction 7): the pin governs.** The committed schema export (rc13, built 2026-09-01) is newer than the source pin (`96893b589`, 2026-08-17). Where they differ, the pin decides: rc13 has `onChildFailure` on `Parallel` and `Dag`, the pin does not (`git log -S onChildFailure` is empty at the pin), so it is refused as an unknown property and its two `property-treatment.json` rows are `refused`. Re-measure against a newer pin before reading rc13 as authority.

**Note, 2026-10-26 (package #1, corrections 6 and 8, which edit Appendix B):** see the notes under §4 and §8 of Appendix B below.

---

## Appendix A — egret vs Kestra oracle corpus: gap by cause (after PR #691, worktree egret-coretasks)

Sources: `crates/egret-workflow/oracle-exec/{corpus.json,golden.json,baseline.txt,driver.rs,README.md}`,
`src/executor/mod.rs` (`PUBLISHED_BUT_REFUSED`), `tests/executor.rs` (`UNATTRIBUTED`, `CONSTRUCTS`, `STILL_OVER_ACCEPTED*`).
No file edited, no cargo, no docker. Numbers below were recomputed from the files with python3 unless marked "(const)".

### 1. Population

| quantity | value | source / note |
|---|---|---|
| corpus flows | **351** (not 345) | `corpus.json` has 351 entries; `corpus/valids` 323 files, `corpus/invalids` 28. The brief's "345" is stale: it is the pre-WorkingDirectory-Task-8 figure, still in some driver.rs doc comments ("the reason LIVE is not 345"). `executor/mod.rs` sweep asserts `(published 301, entries 351)`. |
| Kestra publish_status | 200: 301 (299 valids + 2 invalids); 422: 50 (24 valids + 26 invalids) | `corpus.json` |
| `corpus.json` disposition | runs 274, rejected 51, not-standalone 26 | `corpus.json` |
| golden (comparable) entries | **301** = 273 `runs` + 28 `refused` | `golden.json`; the 50 other flows (26 not-standalone, ~24 rejected by harvest) are never compared |
| LIVE (published, version exists) | **281** | driver.rs `LIVE` (const) |
| refused at parse | 6 | `PARSE_REFUSED` (const) |
| name-contest losers (create refused) | 4 | `CREATE_REFUSED` (const) |
| refused at publish: unknown task type | 33 | `UNKNOWN_TYPE_REFUSED` (const) |
| refused at publish: egret validate | 27 | `VALIDATE_REFUSED` (const) |
| check | 281+6+4+33+27 = **351** | consistent |
| `PUBLISHED_BUT_REFUSED` rows | **18** (Kestra published with 200, egret refuses) | `executor/mod.rs:4219`; cross-cuts the stages above |
| baselined (mismatching golden) | **84** (79 valids/runs, 4 invalids/refused, 1 invalids/runs = `loop-switch-failed`); all 84 are in golden | `baseline.txt` (84 non-comment lines) |
| matching | **217** = 301 - 84 | derived |

Disagreements reported: (a) 351 vs 345, above. (b) 33 unknown-type: my YAML scan finds 37 flows naming a type absent from `src/`
(12 C2 + 23 Kestra-rejected test-only classes + 2 `fs.http.Trigger` flows that stay live); 12 + 21 = 33 so about 2 of the
Kestra-rejected ones die at parse/validate instead. Not resolvable without running the census. (c) The `tests/executor.rs`
`CONSTRUCTS` rows overlap (declaration needles), so their totals (finally 14, afterExecution 10, Loop 17 ...) are larger
than the one-cause counts below; the table below assigns each entry to ONE cause.

Refused-stage composition of the 18 `PUBLISHED_BUT_REFUSED`: 12 C2 (unknown type), 3 `Pause` property (`unsupported_pause_property`),
1 AllowFailure block `retry:` (`unsupported_allow_failure_retry`), 2 true over-refusals (`task-flow-dynamic`,
`trigger-flow-listener-namespace-condition`, both `not-standalone`, not in golden, not baselined). 16 of the 18 are also baselined.
The remaining ~60 refused-stage flows are mostly flows Kestra refused too (51 Kestra 422s) and match.

Unknown-type refusals, which types block which Kestra-published flows (all others in the 33 are Kestra-rejected test classes
that egret rightly refuses):

| missing type | flows blocked |
|---|---|
| `io.kestra.plugin.core.execution.Labels` | 7 (`labels-update-*` x5, `npe-labels-update-task`, `primitive-labels-flow`) |
| `io.kestra.plugin.core.execution.SetVariables` | 5 (`set-variables`, `set-variables-duplicate`, `task-runif-executionupdating`, `task-runif-taskswithstate`, `unset-variables`) |
| `io.kestra.plugin.core.execution.UnsetVariables` | 2 (`task-runif-executionupdating`, `unset-variables`; both also need SetVariables) |
| union | 12 flows = group C2 |

No other missing task type blocks a flow Kestra published. No trigger type blocks anything that is baselined (`io.kestra.plugin.fs.http.Trigger`
in `http-listen*` is not baselined). Webhook trigger flows: only `webhook-plaintext` is baselined, and for a renderer reason.

### 2. Every baselined entry, one cause

Cause text is from baseline.txt comments, `tests/executor.rs` `UNATTRIBUTED`/README unless marked (inferred).

**C2 in progress (12; all also refused at publish, `unknown_task_type`)**
labels-update-nested-value-list, labels-update-nested-value-map, labels-update-task, labels-update-task-deduplicate, labels-update-task-empty,
npe-labels-update-task, primitive-labels-flow, set-variables, set-variables-duplicate, task-runif-executionupdating,
task-runif-taskswithstate (also declares `finally:`), unset-variables.

**`afterExecution:` not run (9)** (`build_plan` flattens only tasks/errors/finally)
after-execution, after-execution-error, after-execution-finally (also `finally:`), after-execution-flowable,
flow-concurrency-queue-after-execution, flow-concurrency-queue-killed-after-execution, sleep-long, sleep-long-after-execution-flowable (inferred from needle),
restart-with-after-execution (README also notes a `runIf:` render cost in the harness).

**`finally:` not run (11)**, "unclaimed, no owner"
finally-dag, finally-flow, finally-flow-error, finally-flow-error-first, finally-parallel, finally-sequential, finally-sequential-error,
finally-sequential-error-first, restart-with-finally, finally-loop, finally-loop-parallel (the last two also need `Loop errors:`).

**Pause `behavior:` / `errors:` / `onPause:` (3)**, refused by user ruling 2026-10-11 until egret runs them
pause-behavior, pause_on_pause, pause-errors-finally-after-execution (also needs `finally:` and `afterExecution:`).

**`Loop` own `outputs:` not produced (5)** *(all 5 banked by #6, 2026-10-29; see the note below the cause table)*
loop-outputs, loop-outputs-failed-render, if-in-parallel (assert reads `outputs.for_each.outputs[i]`), loop-outputs-store and
loop-outputs-auto (STORE/AUTO file outputs, deferred by user ruling 2026-10-03, W9a spec 15).

**Renderer divergence, minijinja answers where Pebble throws/behaves differently (8)**
restart-child (`1/taskrun.attemptsCount` = Infinity), restart-parent, restart-loop, restart-parent-loop (all via restart-child), all-flowable and
disable-flowable (`{{taskrun.value}}` undefined in Kestra, FAILED there), loopuntil-failed-flowable (`iterationCount < "5"` number vs string),
webhook-plaintext (`??` over undefined ROOT).

**Missing Pebble functions (2)**: errors (`errorLogs()`, needs a task-log store), variables (`render()`).

**`sla: MAX_DURATION` (5)** sla-max-duration-fail, sla-subflow, flow-concurrency-sla-fail-child, sla-parent-flow, flow-concurrency-sla-fail-parent.
README calls these unbankable under this harness (`Sleep::capped(ZERO)` leaves no window); needs both an implementation and a harness change.

**Timing: Kestra scheduler/poller latency vs egret exact clock (4)**
retry-failed-task-duration (Kestra ~0.6 s/retry, 3 attempts vs 4; user chose to baseline), retry-failed-flow-duration (driver clock moves only to next deadline),
loop-until-restart (4 iterations vs 3, `maxDuration: PT3S`), waitfor-child-task-warning (one extra `WaitFor` iteration, same shape).

**Flow-level `outputs:` not evaluated / SECRET outputs (3)** *(all 3 banked by #6, 2026-10-29; the "partly stale" guess below was wrong)*: flow-with-outputs-failed, subflow-secret-output-parent (flow `outputs:` block),
subflow-secret-output-child (harness has no encryption key). Note `flow_outputs` appears in `src/worker/subflow.rs`/`render.rs` so the first two's cause text may be partly stale (inferred).

**Subflow retry accumulation (2)**: retry-subflow, subflow-parent-retry (`state::apply` rule 1: Kestra folds sub-execution retries into the parent attempt).

**Loop sub-execution diverges, not attributed (4, inferred)** *(named 2026-10-29 by #6's survey: see the note below the cause table)*: loop-object, loop-object-in-list, if-in-flowable (no cause text anywhere; all are `Loop`+`Switch/If` bodies
with `item.*` rendering; need a diff to name the field), retry-flowable-parallel (`retry:` on a `Loop` block; README: "held by the Loop", differs only inside `spawned`).

**`Loop errors:` (1)**: loop-switch-failed (`models::Loop` has no `errors` field; `Loop.java:272`).

**Order pairs a clockless driver cannot reach (4)**: dag, full, if, parallel-disabled-tasks (one to three `order` pairs only; harness limit).

**WorkingDirectory + `runIf:` render (3, not isolated)**: task-runif-workingdirectory, working-directory-invalid-runif (in `STILL_OVER_ACCEPTED_AT_RUNTIME`:
egret creates a FAILED run Kestra does not), working-directory-taskrun-nested (`{{workerTaskrun}}` render context suspect).

**Other single causes (3)**
parallel-fail-with-flowable (sibling still in flight when `Parallel` fails, no kill path), retry-success (`warningOnRetry: true` yields WARNING; inferred, the
UNATTRIBUTED text "RunState cannot hold WARNING" is stale since W8 Task 5), retry-with-flowable-errors (AllowFailure block-level `retry:`, decided non-goal, refused).

**Deliberate (1)**: purge_logs_full_arguments (PurgeLogs scope ruling 2026-10-18).

**Invalids over-accepted (4)**: dag-invalid-subtask (`@NotNull` on a plugin property), inputs-bad-validator-syntax (java.util.regex dialect),
invalid-property (unrecognised plugin property), inputs-with-multiple-constraint-violations (refused at a different seam).

Total: 12+9+11+3+5+8+2+5+4+3+2+4+1+4+3+3+1+4 = 84 (checked).

Not baselined but also gaps: the 2 `PUBLISHED_BUT_REFUSED` over-refusals (task-flow-dynamic, trigger-flow-listener-namespace-condition) and
2 publish-stage over-refusals (`valids/task-runif`, `valids/trigger-flow-listener-no-inputs`: Subflow/Flow-trigger reference to a flow absent from the corpus;
README "Known over-refusals at publish"). 14 `not-standalone`/10 rejected flows have no golden and are invisible to the ratchet.

### 3. Cause table

| cause | n | entries | kind | size | why |
|---|---|---|---|---|---|
| C2 SetVariables/UnsetVariables/Labels | 12 | see above | gap, **C2 in progress** | M | ExecutionUpdatableTask, new executor Command; `task-runif-taskswithstate` also needs `finally:` |
| `finally:` | 11 | finally-* family, restart-with-finally | gap | M | plan+advance after-block; 2 also need Loop `errors:`; AllowFailure already plans `finally` so pattern exists |
| `afterExecution:` | 9 | after-execution*, sleep-long*, flow-concurrency-queue-*after-execution, restart-with-after-execution | gap | M | flow-level post-terminal run list; sibling of `finally:` |
| renderer divergence (Pebble semantics) | 8 | restart-*, all-flowable, disable-flowable, loopuntil-failed-flowable, webhook-plaintext | gap, arguably decide-per-item | S each, M total | each is a distinct Pebble rule (div-by-zero, undefined `taskrun.value`, mixed compare, `??` on missing root); parent/child restart pairs bank together |
| `sla: MAX_DURATION` | 5 | sla-*, flow-concurrency-sla-fail-* | gap + harness limit | M-L | needs a monitoring loop AND driver time model change |
| `Loop` own `outputs:` | 5 | loop-outputs*, if-in-parallel | gap (STORE/AUTO 2 deferred by ruling) | M (S for 3 non-STORE) | evaluate `outputs:` at loop end; STORE needs W9a store |
| timing/latency | 4 | retry-failed-*-duration, loop-until-restart, waitfor-child-task-warning | permanent-ish (model Kestra latency) | L / not worth | would need a poller-latency model; user already chose to baseline retry-failed-task-duration |
| order-pair harness limit | 4 | dag, full, if, parallel-disabled-tasks | permanent (harness) | L | no clock; only a harness/driver change can bank |
| invalids over-accepted | 4 | dag-invalid-subtask, ... | gap | S each | validator rules (NotNull, regex dialect, unknown property, seam) |
| Loop unattributed (inferred) | 4 | loop-object, loop-object-in-list, if-in-flowable, retry-flowable-parallel | gap | S-M | needs a diff first; likely item/jq rendering or Loop-level retry |
| Pause behavior/errors/onPause | 3 | pause-behavior, pause_on_pause, pause-errors-... | decided refusal (gap) | M | `Pause` handler semantics, WARN/CANCEL, errors sub-run |
| flow `outputs:` / SECRET | 3 | flow-with-outputs-failed, subflow-secret-output-* | gap / harness key | S-M | parts may already exist in `worker/subflow.rs`; re-measure |
| WorkingDirectory + runIf render | 3 | task-runif-workingdirectory, ... | gap | S-M | render context inside a block, not isolated |
| Subflow retry accumulation | 2 | retry-subflow, subflow-parent-retry | gap | M | state machine rule 1 |
| missing Pebble functions | 2 | errors, variables | gap | M | `errorLogs()` needs log store; `render()` |
| Loop `errors:` | 1 | loop-switch-failed | gap | S-M | add field + sub-execution handling |
| parallel in-flight kill | 1 | parallel-fail-with-flowable | gap | M | kill path from `advance()` |
| retry `warningOnRetry` | 1 | retry-success | gap (inferred) | S | WARNING on retried success |
| AllowFailure block `retry:` | 1 | retry-with-flowable-errors | deliberate (decided non-goal) | M if reversed | spec 2 |
| PurgeLogs scope | 1 | purge_logs_full_arguments | deliberate, permanent | - | user ruling 2026-10-18 |

**Corrections, 2026-10-29 (package #6, spec §2.2 items 1–6; the rows above are the 2026-10-18 record).**
- `Loop` own `outputs:`: evaluated **per iteration** at each sub-execution's end, not "at loop end"; STORE did not need the W9a store beyond one Ion file write per iteration. All 5 entries banked by #6.
- "Loop unattributed (4)": `if-in-flowable` (the `equals` operator, #5a), `loop-object` and `loop-object-in-list` (the `json` test, #5b), `retry-flowable-parallel` (a `Loop`'s `retry:` not inherited by its iterations, banked by #6). None was a `Loop`-outputs cause.
- Flow `outputs:` / SECRET (3): not stale; nothing evaluated flow outputs. All 3 banked by #6: `flow-with-outputs-failed` (evaluation at the terminal), `subflow-secret-output-child` and `-parent` (the oracle's egret has no master key, like Kestra's harness, so both fail as in Kestra; the "harness key" row did not need a keyed harness).

### 4. Unblock ranking (single construct -> entries banked, upper bound / strict)

1. **`finally:`** 11 upper (8 strict: finally-dag/flow x3/parallel/sequential x3 need nothing else; `finally-loop*` also need Loop `errors:`, `restart-with-finally` has a runIf render cost; 3 more secondary: after-execution-finally, task-runif-taskswithstate, pause-errors).
2. **`afterExecution:`** 9 upper (about 6-7 strict). **Build 1 and 2 as one "end hooks" package: about 20 upper, 14-15 strict (about 17-24% of the baseline)**, and it also unlocks 2 of C2/Pause combos.
3. **C2** 12 (in progress); 11 strict, `task-runif-taskswithstate` needs `finally:`.
4. Renderer divergences 8 (each its own small fix; 4 banked by fixing the Infinity case alone: restart-child/parent/loop/parent-loop).
5. `Loop` `outputs:` 5 (3 without STORE).
6. `sla:` 5, but harness-blocked, so low yield per effort.
Overlap note: after C2 + `finally:` + `afterExecution:` land, 84 would drop to roughly 84-12-20 = 52.

---

## Appendix B — egret workflow engine vs Kestra OSS feature surface (2026-10-18)

How this was measured: by reading the code only. No cargo or docker was run.

- **Kestra:** the `data-portal/kestra` checkout at `96893b589` (2.0.0-SNAPSHOT), which is the programme's source pin.
- **egret:** the `egret-coretasks` worktree. Paths are relative to `crates/egret-workflow/src/` unless another root is given.
- **Group C2** (`SetVariables`, `UnsetVariables`, `Labels`) is counted as **in progress**.

**Kestra 2.0 already dropped a lot.** At this pin, Kestra core has no `ForEach`, `ForEachItem`, `EachSequential`/`EachParallel`, `Template` or `Flow` (old subflow) task, and no condition classes at all: there is no `io.kestra.plugin.core.condition.*`. Flow-level `pluginDefaults` is gone too. Conditions became `when:` expressions plus the date functions (`isWeekend`, `isDayWeekInMonth`, ...). No class under `plugin/core` carries `@Deprecated`. The only aliases are `LoopUntil`'s `WaitFor` (`flow/LoopUntil.java:67`) and the `io.kestra.plugin.fs.http.*` names on the http classes.

**What "supported" means here.** Supported means it runs with Kestra semantics. Partial means it runs, but some properties or behaviours are refused or ignored. Missing means it is not implemented. Out means a decision was recorded to leave it out. In egret's own `spec/schema/property-treatment.json`, **"honoured" only means the key survives the parse; it does not mean the key executes.** That matters below for `finally` and `afterExecution`.

---

### 1. Core task types (`io.kestra.plugin.core.**`)

Out of the count are: abstract classes and interfaces; the purge-behaviour subtypes (`kv.Key`, `kv.Version`, `namespace.Version`, `flow.Version`), which egret handles inside `PurgeKV` and `PurgeFiles`; and helpers (`SchedulableExecutionFactory`, `WebhookInputRenderException`). The 20 dashboard chart and data classes and the 4 `preview.*` file renderers are UI-side. They are listed once, at the end.

**Tasks: 49.** 38 are supported (11 of those partially), 3 are in progress (C2) and 8 are missing.

| Kestra item | egret status | evidence |
|---|---|---|
| debug.Return | supported | spec/registry.rs:194, worker/handlers/ret.rs |
| execution.Assert | supported (C1). No metrics, by decision D1 | registry.rs:220, handlers/assert.rs |
| execution.Exit | supported (executor-level) | registry.rs:206, executor/exit.rs:92, plan.rs:1335 |
| execution.Fail | supported | registry.rs:199, handlers/fail.rs |
| execution.Labels | **in progress (C2)** | docs/en/specs/2026-10-18-workflow-core-tasks-design.md §3.3 |
| execution.SetVariables | **in progress (C2)**, migration 0196 | core-tasks spec §3.2 |
| execution.UnsetVariables | **in progress (C2)** | core-tasks spec §3 |
| execution.PurgeExecutions | **missing** | no row in TASK_TYPES (registry.rs:91-351) |
| flow.AllowFailure | supported. A block `retry:` is refused | plan.rs:1267, flowable/allow_failure.rs, validate `unsupported_allow_failure_retry` |
| flow.Dag | partial: no `finally:`. A disabled node is handled differently on purpose (plan.rs doc on flatten_list) | plan.rs:1368, models/task.rs:348 |
| flow.If | partial: no `finally:` | plan.rs:1288, models/task.rs:302 |
| flow.Loop | partial: no `errors:`/`finally:`, and STORE-mode `outputs` stays baselined | plan.rs:1345, models/task.rs:407; programme spec §9 W9a "What is still not true" |
| flow.LoopUntil (+ `WaitFor` alias) | supported. An unparseable `checkFrequency.*` or `failOnMaxReached` is refused | plan.rs:1415, plan.rs:1495-1515 (`loop_until_gap`) |
| flow.Parallel | partial: no `finally:` | plan.rs:1280, models/task.rs:274 |
| flow.Pause | partial: `tasks`, `errors`, `behavior` and `onPause` are refused; `onResume` (resume with inputs) is not supported; `finally` is absent | plan.rs:825-839 (`pause_gap`), flowable/pause.rs:52-58, routes.rs:2747 (resume takes no body) *Corrected 2026-11-15 (7c): `onResume` and resume with inputs are supported; resume-validate exists; resume-from-breakpoint is still not.* |
| flow.PurgeFlows | **missing** | not in TASK_TYPES |
| flow.Sequential | partial: no `finally:`, and the key is silently dropped by serde | plan.rs:1260, models/task.rs:253-261 |
| flow.Sleep | supported | registry.rs:235, handlers/sleep.rs |
| flow.Subflow | partial: `revision`, `labels`, `inheritLabels`, `scheduleDate` and `restartBehavior` are not modelled; `namespace`, `flowId`, `inputs`, `wait` and `transmitFailed` are | plan.rs:1340, models/task.rs:481-510 vs kestra flow/Subflow.java:87-144 |
| flow.Switch | partial: no `finally:` | plan.rs:1308, models/task.rs:326 |
| flow.WorkingDirectory | implemented on Docker and Kubernetes (#17b); the chart refuses Docker in production | plan.rs:1276; docs/en/specs/2026-10-16-workflow-working-directory-design.md:3,112 |
| http.Request | **missing**. A `core.http` registry row exists with no handler, so it is refused at publish and start as `task_type_not_served`. *2026-10-28: supported (#4), alias `fs.http.Request`; `core.http` removed* | registry.rs:161; crates/egret-bin/src/main.rs:1861-1864 |
| http.Download | **missing**. *2026-10-28: supported (#4), alias `fs.http.Download`* | not in TASK_TYPES |
| http.SseRequest | **missing**. *2026-10-28: supported (#4)* | not in TASK_TYPES |
| kv.Set / Get / GetKeys / Delete / Put / PurgeKV | supported (6). Divergence: writes only to the flow's own namespace | registry.rs:321-350, handlers/kv.rs; W9c spec §15 |
| log.Log | supported (alias `core.log`) | registry.rs:189 |
| log.PurgeLogs | supported (C1). Scoped to the flow's own namespace and its children | registry.rs:229, handlers/purge_logs.rs |
| metric.Publish | **missing**. egret has no metric store | core-tasks spec D1 |
| namespace.UploadFiles / DownloadFiles / DeleteFiles / PurgeFiles | supported (4) | registry.rs:296-316, handlers/namespace.rs |
| output.OutputValues | supported (C1) | registry.rs:213, handlers/output_values.rs |
| runner.Process (task runner) | **deliberately out**: refused, and only the Docker and Kubernetes runners exist | W5a spec; scripts/mod.rs:200 (`runner` refused) |
| storage.Write / Size / Concat / Split / Reverse / DeduplicateItems / FilterItems / Delete / PurgeCurrentExecutionFiles | supported (9) | registry.rs:245-290, handlers/storage.rs |
| storage.PurgeStorage | **missing** | not in TASK_TYPES |
| templating.TemplatedTask | **missing** | not in TASK_TYPES |
| dashboard.chart.* / dashboard.data.* (20), preview.* renderers (4) | out (Kestra UI dashboards and previews; nothing to do with flow execution) | n/a |

**egret-only task rows that are registered but have no handler (6 of them).** They publish nowhere, because `task_type_not_served` refuses them: `egret.sql`, `egret.dataapi.call`, `egret.dataset.refresh`, `egret.report.send`, `core.http`, `core.slack`. Evidence: egret-bin/src/main.rs:1835-1864. In practice the egret-native platform tasks do not run in production. *(2026-10-28, #4: `egret.sql` is served on every deployment; `core.http`, `core.slack` and `egret.dataset.refresh` are removed; `egret.dataapi.call` and `egret.report.send` remain registered and unserved.)*

**Script tasks (separate Kestra plugin repositories).** These are supported: `scripts.shell.{Commands,Script}` and `scripts.python.{Commands,Script}` (registry.rs:116-135). Python's `packageManager`, `pythonVersion`, `dependencyCacheEnabled` and uv auto-install are refused (#17d: `dependencies` honoured with pip, 2026-12-01; the uv/`packageManager`/`pythonVersion`/cache properties are kept refused, §3.1/§3.2), and so are `targetOS` and most Docker options (scripts/mod.rs:200-247). node, R, Julia, Ruby, Go and the rest are missing; W5a spec §10 says they are "addable later".

---

### 2. Flow-level properties (`AbstractFlow`, `Flow`)

| Kestra item | egret status | evidence |
|---|---|---|
| id, namespace, description | supported | models/flow.rs:40-43 |
| inputs | partial (see the input table below) | models/flow.rs:49, models/input.rs |
| outputs | supported | models/flow.rs:51 |
| variables | supported (`vars`) | models/flow.rs:53 |
| labels | supported | models/flow.rs:46 |
| tasks, errors | supported | plan.rs:1148-1157 (`flatten_flow`) |
| **finally** | **missing, and silent**. It is parsed (flow.rs:82) but `flatten_flow` plans only `tasks` and `errors`; `Plan` has no finally list (plan.rs:20-28). There is no warning, and schema treatment calls it "honoured" | plan.rs:1148-1157; oracle-exec/README.md:3213 ("unclaimed") |
| **afterExecution** | **missing, and silent**: parsed (flow.rs:92), drawn by `graph/`, never planned | plan.rs:1148-1157; oracle-exec/README.md:3215 |
| retry (flow-level) | supported (Constant, Exponential, Random; RETRY_FAILED_TASK and CREATE_NEW_EXECUTION) | executor/retry.rs:21-27,133 |
| concurrency (limit + QUEUE/CANCEL/FAIL) | **missing, warned** (`not_yet_enforced`) | spec/validate.rs:173-176, 844 |
| sla: EXECUTION_ASSERTION | supported | sla.rs |
| sla: MAX_DURATION | **missing, warned** | sla.rs header; validate.rs:130-140 |
| checks (BLOCK/FAIL/CREATE_EXECUTION) | **missing, warned** | validate.rs:176, 927 |
| quotas (EE) | warned; Kestra itself treats this as EE-only | validate.rs:177, 897 |
| disabled | supported | routes.rs:2288, trigger/flow.rs:808, webhook_routes.rs:603 |
| triggers | partial (see section 4) | validate.rs:178-181 |
| pluginDefaults | refused at save. Kestra 2.0 removed it as well, so this agrees with Kestra | validate.rs:357-368 |
| workerSelector (formerly workerGroup) | ignored (dropped by serde) | models/flow.rs:30-31 |
| policyRefs (EE) | ignored | models/flow.rs:32-35 |
| revision, updated, deleted, tenantId | egret-managed (versions table) | models/flow.rs:26-29 |

**Input types (Kestra's `Type` enum has 20).** All 20 parse (models/input.rs:19-41), with `item_type` and `allowedFileExtensions`. *Updated 2026-10-28 (#3a):* `models::Input` now also keeps `validator`, `min`, `max`, `after`, `before`, `values`, `expression`, `allowCustomValue`, `isRadio` and `autoSelectFirst`, and the start path checks them. The rows below are the 2026-10-18 record, with the #3a result in the last column; #3b changed only the `dependsOn` row (and the run form, below the table).

| Kestra item | egret status (2026-10-18) | after #3a |
|---|---|---|
| STRING, INT, FLOAT, BOOL, JSON, ARRAY, MULTISELECT | partial: structured types are JSON-coerced at render time (worker/render.rs:856-905). INT `min`/`max`, FLOAT bounds, STRING `validator` regex, SELECT/MULTISELECT `values`/`allowCustomValue` and ARRAY item validation are **not modelled**, so they are dropped silently | checked at start (`inputs_check.rs`). JSON `jsonSchema` is still unchecked |
| DATETIME, DATE, TIME, DURATION | partial: passed as strings, with no `after`/`before`/`min`/`max` validation | checked at start; the posted string is stored |
| FILE | supported (upload, `kestra://`, extension allowlist, which is stricter than Kestra) | unchanged; a required FILE is satisfied by its upload |
| SECRET, URI, EMAIL, YAML, ION | partial: parse only, no type validation | checked at start; a SECRET `validator` sees the clear value before sealing |
| FORM, REUSABLE_INPUTS (EE) | parse only | unchanged |
| `required` | **not enforced at manual, API, webhook or flow-trigger start**. Only backfill checks it (triggers/backfill.rs:311-315) | enforced at manual, API, webhook, schedule, backfill and Subflow start (`Missing required input:<id>`); Flow-trigger starts are not checked, as in Kestra |
| `defaults` | supported, coerced by declared type | unchanged; a literal default is validated at start, a templated one is not |
| `prefill`, `dependsOn`, `displayName` | parsed. `dependsOn` is not supported in the UI (W7a §13) | `dependsOn` is evaluated at start (disabled inputs skip `required`); the run form notes an input that `dependsOn` turns off (from the validate endpoint, on submit) but does not hide it; the form has no control for `isRadio` or a SELECT custom value |

---

### 3. Task-level properties (`Task.java`)

| Kestra item | egret status | evidence |
|---|---|---|
| id, type, description | supported | models/task.rs:25-27 |
| retry (Constant, Exponential, Random; maxAttempts, maxDuration, behavior) | supported | models/task.rs:667-690, executor/retry.rs |
| retry.warningOnRetry | **missing, silent**: parsed, read into the policy, no effect | executor/retry.rs:135 (only reader) |
| timeout | supported (worker) | models/task.rs:29, worker/timeout.rs |
| disabled | supported (removed at plan time, as Kestra does) | plan.rs:1160-1200 |
| runIf | supported (SKIPPED) | models/task.rs:52, executor/flowable |
| allowFailure, allowWarning | supported (WARNING state) | models/task.rs:66,72, executor/allow_failure.rs |
| logLevel | ignored on core tasks and flowables; **refused** on script and plugin tasks | scripts/mod.rs:194-207; plugins/mod.rs:225 |
| logToFile | same as logLevel | same |
| workerSelector | same (no worker routing) | same |
| taskCache | same | same |
| assets (lineage) | same | same |
| version (plugin version) | same | same |
| policyRefs (EE) | same | same |
| `finally:` on flowables (AbstractBranch) | only on AllowFailure. Sequential, Parallel, If, Switch, Dag, Loop, LoopUntil and Pause drop it silently | models/task.rs:253-565 |
| `{{ task.type }}` on a flowable | divergence: renders nothing | oracle-exec/README.md:3216 |

---

### 4. Triggers and conditions

| Kestra item | egret status | evidence |
|---|---|---|
| trigger.Schedule (cron, withSeconds, timezone, inputs) | supported | models/trigger.rs:110-160, scheduler/fire.rs |
| Schedule.recoverMissedSchedules | supported | scheduler/fire.rs:433 |
| Schedule.lateMaximumDelay | supported | trigger/schedule.rs:1368 |
| Schedule backfill (create/pause/delete, bulk) | supported | triggers/backfill_routes.rs:362-496 |
| Schedule `when:` (the 2.0 replacement for conditions) | **refused** (`UnsupportedWhenCondition`) | trigger/schedule.rs:1282,1354 |
| trigger `stopAfter` | **missing, silent**: parsed, nothing reads it | models/trigger.rs:52-60 (doc on `stop_after`) |
| trigger `labels` | supported on Flow, ignored on Schedule and Webhook | spec/schema/README.md:100-105 |
| trigger `disabled` + per-trigger enable/disable API | supported | triggers/switch.rs, triggers/routes.rs:987,1030 |
| trigger.ScheduleOnDates | **missing** (Leaf trigger, `not_yet_enforced` warning) | models/trigger.rs:75-80 |
| trigger.Webhook (key, inputs, fetchType, multipart) | supported. Anonymous route, concurrency guard | webhook_routes.rs:10,460 |
| Webhook `wait`, `returnOutputs`, `responseContentType`, `responseCode` | **refused** (409 on fire, removed from the editor) | trigger/webhook.rs:335-360 |
| trigger.Flow (states, inputs, dependsOn, window, mode, minSatisfied) | supported (W13a/b). Divergence: window rows cascade on listener delete; an expired window is replaced | models/trigger.rs:217-327, flow_trigger/, W13 spec:240,258 |
| http.Trigger (polling HTTP) | **missing** | Leaf trigger |
| trigger.McpToolTrigger | **missing** | Leaf trigger |
| polling and realtime plugin triggers (jdbc.Trigger, Kafka, ...) | **deliberately out** (W5b §11) | plugin-host EgretPluginHost.java:536 refuses AbstractTrigger |
| Conditions | Kestra 2.0 has no condition classes. Their replacement, `when:` with the date functions, is refused on Schedule (above). The functions themselves exist in egret | runners/functions.rs |
| Trigger unlock / restart (TriggerController) | missing. egret's claim model has no lock to release | – |

**Correction, 2026-10-26 (package #1, item 6):** the row "Schedule.lateMaximumDelay | supported | trigger/schedule.rs:1368" is wrong. It is refused when the scheduler syncs the trigger (`trigger/schedule.rs:1368-1371`, shown as the trigger row's `last_error`), so the trigger never fires; since package #1 it is also warned at publish (`schedule_not_resolvable`, naming #11). The row above is left as the 2026-10-18 record.

---

### 5. Execution operations (Kestra `ExecutionController` and friends vs egret REST)

egret routes are under `/api/ws/{ws}/workflows`.

| Kestra endpoint | egret status | evidence |
|---|---|---|
| POST /executions/{ns}/{id} (start, multipart inputs) | supported | routes.rs:2381 |
| POST /{ns}/{id}/validate (validate inputs) | supported (#3b): always 200, every input with its errors, SECRET masked, no side effects, `WF_MANAGE`. `checks` is always empty; FILE readability is not checked. JSON body, not Kestra's multipart (recorded divergence) | crates/egret-workflow/src/routes.rs (`validate_execution_inputs`), inputs_check.rs |
| GET /search, GET /{id}, GET /{id}/flow | supported (list with state/namespace/flow/parent/time filters, detail) | routes.rs:1838,1913 |
| GET /{id}/graph | supported | routes.rs:1314 |
| GET /{id}/file, /file/metas, /file/preview | supported | storage/routes.rs:255,322,350 |
| logs GET /{id} | supported (paged) | routes.rs:2064 |
| logs follow (SSE), logs download, logs delete | missing (polling only) | W7b §10 *Corrected 2026-11-16 (7d): download is `GET …/executions/{id}/logs/download` (`workflow:read`, capped at 100 000 lines with a truncation line, streamed) and delete is `DELETE …/executions/{id}/logs` (`workflow:manage`); spec §5 divergences 5 and 7. Logs follow (SSE) is still missing.* |
| GET /{id}/follow, /follow-dependencies (SSE) | missing | W7b §10 |
| POST /{id}/actions/resume | partial: resumes all Pause runs; no `onResume` inputs; no resume/validate; no resume-from-breakpoint | routes.rs:2747 *Corrected 2026-11-15 (7c): `onResume` and resume with inputs are supported; resume-validate exists; resume-from-breakpoint is still not.* |
| POST /{id}/actions/pause | missing | – *Corrected 2026-11-16 (7c): pause by hand exists: `POST …/executions/{id}/pause`.* |
| DELETE /{id}/actions/kill (cascade) | supported (KILLING to KILLED, cascade default true) | routes.rs:3025; kill-and-exit spec D1-D6 |
| POST /{id}/actions/replay, /actions/replay-with-inputs | partial: egret's "replay" re-runs the WHOLE execution from the frozen source. There is no replay from a chosen taskRunId, no replay-with-inputs and no revision choice. *(2026-11-14, 7b: supported. Replay from a task run, on a chosen source (frozen, current or `version:N`, with the `revision` alias) and with new inputs; breakpoints are refused.)* | routes.rs:2822-2850; now `routes.rs` `replay_execution` (`POST /api/ws/{ws}/workflows/executions/{id}/replay?taskRunId=&source=`) |
| POST /{id}/actions/restart (resume failed tasks in place) | **missing** *(2026-11-13, 7a: supported. Restart in place of a FAILED or PAUSED execution, same ids; end-hook runs removed)* *(2026-11-14, 7b: restart with a revision supported. `source=current` or `version:N` (or `revision=N`) creates a new execution that copies the task runs and resets the failed ones, labelled `system.restarted`)* | `routes.rs` `restart_execution` (`POST /api/ws/{ws}/workflows/executions/{id}/restart?source=`) |
| POST /{id}/actions/change-status, /actions/state (force a task-run state) | **missing** *(2026-11-13, 7a: supported (7a). Task-run state to SUCCESS, WARNING, FAILED or CANCELLED, then restart in place; execution status; no-op change is 409)* | `routes.rs` `set_task_run_state` (`POST /executions/{id}/task-runs/{task_run_id}/state`), `set_execution_status` (`POST /executions/{id}/status`) |
| POST /{id}/actions/labels | missing (C2 adds the task, not the API) | – *Corrected 2026-11-16 (7d): `POST …/executions/{id}/labels` replaces the visible label list; waits for the execution to be idle, caps count and lengths, `workflow:manage` (spec §5 divergences 5, 6, 8).* |
| DELETE /{id} (delete execution + logs/metrics/storage) | **missing** | – *Corrected 2026-11-16 (7d): `DELETE …/executions/{id}` deletes an ended root with its logs (and storage with `deleteStorage`); refuses a running one (409 `not_terminated`), one with dependents (409 `has_dependents`) and a non-root (409 `not_a_root`); `deleteLogs=false` is refused, `deleteMetrics` does nothing (spec §5 divergences 1-4, 9).* |
| POST /{id}/actions/eval (expression debugger) | missing (`ExpressionController.render` is missing too) | – |
| unqueue, force-run (concurrency queue) | missing, because concurrency is not enforced | – |
| every `by-ids`/`by-query` bulk op (kill, restart, replay, resume, pause, labels, delete, change-status) | missing | W7b §10 |
| export CSV, distinct-field-values, average-duration, latest | missing | – |
| webhook endpoints | supported (anonymous) | webhook_routes.rs |
| OutputController / MetricController | outputs come back in the execution detail; **metrics missing** | – |
| Flow API: CRUD, validate, revisions, graph | supported (plus a draft/publish split, which is an egret design) | routes.rs:608-1283 |
| Flow API: import/export, bulk enable/disable/delete, search-in-source/replace, validate task/trigger, delete revisions | missing | W7a §13 |
| Namespace: list/get/dependencies, files (full), KV (full, plus revisions and inheritance) | supported | routes.rs:3159-3328, storage/nsfiles/routes.rs, storage/kv/routes.rs |
| Secrets API (namespace secrets, inherited-secrets) | missing in the workflow API. egret has its own typed-secrets store | – |
| Plugin docs API (schemas, icons, versions) | partial: `GET /schema` serves a trimmed flow JSON schema | routes.rs:932 |
| Concurrency-limit search, Blueprints, Dashboards, AI, MCP, Apps | missing or out | – |

On the frontend, the execution page offers Resume, Replay and Kill only (frontend/src/components/workflows/executions/actions.ts).

---

### 6. Pebble functions, filters and tests

The engine side was measured in `oracle/name-surface.txt`: 63 filters, 37 functions and 8 tests, from Kestra `Extension` plus Pebble core. Everything Kestra itself registers is ported (`runners/filters.rs` registers 35 filters; `runners/functions.rs`), except the items below.

**Functions, missing or refused**

- `render`, `renderOnce`: refused, "not yet". `{{ render(vars.x) }}` is very common in real flows (functions.rs:304-311).
- `errorLogs`: refused. It is common in `errors:` notification handlers (functions.rs:312).
- `subflow`: refused (functions.rs:313).
- `http`: deliberately refused (SSRF from the control plane) (functions.rs:237).
- `secret`: deliberately confined. **It resolves only on `kestra.*` plugin tasks.** Script tasks, Log, inputs, runIf and triggers all refuse it, because a rendered secret would sit in the pod spec (functions.rs:242-254). In practice every Kestra flow that does `env: {TOKEN: "{{ secret('X') }}"}` on a script fails.
- Pebble core `max`, `min`: missing. `i18n`: out.

**Filters, missing (all from Pebble core)**

`abbreviate`, `base64encode`, `base64decode`, `merge`, `numberformat`, `rsort`, `sha256`, `urlencode`, `raw`, `nl2br` (name-surface.txt:66-152). `escape` supports only the HTML strategy (`js`, `css` and `url_param` are refused).

**Tests, missing**

`null`, `empty`, `map`, `json`. `{{ x is null }}` is a Kestra idiom (especially `kv(..., errorOnMissing=false) is null`), and it fails with "unknown test" (name-surface.txt:215-240; W9c spec §15).

**Other divergences.** Chained comparisons evaluate eagerly. Names beginning `kestra_` are reserved. Exact-decimal arithmetic fails rather than going through BigDecimal (W9c §15).

---

### 7. Plugin ecosystem (`plugin-host/`)

| Kestra item | egret status | evidence |
|---|---|---|
| Interfaces run | `RunnableTask` only. Triggers (`AbstractTrigger`), flowables and dynamic-result tasks are refused by name at save since #18c: flowable and dynamic types via the catalog `excluded` map (synthetic and capability-ahead until 18e admits a jar that carries one; egret runs flowables natively, and a possible 18f would run them in the host), and the 3 admitted JDBC triggers, which are refused naming #18d | plugin-host/src/main/java/io/kestra/core/runners/EgretPluginHost.java:536-541 |
| Spelling | `type: kestra.<FQCN>`; the catalog is baked from `plugins.lock` | plugins/catalog.json |
| Jars | **3 jars, 9 classes**: jdbc-postgres (Query, Queries, Batch, CopyIn, CopyOut), jdbc-mysql (Query, Queries, Batch), jdbc-trino (Query), all 2.0.0 | plugin-host/plugins.lock |
| Governance | per-workspace feature `workflow_kestra_plugins` (off by default) plus `allowed-types` globs and the `workflow:use_secrets` permission; adding a jar is a reviewed PR | programme spec §11 Q3 |
| RunContext gaps (exit code 4) | `namespaceKv()` is bridged since #18a: reads see the flow's own namespace and its children, writes go to its own namespace only, applied by the handler on exit 0 through the `core.kv` write path (not a fenced transaction), egret's KV caps apply; capability-tested, no admitted jar uses it yet. The other nine are kept by design: `localPath()`, `encrypt`/`decrypt` and `acl()` (§3.1); `sdk()`, `services()`, `getTaskProperty()`, `cloneForPlugin()` (nested task runners), `inputAndOutput()` and `logFileURI()` (§3.2). Namespace-file writes also stay refused | ShimRunContext.java:296-395 |
| Rendering | Served in part by #18b (the "Deferred and per-row rendering" item of #18): `ShimRunContext.render*` is Kestra's own `VariableRenderer` over a masked `variables` snapshot in `task.json` plus per-call extra variables, so deferred-with-extra-vars and per-row rendering work for runtime-constructed templates. Capability-tested only, as no admitted jar uses it yet. Known gaps, moved to 18e: (a) raw property passthrough, since a per-row-var template placed inside a property is pre-rendered by egret at dispatch and never reaches the host raw; (b) `secret()` inside a host render is unsupported, the host has no secret source and the snapshot is secret-free; (c) double render, an already-rendered value holding a literal `{{`, `{%` or `{#` is rendered again by the host (the admitted jars are brace-free, so safe) | ShimRunContext.java:43; #18b spec §6 |
| Metrics | `metric()` writes a DEBUG log line only | ShimRunContext.java:45 |
| Storage | internal storage (STORE/FETCH) and read-only namespace files are bridged | W9a §9.1, W9b §10 |
| Cost and limits | 1.6-3.6 s of JVM start per attempt (so a short `timeout` never runs the plugin); outputs not masked; StarRocks queries outlive the task timeout | W5b spec §12 |

---

### 8. Deliberate divergences recorded in the specs

1. Containers and plugins sit behind workspace features (off by default) plus a global image/type allowlist. This is stricter than Kestra OSS (W5a, W5b).
2. The `Process` task runner is refused, and the Docker runner is refused by the chart in production (W5a §10-11).
3. `secret()` is only allowed in plugin tasks. `secret()` inside a KV `Set`/`Put` value is refused at publish (functions.rs:242; W9c §15).
4. `http()` is refused, to stop SSRF (starrocks-timeout-and-http spec §2).
5. A FILE input's `allowedFileExtensions` is enforced; Kestra does not enforce it (W9a §2).
6. KV, namespace-file writes, `PurgeKV`, `PurgeFiles` and `PurgeLogs` are confined to the flow's own namespace and its children. Kestra OSS has no check (W9b, W9c, core-tasks spec). Plugin KV is reachable through `namespaceKv()` since #18a (before, only through `core.kv` tasks): a plugin reads its own namespace and its children but writes only its own namespace, and this path is capability-tested only, as no admitted jar uses it yet.
7. KV value size and density caps, and caps on numbers' digits (W9c §15).
8. A soft-deleted namespace file's history stays visible (W9b R1).
9. Flow-trigger windows cascade on listener delete, and an expired window is replaced rather than dropping the event (W13 spec:240,258).
10. Publish freezes references (a flow is rigid to renames) (programme spec §11 Q2).
11. Draft/publish split; no flow-level `pluginDefaults` (agrees with Kestra 2.0).
12. Kill on a terminal execution answers 409 in every case; a paused execution is killed without a worker (kill-and-exit D2, D3).
13. `Assert` emits no metrics; `PurgeLogs.purgeNonExecutionLogs` is a no-op (core-tasks D1, D2).
14. A Dag node that is disabled is dropped together with its edges; Kestra hangs in that case (plan.rs flatten_list doc).
15. Unknown and unsupported properties are refused by name on script and plugin tasks, but ignored on core tasks (scripts/mod.rs:194).
16. Log lines stay in Postgres with retention, not object storage (§11 Q1).

**Closed, 2026-10-26 (package #1, item 8):** item 15 above ("Unknown and unsupported properties are refused by name on script and plugin tasks, but ignored on core tasks") is closed by package #1. An unknown key on a core task, a flowable, the flow, a trigger, an input, an output or a nested bean is now an `unknown_property` error at publish, as Kestra refuses it; a key Kestra accepts and egret does not act on is a `not_honoured` warning naming the package that lifts it. The item above is left as the 2026-10-18 record.

**Decided, 2026-12-03 (package #20):** items 8, 9 and 12 above are resolved after measuring Kestra `96893b589` (user-approved dispositions).
- **Item 8 (soft-deleted namespace-file history) — KEPT (deliberate).** Kestra's `getFileRevisions` 404s once the latest row is soft-deleted but keeps the data; egret's visible, readable history (R1) is non-destructive and has audit/restore value — Kestra's hiding is not a bug. Pinned by `tests/nsfiles_api.rs`/`nsfiles_store.rs`/`nsfiles_tasks.rs`.
- **Item 9 (flow-trigger windows) — KEPT (deliberate), both halves.** 9a: Kestra does no cleanup on listener/flow delete, orphaning the window (a re-created flow inherits stale results); egret's FK cascade (migration 0158) is safe — pinned by `tests/flow_trigger_windows.rs::deleting_a_listener_cascades_its_window`. 9b: Kestra drops the first post-expiry event (nondeterministically, via a tenant-wide purge that runs on unrelated traffic); egret replaces the expired window and counts the event — pinned by `…::an_expired_window_does_not_count`.
- **Item 12 (kill on a terminal execution) — ALIGNED.** The 2026-10-18 record ("answers 409 in every case") was imprecise: Kestra returns 409 only when `isOnKillCascade=false`. egret now matches (#20): a terminal execution with no live `afterExecution:` run returns 409 with `cascade=false` but **202** with `cascade=true` (the default) — its own state untouched, still-live subflow/loop descendants killed. The §3.1 carve-outs (terminal + live `afterExecution:` accepted; paused killed without a worker) are unchanged. **Follow-up — CLOSED 2026-12-03 (follow-ups cleanup):** the bulk-kill pre-flight is now cascade-aware too — a default-cascade bulk kill of a terminal execution is accepted and cascades (the unloadable-row arm honours cascade as well).

**Follow-ups cleanup ("Nhóm A"), 2026-12-03:** a batch package swept the small review-deferred follow-ups from #18d-2b / #19 / #20 (all merged). Built: (1) `secret()` is now allowed in a plugin polling-trigger's **properties** (the save-time refusal is lifted; the host injects at poll time — closes the #18d-2b `secret()`-in-trigger follow-up; `when:` stays refused); (2) the bulk kill is **cascade-aware** (above); (3) the unloadable-row force-close honours `cascade`; (4) `POST /flows/source/replace/line` (line/column single-match replace, egret 1-based column); (5) the flow **export** responses carry a binary openapi schema (`ZipBytes`); (6) flow source **search + replace** gain Kestra's `scope` (ALL|TASKS|TRIGGERS|INPUTS), paging (`page`/`size`, default 1/10, cap 500, `{results, total}`) and `editable`. **Deliberately LEFT (recorded):** flow source **search has no per-object read filter** — it matches `list_flows` (workspace-level read); adding one would make search diverge from list. **Still owed (Nhóm B, M each):** #19 zip import (needs a `zip` crate), #3 `jsonSchema`/FORM/REUSABLE_INPUTS, #4 `egret.dataapi.call`/`report.run`/`run_as`/per-workspace egress allowlist; plus realtime plugin triggers (#18) and #17's extra script languages.

---

### 9. Missing that matters (ranked by impact on real-world flows)

| # | Gap | Why it matters | Size |
|---|---|---|---|
| 1 | **Flow-level `finally:` and `afterExecution:` do not run, and nothing tells the author.** Flowable-level `finally:` is also dropped on every flowable except AllowFailure | Cleanup and notifications are skipped with no warning, a silent-correctness hole of the same class the no-silent-stall work closed. At minimum this should be a refusal or warning today | M (planner lists plus state machine; warning first is S) |
| 2 | **`io.kestra.plugin.core.http.Request` (and Download)**, the most used core task after Log, plus the six unserved `egret.*`/`core.*` rows (`egret.sql` above all) | Most real flows call an API or run SQL. Today that needs a container script or the JDBC plugin host (off by default) | M (Request/Download as worker handlers with an egress policy); `egret.sql` M (needs a QueryExecPort wiring) |
| 3 | **`secret()` outside plugin tasks** (script env, Log, http) | Almost every production Kestra flow passes credentials to scripts this way. Today it is a hard refusal. Needs a design that injects secrets (env from a k8s Secret or a file mount) rather than rendering them into the pod spec | M-L |
| 4 | **Input validation at start**: `required`, type coercion errors, SELECT `values`, STRING `validator`, min/max, date bounds | Executions start with missing or invalid inputs and fail later, or worse, run wrong. Kestra rejects them up front | M |
| 5 | **Execution restart (retry failed tasks in place) and replay-from-task** (plus change-status) | This is the primary operator recovery action in Kestra. egret can only re-run the whole flow | M-L |
| 6 | **Flow `concurrency:` limits** (QUEUE/CANCEL/FAIL), still warned only | Very common on scheduled pipelines to prevent overlapping runs | M |
| 7 | **`render()`, `errorLogs()`, the `is null`/`empty` tests, `max`/`min`, and the base64/urlencode/merge/numberformat/sha256 filters** | Common expression idioms that break pasted flows at render time | S-M (each filter S; `render` M because of recursion bounds) |
| 8 | **Schedule `when:` conditions** (`isWeekend`, `isDayWeekInMonth`...) and **`stopAfter`** (silent today) | The Kestra 2.0 replacement for conditions; business-calendar schedules | S-M |
| 9 | **WorkingDirectory on Kubernetes** | Production runs on k8s, so WorkingDirectory is effectively unusable in production | M |
| 10 | **Webhook `wait`/`returnOutputs`** (synchronous webhooks) | API-style flows | M |
| 11 | **Python `dependencies:`/uv**, and more script languages (node, R...) | Kestra 2.0 python idiom; the workaround is `beforeCommands` (#17d: `dependencies` honoured with pip, 2026-12-01; the uv/`packageManager`/`pythonVersion`/cache properties are kept refused, §3.1/§3.2) | S-M each |
| 12 | Subflow `labels`, `inheritLabels`, `revision`, `scheduleDate`; Pause `onResume` inputs and resume-with-inputs; Loop `errors:` | Approval and parameterised-subflow patterns | S-M each |
| 13 | Execution delete, labels API, bulk ops, SSE follow, expression eval endpoint | Operability and UX; not engine correctness | M total |
| 14 | `checks:`, `sla` MAX_DURATION, `metric.Publish` / metrics store, `ScheduleOnDates`, `http.Trigger`, `PurgeExecutions`/`PurgeFlows`/`PurgeStorage`, `TemplatedTask`, `retry.warningOnRetry` (silent) | Lower frequency. `warningOnRetry` and `stopAfter` should at least warn | S each (metrics store L) |

**Quick wins (S, low risk).** Turn the silent drops into named refusals or warnings: flow-level and flowable `finally`/`afterExecution`, `stopAfter`, `warningOnRetry`, Subflow's unmodelled keys, and the input validator keys. That is the same rule the no-silent-stall package applied to tasks.
