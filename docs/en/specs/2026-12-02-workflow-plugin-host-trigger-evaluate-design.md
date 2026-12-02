# Workflow plugin-host — polling-trigger evaluate mode — package #18d-1 design

**Status:** approved 2026-12-02 (brainstorming). User decisions recorded in §1.3.
**Roadmap:** egret-workflow Kestra-parity, package **#18** ("Plugin host in full", roadmap line 93:
"Polling and realtime plugin triggers"). **Sub-package #18d-1**, the first slice of **#18d** (plugin
triggers), itself the last piece of #18 (#18a KV merged `f70762c97`; #18b host rendering merged
`776f910b8`; #18c interface refusals PR #939 open; #18e more-jdbc-dialects planned). **Base:** fresh
`main` (`776f910b8`, the #18b merge) — 18d-1 reuses #18b's host renderer and bridge and is
**independent of #18c/#18e** (it does not touch the catalog refusal or the jar set). Task 0 records
BASE. Touches the Java plugin host (`plugin-host/`) and the Rust plugin dispatch path
(`crates/egret-workflow`); it does **not** touch egret's scheduler/trigger engine (that is 18d-2).

## 1. Goal

### 1.1 What exists today

egret's plugin host runs **`RunnableTask` only**, one-shot (`task.json` in → `::outputs::`/`::kv::`
markers out → exit; `EgretPluginHost run`). Since #18b the host carries a real Kestra renderer
(`EgretVariableRenderer` + `ShimRunContext.render*` over a masked `variables` snapshot in `task.json`).
Plugin **triggers** (`AbstractTrigger`) are refused — at the host (`EgretPluginHost` catalog gate) and,
since #18c, by name at save (the catalog's `excluded` map lists each `*.Trigger` → `"trigger"`,
refused naming #18d).

The admitted JDBC dialects each ship a `*.Trigger` (`io.kestra.plugin.jdbc.<dialect>.Trigger`), all
extending `AbstractJdbcTrigger`, which **implements `PollingTriggerInterface`**:
`Optional<Execution> evaluate(ConditionContext, TriggerContext)` + `Duration getInterval()`. A polling
trigger runs a query on an interval and, when rows return, yields an `Execution` to start. This is a
**live consumer** — polling plugin triggers are not capability-ahead.

### 1.2 The problem #18d-1 solves

A polling trigger fits the one-shot host: **one poll = one host invocation** of `evaluate()` returning
an `Optional<Execution>`. (Realtime triggers — `RealtimeTriggerInterface` → `Publisher<Execution>` — do
**not** fit: they are long-running streams, like flowables; no admitted jar uses one. They are refused,
deferred to a future package, mirroring the 18c flowable decision.)

#18d-1 builds the **host capability** to evaluate a polling plugin trigger once:

