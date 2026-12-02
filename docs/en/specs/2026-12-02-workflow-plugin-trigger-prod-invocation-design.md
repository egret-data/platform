# Workflow plugin-trigger production host invocation — package #18d-2a design

**Status:** approved 2026-12-02 (brainstorming). User decisions in §1.3.
**Roadmap:** egret-workflow Kestra-parity, package **#18** ("Plugin host in full", roadmap line 93:
"Polling and realtime plugin triggers"). **Sub-package #18d-2a**, the first slice of the decomposed
**#18d-2** (plugin polling-trigger scheduler integration). **Base:** stacks on **#18d-1** (host
`evaluate-trigger` mode + the Rust `evaluate_trigger` seam); executes after #18d-1 merges. Task 0
records BASE and pins the seams. Touches the Rust plugin-trigger invocation path
(`crates/egret-workflow/src/worker/handlers/kestra.rs`, `worker/commands.rs`) and a startup
install-handle; it does **not** touch the scheduler (`fire.rs`), trigger-site validation, or the #18c
flip — those are **#18d-2b**.

## 1. Goal

### 1.1 What exists today

#18d-1 gave the host an `evaluate-trigger` mode and a Rust `evaluate_trigger` that drives it — but
**only through `LocalHost`**, which spawns a local `java` process. `LocalHost` is **test-only** (gated
behind `EGRET_TEST_PLUGIN_HOST=1` + a built `plugin-host/target` + JDK 25); it is not how egret runs
anything in production.

