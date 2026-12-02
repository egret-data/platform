# Workflow plugin-trigger production host invocation — package #18d-2a Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Give trigger evaluation a production host-invocation path — `evaluate_trigger` builds a `TaskCommands` for `EgretPluginHost evaluate-trigger task.json` and runs it through the same `TaskRunner` seam the plugin-task path uses (bounded by a timeout) — plus a process-wide runner install-handle so the scheduler (#18d-2b) can obtain a `TaskRunner` without a handler context.

**Architecture:** #18d-1's `evaluate_trigger` drives the host only through test-only `LocalHost` (local `java`). This package factors the `task.json` build out of `LocalHost` and routes `evaluate_trigger` through `&dyn TaskRunner` — the proven `TaskCommands`/`TaskRunner` seam a plugin *task* uses (container runner in production, `Spy` in unit tests, `LocalHost` in the gated e2e), harvesting the `trigger` marker via the existing `ingest_line` branch, with a bounded timeout. A process-wide install-handle (mirroring `secrets::install`/`http::install_egress`) exposes the worker's `TaskRunner` to the scheduler. It is capability-ahead for #18d-2b (no production caller yet).

**Tech Stack:** Rust (`crates/egret-workflow`). The #18d-1 host (unchanged). `TaskCommands`/`TaskRunner` (`worker/commands.rs`); the install-handle precedents `secrets::install` / `http::install_egress`.

## Global Constraints

- Branch `feat-workflow-18d2a-plugin-trigger-prod-invocation`, **stacked on #18d-1** (head `c9c2f8d1d` — it consumes 18d-1's `evaluate_trigger`/`LocalHost`/host `evaluate-trigger` mode). When #18d-1 (PR #941) merges, **rebase onto fresh `main`** before opening the PR. Task 0 records the real BASE. **Do not start Task 1 until #18d-1 is on main** (so Task 0 measures the merged interfaces).
- **Reuse the `TaskRunner`/`TaskCommands` seam** — the same one a plugin task run uses; do NOT invent a trigger-specific runner. Unit-test with the `Spy` runner, as the task-run tests do.
- **`LocalHost` stays** as a `TaskRunner` impl for the gated e2e; it is NOT removed and NOT used in production.
- **Process-wide install-handle for the whole `Arc<KestraRuntime>`** (Task 0: the runner alone is not enough — `evaluate_trigger` also needs the host image/classpath/config that live on `KestraRuntime`). `install_runtime(Arc<KestraRuntime>) -> Result<(), Arc<KestraRuntime>>` + `runtime_current() -> Option<Arc<KestraRuntime>>`, a `static OnceLock` beside `KestraRuntime` in `kestra.rs`, mirroring `runners/secrets.rs:574` / `http/request.rs:115` **exactly** — there is **no "not installed" error type; the caller handles `None`** (18d-2b logs+skips). Set it once at startup inside `runtime::handlers_for` / `register_runner_tasks` (the site that builds the worker's runner, main.rs:2786), with the SAME `Arc<KestraRuntime>` the worker uses. Do NOT thread it through the scheduler's construction.
- **`evaluate-trigger` has NO host-side kill switch** (Task 0: the shutdown hook + `EGRET_KILL_WAIT_MS` are `run`-mode only). So the bound is **Rust-side**: wrap `runner.run(...)` in a `tokio::time::timeout` of a `const EVALUATE_TIMEOUT = 120s` (no new config key); on timeout, call the runner's `cancel(.., Duration::ZERO, ..)` + `release` and return `Error::InvalidInput` (a trigger error), not `Internal`. A runner outage stays `Internal`.
- **`release` on EVERY path, or each poll leaks a pod/container** (Task 0: `run` never deletes its container/pod and the orphan sweep ignores unknown run-ids). Success, trigger-error exit, timeout, and runner-outage must all reach `release`.
- **Build a synthetic `&TaskInput`** for the trigger (a trigger has none): a fresh v4 `run_id`, attempt 1, `RunLog::discard()`. Put the trigger `task.json` in the Commands' `input_files` (Task 0: not the temp file 18d-1's LocalHost path writes); the `task.json` build (Bridge/`variables_snapshot` + triggerContext/flow + `connectionPooling:false`) is factored into one helper both LocalHost and the Commands path call.
- **Bounded timeout** on the evaluate-trigger Commands: a slow/hung poll is capped and the host killed via the existing kill-switch, so it cannot wedge the scheduler pass (Concern 2 accepted inline for v1).
- **No scheduler, no #18c flip, no execution start (→ #18d-2b).** 18d-2a makes the invocation production-ready and reachable via the handle; `evaluate_trigger` has **no production caller** in this package. Realtime triggers stay refused (18d-1).
- **No change to the plugin-task run path** — the trigger Commands sits beside it and shares the harvest/exit-mapping; the task path's behaviour is unchanged (a test confirms).
- **Exit/timeout mapping:** exit 2 → "trigger refused", 3 → "trigger threw", 4 → "needs unsupported", timeout → a distinct timed-out error. Do not change the host exit protocol.
- **Migration-free** (an invocation refactor + a global handle only). Task 0 confirms.
- Conventional Commits; English. **No `Closes #N`** in the PR body. Trailer `Co-Authored-By: Claude Opus 4.8 <noreply@anthropic.com>`. Stage by explicit path; never `git add -A`.
- **Controller does all git.** Implementers leave changes uncommitted.
- Rust gates: `cargo fmt --all --check`; `cargo clippy --workspace --all-targets -- -D warnings`; the scoped workflow suites (the kestra-handler tests + the install-handle test); `cargo check -p egret-workflow`. The DB-gated e2e (unchanged from 18d-1) runs only under `EGRET_TEST_PLUGIN_HOST=1` + JDK 25 + the throwaway PG `egret-18c-ci-pg` (`postgres://egret:egret@localhost:55435/egret`); it skips in CI. Read real `test result:` lines.
- Docs: Task 3 updates only the in-repo roadmap; the user-facing docs ride the owed #18 docs follow-up (Part B, after #18d-2b).

