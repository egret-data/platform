# Workflow plugin polling-trigger scheduler drive — package #18d-2b design

**Status:** approved 2026-12-02 (brainstorming). User decisions in §1.3.
**Roadmap:** egret-workflow Kestra-parity, package **#18** ("Plugin host in full", roadmap line 93:
"Polling and realtime plugin triggers"). **Sub-package #18d-2b**, the second slice of the decomposed
**#18d-2** — the consumer of **#18d-2a** (production host invocation + the `Arc<KestraRuntime>`
install-handle). **Base:** stacks on #18d-2a (→ #18d-1 → main); executes after #18d-2a merges. Task 0
pins the seams against the merged base. Touches egret's trigger engine (`trigger/mod.rs`,
`scheduler/fire.rs`, `trigger/sync.rs`), the plugin catalog/validator (the #18c pipeline + the Java
`exclusionCategory`), and the trigger DTO/route surface. **Heavy overlap with roadmap #11** (native
trigger engine).

## 1. Goal

### 1.1 What exists today

After #18d-2a, egret can evaluate a plugin **polling** trigger in **production** — `evaluate_trigger`
runs the host through the `TaskRunner` seam and is reachable from non-handler code via
`runtime_current()` (the `Arc<KestraRuntime>` install-handle). But **nothing drives it**: the scheduler
does not recognise a plugin polling trigger, and a `kestra.*` trigger type under a flow's `triggers:`
is a `Leaf` that only *warns* at save (the #18c `type_refusal_in` runs on task `type:`, not the trigger
site — 18d-2 Task 0). egret's native trigger engine (roadmap #11) already drives Schedule/Flow/Webhook/
`http.Trigger` in `scheduler/fire.rs::fire_due` with trigger state, `when:`, `stopAfter`,
`allowConcurrent`, `failOnTriggerError`, enable/disable, and `start_execution_with_trigger_labels`.

### 1.2 The problem #18d-2b solves

#18d-2b makes a flow's plugin polling trigger **fire in production**, by adding a plugin-polling
`TriggerKind` to egret's existing engine — the `http.Trigger` (11e) precedent — whose evaluate step is
#18d-2a's production `evaluate_trigger`:

1. **Serve the trigger type** (flip #18c): `exclusionCategory` splits `trigger` → `trigger-polling` /
   `trigger-realtime`; a `kestra.*` **polling** trigger validates at the trigger site and is scheduled;
   a **realtime** trigger stays refused. A plugin polling trigger is **gated like a plugin task**
   (requires the `workflow_kestra_plugins` feature + allowed-types).
2. **Drive it** in `fire.rs::fire_due` (beside `fire_http_tick`): on a due poller, advance
   `next = now + interval`, commit, then poll **outside the lock** (`Step::Poll` → `run_plugin_poll`)
   via `evaluate_trigger` (through `runtime_current()`).
3. **Start the execution on fire**: a `fired:true` marker → `start_execution_with_trigger_labels` with
   the marker's outputs as `Execution.trigger.*` and its labels (minus `system.correlationId`;
   `system.from` per the native-trigger convention — §1.3).
4. **Reuse #11** for `when:`, `allowConcurrent`, `failOnTriggerError`, enable/disable, labels, and the
   `stopAfter` allow-list.

### 1.3 User decisions (2026-12-02)

- **`system.from` follows native triggers:** Task 0 checks whether egret's native triggers
  (Schedule/`http.Trigger`) set `system.from` on the started execution; keep it on the plugin-trigger
  start iff they do, else drop it. `system.correlationId` is dropped either way (egret's own
  correlation).
- **Gate the trigger path like a plugin task:** a plugin polling trigger requires the
  `workflow_kestra_plugins` feature + allowed-types, the same entitlement a plugin task needs — a
  trigger may not run the host where a task may not.
- **backfill and `conditions:` are OUT** (18d-2 Task 0: backfill is Schedule-only, `conditions:` is not
  modelled for any trigger). The plugin trigger reaches native-trigger parity, not beyond.
- **Concern 2 (JVM-per-poll) accepted inline for v1** (from the 18d-2 decomposition); the poll runs
  out-of-lock but inline in `fire_due`, bounded by 18d-2a's 120s timeout.

### 1.4 Non-goals