In production, a plugin **task** runs through a proven seam: the handler builds a **`TaskCommands`**
(container image + `exec java … EgretPluginHost run task.json`, `host_protocol`, env, input files) and
hands it to a **`TaskRunner`** (Docker/Kubernetes in production, a `Spy` in unit tests;
`worker/commands.rs`). The runner executes the host image in a container and egret harvests the
`::outputs::`/`::kv::`/`::{"trigger":…}::` markers from stdout via `ingest_line` (the `trigger` branch
is 18d-1's). egret already has a **process-wide install-handle** pattern for services the non-handler
code needs — `secrets::install` and `http::install_egress` set a global at startup.

### 1.2 The problem #18d-2a solves

For a trigger to fire in production, the **scheduler** (`fire.rs::fire_due`, #18d-2b) must evaluate a
plugin polling trigger — but the scheduler is **not** a task-handler context: it has no `TaskRunner`,
and `LocalHost` (local `java`) is never present in a deployed egret. #18d-2a builds the production
invocation:

1. **A production `evaluate_trigger`** that builds a `TaskCommands` for `EgretPluginHost
   evaluate-trigger task.json` and runs it through the **same `TaskRunner` seam** the task path uses,
   harvesting the `trigger` marker — with a **bounded timeout** so a slow/hung poll cannot wedge the
   scheduler pass.
2. **A process-wide runner install-handle** (mirroring `secrets::install` / `http::install_egress`),
   set at startup, so `fire_due` (#18d-2b) can obtain a `TaskRunner` without a handler context.

`LocalHost` is kept as the **test/e2e** `TaskRunner` impl (the non-vacuous Postgres proof from 18d-1);
production uses the real container runner.

### 1.3 User decisions (2026-12-02)

- **Decompose 18d-2 → 18d-2a (this) + 18d-2b** (after the 18d-2 Task 0 measurement). 18d-2a is the
  production-invocation piece; 18d-2b is the `fire_due` drive + #18c flip + execution start.
- **Reuse the `TaskRunner`/`TaskCommands` seam** (the proven task-run path), not a trigger-specific
  mechanism. Unit-test with the `Spy` runner, as the task tests do.
- **Process-wide install-handle** for the scheduler's runner (like `secrets::install` /
  `http::install_egress`), not threading the runner through the scheduler's construction.
- **Concern 2 (JVM-per-poll) accepted inline for v1** (minute-scale intervals), but 18d-2a adds a
  **bounded timeout** on the evaluate-trigger Commands so a hung poll is capped.

### 1.4 Non-goals

- **The scheduler drive itself (`fire_due`), trigger-site validation, the #18c flip, execution start
  with `trigger.*`, `when:`/`stopAfter`** — all **#18d-2b**. 18d-2a only makes the invocation
  production-ready and reachable from the scheduler.
- **Realtime triggers** (refused; a future package).
- **Removing `LocalHost`** — it stays as the test/e2e runner impl.
- No new trigger capability; no change to the host (18d-1 owns it) or to how plugin tasks run.

## 2. Measurement (Task 0, before any code)

Task 0 records BASE (post-#18d-1-merge; confirm `evaluate_trigger` + the host `evaluate-trigger` mode
exist) and pins — the plan folds findings in before Task 1:

### 2.1 The `TaskRunner`/`TaskCommands` task-run seam

In `worker/commands.rs` + `worker/handlers/kestra.rs`: the `TaskRunner` trait's run method signature
(what a handler passes + gets back, incl. the stdout the `ingest_line` harvester reads), the
`TaskCommands` fields a plugin-task run sets (`container_image`, `argv` = `exec java … run task.json`,
`host_protocol`, `env`, `input_files`), and how the task path **harvests** the markers +
exit-code-to-outcome mapping. Record the exact build so the `evaluate-trigger` Commands mirrors it
(argv `… evaluate-trigger task.json`, same host image, `host_protocol`).

### 2.2 18d-1's `evaluate_trigger` + `LocalHost` to refactor

Record 18d-1's `evaluate_trigger` signature + `LocalHost` + the `task.json` build (the #18b `Bridge`
reuse + `triggerContext`/`flow` + `connectionPooling:false`) + the `TriggerFired` parse, so 18d-2a
**factors the task.json build out** of the LocalHost spawn and routes it through a `TaskRunner` (real in
prod, `Spy` in unit tests, `LocalHost` in the gated e2e). Record `EGRET_TEST_PLUGIN_HOST` gating.

### 2.3 The install-handle precedent

Read `secrets::install` and `http::install_egress` (the exact global/`OnceLock`/`install(...)` shape,
where they are set at startup, how non-handler code reads them, and the "not installed" error). Record
the exact pattern 18d-2a copies for the `TaskRunner` handle, and **where egret's startup wires the
worker's `TaskRunner`** so the same instance is installed for the scheduler.

### 2.4 Timeout

Record the `workflow.plugin_host` config (`kill_grace_s`, `jvm_max_heap`, `image`) and how the task
run bounds the host (the `ENV_KILL_WAIT_MS` / kill-switch from 18a/18b). Decide the evaluate-trigger
timeout: reuse the host kill-wait, or a dedicated poll timeout (default, e.g. derived from the
trigger's `interval` or a fixed cap). Record the config key if a new one is needed (none preferred).

## 3. Design

### 3.1 Production `evaluate_trigger` via the `TaskRunner` seam

Factor the `task.json` build (18d-1) out of `LocalHost`. `evaluate_trigger` becomes:
`evaluate_trigger(runner: &dyn TaskRunner, trigger_type, rendered_props, snapshot, trigger_ctx,
timeout) -> Result<TriggerFired>` — it builds the `TaskCommands` (host image, `exec java …
evaluate-trigger task.json`, `host_protocol`, the task.json as the one input file), runs it through the
runner, and harvests the `trigger` marker via the existing `ingest_line` branch, mapping exit 2/3/4 to
refused/threw/needs-unsupported. The bounded timeout caps the run. `LocalHost` becomes one `TaskRunner`
impl used by the gated e2e; production passes the real container runner; unit tests pass `Spy`.

### 3.2 The process-wide runner install-handle

A `install(runner)` + reader (`OnceLock`-style, mirroring `secrets::install`/`http::install_egress`),
set at egret startup from the same `TaskRunner` the worker uses. `fire_due` (#18d-2b) reads it to get a
runner for `evaluate_trigger`; a "runner not installed" state is a clear error (the scheduler then
skips/logs rather than panicking), matching the precedents.

### 3.3 Keep the task path untouched

Plugin **task** runs already use `TaskCommands`+`TaskRunner`; 18d-2a adds the trigger variant beside
them and shares the harvest/exit-mapping. No change to the task path's behaviour.

## 4. Error handling

- A host eval error (exit 2 invalid / 3 threw / 4 needs-unprovided) → a typed `evaluate_trigger` error
  naming the exit; 18d-2b decides the scheduler's response (skip+log vs fail), reusing #11's
  `failOnTriggerError`.
- A **timeout** → a distinct timed-out error (the poll is abandoned, the scheduler pass continues);
  the host is killed via the existing kill-switch.
- "Runner not installed" → a clear error; the scheduler logs and skips (no panic), per the install
  precedents.
- Secrets: the trigger's properties are pre-rendered + masked by egret before the Commands is built
  (as 18b/18d-1); the marker is unmasked (18d-1), carrying query rows (task-output sensitivity class).

## 5. Testing

- **Rust unit (Spy runner):** `evaluate_trigger` builds the expected `TaskCommands` (argv
  `… evaluate-trigger task.json`, host image, `host_protocol`, the one input file) and parses a Spy-fed
  `trigger` marker into `TriggerFired` (fired/not-fired); exit 2/3/4 map to the typed errors; a
  Spy-fed timeout maps to the timed-out error. Mirrors the task-run Spy tests.
- **Install-handle:** `install` + read round-trips; read-before-install is the clear error.
- **DB-gated e2e (unchanged from 18d-1):** `LocalHost` as the `TaskRunner` impl, gated behind
  `EGRET_TEST_PLUGIN_HOST=1` + JDK 25 + the throwaway Postgres — a real `postgresql.Trigger` fires then
  not. Proves the refactor kept the real path non-vacuous.
- Gates: `cargo fmt`/`clippy -D`/`check`; scoped workflow suites (+ `--test routes
  --test execution_timestamps` if a type touches them — not expected here).

## 6. Risks and known gaps

- **JVM-per-poll (Concern 2)** — accepted inline for v1; the bounded timeout caps a hung poll. 18d-2b
  runs the poll out-of-lock but inline in `fire_due`'s serial pass; an async/off-pass design is a
  possible v2.
- **Install-handle global** — a process-wide `OnceLock` is the established egret pattern
  (`secrets::install`/`http::install_egress`); same testability caveats (install in test setup).
- **No consumer until 18d-2b** — 18d-2a is capability-ahead for the scheduler; `evaluate_trigger` has
  no production caller until 18d-2b's `fire_due` wires it. The Spy + e2e tests prove it in isolation,
  same footing as 18a/18b.
- Realtime deferred.

## 7. Roadmap bookkeeping

- Roadmap §7 / line 93: note #18d-2 is decomposed, **18d-2a (production host invocation) done**, 18d-2b
  (scheduler drive) owed; realtime deferred.

## 8. Task decomposition (for the plan)

- **Task 0 — Measurement.** BASE; §2.1 (TaskRunner/TaskCommands seam + harvest/exit-map), §2.2 (18d-1
  `evaluate_trigger`/`LocalHost` refactor points), §2.3 (install-handle precedent + startup wiring),
  §2.4 (timeout). Fold into the plan.
- **Task 1 — Factor `evaluate_trigger` onto `TaskRunner`** (§3.1): extract the task.json build; the
  Commands build; run via `&dyn TaskRunner`; harvest + exit/timeout mapping; Spy unit tests; keep the
  LocalHost e2e green.
- **Task 2 — The runner install-handle** (§3.2): `install`/read (mirror the precedent), wired at
  startup; round-trip + not-installed tests.
- **Task 3 — Docs/roadmap bookkeeping** (§7).
