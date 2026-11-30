# Workflow TemplatedTask — package #14b Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Honour `io.kestra.plugin.core.templating.TemplatedTask` — render a task from a templated `spec` string and run the resulting worker-runnable task, forwarding cancel to it.

**Architecture:** One new handler `worker/handlers/templated.rs` that renders `spec` (pass 1), parses it into a `models::Task`, rejects nested/non-runnable/unknown inner types as task failures, builds an inner `TaskInput` carrying the outer run's identity + context, and dispatches the inner task back through the worker registry (held as a late-bound `Weak<dyn Registry>`). `cancel` re-derives the inner task and forwards. Then a census-reconcile task.

**Tech Stack:** Rust, axum, sqlx/Postgres, `serde_json`/`serde_yaml`. Measured against Kestra `96893b589`.

## Global Constraints

- Base branch `worktree-feat-workflow-templated-task`, off fresh `main` (`cd7376d06`, #14a merged). The PR targets `main`.
- **Migration-free** (the handler is pure dispatch; no tables touched). Task 0 confirms.
- **Census moves ONLY in the reconcile task (Task 3).** Handler tasks (1-2) do not touch `spec/schema/property-treatment.json`, `spec/schema/README.md`, or `spec/schema/measure.rs`.
- **Schema `$defs` re-export belongs to the HANDLER task (Task 1), not the census task** (#14a lesson): TemplatedTask is in the Kestra allow-list but NOT in `$defs`, so register requires adding it to `spec/schema/trim.py` `KESTRA_TYPES` and re-exporting `kestra-flow-schema.json` from the pinned `kestra:v2.0.0-rc13` image (recipe: schema `README.md` §1), or ~4 schema-drift tests panic.
- Every bad-spec case is a **task** failure (`Ok(Outcome{Failed})`), never a worker `Err` — an `Err` from `TaskHandler::run` aborts the tick without moving the execution. In particular, NEVER dispatch an unknown/executor-level/flowable inner type (that would surface as a `NoHandler` `Err`): pre-check and return `Failed`.
- The inner task carries the outer run's identity + context UNCHANGED (`workspace_id, execution_id, run_id, task_id, value, attempt, render, timeout, working_dir, principal, claimed_at, log`); only `type_id` and `spec` are replaced.
- Conventional Commits; `Closes #N` only in the PR description (there is no GitHub issue for the roadmap package — omit it, as #922/#923/#924 did).
- Commit trailer: `Co-Authored-By: Claude Opus 4.8 <noreply@anthropic.com>`.
- Stage by explicit path; never `git add -A`. Never commit secrets or scratch.
- Before any push: `cargo fmt --all --check` and `cargo clippy --workspace --all-targets -- -D warnings` both clean (a `cargo check` alone does NOT run clippy).
- Scoped test runs include `--test worker --test routes --test execution_timestamps`; the reconcile task additionally runs `--test plugins_gate --test scripts_gate --test flow_schema --test publish`.
- Read the real `test result:` line of each run — never a `| tail`'d exit code (tail masks failure). Do NOT use `timeout` (not installed on macOS).
- Any user-visible feature updates `egret-data/docs` bilingually — handled as a combined follow-up docs PR (out of scope for this plan's tasks; tracked).

---

## File Structure

- `crates/egret-workflow/src/worker/handlers/templated.rs` *(new)* — the `Templated` handler: `type_id`, late-bound `Weak<dyn Registry>`, `run` (render/parse/validate/dispatch), `cancel` (re-derive + forward), shared `derive_inner` helper.
- `crates/egret-workflow/src/worker/handlers/mod.rs` *(modify)* — `pub mod templated;`.
- `crates/egret-workflow/src/worker/mod.rs` *(modify, Task 0 correction)* — add `has_handler(&self, type_id: &str) -> bool` to the `Registry` trait (`:628`); `get` is NOT on the trait so the `dyn Registry` holder cannot pre-check otherwise.
- `crates/egret-workflow/src/worker/registry.rs` *(modify)* — implement `has_handler` on `Handlers` as `self.get(type_id).is_some()`, and on the test double at `:395`.
- `crates/egret-workflow/src/runtime.rs` *(modify, Task 0 correction)* — the `Arc<dyn Registry>` is built in `spawn_with_logs` (`:405`, `:395` disabled path), NOT in `handlers_for` (`:803`). So: `handlers_for` creates the `Arc<OnceLock<Weak<dyn Registry>>>` cell, constructs `Templated` with a clone, registers it, and RETURNS the cell (thread it out of `handlers_for`'s tuple); the Arc-build sites call `cell.set(Arc::downgrade(&reg))` after building `reg`. Also add TemplatedTask to `served_for` + the `use`.
- `crates/egret-workflow/src/spec/registry.rs` *(modify)* — `TASK_TYPES` row.
- `crates/egret-workflow/src/spec/keys.rs` *(modify)* — `leaf_keys` arm.
- `crates/egret-workflow/src/spec/schema/{kestra-flow-schema.json,trim.py}` *(modify, Task 1)* — `$defs` re-export.
- `crates/egret-workflow/src/spec/schema/{property-treatment.json,README.md}` *(modify, Task 3 only)* — refused → honoured; recount.
- `crates/egret-workflow/tests/worker.rs` *(modify)* — handler tests (run, rejections, cancel).
- `crates/egret-workflow/tests/runtime.rs`, `tests/served.rs` *(modify)* — registered-type lists.

---

## Task 0: Load-bearing measurement

**Files:**
- Read: `worker/mod.rs` (`TaskHandler`, `TaskInput`, `Outcome`), `worker/registry.rs` (`Handlers`, `Registry`, `get`, `run`), `worker/claim.rs:264-330` (TaskInput construction + `Leaf`), `worker/handlers/log.rs` (raw-string field render), `runtime.rs` (`handlers_for` + where the `Arc<dyn Registry>` is built), `runners` (`render_str`), `models` (`Task`/`TaskKind` deserializer), `spec/registry.rs` (`executor_level`, `EXECUTOR_LEVEL`, `TASK_TYPES`), `spec/schema/README.md` (census baseline + re-export recipe), an existing handler's registration as the template (e.g. `purge_logs.rs` / the #14a handlers).
- Write: `.superpowers/sdd/2026-11-30-workflow-templated-task/measurement.md`.

**No production code.** Pin each with `path:line`:

- [ ] **Handler surface.** Exact `TaskHandler::run`/`cancel` signatures; the full `TaskInput` field list and `Outcome` field list; how a handler returns a `Failed` outcome (construct an `Outcome{ state: Failed, .. }` — pin the constructor / helper).
- [ ] **Registry re-entry point.** The exact line in `runtime::handlers_for` where `Handlers` becomes `Arc<dyn Registry>` (so `cell.set(Arc::downgrade(&reg))` goes right after). Confirm `Registry::run(&TaskInput) -> Result<Outcome>` and `Handlers::get(type) -> Option<&Arc<dyn TaskHandler>>` are the dispatch + lookup entry points. Confirm `dyn Registry` is object-safe for `Weak<dyn Registry>`.
- [ ] **Rendering.** `render_str` signature (pass 1); how `log.rs` reads its raw string field out of `task.spec` (the `spec` field name for `TemplatedTask` is `spec`); confirm the inner handler renders its own `Property<…>` fields from the `spec` it is handed (pass 2) with no extra wiring.
- [ ] **Inner parse.** How to deserialize ONE rendered task map (a YAML string) into `models::Task` / `TaskKind` standalone — NOT via `spec::parse` of a whole flow — yielding `(type_id, leaf spec)` with `id/type/description/retry/timeout/disabled/runIf` stripped (mirror `claim.rs`'s `Leaf { spec }`). Record the exact call.
- [ ] **Runnable check.** Confirm `executor_level(t)`, `registry.get(t).is_some()`, and the `TaskKind::Leaf` vs flowable distinction let the handler detect unknown / executor-level / flowable / nested inner types BEFORE dispatch, so each becomes `Failed` not a `NoHandler` `Err`.
- [ ] **Footprint + `$defs` re-export.** The full new-task-type footprint places (the ~8 #14a used) AND the schema `$defs` re-export requirement (allow-list has TemplatedTask at `kestra-flow-schema.json:22422`, but `$defs` does not). Record the trim.py + re-export recipe.
- [ ] **Census + migration.** Post-#14a baseline (expect 1490/3/239/81, 1813 props / 105 rows from README); confirm TemplatedTask is refused today (absent from `property-treatment.json`); the refused→honoured lift; migration verdict (expect free). Record BASE (`git rev-parse HEAD`, expect `cd7376d06`).

**Deliverable:** `measurement.md` every later task acts on; a recorded BASE.

---

## Task 1: TemplatedTask handler — render, parse, validate, dispatch

**Files:**
- Create: `crates/egret-workflow/src/worker/handlers/templated.rs`
- Modify: `worker/handlers/mod.rs`, `runtime.rs` (construct + register + late-bind the weak + `served_for` + `use`), `spec/registry.rs` (`TASK_TYPES`), `spec/keys.rs` (`leaf_keys`), `spec/schema/trim.py` + `spec/schema/kestra-flow-schema.json` (`$defs` re-export), `tests/runtime.rs` + `tests/served.rs` (registered-type lists). **NOT** the census.
- Test: `crates/egret-workflow/tests/worker.rs`

**Interfaces:**
- Consumes (Task 0 signatures): `TaskHandler`, `TaskInput`, `Outcome` (+ the `Failed` constructor); `Registry::run`/`Handlers::get`; `render_str`; the `models::Task` standalone parse → `(type_id, leaf spec)`; `executor_level`.
- Produces: a `Templated` handler (`type_id() == "io.kestra.plugin.core.templating.TemplatedTask"`) holding `registry: Arc<OnceLock<Weak<dyn Registry>>>`, whose `run` renders `spec`, parses+validates the inner task, builds the inner `TaskInput`, dispatches, and returns the inner `Outcome`. `cancel` is a stub in this task (`Ok(())` with a one-line doc comment that Task 2 fills it in) — OR left unimplemented only if the trait has no default (Task 0 says it does NOT, so write a stub that logs and returns `Ok(())`, to be replaced in Task 2).

- [ ] **Step 1: Failing test — render + run inner.** In `tests/worker.rs` (reuse the worker-test harness + its `run_flow`/handler-registration helpers; grep the #14a tests for the pattern):

```rust
#[sqlx::test(migrations = "./migrations")]
async fn templated_task_renders_and_runs_inner(pool: PgPool) {
    // A flow with a TemplatedTask whose spec templates an inner Return:
    //   spec: |
    //     type: io.kestra.plugin.core.debug.Return
    //     format: "{{ vars.msg }}"
    // (vars.msg set on the flow). Assert the run SUCCEEDS and the inner
    // Return's output (the rendered format) bubbles up on the TemplatedTask run.
    let run = run_flow(&pool, TEMPLATED_RETURN_FLOW).await;
    assert_eq!(state_of(&run, "tmpl"), RunState::Success);
    assert_eq!(output_str(&run, "tmpl", "value"), "hello");
}
```

- [ ] **Step 2: Run it — fails.** `cargo test -p egret-workflow --test worker templated_task_renders_and_runs_inner` → FAIL (type refused as `unknown_task_type`).

- [ ] **Step 3: Register the type + `$defs` re-export + the `Registry` trait method.** Add `templated.rs` with the handler skeleton and register it in every footprint place (10 places per Task 0; NO `validate.rs` edit). Add `io.kestra.plugin.core.templating.TemplatedTask` to `trim.py` `KESTRA_TYPES` and re-export `kestra-flow-schema.json` from the pinned `kestra:v2.0.0-rc13` image. Add `has_handler(&self, type_id: &str) -> bool` to the `Registry` trait (`worker/mod.rs:628`) and implement it on `Handlers` (`self.get(type_id).is_some()`) and the test double (`registry.rs:395`). In `runtime.rs`: `handlers_for` creates `let cell = Arc::new(OnceLock::new());`, constructs `Templated { registry: cell.clone() }`, registers it, and RETURNS `cell` (thread it through `handlers_for`'s return tuple); each `Arc<dyn Registry>` build site (`spawn_with_logs` `:405`, disabled path `:395`) does `let _ = cell.set(Arc::downgrade(&reg));` after building `reg`. A test that builds its own Arc sets the cell itself.

- [ ] **Step 4: Implement `run`.**

```rust
async fn run(&self, task: &TaskInput) -> Result<Outcome> {
    // 1. pass-1 render of the `spec` string field (see log.rs for reading a raw string field)
    let spec_str = match render_str(spec_field(&task.spec)?, &task.render) {
        Ok(s) => s, Err(e) => return Ok(Outcome::failed_with(format!("could not render spec: {e}"))),
    };
    // 2+3. shared helper: inject synthetic id (outer task_id), parse models::Task standalone,
    //      extract (type_id, leaf spec); classify. Returns the reason to FAIL, or the inner.
    //      derive_inner is reused by cancel (Task 2).
    let reg = match self.registry.get().and_then(Weak::upgrade) {
        Some(r) => r, None => return Ok(Outcome::failed_with("the task registry is unavailable")),
    };
    let child = match self.derive_inner(task, &spec_str) {
        Ok(c) => c,                                   // c: TaskInput (type_id+spec replaced)
        Err(DeriveErr::Parse(e))   => return Ok(Outcome::failed_with(format!("could not parse the templated task spec: {e}"))),
        Err(DeriveErr::Nested)     => return Ok(Outcome::failed_with("the templated task cannot itself be a TemplatedTask")),
        Err(DeriveErr::NotRunnable)=> return Ok(Outcome::failed_with("the templated task must be a runnable task")),  // flowable OR executor_level
    };
    // the ONLY unknown-type catch: unknown parses as Leaf, so check the registry (has_handler
    // is a NEW Registry trait method — `get` is not on `dyn Registry`). NEVER dispatch an
    // unknown type: reg.run on a miss is a NoHandler Err that aborts the tick.
    if !reg.has_handler(&child.type_id) {
        return Ok(Outcome::failed_with(format!("no task handler for type '{}'", child.type_id)));
    }
    // 5. dispatch; return the inner Outcome unchanged
    reg.run(&child).await
}
```

Where `derive_inner(task, spec_str)` (shared with cancel): inject `id: <task.task_id>` into the rendered map, `serde_norway::from_str::<models::Task>` (Task 0's exact call), reject `type == TYPE_ID` (Nested), require `TaskKind::Leaf` else `NotRunnable` (flowable), reject `executor_level(type)` as `NotRunnable`, then build `child = task.clone()` with `type_id`+`spec` (the Leaf spec) replaced. Anchor every call on Task 0's exact signatures; `Outcome::failed_with` is the failure constructor Task 0 pinned. `reg.run` returning `Err` is a genuine worker error and propagates — only the inner handler's own `Err` can produce it (we pre-checked `has_handler`), which is correct.

- [ ] **Step 5: Run it — passes.** Same command → PASS.

- [ ] **Step 6: Rejection + outputs tests.**

```rust
// each asserts the TemplatedTask run ends FAILED (Ok outcome), tick not aborted:
templated_task_rejects_nested_templatedtask      // inner type == TemplatedTask
templated_task_rejects_flowable                  // inner type parses to a non-Leaf TaskKind (e.g. a Subflow/parallel)
templated_task_rejects_executor_level            // inner type is executor_level
templated_task_rejects_unknown_type              // inner type has no handler  -> Failed, NOT a NoHandler Err
templated_task_rejects_unparseable_spec          // malformed YAML -> Failed
templated_task_inner_outputs_bubble_up           // inner task with outputs -> exposed on the TemplatedTask run
```

- [ ] **Step 7: Clippy + commit.**

```bash
cargo clippy -p egret-workflow --all-targets -- -D warnings
git add crates/egret-workflow/src/worker/handlers/templated.rs \
        crates/egret-workflow/src/worker/handlers/mod.rs \
        crates/egret-workflow/src/worker/mod.rs \
        crates/egret-workflow/src/worker/registry.rs \
        crates/egret-workflow/src/runtime.rs \
        crates/egret-workflow/src/spec/registry.rs \
        crates/egret-workflow/src/spec/keys.rs \
        crates/egret-workflow/src/spec/schema/trim.py \
        crates/egret-workflow/src/spec/schema/kestra-flow-schema.json \
        crates/egret-workflow/tests/worker.rs crates/egret-workflow/tests/runtime.rs crates/egret-workflow/tests/served.rs
# worker/mod.rs = Registry::has_handler trait method; worker/registry.rs = its Handlers + test-double impls
git commit -m "feat(workflow): TemplatedTask — render + run a templated inner task

Co-Authored-By: Claude Opus 4.8 <noreply@anthropic.com>"
```

---

## Task 2: Cancel + release forwarding

**Files:**
- Modify: `crates/egret-workflow/src/worker/handlers/templated.rs` (`cancel` + `release`)
- Test: `crates/egret-workflow/tests/worker.rs`

**Interfaces:**
- Consumes: the `derive_inner` helper from Task 1 (render spec → inject id → parse → classify → child `TaskInput`); the `Registry` **trait** methods `cancel` and `release` (NOT `get` — not on `dyn Registry`).
- Produces: `Templated::cancel` AND `Templated::release`, each re-deriving the inner task from the same `TaskInput` and forwarding to the registry's trait method for it; any failure to re-resolve is a logged no-op.

**Why `release` too (Task 1 review finding):** `claim::run_one` calls `reg.release(outer)` after a run; `release` is on the `Registry` trait. Without a `Templated::release` override, an inner task whose `release` frees an external resource (a container or script runner) leaks it when run via `TemplatedTask`. `release` forwards exactly like `cancel` — same `derive_inner`, same `(run_id, attempt)` identity so the inner handler frees the resource it created.

- [ ] **Step 1: Failing test — cancel forwards.** Register a fake cancellable handler that records the `(run_id, attempt)` it was cancelled with (an `Arc<Mutex<Option<(Uuid, usize)>>>` or an atomic flag). Build a `TemplatedTask` whose `spec` templates that fake type, call `Templated::cancel` with a `TaskInput`, and assert the fake handler's `cancel` was called with the SAME `(run_id, attempt)` as the outer input.

```rust
#[tokio::test]
async fn templated_task_cancel_forwards_to_inner() {
    // registry with a fake "test.cancellable" handler recording its cancel identity;
    // Templated wired with a Weak to that registry;
    // Templated::cancel(outer_input where spec: "type: test.cancellable") ->
    // assert recorded == (outer.run_id, outer.attempt).
}
```

- [ ] **Step 2: Run it — fails.** `cargo test -p egret-workflow --test worker templated_task_cancel_forwards_to_inner` → FAIL (stub `cancel` does nothing).

- [ ] **Step 3: Implement `cancel`.**

```rust
async fn cancel(&self, task: &TaskInput) -> Result<()> {
    // tolerant re-derivation: any failure -> logged no-op (cancel Err must not fail the run)
    let Some(reg) = self.registry.get().and_then(Weak::upgrade) else { return Ok(()); };
    // re-render spec from the same TaskInput, then derive_inner (shared with run, Task 1)
    let spec_str = match render_str(spec_field(&task.spec).ok()?, &task.render) { Ok(s) => s, Err(_) => return Ok(()) };
    let Ok(child) = self.derive_inner(task, &spec_str) else {
        tracing::warn!(run = %task.run_id, "TemplatedTask cancel: could not re-resolve inner task");
        return Ok(());
    };
    // reg.cancel is the TRAIT method (get is not on dyn Registry); a no-handler miss is its own
    // no-op. Same (run_id, attempt) on `child` => the inner handler computes the same external name.
    reg.cancel(&child).await.or_else(|e| { tracing::warn!("inner cancel: {e}"); Ok(()) })
}
```

- [ ] **Step 4: Run it — passes.** Same command → PASS.

- [ ] **Step 5: Implement `release` the same way + test.** Add `Templated::release(&self, task)` mirroring `cancel`: upgrade the weak, `derive_inner`, `reg.release(&child)` (the `Registry` trait method), re-resolve failure = logged no-op. Add `templated_task_release_forwards_to_inner` using a fake handler recording its `release` identity; assert it is called with the same `(run_id, attempt)`.

```rust
async fn release(&self, task: &TaskInput) -> Result<()> {
    let Some(reg) = self.registry.get().and_then(Weak::upgrade) else { return Ok(()); };
    let spec_str = match render_str(spec_field(&task.spec).ok()?, &task.render) { Ok(s) => s, Err(_) => return Ok(()) };
    let Ok(child) = self.derive_inner(task, &spec_str) else { return Ok(()); };
    reg.release(&child).await.or_else(|e| { tracing::warn!("inner release: {e}"); Ok(()) })
}
```

- [ ] **Step 6: Pass-1 isolation test (Task 1 review minor).** Add a test where the `spec` template produces *structure*, not just a value — e.g. `type: {{ vars.inner_type }}` with a flow var holding the inner type id (so pass 1 must run for the inner task to even have a type). Assert it runs. This proves pass 1 is not skippable (the existing success test's `{{ }}` would also resolve in pass 2).

- [ ] **Step 7: Clippy + commit.**

```bash
cargo clippy -p egret-workflow --all-targets -- -D warnings
git add crates/egret-workflow/src/worker/handlers/templated.rs crates/egret-workflow/tests/worker.rs
git commit -m "feat(workflow): TemplatedTask — forward cancel and release to the inner task

Co-Authored-By: Claude Opus 4.8 <noreply@anthropic.com>"
```

---

## Task 3: Reconcile — census, README

**Files:**
- Modify: `crates/egret-workflow/src/spec/schema/property-treatment.json` (regenerated)
- Modify: `crates/egret-workflow/src/spec/schema/README.md` (recounted from the JSON)
- Modify: `crates/egret-workflow/src/spec/schema/measure.rs` if a `not_honoured`/refused assertion names TemplatedTask

**Interfaces:**
- Consumes: Task 0's census baseline; the type now registered + handled by Tasks 1-2.

- [ ] **Step 1: Regenerate the census golden.**

```bash
EGRET_WRITE_PROPERTY_TREATMENT=1 cargo test -p egret-workflow --lib property_treatment
```

Inspect the diff: `TemplatedTask` appears as one honoured row (`spec` honoured), no longer `unknown_task_type`. Record the new totals.

- [ ] **Step 2: Update any refused/not_honoured assertion** in `measure.rs` that names TemplatedTask (search for it).

- [ ] **Step 3: Recount the README.** Update `spec/schema/README.md`'s Result line and per-row table **from the regenerated JSON** (recount, do not hand-adjust — the #13/#13b/#14a lesson). Verify the arithmetic (honoured+warned+ignored+refused = total) and that the new row is present.

- [ ] **Step 4: Run the golden + measurement tests.**

```bash
cargo test -p egret-workflow --lib property_treatment
cargo test -p egret-workflow --lib measure
```

Expected: PASS. (cargo takes one positional filter per run — run the two separately.)

- [ ] **Step 5: Full gates (the #14a census lesson — a census move can break integration gate tests).**

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test -p egret-workflow --test worker --test routes --test execution_timestamps
cargo test -p egret-workflow --test plugins_gate --test scripts_gate --test flow_schema --test publish
```

Fix any gate that hard-codes a refused/honoured count or a still-refused example that TemplatedTask's move invalidates (mirror #14a). Expected: all clean/PASS.

- [ ] **Step 6: Commit.**

```bash
git add crates/egret-workflow/src/spec/schema/property-treatment.json \
        crates/egret-workflow/src/spec/schema/README.md \
        crates/egret-workflow/src/spec/schema/measure.rs
git commit -m "feat(workflow): TemplatedTask — lift to honoured + reconcile census (package #14b)

Co-Authored-By: Claude Opus 4.8 <noreply@anthropic.com>"
```

*(Bilingual docs for egret-data/docs are a tracked combined follow-up PR — out of scope here.)*

---

## Self-Review

**Spec coverage:** §2 measurement → Task 0. §3.1 registry re-entry + §3.2 run flow + §3.3 Failed-not-Err + §3.5 footprint → Task 1. §3.4 cancel forwarding → Task 2. §3.5 census → Task 3. §4 decisions D1-D8 → Global Constraints + the respective tasks. §6 testing → per-task tests + Task 3 golden. §7 (no divergences) → Task 3.

**Placeholder scan:** handler bodies reference real primitives named in Task 0's deliverable; the pseudocode is anchored to them. The one genuinely deferred detail (the exact `failed()`/`Outcome{Failed}` constructor, the standalone `models::Task` parse call, `render_str` signature) is a named Task 0 item, not a vague gap.

**Type consistency:** `TaskInput`/`Outcome`/`TaskHandler`/`Registry::run`/`Handlers::get`/`render_str`/`executor_level` are used identically across tasks and match §2.3. The shared `derive_inner` helper (Task 1) is what Task 2's `cancel` reuses — same `(type_id, spec)` extraction, so `run` and `cancel` cannot drift.