- **Realtime triggers** — refused; a future package.
- **backfill / `conditions:`** — out (native-trigger parity only).
- **Async/off-pass polling** — v2 (inline accepted for v1).
- No change to #18d-2a's invocation/handle, #18d-1's host, or the plugin-task run path.

## 2. Measurement (Task 0, before any code)

Task 0 records BASE (post-#18d-2a-merge; confirm `evaluate_trigger` runs via `TaskRunner` +
`runtime_current()` exist) and pins:

### 2.1 The `fire_due` + TriggerKind seam

In `scheduler/fire.rs` (around `:319`, the `fire_http_tick` branch), `trigger/mod.rs` (`TriggerKind` +
`kind_for`), `trigger/sync.rs` (`is_poller`, the pollers filter, the upsert): the exact shape of a new
`TriggerKind` variant and how `http.Trigger`/Schedule are driven, advanced (`next_execution_date`),
locked, and polled out-of-lock (`Step::Poll` / `run_*_tick`). Record every match site the new variant
forces (`keys.rs`, `switch.rs`, `entry.rs`, `TriggerKindDto`) and whether a `TriggerKindDto` variant
needs an `openapi.json` + `gen:api` regen (+ `--test routes`).

### 2.2 The #18c flip + the gate

`exclusionCategory` (`EgretPluginHost.java`) split into `trigger-polling` (`PollingTriggerInterface`) /
`trigger-realtime` (`RealtimeTriggerInterface`); the catalog regen; the Rust parse (tolerant of the old
`trigger`). The **trigger-site validation** path (where a flow's `triggers:` entry is validated — NOT
`type_refusal_in`, which is task-only): how a served polling trigger enters scheduling and a realtime
one is refused by name. Where plugin **tasks** check `workflow_kestra_plugins` + allowed-types
(`publish::check_plugin_tasks` per the KV/parity memory), so the trigger path reuses the same gate.

### 2.3 `start_execution_with_trigger_labels` + `trigger.*` + labels

Its signature + how outputs become `Execution.trigger.*` and labels are applied; whether native
triggers set `system.from` (decides §1.3); confirm `system.correlationId` is egret's own (dropped).
How `getInterval()` is read (host returns it, or the rendered property; default 60s).

### 2.4 #11 feature reuse + state

Where `when:`, `allowConcurrent`, `failOnTriggerError`, enable/disable, and `stopAfter` are enforced for
native triggers so the plugin kind reuses them (add the plugin type to the `stop_after.rs` allow-list);
confirm trigger state (`next_evaluation_date`/`evaluated_at`/`last_error` on `workflow.triggers`) needs
no migration. Confirm the throwaway PG is up for the e2e.

## 3. Design

### 3.1 The plugin-polling `TriggerKind`

