# Workflow plugin-host — polling-trigger evaluate mode — package #18d-1 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Give the plugin host an `evaluate-trigger` mode that evaluates a Kestra **polling** plugin trigger once — reconstructing the trigger's `RunContext`/`ConditionContext`/`TriggerContext` standalone (reusing #18b's renderer), calling `PollingTriggerInterface.evaluate()`, and emitting a `fired?`/outputs marker — plus a thin Rust `evaluate_trigger` invocation so it is end-to-end testable against a real Postgres.

**Architecture:** The host is a one-shot JVM subprocess with modes `run` and `describe` (`EgretPluginHost main`). A polling trigger fits one-shot: one poll = one `evaluate()`. #18d-1 adds a third mode, `evaluate-trigger`, that deserializes the trigger, builds the three Kestra contexts via their standalone builders over #18b's `ShimRunContext`/`EgretVariableRenderer`, calls `evaluate(ConditionContext, TriggerContext)`, and serializes the `Optional<Execution>` as a `::{"trigger":…}::` marker. A realtime trigger (`RealtimeTriggerInterface`) is refused (exit 2). The Rust `evaluate_trigger` helper builds the trigger `task.json` with the #18b bridge, spawns the mode, and parses the marker — for tests only; it does **not** wire into egret's scheduler (that is 18d-2). The admitted JDBC `.Trigger` classes are a **live consumer** (polling), so the e2e test is non-vacuous against a real DB.

**Tech Stack:** Java 25 plugin host (Maven: `mvn -f plugin-host/pom.xml verify`) + Rust (`crates/egret-workflow`). Kestra `96893b589` (`PollingTriggerInterface`, `ConditionContext`, `TriggerContext`, `AbstractJdbcTrigger`).

## Global Constraints