---

## File Structure

- `crates/egret-workflow/src/worker/handlers/kestra.rs` *(modify, Task 1)* — factor the trigger `task.json` build out of `LocalHost`; change `evaluate_trigger` to take `&dyn TaskRunner` + a timeout, build a `TaskCommands` (host image + `exec java … evaluate-trigger task.json`, `host_protocol`, the one input file), run it via the runner, and harvest the `trigger` marker. `LocalHost` stays as one `TaskRunner` impl.
- `crates/egret-workflow/src/worker/commands.rs` *(reference / small change, Task 1)* — the `TaskRunner` trait + `TaskCommands` are reused; touch only if the trigger harvest needs a shared helper (Task 0 says whether).
- `crates/egret-workflow/src/trigger/` or a small `worker` module *(create, Task 2)* — the runner install-handle (`install(runner)` + reader), mirroring `secrets::install`/`http::install_egress`. Task 0 names the exact home + precedent module.
- Tests *(Tasks 1–2)* — `Spy`-runner unit tests for `evaluate_trigger` (Commands shape, marker parse, exit/timeout mapping); install-handle round-trip + not-installed; the DB-gated `LocalHost` e2e kept green.
- `docs/en/plans/2026-10-18-workflow-kestra-parity-roadmap.md` *(modify, Task 3)* — #18 row: 18d-2a (production invocation) done; 18d-2b (scheduler drive) owed.

---

## Task 0: Load-bearing measurement — DONE