A new variant in `trigger/mod.rs` carrying the trigger's type + rendered properties + the variable
snapshot (for `evaluate_trigger`'s `task.json`). `kind_for` maps a served `kestra.*` polling trigger to
it (not a `Leaf`). `sync.rs` recognises it as a poller (`is_poller`, the pollers filter + upsert).

### 3.2 The `fire_due` drive

Beside `fire_http_tick`: a due plugin poller takes its lock, advances `next_execution_date` by
`getInterval()`, commits, and polls **outside the lock** (`Step::Poll` → `run_plugin_poll`).
`run_plugin_poll` gets the runtime via `runtime_current()` (logs+skips if `None`), builds the
`TriggerContext` from the persisted state, and calls `evaluate_trigger` (18d-2a, 120s-bounded). A host
error (exit 2/3/4/timeout) is surfaced via `failOnTriggerError` (skip+log vs fail per the flow), never
a crash; state still advanced.

### 3.3 Start the execution

`fired:true` → `start_execution_with_trigger_labels(pool, ws, flow, source=plugin-trigger, inputs,
trigger_outputs = marker.outputs, labels = marker.labels − system.correlationId [± system.from per
§1.3])`. `when:` gates whether the start happens; `stopAfter` disables the trigger after the configured
states; `allowConcurrent` / enable-disable reuse #11.

### 3.4 The #18c flip + the gate

`exclusionCategory` splits polling/realtime; the catalog regenerates (lockSha256 auto-follows); the
Rust validator admits `trigger-polling` at the **trigger site** and refuses `trigger-realtime`; a
served plugin polling trigger requires `workflow_kestra_plugins` + allowed-types (reuse the plugin-task
gate), refused at save with the feature message otherwise.

## 4. Error handling

- A realtime trigger type → refused at save (`unsupported_plugin_trigger`, realtime).
- A plugin polling trigger without `workflow_kestra_plugins`/allowed-types → the same feature refusal a
  plugin task gets.
- A host eval error / timeout (18d-2a) → `failOnTriggerError` semantics; the lock is released (it is
  released before the poll) and `next_execution_date` still advances (no hot-loop).
- `runtime_current()` is `None` (not installed) → log + skip the poll (no panic).

## 5. Testing

- **Rust:** a plugin polling trigger validates + is scheduled; a realtime type is refused; a trigger
  without the feature is refused. `fire_due` drives a due poller (stubbed `evaluate_trigger` via the
  18d-2a seam / a `Spy` runtime): `fired:true` → `start_execution_with_trigger_labels` with the right
  `trigger.*` + labels (no `system.correlationId`); `fired:false` → state advances, no execution; a host
  error → `failOnTriggerError`. `stopAfter`/`when:` reuse #11's tests, extended.
- **DB-gated e2e:** a flow with a real `postgresql.Trigger` → `fire_due` starts an execution when the
  table has rows, none when empty (schedule → host → start), under `EGRET_TEST_PLUGIN_HOST=1` + the PG.
- **Java:** `exclusionCategory` → `trigger-polling`/`trigger-realtime`; catalog carries the finer token.
- Gates: `cargo fmt`/`clippy -D`/`check`; `just test-plugin-host`; scoped suites **incl. `--test
  routes --test execution_timestamps`** (TriggerKindDto variant); `gen:api`/`openapi.json` regen.

## 6. Risks and known gaps

- **#11 overlap** — the plugin kind reaches native-trigger parity; any native gap (`conditions:`,
  backfill) is inherited, not fixed here (documented).
- **JVM-per-poll inline** (Concern 2) — accepted v1, bounded by 18d-2a's 120s timeout; async off-pass is
  v2.
- **TriggerKindDto/openapi regen** — a route-surface change; `--test routes` + `gen:api` required.
- **Catalog token migration** — splitting `trigger` → `trigger-polling`/`-realtime` regenerates
  `catalog.json`; the tolerant parse keeps an old `trigger` token working (18d-2 Task 0).
- Realtime deferred.

## 7. Roadmap bookkeeping

- Roadmap line 93 (#18) / §7: polling plugin triggers **fire in production since #18d-2b** (served +
  scheduled + execution start, `when:`/`stopAfter`/`allowConcurrent`); **realtime is the only remaining
  #18 piece** (a named future package). §7 trigger rows: plugin polling trigger refused → served.

## 8. Task decomposition (for the plan)

- **Task 0 — Measurement.** BASE (post-#18d-2a); §2.1 (fire_due/TriggerKind seam + match sites +
  DTO/route), §2.2 (#18c flip + trigger-site validation + the plugin-task gate), §2.3
  (`start_execution_with_trigger_labels` + `trigger.*` + `system.from` native check), §2.4 (#11 reuse +
  state/no-migration). Fold into the plan.
- **Task 1 — #18c flip + trigger-site validation + gate** (§3.4): `exclusionCategory` split, catalog
  regen, admit polling at the trigger site, refuse realtime, require `workflow_kestra_plugins` +
  allowed-types; tests.
- **Task 2 — The plugin-polling `TriggerKind` + sync** (§3.1): the variant, `kind_for`, `sync.rs`
  poller recognition, the `keys.rs`/`switch.rs`/`entry.rs`/`TriggerKindDto` matches + openapi regen.
- **Task 3 — `fire_due` drive** (§3.2): the branch beside `fire_http_tick`, `run_plugin_poll` via
  `runtime_current()` + `evaluate_trigger`, state advance, `failOnTriggerError`; `fired:false` path.
- **Task 4 — Execution start on fire + `when:`/`stopAfter`** (§3.3): `start_execution_with_trigger_labels`
  with `trigger.*` + labels (drop correlationId, `system.from` per §1.3); `when:` gate; `stopAfter`;
  the DB-gated e2e (schedule → host → start).
- **Task 5 — Docs/roadmap bookkeeping** (§7).
