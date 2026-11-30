# Workflow TemplatedTask — package #14b design

**Status:** approved 2026-11-30. Measured against Kestra `96893b589`.
**Roadmap:** egret-workflow Kestra-parity, package **#14b** (the second half of roadmap item
#14 "Purge*/TemplatedTask"; **#14a** = the Purge family, already merged — PR #924).
`TemplatedTask` is a single task type: `io.kestra.plugin.core.templating.TemplatedTask`.
**Base:** branches off fresh `main` (`cd7376d06`, with #14a merged). The PR targets `main`.

## 1. Goal

Honour one task type egret currently refuses with `unknown_task_type`: **render a task
definition from a templated `spec` string and run the resulting task**. It lets a flow build a
highly dynamic task from inputs / prior outputs — the task's `type` and properties can
themselves be templated.

## 2. Measurement (Kestra `96893b589`)

### 2.1 `TemplatedTask.java` (`core/.../plugin/core/templating/TemplatedTask.java`)

```java
public class TemplatedTask extends Task implements RunnableTask<Output> {
    @NotNull private Property<String> spec;              // the only field

    public Output run(RunContext runContext) throws Exception {
        String taskSpec = runContext.render(this.spec).as(String.class).orElseThrow();
        try {
            Task task = OBJECT_MAPPER.readValue(taskSpec, Task.class);   // YAML -> Task
            if (task instanceof TemplatedTask)
                throw new IllegalArgumentException("...cannot be of type '...TemplatedTask'");
            if (task instanceof RunnableTask<?> runnableTask) {
                // set context classloader to the resolved plugin's, then:
                return runnableTask.run(runContext);                    // run inner, same ctx
            }
            throw new IllegalArgumentException("The templated task must be a runnable task");
        } catch (JsonProcessingException e) {
            throw new IllegalVariableEvaluationException(e);             // parse failure
        }
    }
}
```

Measured semantics:

- **One field:** `spec` — `Property<String>`, `@NotNull`. It is a YAML document describing one
  task (with `type:` and that task's properties).
- **Two templating passes.** `runContext.render(this.spec)` renders the `spec` *string* (pass 1)
  → a YAML string. The inner task is then deserialized and `run()`; the inner task renders *its
  own* `Property<…>` fields against the **same** `RunContext` (pass 2). So `{{ … }}` at the
  `spec` level is resolved in pass 1, and any templating that survives into the inner task's own
  fields is resolved in pass 2.
- **Same context, same run.** The inner task runs with the *same* `RunContext` — same execution,
  same variables/inputs/outputs surface, same working directory. It is not a sub-execution; it is
  one task run that happens to delegate.
- **Output is the inner task's `Output`** (Kestra's generic `Output`), returned unchanged.
- **Rejections** (each an exception → the task run fails):
  - the rendered task is itself a `TemplatedTask` (nesting) — explicit `IllegalArgumentException`;
  - the rendered task is not a `RunnableTask` (a flowable) — `IllegalArgumentException`;
  - the `spec` does not parse as a task — `JsonProcessingException` →
    `IllegalVariableEvaluationException`.
- **`kill()` forwards to the inner task.** `TemplatedTask` does not override `kill`, so it
  inherits `Task`'s default — but because the inner `runnableTask.run()` is called in-thread,
  Kestra's `AbstractWorkerCallable.callWithTimeout` kill path reaches the running inner task
  (the inner task instance is what holds the external handle). Net effect: cancelling a
  `TemplatedTask` cancels whatever it is running.

### 2.2 egret's current treatment

- `io.kestra.plugin.core.templating.TemplatedTask` appears **only** in the Kestra schema
  allow-list (`src/spec/schema/kestra-flow-schema.json:22422`) — **not** in `$defs`, not in
  `spec/registry.rs` `TASK_TYPES`, not in `spec/keys.rs`, not in `property-treatment.json`, and
  there is no handler. ⇒ it is **refused as `unknown_task_type`** at validate today.
  (Same starting point as the #14a Purge types.)

### 2.3 egret infrastructure this reuses (verified `path:line`)

- `worker::mod::TaskHandler` (`worker/mod.rs:504`): `type_id()`, `async run(&self, &TaskInput)
  -> Result<Outcome>`, `async cancel(&self, &TaskInput)`.
- `worker::mod::TaskInput` (`worker/mod.rs:252`): `{ workspace_id, execution_id, run_id, task_id,
  type_id, value, attempt, spec: Value, render: RenderContext, timeout, working_dir, principal,
  claimed_at, log }`. `spec` is the task's own properties (model keys already stripped).
- `worker::mod::Outcome` (`worker/mod.rs:396`): what a handler produces (state + outputs + files).
- `worker::registry::{Handlers, Registry}` (`worker/registry.rs`): `Registry::run(&TaskInput)
  -> Result<Outcome>` dispatches on `type_id` via `Handlers::get`; a miss is
  `WorkerError::NoHandler` (an `Err`, which **aborts the tick** — see §3.3).
- `runners::render_str` — render a raw template string against a `RenderContext` (pass 1).
  `Property::render` — how a leaf handler renders its own `Property<…>` fields (pass 2). (Pattern
  in `worker/handlers/log.rs`.)
- `spec::registry::executor_level(t) -> bool` (`spec/registry.rs:458`) + `EXECUTOR_LEVEL`
  (`:450`) — an executor-level task (e.g. `Exit`, flowables) is not a worker-runnable. *(Task 0
  corrected these line numbers; see `measurement.md` for the authoritative `path:line` of every
  primitive. `TaskInput` derives `Clone` (`:252`); `Outcome` has 4 fields incl. `message` —
  build a failure with `Outcome::failed_with(msg)`. Footprint = 10 places; NO `validate.rs` edit
  (TemplatedTask is in no refusal fixture, unlike #14a's PurgeFlows). Allow-list entry is at
  `kestra-flow-schema.json:23785`.)*
- `models::Task` deserializer — parses a single task map into a `TaskKind` (`Leaf { spec }` for a
  runnable leaf; a flowable variant otherwise), stripping `id/type/description/retry/timeout/
  disabled/runIf` from the leaf `spec`. This is exactly the surface a handler expects
  (`worker/claim.rs:264-330` builds a `TaskInput` this way from the frozen flow source).
- `runtime::handlers_for` (`runtime.rs:803`) assembles `Handlers`, then wraps it as
  `Arc<dyn Registry>` at `runtime.rs:405`-style — i.e. **the Arc exists only after assembly**.

## 3. Architecture

A single new handler `crates/egret-workflow/src/worker/handlers/templated.rs`, registered the
standard way (the new-task-type footprint). It renders `spec`, parses it, validates, builds an
inner `TaskInput`, and dispatches the inner task back through the worker registry.

### 3.1 Registry re-entry (the one non-obvious mechanic)

The handler must dispatch the inner task via `Registry::run`, but the `Arc<dyn Registry>` does
not exist when the handler is registered. The handler therefore holds a **late-bound weak
reference**:

```rust
pub struct Templated {
    registry: Arc<OnceLock<Weak<dyn Registry>>>,
}
```

- **Measurement correction (Task 0):** the `Arc<dyn Registry>` is built in
  `runtime::spawn_with_logs` (`runtime.rs:405`, and `:395` in the disabled path), **not** in
  `handlers_for` (`runtime.rs:803`), which returns a bare `(Handlers, Option<RunnerKind>)`. So
  the `OnceLock` cell cannot be `set` inside `handlers_for`. `handlers_for` creates the cell,
  constructs `Templated` with a clone, registers it, and **returns the cell** (or stores it so
  the Arc-build site can reach it); `spawn_with_logs` (and the disabled path) call
  `cell.set(Arc::downgrade(&reg))` right after building `reg`. A caller that builds its own Arc
  for tests sets the cell itself.
- `Weak` (not `Arc`) so the handler → registry → handler cycle does not leak.
- At run/cancel the handler `registry.get()?.upgrade()`s the weak. An unset or dropped cell
  means the registry is gone / misconfigured: `run` returns `Ok(Outcome{Failed})` with a clear
  message (never a panic, never a stalling `Err`).
- **The lookup method is on `Handlers`, not the `Registry` trait** (Task 0): `Registry`
  (`worker/mod.rs:628`) exposes only `run`/`cancel`/`release`/`log_sink`/`orphan_sweep`, so
  `reg.get(..)` does not compile through `Weak<dyn Registry>`. Add a `Registry` trait method
  `has_handler(&self, type_id: &str) -> bool` (no default; implemented on `Handlers` as
  `self.get(type_id).is_some()`, and on the test double at `registry.rs:395`). The `run`
  no-handler pre-check (§3.2 step 3) uses it. Do **not** substitute `spec::registry::known_type`
  (publishable ≠ has-a-handler) and do **not** blanket-catch `reg.run` `Err` (that masks a
  genuine inner worker failure).

**D1.** The inner task is dispatched through the **same** registry the worker uses, so a
`TemplatedTask` can run exactly the set of types that deployment serves — no second vocabulary.

### 3.2 `run()` flow

1. **Render `spec` (pass 1).** `spec` is an `Object` string field (like `log.rs`'s `message`),
   rendered with `render_str(&self.spec_string, &task.render)`. A render error → `Failed` with
   the render message (mirrors a leaf whose own field fails to render).
2. **Parse** the rendered YAML into `models::Task`. **Measurement correction (Task 0):**
   `models::Task` **requires both `id` and `type`** (`task.rs:1026-27`/`wire.rs:60`), whereas
   Kestra's Jackson tolerates a missing `id`. So inject a synthetic `id` (the outer `task_id`)
   into the rendered map before `serde_norway::from_str::<models::Task>` — the parsed inner `id`
   is unused (the outer `task_id` is kept on the inner `TaskInput`), so this is safe and matches
   Kestra, which also ignores the inner id.
3. **Validate → `Failed` on any of** (each with a Kestra-faithful message):
   - parse failure → "could not parse the templated task spec: {e}";
   - inner `type` == `io.kestra.plugin.core.templating.TemplatedTask` → "the templated task
     cannot itself be a TemplatedTask";
   - the parsed `TaskKind` is **not** a runnable `Leaf` (a flowable) → "the templated task must
     be a runnable task";
   - `executor_level(type)` → "the templated task must be a runnable task" (executor-level
     tasks are not worker-runnable);
   - `!reg.has_handler(type)` → "no task handler for type '{type}'". **This is the only check
     that catches an unknown type** — Task 0 found an unknown type parses as a `TaskKind::Leaf`
     (the deserializer's default arm), not a parse error, so neither the parse nor the `Leaf`
     check rejects it; the registry lookup does.
   All of these are `Ok(Outcome { state: Failed, … })` — built with `Outcome::failed_with(msg)`
   (Task 0) — **not** `Err` (§3.3).
4. **Build the inner `TaskInput`** = `task.clone()` with `type_id` and `spec` replaced by the
   parsed inner task's type and leaf `spec`. Everything else is carried **unchanged**:
   `workspace_id, execution_id, run_id, task_id, value, attempt, render, timeout, working_dir,
   principal, claimed_at, log`. (Same `render` ⇒ pass-2 field rendering of the inner task sees
   the same variables/outputs; same `log` ⇒ the inner task's lines land on this run; same
   `(run_id, attempt)` ⇒ cancel identity is preserved — §3.3.)
5. **Dispatch** via the upgraded registry: `reg.run(&inner).await`. The inner handler renders its
   own fields (pass 2) and runs. **Return the inner `Outcome` unchanged** — its `state`,
   `outputs` and `files` become the `TemplatedTask`'s outcome.

### 3.3 Why rejections are `Failed`, not `Err`

`Registry::run` treats `Err` as a **worker** failure that aborts the tick without moving the
execution (`TaskHandler::run`'s contract). Kestra turns every bad-spec case into a *task* failure
(an exception out of `run()` fails that task run). So `TemplatedTask` must pre-validate the inner
type and return `Ok(Outcome{Failed})` for every rejection — in particular it must **not** let a
`NoHandler` `Err` escape by dispatching an unknown/executor-level type. The pre-check in §3.2
step 3 is what converts "the inner type is not worker-runnable" into a clean task failure with a
Kestra-style message.

### 3.4 `cancel()` forwarding

`TemplatedTask::cancel(task)` re-derives the inner task and forwards:

1. Render `spec` from the same `TaskInput` (deterministic — same `render`), parse (with the
   id-injection of §3.2 step 2), extract the inner type + leaf `spec` via the shared
   `derive_inner` helper — tolerant: any failure → logged no-op.
2. Build the same inner `TaskInput` (same `run_id`, `attempt`, etc.).
3. `reg.cancel(&inner).await` — the **trait** method (not `get`, which is not on `dyn Registry`;
   §3.1). `Registry::cancel` does the same type lookup and a miss is its own no-op, so cancel
   needs no `has_handler` pre-check. A cancel of a type with no handler is harmless.

Because the inner input carries the **same `(run_id, attempt)`**, the inner handler's
`cancel` — which is addressed by identity and must compute the same external name
(`worker/mod.rs` `cancel` contract) — reaches the same container/pod/query the inner `run`
started. A cancel that cannot re-resolve the inner (render now fails, registry gone) is a
**logged no-op**, matching egret's rule that a `cancel` `Err` neither fails the run nor aborts
the tick.

### 3.5 Reconcile

The type moves from refused (`unknown_task_type`) to one honoured census row (`spec` honoured).
Register it (registry + handler + `$defs` re-export), regenerate `property-treatment.json`,
recount `spec/schema/README.md`. Census moves **once**, in the reconcile task.

## 4. Decisions

- **D1** The inner task runs through the worker's own registry (§3.1) — a `TemplatedTask` serves
  exactly the deployment's task set, with no second dispatch table.
- **D2** Full parity + cancel forwarding (user decision 2026-11-30): any worker-runnable inner
  task, and `cancel` forwards to the inner handler by re-deriving it from the same `TaskInput`
  (§3.4). A long-running inner task (sql/container) is therefore cancelled cleanly on timeout.
- **D3** Every bad-spec case is a **task** failure (`Ok(Outcome{Failed})`), never a worker `Err`
  (§3.3), so a `TemplatedTask` never stalls the tick.
- **D4** "Runnable" = the parsed `TaskKind` is a `Leaf`, the type is not `executor_level`, the
  type is not `TemplatedTask`, and a handler is registered. A flowable (non-`Leaf`) or an
  executor-level leaf is the "must be a runnable task" rejection.
- **D5** The inner task shares the outer run's identity and context (same `run_id`, `attempt`,
  `render`, `log`, `working_dir`, `principal`, `timeout`) — it is one task run that delegates,
  not a sub-execution. The inner `Outcome` (state + outputs + files) is returned unchanged.
- **D6** Migration-free (no tables touched; the handler is pure dispatch).
- **D7** Census moves once (reconcile task).
- **D8** Registry re-entry via a late-bound `Weak<dyn Registry>` set in `handlers_for` after the
  `Arc` is built (§3.1) — avoids the reference-cycle leak an `Arc` back-pointer would cause.

## 5. Task 0 — load-bearing measurement

1. **Handler surface + registry re-entry:** confirm `TaskHandler::run`/`cancel` signatures, the
   exact `TaskInput`/`Outcome` fields, and the precise point in `runtime::handlers_for` where
   the `Arc<dyn Registry>` is built (so the `cell.set(downgrade)` goes after it). Confirm
   `Registry`/`Handlers::get` are reachable for the weak upgrade.
2. **Rendering:** the exact `render_str` signature (pass 1) and how `log.rs` reads a raw string
   field from `task.spec`; confirm the inner handler renders its own fields from the `spec`
   handed on (pass 2) with no extra wiring.
3. **Inner parse:** how to deserialize one rendered task map into `models::Task` / `TaskKind`
   standalone (not via `spec::parse` of a whole flow), yielding `(type, leaf spec)` with the
   model keys stripped — mirror `claim.rs:264-330`'s `Leaf { spec }`.
4. **Runnable check:** `executor_level` + `registry.get` + the `Leaf` vs flowable distinction;
   confirm an unknown/executor-level/flowable inner type can be detected **before** dispatch so
   it becomes `Failed`, not a `NoHandler` `Err`.
5. **Footprint:** the full new-task-type footprint (the ~8 places #14a used), PLUS the `$defs`
   re-export (TemplatedTask is in the allow-list but not `$defs` — the #14a lesson): add to
   `trim.py` `KESTRA_TYPES` and re-export `kestra-flow-schema.json` from the pinned
   `kestra:v2.0.0-rc13` image.
6. **Census + migration:** post-#14a census baseline (1490/3/239/81, 1813/105); confirm
   TemplatedTask is refused today; the refused→honoured lift; migration verdict (expect free);
   record BASE (`git rev-parse HEAD`).

## 6. Testing

- **Run + two passes:** a `TemplatedTask` whose `spec` templates an inner `Return`/`Log`
  (`{{ … }}` in `spec`, and a `{{ … }}` inside the inner task's own field) runs the inner task;
  both passes resolve; the inner `Outcome` (state + outputs) bubbles up.
- **Outputs bubble up:** an inner task that emits outputs → the `TemplatedTask` run exposes them.
- **Reject nested** `TemplatedTask` → `Failed` with the nesting message.
- **Reject flowable** (an inner `type` that parses to a non-`Leaf` `TaskKind`) → `Failed` "must
  be a runnable task".
- **Reject executor-level** inner type → `Failed` "must be a runnable task".
- **Reject unknown** inner type → `Failed` "no task handler", **not** a worker `Err` (assert the
  tick is not aborted).
- **Parse failure** (malformed YAML) → `Failed` with the parse message.
- **Cancel forwarding:** register a fake cancellable handler; a `TemplatedTask` wrapping it, when
  cancelled, calls that handler's `cancel` with the **same `(run_id, attempt)`**.
- **Census golden** regenerated: TemplatedTask flips refused → honoured.
- Scoped runs include `--test worker --test routes --test execution_timestamps` and the gate
  binaries (`plugins_gate scripts_gate flow_schema publish`) per the #14a census lesson.

## 7. Divergences (to document in egret-data/docs)

- None materially. egret matches Kestra's render → parse → reject (nested / non-runnable /
  unparseable) → run-inner → return-inner-Output contract, including cancel (and `release`)
  reaching the inner task. The egret-native mechanics (a `Weak<dyn Registry>` for re-entry; an
  explicit `executor_level` + registry pre-check so a bad inner type fails the task instead of
  stalling the tick) produce the same observable behaviour.
- One documented nuance (egret-native, matches Kestra's intent): `cancel`/`release` re-render
  `spec` from the same `TaskInput` to re-derive the inner task. With a deterministic template
  (the normal case) this yields the same inner task `run` dispatched. A `spec` built from a
  non-deterministic templating function could in principle resolve to a different inner type at
  cancel time; the render context is the same, so this is only reachable with an intentionally
  non-deterministic function, and the effect is a best-effort cancel — never a wrong deletion
  (cancel/release are addressed by the shared `(run_id, attempt)` identity).