- Branch `feat-workflow-18d1-trigger-evaluate`, off fresh `main` (`776f910b8`, the #18b merge). **Independent of #18c/#18e** — reuses #18b's renderer/bridge only; does not touch the catalog refusal or the jar set. Task 0 records the real BASE (`git rev-parse HEAD`).
- **Migration-free** — no schema change (a new host mode + a new `task.json` shape for triggers). Task 0 confirms.
- **Polling only; realtime refused.** A trigger that is not a `PollingTriggerInterface` (e.g. a `RealtimeTriggerInterface`) → `EXIT_REFUSED` (2), named. No long-running host, no streaming. Realtime is a future package.
- **Reuse #18b + close two measured gaps (Task 0).** The query half of `eval` uses the same `RunContext` surface the JDBC `Query` task uses (`render(Property)`, `logger`, `Query.run`) — `ShimRunContext` + `EgretVariableRenderer` serve it. But on a **fired** poll `eval` calls `TriggerService.generateExecution`, which hits two shim methods that throw: `ShimRunContext.logFileURI()` (EgretUnsupported → exit 4) and `DefaultRunContext.getTriggerExecutionId()` (IllegalStateException → exit 3). Task 0's probe closed both in trigger mode by (a) returning `null` from `logFileURI()` and (b) calling the package-private `setTriggerExecutionId(id)` before `eval`; probe runs then pass. So #18d-1 **does** adjust these two methods for trigger mode — it is not "no new RunContext method" (spec §3.2 was wrong on this). No other shim method is needed; no trigger is refused for surface.
- **No scheduler, no execution start (→ 18d-2).** 18d-1 evaluates once and reports the result. It does not drive `getInterval()`, persist trigger state, lock, start an execution, set `trigger.*`, enforce conditions/stopAfter/backfill, or flip #18c's catalog refusal. The Rust helper is test-only and nothing in the scheduler calls it.
- **Exit protocol reused:** `0` ok (fired or not), `2` refused (realtime/invalid), `3` trigger threw, `4` needs-what-egret-does-not-provide. Do not change `exitCodeFor`/`EXIT_NEEDS_W9`.
- **Marker is emitted UNMASKED, mirroring `::outputs::` (Task 0 correction).** The host's `::outputs::` line is deliberately printed on the **unmasked** stream (`outputsLine` → `stdout.unmasked()`, fix-round-1 I1 — masking corrupted the marker JSON). The `trigger` marker must mirror that exactly: same unmasked stream, NOT masked with redactions. Spec §2.3/§4's "mask the marker" was wrong; masking is done at egret's log/storage layer, not on the marker. A trigger's outputs are query-result rows, the same sensitivity class as task outputs, which `::outputs::` already emits unmasked.
- **Call `eval(cc, tc)`, not the deprecated `evaluate()` (Task 0).** In rc13 `PollingTriggerInterface.evaluate` is deprecated-for-removal and its interface default throws "Implement eval() instead"; `eval(cc, tc)` returns `Optional<TriggerEvaluationResult>` and gives the JDBC trigger the same result. Task 1 extracts the `Execution` from the `TriggerEvaluationResult`.
- **The mode takes a file-path argument, not stdin (Task 0).** `EgretPluginHost run` takes a `task.json` **file path** as its argument (not stdin); `evaluate-trigger <plugins-dir> <task-json-path>` mirrors that. The Rust side writes the trigger `task.json` to a temp file and passes its path.
- **Load the trigger past the catalog gate (Task 0).** The host's normal load (`loadAll`) rejects a non-`RunnableTask`, and a `*.Trigger` sits in the catalog's `excluded` map, so `evaluate-trigger` must deserialize/admit an `AbstractTrigger` by its own path (it still refuses a non-`PollingTriggerInterface` → exit 2).
- **Reconcile `target/plugins` before the Java/e2e runs (Task 0).** This branch's lock is main's 3-jar lock, but `target/plugins` may hold stale jars from other branches; re-run `fetch-plugins.sh` so the plugins dir matches the 3-jar lock.
- **DB-gated e2e.** The non-vacuous test runs a real `postgresql.Trigger` against the throwaway Postgres `egret-18c-ci-pg` on `postgres://egret:egret@localhost:55435/egret` (kept from #18c; if gone, spin a `postgres:16-alpine`). The DB-gated Rust test must be genuinely non-vacuous (a DB present), per the DB-gate pattern.
- Conventional Commits; English. **No `Closes #N`** in the PR body. Commit trailer `Co-Authored-By: Claude Opus 4.8 <noreply@anthropic.com>`. Stage by explicit path; never `git add -A`.
- **Controller does all git.** Implementers leave changes uncommitted.
- Rust gates before any push: `cargo fmt --all --check` AND `cargo clippy --workspace --all-targets -- -D warnings` clean; the scoped tests include the binary Task 0 finds the trigger-dispatch tests in (expected `worker::handlers::kestra` / `worker::commands`), run with `DATABASE_URL` set for the e2e; `cargo check -p egret-workflow` (no `--tests`). Java gate: `JAVA_HOME=/Users/1pro-l4r8/Library/Java/JavaVirtualMachines/amazon-corretto-25.jdk/Contents/Home just test-plugin-host`. Read the real `test result:` / `BUILD SUCCESS` line, never a `| tail`'d exit code. No `timeout` (not on macOS).
- Docs: user-visible changes ride the owed combined #18 docs follow-up (out of scope here; Task 3 updates only the in-repo roadmap).

---

## File Structure

- `plugin-host/src/main/java/io/kestra/core/runners/EgretPluginHost.java` *(modify)* — `main` gains the `evaluate-trigger <plugins-dir>` mode beside `run`/`describe` (`:134`); a new `evaluateTrigger(doc)` method deserializes the trigger, refuses non-polling, builds the contexts, calls `evaluate`, and emits the `trigger` marker. One responsibility added: evaluate a polling trigger once.
- `plugin-host/src/main/java/io/kestra/core/runners/TriggerEvalContext.java` *(create, optional)* — a small helper that builds the standalone `FlowInterface`/`ConditionContext`/`TriggerContext` from the `task.json` fields, keeping `EgretPluginHost` focused. (Fold into `EgretPluginHost` if Task 0 shows the construction is a few lines.)
- `plugin-host/src/test/java/io/kestra/core/runners/EgretPluginHostTriggerTest.java` *(create)* — the `evaluate-trigger` mode: a polling-trigger stub (or JDBC trigger) fired / not-fired; a realtime-trigger type refused (exit 2); a trigger that throws (exit 3).
- `crates/egret-workflow/src/worker/handlers/kestra.rs` *(modify)* — a `evaluate_trigger(…) -> TriggerFired` helper: build the trigger `task.json` (reuse the #18b `Bridge` — pre-render properties via `render_with_secrets`, attach the `variables` snapshot — plus `triggerContext`/`flow` fields), spawn the host in `evaluate-trigger` mode, parse the `trigger` marker. Test-only; not called by the scheduler.
- `crates/egret-workflow/src/worker/commands.rs` *(modify, if Task 0 shows the host spawn lives there)* — the mode argument / spawn for `evaluate-trigger`, mirroring the `run` spawn.
- `crates/egret-workflow/tests/` or in-crate `#[cfg(test)]` *(add)* — the DB-gated e2e: seed a table in the throwaway PG, a `postgresql.Trigger` → `fired:true` with outputs; empty → `fired:false`; a realtime type → the exit-2 refusal surfaced.
- `docs/en/plans/2026-10-18-workflow-kestra-parity-roadmap.md` *(modify, Task 3)* — line 93 (#18): #18d decomposed into 18d-1 (host polling evaluate) + 18d-2 (scheduler); realtime deferred.

---

## Task 0: Load-bearing measurement — DONE

Completed; findings folded into Global Constraints + Task 1/Task 2 above. Report: `.superpowers/sdd/2026-12-02-workflow-plugin-host-trigger-evaluate/task-0-report.md`. BASE `449d491de` (rebased onto main `f84502f45`; #18c already in the checkout; newest migration 0248, none needed). Headline findings: (1) ShimRunContext does NOT fully serve the fired-poll path — `logFileURI()` (exit 4) and `getTriggerExecutionId()` (exit 3) throw in `TriggerService.generateExecution`; both closed by `logFileURI()`→null + `setTriggerExecutionId(id)` (probe-verified). (2) Call `eval(cc,tc)` → `Optional<TriggerEvaluationResult>`, not the deprecated `evaluate()`. (3) The mode takes a **file-path** arg (like `run`), not stdin. (4) The marker is emitted **unmasked** (mirror `::outputs::`, fix-round I1). (5) The trigger must be loaded **past the catalog gate** (`loadAll` rejects it; it is in `excluded`). (6) `execution` may be `null`; minimal flow = `Flow.builder().id().namespace().build()`. (7) Marker outputs = `execution.getTrigger().getVariables()` (`Output.toMap()`); labels include `system.correlationId` (18d-2 drops it). (8) Rust `ingest_line` drops a `trigger` key → needs a new harvest branch + result field. (9) `target/plugins` may hold stale jars vs the 3-jar lock → re-run `fetch-plugins.sh`. No action for the implementer — start at Task 1.

---

## Task 1: Java — the `evaluate-trigger` host mode

**Files:**
- Modify: `plugin-host/src/main/java/io/kestra/core/runners/EgretPluginHost.java`
- Create (optional): `plugin-host/.../TriggerEvalContext.java`
- Test: `plugin-host/src/test/java/io/kestra/core/runners/EgretPluginHostTriggerTest.java`

**Interfaces:**
- Consumes: Task 0's `eval` surface + the two gap methods (`logFileURI`→null, `setTriggerExecutionId`), the context builders + minimal flow (`Flow.builder().id().namespace().build()`), the marker shape, the mode-dispatch site + exit codes, how `run` reads its file-path arg + emits `::outputs::` unmasked; #18b's `ShimRunContext`/`EgretVariableRenderer`.
- Produces: `EgretPluginHost evaluate-trigger <plugins-dir> <task-json-path>` (file-path arg, like `run`) reading a trigger `task.json` (`type` + pre-rendered `properties` + `variables` snapshot + `triggerContext` {triggerId, namespace, flowId, date, nextExecutionDate, backfill, stopAfter} + `flow` {namespace, id}); emits, on the **unmasked** stream, `::{"trigger":{"fired":false}}::` or `::{"trigger":{"fired":true,"outputs":{…},"labels":[…]}}::`; refuses a non-`PollingTriggerInterface` (realtime) with exit 2.

- [ ] **Step 1: Write the failing Java test.** In `EgretPluginHostTriggerTest`, drive `evaluate-trigger` with a minimal polling-trigger stub (a tiny `PollingTriggerInterface` implementation that returns `Optional.of(execution)` when a property says so, else empty — or, if a stub cannot be loaded from the catalog, the JDBC trigger path deferred to Task 2's e2e; Task 0 says which is feasible in a pure JVM test). Assert the emitted marker is `fired:true` with outputs, and `fired:false` for the empty case; a `RealtimeTriggerInterface` stub → exit 2 with a named message; a throwing trigger → exit 3.

```java
@Test
void evaluate_trigger_emits_fired_true_with_outputs() throws Exception {
    String out = runMode("evaluate-trigger", triggerTaskJson(/* stub that fires */));
    assertThat(out).contains("\"trigger\":{\"fired\":true");
    assertThat(out).contains("\"outputs\"");
}
@Test
void a_realtime_trigger_is_refused() {
    int code = runModeExit("evaluate-trigger", triggerTaskJson(/* realtime stub */));
    assertThat(code).isEqualTo(2);
}
```

- [ ] **Step 2: Run it to verify it fails.** `JAVA_HOME=…corretto-25 mvn -f plugin-host/pom.xml test -Dtest=EgretPluginHostTriggerTest`. Expected: FAIL (`evaluate-trigger` mode undefined).
- [ ] **Step 3: Add the mode dispatch.** In `EgretPluginHost.main`, add an `evaluate-trigger` arm beside `run`/`describe` (Task 0's `:134` site), mirroring `run`'s **file-path** argument shape: `else if (args.length == 3 && args[0].equals("evaluate-trigger")) { return evaluateTrigger(Path.of(args[1]) /*plugins-dir*/, Path.of(args[2]) /*task.json*/); }` (confirm `run`'s exact arg order/count from Task 0 and match it).
- [ ] **Step 4: Implement `evaluateTrigger`.** Read the `task.json` file; **deserialize the trigger past the catalog gate** — the normal `loadAll` rejects a non-`RunnableTask` and a `*.Trigger` is in the catalog's `excluded`, so load the `AbstractTrigger` by its own type path. If `!(trigger instanceof PollingTriggerInterface)` → `fail(EXIT_REFUSED, "realtime plugin triggers are not supported; polling only")`. Build `ShimRunContext` (+ `EgretVariableRenderer` over the snapshot, as `run` does) **with the two trigger-mode gap closures from Task 0**: make `logFileURI()` return `null` and call the package-private `setTriggerExecutionId(<generated id>)` before eval. Build a minimal `Flow` (`Flow.builder().id().namespace().build()`), a `ConditionContext` (flow, `null` execution, runContext, variables), and a `TriggerContext` from the `triggerContext` fields. Call **`eval(cc, tc)`** (NOT the deprecated `evaluate()`), which returns `Optional<TriggerEvaluationResult>`, in a try/catch mapping a throw via `exitCodeFor`.
- [ ] **Step 5: Emit the marker (unmasked).** Empty result → print `::{"trigger":{"fired":false}}::` on the **unmasked** stream (`stdout.unmasked()`, as `outputsLine` does — Task 0 I1). Present → from the `TriggerEvaluationResult` take its `Execution`, read the trigger outputs (`execution.getTrigger().getVariables()`, which is `Output.toMap()` — the same `JacksonMapper.toMap` `run` uses) and `labels`, and emit `::{"trigger":{"fired":true,"outputs":…,"labels":…}}::` on the unmasked stream. Do **not** mask it. `cleanup()`, exit 0.
- [ ] **Step 6: Run the Java tests.** Step-2 command → PASS; then `JAVA_HOME=…corretto-25 just test-plugin-host` → `BUILD SUCCESS`, all plugin-host tests green.
- [ ] **Step 7 (controller commits).** Stage `EgretPluginHost.java`, any new `TriggerEvalContext.java`, `EgretPluginHostTriggerTest.java` by explicit path. Commit: `feat(workflow): plugin host evaluate-trigger mode for polling triggers (#18d-1)`.

---

## Task 2: Rust — the `evaluate_trigger` invocation + DB-gated e2e

**Files:**
- Modify: `crates/egret-workflow/src/worker/handlers/kestra.rs` (`evaluate_trigger`, `TriggerFired`)
- Modify (if Task 0 shows): `crates/egret-workflow/src/worker/commands.rs` (mode arg / spawn)
- Test: in-crate `#[cfg(test)]` (the DB-gated e2e)

**Interfaces:**
- Consumes: Task 1's `evaluate-trigger` mode (file-path arg) + unmasked marker shape; Task 0's #18b `Bridge` + `render_with_secrets` + host-spawn (file-path, `run`-style) + the `ingest_line` stdout harvester.
- Produces: `fn evaluate_trigger(trigger_type, props, render_ctx, trigger_ctx) -> Result<TriggerFired>` where `struct TriggerFired { fired: bool, outputs: serde_json::Value, labels: Vec<String> }`; a new `trigger` harvest branch in `ingest_line` (Task 0 concern 4: it currently drops a `trigger` key) feeding a new field on the commands result struct. Test-only (no scheduler caller).

- [ ] **Step 1: Write the failing e2e test.** In-crate, seed a table in the throwaway PG and build a flow/trigger using `kestra.io.kestra.plugin.jdbc.postgresql.Trigger` selecting from it; call `evaluate_trigger` and assert `fired == true` with the rows in `outputs`; truncate the table and assert `fired == false`. A realtime-trigger type → the helper returns an error surfacing exit 2.

```rust
#[tokio::test]
async fn a_postgresql_polling_trigger_fires_when_rows_return() {
    // DATABASE_URL = postgres://egret:egret@localhost:55435/egret; seed a table with a row.
    let fired = evaluate_trigger(/* postgresql.Trigger over the seeded table */).await.unwrap();
    assert!(fired.fired);
    assert!(!fired.outputs.is_null());
}
```

- [ ] **Step 2: Run it to verify it fails.** `DATABASE_URL=postgres://egret:egret@localhost:55435/egret cargo test -p egret-workflow <test path> -- --nocapture`. Expected: FAIL (`evaluate_trigger` undefined).
- [ ] **Step 3: Implement `evaluate_trigger`.** Build the trigger `task.json` by reusing the #18b `Bridge`: pre-render the trigger's properties with `render_with_secrets`, attach the `variables` snapshot, add a `triggerContext` object ({triggerId, namespace, flowId, date, nextExecutionDate, backfill, stopAfter}) and a `flow` object ({namespace, id}); **write it to a temp file** (the mode takes a file path, like `run`). Spawn the host with `evaluate-trigger <plugins-dir> <task-json-path>` (mirror the `run` spawn — same JVM/classpath; there is no `egret-plugin-host:dev` image locally, so use the direct local `java` spawn `run` uses). Add a `trigger` branch to `ingest_line` (it currently ignores the key, Task 0 concern 4) that captures the marker into a new field on the commands-result struct; `evaluate_trigger` reads that field into `TriggerFired`. Map a non-zero exit to an error naming it (2 → "trigger refused", 3 → "trigger threw", 4 → "needs unsupported").
- [ ] **Step 4: Run the e2e to verify it passes.** Step-2 command. Expected: PASS (fired true then false). Confirm it is non-vacuous (the DB is up; without `DATABASE_URL` the test skips per the DB-gate pattern, but CI/this run has the DB).
- [ ] **Step 5: Rust gates.** `cargo fmt --all --check`; `cargo clippy --workspace --all-targets -- -D warnings`; `cargo check -p egret-workflow`. All clean.
- [ ] **Step 6 (controller commits).** Stage `worker/handlers/kestra.rs` (+ `commands.rs` if touched) by explicit path. Commit: `feat(workflow): rust evaluate_trigger invocation + postgres e2e (#18d-1)`.

---

## Task 3: Roadmap bookkeeping (docs-only)

**Files:**
- Modify: `docs/en/plans/2026-10-18-workflow-kestra-parity-roadmap.md` (line 93 + §7 if needed)

**Interfaces:**
- Consumes: Tasks 1–2 outcomes.
- Produces: the roadmap note. No code, no tests.

- [ ] **Step 1: Roadmap bookkeeping.** In `docs/en/plans/2026-10-18-workflow-kestra-parity-roadmap.md` line 93 (#18 row): note #18d is **decomposed** into **18d-1 (host `evaluate-trigger` capability for polling triggers — done)** and **18d-2 (scheduler integration: state, locking, execution start, `trigger.*`, flipping #18c's refusal — owed)**; **realtime triggers refused/deferred** (a future package). State that 18d-1 does not yet make a trigger fire in production (18d-2 does). Factual only.
- [ ] **Step 2: Gate re-check.** `cargo check -p egret-workflow` (confirm branch builds clean at head). No test change.
- [ ] **Step 3 (controller commits).** Stage the file by explicit path. Commit: `docs(workflow): record #18d decomposition and 18d-1 in roadmap (#18d-1)`.

---

## Whole-branch review + finish

After Task 3, dispatch the whole-branch review (most capable model). On MERGEABLE: controller opens the PR (`feat(workflow): plugin-host evaluate-trigger mode for polling triggers [#18d-1]`), runs CI, merges on green (squash, `--delete-branch`, NO `--admin`) after the user's approval. 18d-1 bases off main independently, so no rebase against #18c/#18e is needed. The owed combined #18 docs follow-up covers it; next free KI id = **KI-372** only if a user-visible gap remains (none expected — nothing fires in production yet).

---

## Self-review (writing-plans)

- **Spec coverage:** §2.1→Task 0; §2.2→Task 0; §2.3→Task 0 + Task 1 Step 5; §2.4→Task 0 + Task 1 Step 3; §2.5→Task 0 + Task 2 Step 3; §3.1 (host mode)→Task 1; §3.2 (reuse #18b surface)→Global Constraints + Task 1 Step 4; §3.3 (Rust invocation)→Task 2; §4 (error handling)→Global Constraints + Task 1 Step 4 + Task 2 Step 3; §5 (testing)→Task 1 (Java) + Task 2 (e2e); §6 (risks)→Global Constraints + Task 3; §7 (bookkeeping)→Task 3. No gap.
- **Type consistency:** `TriggerFired { fired: bool, outputs: serde_json::Value, labels: Vec<String> }` defined in Task 2 Interfaces and used in Task 2 tests; the `trigger` marker JSON (`{"fired":…,"outputs":…,"labels":…}`) is identical in Task 1 Step 5 (Java emit) and Task 2 Step 3 (Rust parse); the mode name `evaluate-trigger` is identical in Task 1 Step 3 (Java dispatch) and Task 2 Step 3 (Rust spawn); `EXIT_REFUSED`=2 reused consistently.
- **Placeholder scan:** the `/* stub … */` and `/* postgresql.Trigger over the seeded table */` markers stand for test fixtures Task 0 pins the feasibility of (a pure-JVM `PollingTriggerInterface` stub vs the JDBC e2e); every mechanical step (mode dispatch, context build, marker emit/parse, spawn) carries concrete code or an exact anchor, as #18b/#18c deferred only measured values to Task 0.