Completed; findings folded into Global Constraints + Task 1/Task 2. Report: `.superpowers/sdd/2026-12-02-workflow-plugin-trigger-prod-invocation/task-0-report.md`. BASE `0d9466dec` (#18d-1 stacked in base; no migration). Headline: (1) `TaskRunner::run(&self, &TaskInput, &TaskCommands, &RunnerSpec, &dyn LineObserver) -> Result<CommandsResult>` (`commands.rs:620`); the trigger Commands mirror `KestraRuntime::commands` (`kestra.rs:281`) with the mode word → `evaluate-trigger`, task.json in `input_files`; the runner harvests the marker, so the caller reads `CommandsResult.trigger` + `exit_code`/`host_failure` (mapping `kestra.rs:416-466` stays). (2) Install the whole `Arc<KestraRuntime>` (`install_runtime`/`runtime_current`, a `static OnceLock` in `kestra.rs`, mirroring `runners/secrets.rs:574` / `http/request.rs:115`; **no error type, caller handles `None`**) at `runtime::handlers_for`/`register_runner_tasks` (from `main.rs:2786`). (3) `evaluate-trigger` has **no kill switch** → bound Rust-side with a 120s `tokio::time::timeout` + `cancel(Duration::ZERO)`/`release`; timeout → `Error::InvalidInput`. (4) `release` on every path or each poll leaks a pod; build a synthetic `&TaskInput` (v4 run_id, attempt 1, `RunLog::discard()`); task.json via `input_files`. (5) `Spy::ok(CommandsResult{trigger: Some(..), ..})` feeds the marker; a hanging runner tests the timeout. No action for the implementer — start at Task 1.

---

## Task 1: Factor `evaluate_trigger` onto the `TaskRunner` seam

**Files:** `crates/egret-workflow/src/worker/handlers/kestra.rs` (+ `commands.rs` only if a shared harvest helper is needed); in-crate tests.

**Interfaces:**
- Consumes: Task 0's `TaskRunner`/`TaskCommands` seam + harvest/exit-map; 18d-1's `task.json` build + `TriggerFired`; the `Spy` runner.
- Produces: `pub(crate) async fn evaluate_trigger(runner: &dyn TaskRunner, trigger_type, rendered_props, snapshot, trigger_ctx) -> Result<TriggerFired>` — builds a synthetic `&TaskInput` (v4 run_id, attempt 1, `RunLog::discard()`), a `TaskCommands` (argv `… evaluate-trigger task.json`, host image, `host_protocol`, task.json in `input_files`), wraps `runner.run(...)` in a 120s `tokio::time::timeout`, reads `CommandsResult.trigger`, and calls `release` on **every** path; exit 2/3/4 → refused/threw/needs-unsupported, timeout → `Error::InvalidInput`. `LocalHost` demoted to one `TaskRunner` impl.

- [ ] **Step 1: Write the failing Spy-runner test.** In the kestra-handler tests, add a test that `evaluate_trigger(&spy, …)` builds a `TaskCommands` whose `argv` ends with `EgretPluginHost evaluate-trigger` + the task.json path, `container_image` is the host image, `host_protocol` is true, and `input_files` is the one task.json; feed the `Spy` a canned `::{"trigger":{"fired":true,"outputs":{…},"labels":[…]}}::` stdout + exit 0 and assert the returned `TriggerFired` matches. Model it on the task-run Spy test Task 0 recorded.

```rust
#[tokio::test]
async fn evaluate_trigger_runs_the_evaluate_trigger_mode_via_the_runner() {
    let spy = Spy::ok(trigger_marker(true));          // canned stdout from Task 0's helper
    let fired = evaluate_trigger(&spy, /* postgresql.Trigger props + snapshot + ctx */, TIMEOUT)
        .await.unwrap();
    let cmds = spy.only();
    assert!(cmds.argv().join(" ").contains("EgretPluginHost evaluate-trigger"));
    assert_eq!(cmds.container_image, IMAGE);
    assert!(cmds.host_protocol);
    assert!(fired.fired);
}
```

- [ ] **Step 2: Run it to verify it fails.** `cargo test -p egret-workflow <test path>`. Expected: FAIL — `evaluate_trigger` still takes no runner / builds no `TaskCommands`.
- [ ] **Step 3: Factor the task.json build out.** Extract the trigger `task.json` construction (18d-1: `Bridge` + `triggerContext`/`flow` + `connectionPooling:false`) into a helper both `LocalHost` and the new Commands path call, so there is one source of the trigger task.json.
- [ ] **Step 4: Route through `&dyn TaskRunner`.** Change `evaluate_trigger` to take `runner: &dyn TaskRunner` (no `timeout` param — use the `const EVALUATE_TIMEOUT = Duration::from_secs(120)`): build a **synthetic `&TaskInput`** (fresh v4 `run_id`, attempt 1, `RunLog::discard()`), a `TaskCommands` mirroring `KestraRuntime::commands` (`kestra.rs:281`) with the mode word `evaluate-trigger` and the task.json in `input_files` (NOT a temp file); call `runner.run(&task, &cmds, &spec, &observer)` inside a `tokio::time::timeout(EVALUATE_TIMEOUT, …)`; read `CommandsResult.trigger` + `exit_code`/`host_failure` (reuse the `kestra.rs:416-466` mapping). **Call `release` on EVERY path** — success, a trigger-error exit, the 120s timeout (also `cancel(.., Duration::ZERO, ..)` first), and a runner outage — or each poll leaks a pod. Map exit 2/3/4 → refused/threw/needs-unsupported; timeout → `Error::InvalidInput`; runner outage → `Internal`. Keep `LocalHost` as one `TaskRunner` impl (the gated e2e passes it).
- [ ] **Step 5: Add exit/timeout/release + task-path-unchanged tests.** Spy tests: exit 2/3/4 → refused/threw/needs-unsupported; a **hanging** Spy runner → the 120s path returns `Error::InvalidInput` (use a short test override of the timeout if the const is not injectable — Task 0 notes feeding a hanging runner); assert `release` is called on the success, error, and timeout paths (a Spy that records `release`); assert the plugin-task run path's Commands build is unchanged (its existing test still passes).
- [ ] **Step 6: Keep the e2e green.** Re-run the DB-gated LocalHost e2e under `JAVA_HOME=…corretto-25 EGRET_TEST_PLUGIN_HOST=1 DATABASE_URL=…55435` — a real `postgresql.Trigger` still fires then not. Confirm it skips cleanly without the opt-in.
- [ ] **Step 7: Gates.** `cargo fmt --all --check`; `cargo clippy --workspace --all-targets -- -D warnings`; `cargo check -p egret-workflow`; the kestra-handler suite.
- [ ] **Step 8 (controller commits).** Stage `kestra.rs` (+ `commands.rs` if touched) by explicit path. Commit: `feat(workflow): run evaluate_trigger through the TaskRunner seam (#18d-2a)`.

---

## Task 2: The process-wide `Arc<KestraRuntime>` install-handle

**Files:** `crates/egret-workflow/src/worker/handlers/kestra.rs` (the handle, beside `KestraRuntime`); the startup-wiring file (`runtime.rs` `handlers_for`/`register_runner_tasks`, from `egret-bin/src/main.rs:2786` — Task 0's site); in-crate tests.

**Interfaces:**
- Consumes: Task 0's precedent (`runners/secrets.rs:574` / `http/request.rs:115`: `static OnceLock` + `install(x) -> Result<(), x>` + `current() -> Option<x>`, **no error type**) + the startup site where the worker's `Arc<KestraRuntime>` is built.
- Produces: `pub fn install_runtime(rt: Arc<KestraRuntime>) -> Result<(), Arc<KestraRuntime>>` + `pub fn runtime_current() -> Option<Arc<KestraRuntime>>`, set once at startup with the SAME `Arc<KestraRuntime>` the worker uses — the handle #18d-2b's `fire_due` reads (and handles `None` by log+skip). NOT a bare `TaskRunner` (the runtime carries the host image/config `evaluate_trigger` needs).

- [ ] **Step 1: Write the failing test.** A round-trip test mirroring the `secrets`/`http` handle tests Task 0 named: before `install_runtime`, `runtime_current()` is `None`; after, it is `Some`; a second `install_runtime` returns `Err` (OnceLock already set).

```rust
#[test]
fn the_runtime_handle_round_trips_and_is_none_before_install() {
    assert!(runtime_current().is_none());
    assert!(install_runtime(test_runtime()).is_ok());
    assert!(runtime_current().is_some());
}
```

- [ ] **Step 2: Run it to verify it fails.** `cargo test -p egret-workflow <test>`. Expected: FAIL (`install_runtime`/`runtime_current` undefined).
- [ ] **Step 3: Implement the handle.** In `kestra.rs` beside `KestraRuntime`, mirror `runners/secrets.rs:574`/`http/request.rs:115` **exactly**: a `static RUNTIME: OnceLock<Arc<KestraRuntime>>`, `install_runtime` → `RUNTIME.set(rt)` (returns `Result<(), Arc<KestraRuntime>>`), `runtime_current` → `RUNTIME.get().cloned()`. **No "not installed" error type** — the caller handles `None`.
- [ ] **Step 4: Wire it at startup.** In `runtime::handlers_for`/`register_runner_tasks` (Task 0's site, reached from `main.rs:2786`), after the worker's `Arc<KestraRuntime>` is built, call `install_runtime(rt.clone())` with that same `Arc` — so the scheduler (18d-2b) and the worker share one runtime. (A test build may skip install; `runtime_current()` → `None` is the documented not-installed state.)
- [ ] **Step 5: Run the test + gates.** The round-trip test passes; `cargo fmt`/`clippy -D`/`check` clean; the kestra-handler suite still green.
- [ ] **Step 6 (controller commits).** Stage `kestra.rs` + the startup-wiring file by explicit path. Commit: `feat(workflow): process-wide KestraRuntime handle for the scheduler (#18d-2a)`.

---

## Task 3: Roadmap bookkeeping (docs-only)

**Files:** `docs/en/plans/2026-10-18-workflow-kestra-parity-roadmap.md`.

- [ ] **Step 1: Roadmap.** #18 row: note #18d-2 is decomposed, **18d-2a (production host invocation via the TaskRunner seam + a process-wide runner handle) done**, **18d-2b (scheduler drive: `fire_due` + #18c trigger-site validation + execution start + `when:`/`stopAfter`) owed**; realtime deferred. Factual only; keep the table structure.
- [ ] **Step 2: Gate + commit.** `cargo check -p egret-workflow`. Commit: `docs(workflow): record #18d-2a production invocation in roadmap (#18d-2a)`.

---

## Whole-branch review + finish

After Task 3, dispatch the whole-branch review (most capable model). On MERGEABLE: controller rebases onto fresh `main` **once #18d-1 (PR #941) has merged**, opens the PR (`feat(workflow): plugin-trigger production host invocation [#18d-2a]`), runs CI, merges on green (squash, `--delete-branch`, NO `--admin`) after the user's approval. Keep the throwaway PG `egret-18c-ci-pg` (18d-2b still needs it). #18d-2b then consumes the install-handle + `evaluate_trigger`.

---

## Self-review (writing-plans)

- **Spec coverage:** §2.1→Task 0; §2.2→Task 0 + Task 1 Step 3; §2.3→Task 0 + Task 2; §2.4→Task 0 + Task 1 Step 4; §3.1 (evaluate_trigger via TaskRunner)→Task 1; §3.2 (install-handle)→Task 2; §3.3 (task path untouched)→Task 1 Step 5; §4 (error/timeout)→Global Constraints + Task 1 Steps 4–5; §5 (testing: Spy + handle + e2e)→Tasks 1–2; §6 (risks)→Global Constraints; §7 (bookkeeping)→Task 3. No gap.
- **Type consistency:** `evaluate_trigger(runner: &dyn TaskRunner, …, timeout) -> Result<TriggerFired>` is used identically in Task 1 Interfaces + tests; `TriggerFired` is 18d-1's; `install`/`runner` (the handle) named identically in Task 2 code + tests; the exit/timeout mapping (2/3/4/timeout) is stated once (Global Constraints) and used in Task 1.
- **Placeholder scan:** the `Spy`/`IMAGE`/`TIMEOUT`/`test_runner()` tokens are test fixtures Task 0 pins (the task-run Spy test + the host image const + the timeout source); every step names its concrete seam + test. Exact engine signatures are deferred to Task 0 because it runs against the **merged** #18d-1 + the then-current `commands.rs`/`secrets`/`http` modules, the same measured-deferral #18b–#18d-1 used.
