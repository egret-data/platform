# Workflow plugin-host — polling-trigger evaluate mode — package #18d-1 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Give the plugin host an `evaluate-trigger` mode that evaluates a Kestra **polling** plugin trigger once — reconstructing the trigger's `RunContext`/`ConditionContext`/`TriggerContext` standalone (reusing #18b's renderer), calling `PollingTriggerInterface.evaluate()`, and emitting a `fired?`/outputs marker — plus a thin Rust `evaluate_trigger` invocation so it is end-to-end testable against a real Postgres.

**Architecture:** The host is a one-shot JVM subprocess with modes `run` and `describe` (`EgretPluginHost main`). A polling trigger fits one-shot: one poll = one `evaluate()`. #18d-1 adds a third mode, `evaluate-trigger`, that deserializes the trigger, builds the three Kestra contexts via their standalone builders over #18b's `ShimRunContext`/`EgretVariableRenderer`, calls `evaluate(ConditionContext, TriggerContext)`, and serializes the `Optional<Execution>` as a `::{"trigger":…}::` marker. A realtime trigger (`RealtimeTriggerInterface`) is refused (exit 2). The Rust `evaluate_trigger` helper builds the trigger `task.json` with the #18b bridge, spawns the mode, and parses the marker — for tests only; it does **not** wire into egret's scheduler (that is 18d-2). The admitted JDBC `.Trigger` classes are a **live consumer** (polling), so the e2e test is non-vacuous against a real DB.

**Tech Stack:** Java 25 plugin host (Maven: `mvn -f plugin-host/pom.xml verify`) + Rust (`crates/egret-workflow`). Kestra `96893b589` (`PollingTriggerInterface`, `ConditionContext`, `TriggerContext`, `AbstractJdbcTrigger`).

## Global Constraints