1. **A new host mode** `EgretPluginHost evaluate-trigger` — deserialize the trigger, reconstruct a
   `RunContext`/`ConditionContext`/`TriggerContext` standalone (reusing #18b's renderer), call
   `PollingTriggerInterface.evaluate(cc, tc)`, and emit a `trigger` marker: whether it fired and, if
   so, the resulting `Execution`'s trigger outputs and labels.
2. **A thin Rust `evaluate_trigger` invocation** — build the trigger `task.json` (reusing the #18b
   bridge's property pre-render + variable snapshot), spawn the host in the new mode, parse the
   `trigger` marker. This makes 18d-1 **end-to-end testable from Rust**, but it does **not** wire into
   egret's scheduler.

It does **not** schedule, persist trigger state, lock, or start an execution — that is **18d-2**.

### 1.3 User decisions (2026-12-02)

- **Order:** 18d is the last #18 piece, after 18c (merged-pending) and 18e. Within 18d: **polling only,
  decomposed** — refuse realtime (a future package), and split polling into **18d-1** (host
  evaluate-trigger capability, this spec) then **18d-2** (scheduler integration: state, locking,
  execution start, `trigger.*`, flipping #18c's refusal for polling).
- **Realtime:** **refused** in 18d-1's host mode (`RealtimeTriggerInterface` → exit 2, named), on the
  same footing as 18c's flowable refusal. Not built now; a possible future package.
- **Base:** off `main` (`776f910b8`), independent of #18c/#18e.

### 1.4 Non-goals

- **The scheduler loop and everything it owns (→ 18d-2):** recognizing a plugin polling trigger in a
  flow's `triggers:`, driving it on `getInterval()`, persisting trigger state/cursor between polls,
  locking one evaluation at a time, starting the returned execution, putting the trigger's outputs into
  the started run's `trigger.*`, enforcing `conditions:`/`when:`/`stopAfter`/`backfill`, and flipping
  #18c's catalog refusal (polling served vs realtime refused). None of this is in 18d-1.
- **Realtime triggers** (future package).
- No change to #18b's renderer, #18c's refusal pipeline, or #18e's jar set. 18d-1 reuses #18b and is
  independent of #18c/#18e.
- No live-scheduler timing, no execution persistence. 18d-1 is "evaluate once, report the result."

## 2. Measurement (Task 0, before any code)

Task 0 records BASE (`git rev-parse HEAD`) and pins these from source — the plan folds them in before
Task 1, as #18b/#18c Task 0 did:

### 2.1 The polling-trigger interface and what `evaluate` touches

Confirm `io.kestra.plugin.jdbc.AbstractJdbcTrigger implements PollingTriggerInterface` with
`Optional<Execution> evaluate(ConditionContext, TriggerContext)` and `Duration getInterval()`
(measured: it does). `javap`/decompile `AbstractJdbcTrigger.evaluate` and record **exactly** what it
calls on the contexts: the `RunContext` methods (expected: the same render/query surface the JDBC
`Query` task uses — so #18b's `ShimRunContext` already serves it), whether it reads
`ConditionContext.getRunContext()`/`getFlow()`/`getExecution()`/`getVariables()`, and how it builds the
returned `Execution` (expected: a Kestra `TriggerService`/`Execution.builder` with the query `Output`
as `trigger` outputs). Record any method outside #18b's provided surface — if `evaluate` needs a
RunContext method the shim refuses, record it as a gap (the design may need to provide it or refuse).

### 2.2 The standalone context builders

Confirm `ConditionContext(FlowInterface, Execution, RunContext, Map)` and
`ConditionContext.builder()`, and `TriggerContext.builder()` with `namespace`/`flowId`/`triggerId`/
`date`/`nextExecutionDate`/`backfill`/`stopAfter` (measured: both are plain builders, no Micronaut).
Record what a **minimal `FlowInterface`** the host must synthesize needs (namespace + id at least) and
whether `evaluate` dereferences more of the flow. Record whether `execution` may be `null` for a
trigger evaluation (a trigger starts an execution; it has none yet).

### 2.3 The returned `Execution` → marker

Record the shape of the `Optional<Execution>` a JDBC trigger returns on fire: which fields egret needs
to later start an execution (the trigger **outputs** that become `trigger.*`, any `labels`, and the
trigger's own output object). Decide the `trigger` marker JSON: `{"fired":false}` for empty;
`{"fired":true,"outputs":{…},"labels":[…]}` for present. Record how the existing `::outputs::` marker is
emitted (`outputsLine`, `EgretPluginHost`) so the `trigger` marker mirrors it, and that it is masked
with the same redactions the outputs path uses (a trigger output could echo a value).

### 2.4 Host mode plumbing + exit codes

Record how `EgretPluginHost main` dispatches modes (`run`, `describe`; `:134`), so `evaluate-trigger`
slots beside them. Record `EXIT_REFUSED`/`EXIT_PLUGIN_THREW`/`EXIT_NEEDS_W9` and `exitCodeFor`, so a
realtime trigger → `EXIT_REFUSED` (2), a trigger that throws → 3, a needs-unprovided → 4. Record how
the Rust side spawns the host for `run` (the command in `worker/handlers/kestra.rs` / `worker/commands`)
so the `evaluate_trigger` invocation mirrors it (same JVM, classpath, stdin task.json, marker parse).

### 2.5 The Rust trigger-dispatch seam

Record where a plugin trigger type would be recognized (`plugins::lookup` on a `kestra.<FQCN>` that is
a trigger — note it is in the catalog's `excluded`, not `classes`, after #18c; 18d-1 bases off main
*before* #18c, so the trigger type is simply not in `classes`). 18d-1's Rust side is a **standalone
`evaluate_trigger(trigger_type, rendered_props, snapshot, trigger_ctx) -> TriggerFired` helper** used by
tests only — it does not hook the scheduler. Record the #18b bridge's `task.json` construction
(`Bridge`, the `variables` snapshot, property pre-render) so the trigger task.json reuses it.

## 3. Design

### 3.1 Java: the `evaluate-trigger` host mode

- `EgretPluginHost main` gains `evaluate-trigger <plugins-dir>`: read `task.json` from stdin (the
  trigger `type` + egret-pre-rendered `properties` + `variables` snapshot + a `triggerContext` object
  {triggerId, namespace, flowId, date, nextExecutionDate, backfill, stopAfter} + a minimal `flow`
  {namespace, id}).
- Deserialize the trigger like a task (reuse the run path's type/catalog check, but admit
  `AbstractTrigger`). If it is **not** a `PollingTriggerInterface` (e.g. a `RealtimeTriggerInterface`),
  `fail(EXIT_REFUSED, "realtime plugin triggers are not supported; polling only")`.
- Build a `ShimRunContext` (+ #18b `EgretVariableRenderer` over the snapshot), a minimal
  `FlowInterface`, a `ConditionContext` (flow, `null` execution, runContext, variables) and a
  `TriggerContext` (from the `triggerContext` fields). Call `((PollingTriggerInterface)
  trigger).evaluate(cc, tc)`.
- Emit the `trigger` marker: `Optional.empty()` → `::{"trigger":{"fired":false}}::`; present → masked
  `::{"trigger":{"fired":true,"outputs":{…},"labels":[…]}}::`. `cleanup()` and exit 0. A throw →
  `exitCodeFor` (3 normally).

### 3.2 Java: the trigger's RunContext surface (reuse #18b)

The JDBC trigger's `evaluate` renders its properties and runs a query via the same `RunContext` surface
the JDBC `Query` task uses (Task 0 confirms). So `ShimRunContext` + `EgretVariableRenderer` already
serve it; 18d-1 adds no new RunContext method. If Task 0 finds `evaluate` needs a method the shim
refuses, the design refuses that trigger by name (exit 4) rather than fabricating the method.

### 3.3 Rust: the `evaluate_trigger` invocation (test seam)

- A `evaluate_trigger` helper: build the trigger `task.json` (reuse the #18b `Bridge` — pre-render the
  trigger's properties with `render_with_secrets`, attach the `variables` snapshot — plus the
  `triggerContext`/`flow` fields), spawn the host in `evaluate-trigger` mode, parse the `trigger`
  marker into `TriggerFired { fired: bool, outputs: JsonValue, labels: Vec<…> }`.
- This is **not** wired into the scheduler — it exists so 18d-1 is end-to-end testable and so 18d-2 has
  the invocation to call. It lives beside the run dispatch in `worker/handlers/kestra.rs` /
  `worker/commands`, gated so nothing in the scheduler calls it yet.

## 4. Error handling

- Realtime trigger type → `EXIT_REFUSED` (2), named.
- A trigger that throws in `evaluate` → `EXIT_PLUGIN_THREW` (3) via `exitCodeFor`, like a task throw.
- A trigger needing an unprovided RunContext method → `EXIT_NEEDS_W9` (4), named (same as #18a/#18b).
- The `trigger` marker's outputs are masked with the run path's redactions — a fired trigger's outputs
  could echo a connection value.
- The Rust helper maps a non-zero exit to a worker error naming the exit (it does not start an
  execution — that is 18d-2).

## 5. Testing

- **Java (`EgretPluginHostTest`):** a `PollingTriggerInterface` stub (or a JDBC trigger over the
  throwaway PG) → the `evaluate-trigger` mode emits `fired:true` with outputs when rows return and
  `fired:false` when none; a `RealtimeTriggerInterface` type → exit 2, named; a trigger that throws →
  exit 3.
- **Rust (end-to-end, DB-gated):** with the throwaway PG `egret-18c-ci-pg` (`postgres://egret:egret@localhost:55435/egret`) — seed a table, a `postgresql.Trigger` selecting from it → `evaluate_trigger`
  returns `fired:true` with the rows as outputs; an empty table → `fired:false`. A realtime-trigger
  type → the helper surfaces the exit-2 refusal. These are **non-vacuous** (a real polling trigger
  against a real DB), unlike the capability-ahead parts of #18a–#18c.
- **Gates:** `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
  `cargo check -p egret-workflow`; `just test-plugin-host` (JDK 25).

## 6. Risks and known gaps (recorded)

- **No scheduler yet (by design).** 18d-1 evaluates once on demand; nothing drives it on an interval or
  starts the execution. A user sees no behaviour change until 18d-2. This is capability-ahead for the
  scheduler, like #18a's KV was for its consumer.
- **`evaluate` may touch a RunContext method #18b doesn't provide.** Task 0 measures it; if so, that
  trigger is refused by name (exit 4), not faked.
- **The returned `Execution` is reduced to outputs/labels in the marker.** 18d-1 does not reconstruct a
  full Kestra `Execution`; 18d-2 decides how much of it egret's execution-start needs. Recorded so
  18d-2 revisits the marker shape if it needs more fields.
- **Realtime deferred** — no consumer; long-running; a future package.

## 7. Roadmap bookkeeping

- Roadmap line 93 (#18) / §7: note #18d decomposed into **18d-1 (host polling-trigger evaluate
  capability, this package)** and **18d-2 (scheduler integration)**; realtime refused/deferred. 18d-1
  does not yet make any trigger fire in production (18d-2 does).

## 8. Task decomposition (for the plan)

- **Task 0 — Measurement.** BASE; §2.1 (`AbstractJdbcTrigger.evaluate` surface + returned Execution),
  §2.2 (context builders + minimal flow + null execution), §2.3 (marker shape + masking), §2.4 (mode
  dispatch + exit codes + host spawn), §2.5 (Rust bridge reuse). Fold into the plan before Task 1.
- **Task 1 — Java `evaluate-trigger` mode** (§3.1, §3.2): the mode, context reconstruction, the
  `trigger` marker, realtime refusal; `EgretPluginHostTest` cases (stub/JDBC fired + not-fired, realtime
  refused, throw → 3).
- **Task 2 — Rust `evaluate_trigger` invocation + e2e test** (§3.3): build the trigger task.json via the
  #18b bridge, spawn the mode, parse the marker; the DB-gated e2e test against the throwaway PG.
- **Task 3 — Docs/roadmap bookkeeping** (§7): record the 18d decomposition and that 18d-1 is the host
  capability (no production firing yet).