- Branch `feat-workflow-18d1-trigger-evaluate`, off fresh `main` (`776f910b8`, the #18b merge). **Independent of #18c/#18e** — reuses #18b's renderer/bridge only; does not touch the catalog refusal or the jar set. Task 0 records the real BASE (`git rev-parse HEAD`).
- **Migration-free** — no schema change (a new host mode + a new `task.json` shape for triggers). Task 0 confirms.
- **Polling only; realtime refused.** A trigger that is not a `PollingTriggerInterface` (e.g. a `RealtimeTriggerInterface`) → `EXIT_REFUSED` (2), named. No long-running host, no streaming. Realtime is a future package.
- **Reuse #18b, add no RunContext method.** The trigger's `evaluate` renders properties + runs a query over the same `RunContext` surface the JDBC `Query` task uses (Task 0 confirms); `ShimRunContext` + `EgretVariableRenderer` already serve it. If Task 0 finds `evaluate` needs a shim-refused method, that trigger is refused by name (exit 4) — do not fabricate the method.
- **No scheduler, no execution start (→ 18d-2).** 18d-1 evaluates once and reports the result. It does not drive `getInterval()`, persist trigger state, lock, start an execution, set `trigger.*`, enforce conditions/stopAfter/backfill, or flip #18c's catalog refusal. The Rust helper is test-only and nothing in the scheduler calls it.
- **Exit protocol reused:** `0` ok (fired or not), `2` refused (realtime/invalid), `3` trigger threw, `4` needs-what-egret-does-not-provide. Do not change `exitCodeFor`/`EXIT_NEEDS_W9`.
- **Secret-free marker.** The `trigger` marker's outputs are masked with the run path's redactions (`crate::logs::mask` / the host `Masker`), as a fired trigger's outputs can echo a connection value — mirror the `::outputs::` path exactly.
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

## Task 0: Load-bearing measurement

**Files:** none (read-only). Record every finding with exact file:line in the task report — later tasks reference it.

- [ ] **BASE + migration.** `git rev-parse HEAD` on `feat-workflow-18d1-trigger-evaluate` (off `main` `776f910b8`). Confirm no migration (a host mode + a trigger `task.json` shape only). Record the newest `migrations/` number to note it is untouched.
- [ ] **(§2.1) `AbstractJdbcTrigger.evaluate` surface.** `javap -p` / decompile `io.kestra.plugin.jdbc.AbstractJdbcTrigger` (in `plugin-host/target/plugins/plugin-jdbc-postgres-2.0.0.jar`) and `postgresql.Trigger`. Confirm `implements PollingTriggerInterface`, `Optional<Execution> evaluate(ConditionContext, TriggerContext)`, `Duration getInterval()`. Record exactly which `RunContext`/`ConditionContext` methods `evaluate` calls (expected: `runContext.render(Property)`/`logger`/`metric` + a JDBC query, the same surface the JDBC `Query` task uses, so #18b's `ShimRunContext` serves it). Record how `evaluate` builds the returned `Execution` (the Kestra helper, e.g. `TriggerService.generateExecution` / `Execution.builder`, and where the query `Output` becomes the execution's `trigger` outputs). Record any method outside #18b's provided surface as a gap.
- [ ] **(§2.2) Standalone context builders.** In `core-2.0.0-rc13.jar`: confirm `ConditionContext(FlowInterface, Execution, RunContext, Map)` and `ConditionContext.builder()`; `TriggerContext.builder()` fields (`tenantId`, `namespace`, `flowId`, `triggerId`, `date`, `nextExecutionDate`, `backfill`, `stopAfter`, `disabled`). Record what a **minimal `FlowInterface`** needs — which methods `evaluate` dereferences on the flow (namespace, id, likely nothing else); whether a concrete `io.kestra.core.models.flows.Flow` builder works or a hand-rolled `FlowInterface` is simpler. Record whether `execution` may be `null` (a trigger has no execution yet) — try `null` first, record if `evaluate` NPEs.
- [ ] **(§2.3) Returned `Execution` → marker.** Record the fields of the returned `Execution` egret needs: the `trigger` outputs (`execution.getTrigger().getVariables()` or the `Output` object), `labels`, `inputs`. Define the `trigger` marker JSON precisely: `{"fired":false}` vs `{"fired":true,"outputs":{…},"labels":[…]}`. Record how `run` emits `::outputs::` (`outputsLine`, `JacksonMapper.toMap`, and the `Masker.mask` applied) so the `trigger` marker mirrors the emission + masking exactly.
- [ ] **(§2.4) Mode dispatch + exit codes + host spawn.** In `EgretPluginHost.main` record the mode dispatch (`:134`, `args[0].equals("describe")` etc.) so `evaluate-trigger` slots beside `run`/`describe`. Record `EXIT_REFUSED`/`EXIT_PLUGIN_THREW`/`EXIT_NEEDS_W9` values and `exitCodeFor`, the `fail(...)` helper, and how `run` catches a throw. On the Rust side, record how `run` spawns the host (the command/args/classpath/stdin in `worker/handlers/kestra.rs` / `worker/commands.rs`) so `evaluate_trigger` mirrors it with the new mode argument.
- [ ] **(§2.5) Rust bridge reuse.** Record the #18b `Bridge` (`worker/handlers/kestra.rs:~156`), its `task.json` serialization (`variables` snapshot, pre-rendered `properties`), and `render_with_secrets`, so the trigger `task.json` reuses them and adds the `triggerContext`/`flow` fields. Record the marker-parse path (how `run` reads `::outputs::`/`::kv::` from the host's stdout) so the `trigger` marker is parsed the same way. Decide where `evaluate_trigger` + `TriggerFired` live (expected `worker/handlers/kestra.rs`), and that it is test-only (no scheduler caller).
- [ ] **Build/test env.** Confirm `JAVA_HOME`=corretto-25 for `just test-plugin-host`; the Rust test binary holding the kestra-handler tests; and the throwaway PG `egret-18c-ci-pg` (:55435) is up (else spin `postgres:16-alpine`). Confirm the e2e needs `DATABASE_URL` set and is non-vacuous (a real `postgresql.Trigger` query).

---

## Task 1: Java — the `evaluate-trigger` host mode

**Files:**
- Modify: `plugin-host/src/main/java/io/kestra/core/runners/EgretPluginHost.java`
- Create (optional): `plugin-host/.../TriggerEvalContext.java`
- Test: `plugin-host/src/test/java/io/kestra/core/runners/EgretPluginHostTriggerTest.java`

**Interfaces:**
- Consumes: Task 0's `evaluate` surface, the context builders + minimal flow, the marker shape + masking, the mode-dispatch site + exit codes; #18b's `ShimRunContext`/`EgretVariableRenderer`.
- Produces: `EgretPluginHost evaluate-trigger <plugins-dir>` reading a trigger `task.json` (`type` + pre-rendered `properties` + `variables` snapshot + `triggerContext` {triggerId, namespace, flowId, date, nextExecutionDate, backfill, stopAfter} + `flow` {namespace, id}); emits `::{"trigger":{"fired":false}}::` or `::{"trigger":{"fired":true,"outputs":{…},"labels":[…]}}::`; refuses realtime (exit 2).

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
- [ ] **Step 3: Add the mode dispatch.** In `EgretPluginHost.main`, add `else if (args.length == 2 && args[0].equals("evaluate-trigger")) { return evaluateTrigger(System.in, System.out, Path.of(args[1])); }` beside `run`/`describe` (Task 0's `:134` site).
- [ ] **Step 4: Implement `evaluateTrigger`.** Parse `task.json`; deserialize the trigger via the catalog/type path (admit `AbstractTrigger`, not only `RunnableTask`). If `!(trigger instanceof PollingTriggerInterface)` → `fail(out, EXIT_REFUSED, "realtime plugin triggers are not supported; polling only", null)`. Build `ShimRunContext` (+ `EgretVariableRenderer` over the snapshot, as #18b's `run` does), a minimal `FlowInterface`, a `ConditionContext` (flow, `null` execution, runContext, variables), and a `TriggerContext` from the `triggerContext` fields (via `TriggerEvalContext` or inline). Call `((PollingTriggerInterface) trigger).evaluate(cc, tc)` in a try/catch that maps a throw via `exitCodeFor`.
- [ ] **Step 5: Emit the marker.** `Optional.empty()` → `out.println("::" + MAPPER.writeValueAsString(Map.of("trigger", Map.of("fired", false))) + "::")`. Present → extract the execution's trigger outputs + labels, mask them with the same `Masker`/redactions the `::outputs::` path uses (Task 0), and emit `{"trigger":{"fired":true,"outputs":…,"labels":…}}`. `cleanup()`, exit 0.
- [ ] **Step 6: Run the Java tests.** Step-2 command → PASS; then `JAVA_HOME=…corretto-25 just test-plugin-host` → `BUILD SUCCESS`, all plugin-host tests green.
- [ ] **Step 7 (controller commits).** Stage `EgretPluginHost.java`, any new `TriggerEvalContext.java`, `EgretPluginHostTriggerTest.java` by explicit path. Commit: `feat(workflow): plugin host evaluate-trigger mode for polling triggers (#18d-1)`.

---

## Task 2: Rust — the `evaluate_trigger` invocation + DB-gated e2e

**Files:**
- Modify: `crates/egret-workflow/src/worker/handlers/kestra.rs` (`evaluate_trigger`, `TriggerFired`)
- Modify (if Task 0 shows): `crates/egret-workflow/src/worker/commands.rs` (mode arg / spawn)
- Test: in-crate `#[cfg(test)]` (the DB-gated e2e)

**Interfaces:**
- Consumes: Task 1's `evaluate-trigger` mode + marker shape; Task 0's #18b `Bridge` + `render_with_secrets` + host-spawn + marker-parse.
- Produces: `fn evaluate_trigger(trigger_type, props, render_ctx, trigger_ctx) -> Result<TriggerFired>` where `struct TriggerFired { fired: bool, outputs: serde_json::Value, labels: Vec<String> }`; test-only (no scheduler caller).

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
- [ ] **Step 3: Implement `evaluate_trigger`.** Build the trigger `task.json` by reusing the #18b `Bridge`: pre-render the trigger's properties with `render_with_secrets`, attach the `variables` snapshot, and add a `triggerContext` object ({triggerId, namespace, flowId, date, nextExecutionDate, backfill, stopAfter}) and a `flow` object ({namespace, id}). Spawn the host with the `evaluate-trigger` mode (mirror the `run` spawn — same JVM/classpath/stdin, new mode arg). Parse the `::{"trigger":…}::` marker from stdout into `TriggerFired`. Map a non-zero exit to an error naming the exit (exit 2 → "trigger refused", 3 → "trigger threw", 4 → "needs unsupported").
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
