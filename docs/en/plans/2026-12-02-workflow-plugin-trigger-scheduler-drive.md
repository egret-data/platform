# Workflow plugin polling-trigger scheduler drive — package #18d-2b Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make a flow's plugin **polling** trigger fire in production — a new plugin-polling `TriggerKind` driven in `scheduler/fire.rs::fire_due` (precedent `fire_http_tick`) that calls #18d-2a's `evaluate_trigger` (via `runtime_current()`) on its interval and, on a fired poll, starts an execution with the marker's outputs as `trigger.*` — plus the #18c flip so polling trigger types are served (realtime refused) and gated like a plugin task.

**Architecture:** Add a plugin-polling trigger kind to egret's existing native trigger engine (the `http.Trigger`/11e precedent), reusing `fire_due`/trigger-state/lock, `when:`/`stopAfter`/`allowConcurrent`/`failOnTriggerError`/enable-disable, and `start_execution_with_trigger_labels`. The only novel step vs a native trigger is that "evaluate" is #18d-2a's production host call (`evaluate_trigger` via the `Arc<KestraRuntime>` install-handle, 120s-bounded, polled out-of-lock). `exclusionCategory` splits `trigger-polling`/`trigger-realtime`; the trigger **site** (not `type_refusal_in`) validates a served polling trigger (realtime refused) and gates it on `workflow_kestra_plugins` + allowed-types. backfill and `conditions:` are out (Schedule-only / not-modelled — 18d-2 Task 0).

**Tech Stack:** Rust (`crates/egret-workflow`): `trigger/mod.rs`, `scheduler/fire.rs`, `trigger/sync.rs`, the trigger DTO/route surface; the Java `exclusionCategory`. Builds on #18d-2a (`evaluate_trigger`/`runtime_current`) + #18d-1.

## Global Constraints

- Branch `feat-workflow-18d2b-plugin-trigger-scheduler-drive`, **stacked on #18d-2a** (which stacks on #18d-1). When #18d-2a merges, **rebase onto fresh `main`** before the PR. Task 0 records the real BASE. **Do not start Task 1 until #18d-2a is on main** (Task 0 measures the merged `evaluate_trigger`/`runtime_current`).
- **Polling only; realtime refused.** `exclusionCategory` splits `trigger` → `trigger-polling` (`PollingTriggerInterface`, served) / `trigger-realtime` (`RealtimeTriggerInterface`, refused `unsupported_plugin_trigger`). The Rust parse stays tolerant of the legacy `trigger` token (→ treat as realtime-refused).
- **Reuse egret's trigger engine; parity-not-beyond.** Drive via `fire_due` (the `fire_http_tick` precedent), reuse trigger state + lock + `when:`/`stopAfter`/`allowConcurrent`/`failOnTriggerError`/enable-disable + `start_execution_with_trigger_labels`. **backfill and `conditions:` are OUT** (native gaps per 18d-2 Task 0). Do not invent trigger features egret lacks natively.
- **Gate like a plugin task.** A plugin polling trigger requires the `workflow_kestra_plugins` feature + allowed-types (reuse the plugin-task gate, `publish::check_plugin_tasks`), refused at save with the feature message otherwise.
- **`trigger.*` + labels.** A `fired:true` marker's outputs → `Execution.trigger.*`; labels applied **minus `system.correlationId`**; `system.from` kept **iff** egret's native triggers set it (Task 0 decides), else dropped.
- **Poll out-of-lock, inline, 120s-bounded (Concern 2 v1).** `fire_due` advances `next = now + interval`, commits, releases the lock, then polls; the poll is #18d-2a's `evaluate_trigger` (120s timeout). A host error (exit 2/3/4/timeout) is a trigger error via `failOnTriggerError` (skip+log or fail per the flow), never a scheduler crash; `next_execution_date` still advanced.
- **`runtime_current()` None → log + skip** the poll (no panic), per 18d-2a's handle contract.
- **Migration-free** — trigger state reuses `workflow.triggers` (`next_evaluation_date`/`evaluated_at`/`last_error`); 18d-2 Task 0 confirmed none needed. Task 0 re-confirms; if ever needed, next number above main AND open PRs.
- **Route/DTO surface:** a `TriggerKindDto` variant forces an `openapi.json` + `gen:api` regen; scoped tests MUST add `--test routes --test execution_timestamps` or CI fails.
- Exit protocol / #18d-2a invocation / #18d-1 host / the plugin-task run path: consumed, not changed.
- Conventional Commits; English. **No `Closes #N`** in the PR body. Trailer `Co-Authored-By: Claude Opus 4.8 <noreply@anthropic.com>`. Stage by explicit path; never `git add -A`.
- **Controller does all git.** Implementers leave changes uncommitted.
- Rust gates: `cargo fmt --all --check`; `cargo clippy --workspace --all-targets -- -D warnings`; the scoped workflow suites **incl. `--test routes --test execution_timestamps`**; `cargo check -p egret-workflow`. Java gate (exclusionCategory): `JAVA_HOME=/Users/1pro-l4r8/Library/Java/JavaVirtualMachines/amazon-corretto-25.jdk/Contents/Home just test-plugin-host`. The DB-gated e2e runs under `EGRET_TEST_PLUGIN_HOST=1` + JDK 25 + the throwaway PG `egret-18c-ci-pg` (`postgres://egret:egret@localhost:55435/egret`); skips in CI.
- Docs: Task 5 updates the in-repo roadmap; user-facing docs ride the owed #18 docs follow-up Part B.

---

## File Structure

- `plugin-host/src/main/java/io/kestra/core/runners/EgretPluginHost.java` *(modify, Task 1)* — `exclusionCategory` splits `trigger` → `trigger-polling` / `trigger-realtime`.
- `crates/egret-workflow/src/plugins/catalog.json` *(regenerate, Task 1)* — the admitted JDBC `*.Trigger`s move to `"trigger-polling"`.
- `crates/egret-workflow/src/plugins/mod.rs` *(modify, Task 1)* — parse the finer tokens (tolerant of old `trigger`); a `lookup_excluded`-style helper the trigger-site validation uses.
- `crates/egret-workflow/src/spec/validate.rs` (+ `publish.rs`) *(modify, Task 1)* — trigger-site validation: a `kestra.<FQCN>` polling trigger under `triggers:` validates + schedules (not a warn-only Leaf); a realtime one errors; gate on `workflow_kestra_plugins` + allowed-types (reuse `check_plugin_tasks`).
- `crates/egret-workflow/src/trigger/mod.rs` *(modify, Task 2)* — the plugin-polling `TriggerKind` variant + `kind_for`.
- `crates/egret-workflow/src/trigger/sync.rs` *(modify, Task 2)* — `is_poller` + pollers filter + upsert for the new kind.
- `crates/egret-workflow/src/trigger/keys.rs`, `switch.rs`, `entry.rs`, the `TriggerKindDto` (+ `openapi.json`) *(modify, Task 2)* — the match sites the new variant forces; DTO + `gen:api` regen.
- `crates/egret-workflow/src/scheduler/fire.rs` *(modify, Task 3)* — the `fire_due` branch beside `fire_http_tick`: advance + commit + release, then `run_plugin_poll` (out-of-lock) → `runtime_current()` + `evaluate_trigger`; `failOnTriggerError` on a host error.
- `crates/egret-workflow/src/scheduler/fire.rs` / `trigger/` *(modify, Task 4)* — the `fired:true` → `start_execution_with_trigger_labels` path (`trigger.*` + labels, drop `system.correlationId`, `system.from` per Task 0); `when:` gate; `stop_after.rs` allow-list.
- `docs/en/plans/2026-10-18-workflow-kestra-parity-roadmap.md` *(modify, Task 5)* — #18 row: polling triggers fire in production; realtime the only remaining piece.

---

## Task 0: Load-bearing measurement (after #18d-2a merges)

**Files:** none (read-only). Record findings with file:line.

- [ ] **BASE.** `git rev-parse HEAD`. Confirm #18d-2a is on main (`evaluate_trigger` runs via `TaskRunner`, `runtime_current()` exists); if not, STOP/BLOCKED. Confirm no migration.
- [ ] **(§2.1) `fire_due` + TriggerKind seam.** In `scheduler/fire.rs` (~`:319`, `fire_http_tick`), `trigger/mod.rs` (`TriggerKind` + `kind_for`), `trigger/sync.rs` (`is_poller`, pollers filter, upsert): the new-variant shape; how `http.Trigger`/Schedule advance (`next_execution_date`), lock, and poll **out-of-lock** (`Step::Poll`/`run_*_tick`). Record every match site the variant forces (`keys.rs`, `switch.rs`, `entry.rs`, `TriggerKindDto`) and the `openapi.json`/`gen:api`/`--test routes` need.
- [ ] **(§2.2) #18c flip + the gate.** `exclusionCategory` split; the catalog regen; the Rust `excluded` parse; the **trigger-site** validation path (where a `triggers:` entry is validated — NOT `type_refusal_in`); where plugin **tasks** check `workflow_kestra_plugins` + allowed-types (`publish::check_plugin_tasks` per memory) so the trigger reuses the gate.
- [ ] **(§2.3) `start_execution_with_trigger_labels` + `trigger.*` + labels.** Its signature; how outputs → `Execution.trigger.*` and labels are applied; **whether native triggers (Schedule/`http.Trigger`) set `system.from`** (decides §1.3); confirm `system.correlationId` is egret's own (dropped). Where `getInterval()` is read (default 60s).
- [ ] **(§2.4) #11 reuse + state.** Where `when:`, `allowConcurrent`, `failOnTriggerError`, enable/disable, `stopAfter` are enforced for native triggers (so the plugin kind reuses them; add the plugin type to `stop_after.rs`); re-confirm trigger state needs no migration (`workflow.triggers`). Confirm the throwaway PG is up for the e2e; record the scoped-test invocation incl. `--test routes --test execution_timestamps`.

---

## Task 0 findings — FOLDED (2026-12-02; full report in the workspace `task-0-report.md`)

BASE `1d93b4e40` on branch `feat-workflow-18d2b` (stacked on 18d-2a head `de5181274`; executing on the stacked base, rebase onto main after #942 merges). #18d-2a present: `evaluate_trigger` `kestra.rs:476`, `TriggerSite` `:346`, `runtime_current` `:256`. **No migration** — `workflow.triggers` (mig 0156) already has `spec_key`/`disabled`/`next_evaluation_date`/`evaluated_at`/`last_error`; head is 0248.

**These findings OVERRIDE the task text where they differ. Implementers: trust these seams; re-grep every `~` line before editing.**

- **(a) Labels — DROP `system.from`.** No native trigger (Schedule, ScheduleOnDates, http.Trigger, Webhook, Flow) sets `system.from` (`flow_trigger/process.rs:1541` "egret sets no system.* label"; `worker/render.rs:315-318`; `webhook_routes.rs:475`). `system.correlationId` is egret-internal, synthesised at render (`eval.rs:132-146`), never stored. **Filter every plugin-returned label whose key starts with `system.`** (don't just drop correlationId). Add no `system.*` label.
- **(b) TriggerKind lives in `models/trigger.rs`, NOT `trigger/mod.rs`.** Definition `models/trigger.rs:75`; `kind_for` `:548` (add a `kestra.`-prefix arm **before** `_ => Leaf`); Serialize `:478`. Compile-forced exhaustive sites: `models/trigger.rs:478`, `triggers/switch.rs:130` (→ `StateTable::Schedule`), `triggers/entry.rs:75` (kind→DTO). Behaviour wildcard sites to update: `scheduler/sync.rs` pollers filter (~`:120`, a literal `matches!(HttpTrigger)`), `is_poller` `:722`, poller upsert loop (~`:246`, destructures HttpTrigger) — **two poller-discovery sites**; `scheduler/fire.rs` `fire_one` (~`:308/:326/:333`): dispatch + **declared-spec_key check** + Step/job type; `spec/validate.rs` `:883` (FeaturePresence → the "triggers not yet enforced" warning), `validate_trigger` `:2923`, `:828-840`, `:187`; `spec/schema/measure.rs:155`; `spec/keys.rs:191-208` (allowConcurrent/failOnTriggerError reported inert except Schedule/ScheduleOnDates/http.Trigger — add an arm **and re-pin the census golden**); `worker/stop_after.rs:~52-65` (add `starts_with("kestra.")`); `tests/flow_schema.rs:229`; `triggers/entry.rs:93` and `:128-160`.
- **(b-DTO) `TriggerKindDto`** `triggers/routes.rs:33` (+ query-filter parse `:503`), `utoipa::ToSchema`. A new DTO variant → `openapi.json` regen (enum at `openapi.json:68414`) + `npm run gen:api` + `--test routes --test triggers_routes`. **Do NOT map to `Other`** (`entry.rs:93` refuses the UI switch). A distinct variant is cleanest.
- **(c) Trigger-site validation does NOT exist today** — a `kestra.<FQCN>` trigger parses to `Leaf` and only draws the `not_yet_enforced` "triggers" warning (`validate.rs:187/:883`, text pinned `:4019/:4133`). Build: add `validate_plugin_triggers` beside `validate_plugin_tasks` (`:1064`, called `:926`); add `check_plugin_triggers` beside `publish::check_plugin_tasks` (`publish.rs:241`, called `:327`), **reusing `plugins::gate::check`** (it already covers `workflow_kestra_plugins` + `workflow_containers` + a runner + allowed-types via `glob_match`); change the `"trigger"` arm of `plugins::type_refusal_in` (`plugins/mod.rs:462`) + its test `:577`; split `exclusionCategory` at `EgretPluginHost.java:809-812`; update the pinned warning text + tests.
- **(d) Execution start — copy `fire_http_execution`, NOT `start_execution_with_trigger_labels`.** The http.Trigger precedent `fire_http_execution` (~`fire.rs:1125`) calls `start_execution_in_with(at, NewExecution{..})` inside `transaction!` because it needs `born_failed`. The plugin kind copies **that**. (`start_execution_with_trigger_labels` `claim.rs:4458` is webhook-only, `webhook_routes.rs:744`.) The execution's trigger record is `{id, type, variables}`; `render.rs:210` `trigger_binding` turns it into `trigger.*`.
- **(e-interval) NO `getInterval()` anywhere.** The catalog has **no trigger property schemas** — triggers sit only in `excluded` (7 entries, token `"trigger"`), not in `classes`. So the trigger site validates **type + gate only** (not properties/required keys), and the scheduler reads the **`interval`** key from the trigger's own spec in Rust (serde), **default 60s**, to advance `next_execution_date`. The full task.json (incl. `interval`) still goes to the host for `evaluate_trigger`.
- **(e-tests)** scoped run: `--test scheduler_fire --test scheduler_sync --test routes --test execution_timestamps` (+ `--test http_trigger --test triggers_routes`; for stopAfter `--test stop_after --test disabled_triggers`).
- **Surprise 2 (Frozen risk):** `fire_one`'s declared-spec_key arm is HttpTrigger-specific and `kind_spec_key` returns `None` for non-schedulable kinds — **miss it and the plugin kind is Frozen forever.** Task 2 must add the `kind_spec_key` + declared-spec_key arms.
- **Surprise 4:** stale host stderr at `EgretPluginHost.java:829` ("plugin triggers out of scope") — update it in Task 1.

---

## Task 1: #18c flip — serve polling triggers, refuse realtime, gate like a task

**Files:** `EgretPluginHost.java` (`exclusionCategory`), `catalog.json` (regen), `plugins/mod.rs` (parse + helper), `spec/validate.rs` (+ `publish.rs`) (trigger-site validation + gate), tests.

**Interfaces:**
- Consumes: Task 0's token split + trigger-site validation path + the plugin-task gate (`check_plugin_tasks`).
- Produces: catalog `excluded` carries `trigger-polling`/`trigger-realtime`; a `kestra.<FQCN>` polling trigger under `triggers:` validates + registers for scheduling; a realtime one is refused; a polling trigger without `workflow_kestra_plugins`/allowed-types is refused with the feature message.

- [ ] **Step 1: Java — split the token.** In `exclusionCategory`, before the generic `trigger` arm: `PollingTriggerInterface.isAssignableFrom(cls)` → `"trigger-polling"`; `RealtimeTriggerInterface.isAssignableFrom(cls)` → `"trigger-realtime"`. Java test: the 3 JDBC `*.Trigger` → `"trigger-polling"`.
- [ ] **Step 2: Regenerate `catalog.json`** (the 18d-1/18e recipe). The triggers read `"trigger-polling"`; lockSha256 unchanged.
- [ ] **Step 3: Rust parse + trigger-site validation (failing test first).** In `plugins/mod.rs` accept the finer tokens (legacy `trigger` → realtime-refused). In `spec/validate.rs` (the trigger-site path Task 0 found), make a `kestra.<FQCN>` polling trigger validate + register (not a warn-only `Leaf`); a realtime type → `unsupported_plugin_trigger`. Write the failing tests first (a `postgresql.Trigger` validates; a synthetic realtime type errors).
- [ ] **Step 4: Gate on the feature.** Require `workflow_kestra_plugins` + allowed-types for a plugin polling trigger (reuse `publish::check_plugin_tasks`'s gate). Test: with the feature off → the feature refusal; on → validates.
- [ ] **Step 5: Gates.** `cargo test -p egret-workflow --lib plugins:: ` + the validation tests + `--test routes`; `cargo fmt`/`clippy -D`/`check`; `JAVA_HOME=…corretto-25 just test-plugin-host`.
- [ ] **Step 6 (controller commits).** Stage the Java, catalog, `plugins/mod.rs`, `validate.rs`/`publish.rs`, tests. Commit: `feat(workflow): serve + gate plugin polling triggers at save, refuse realtime (#18d-2b)`.

---

## Task 2: The plugin-polling `TriggerKind` + sync

**Files:** `trigger/mod.rs` (variant + `kind_for`), `trigger/sync.rs` (poller), `keys.rs`/`switch.rs`/`entry.rs`/`TriggerKindDto` (+ `openapi.json`), tests.

**Interfaces:**
- Consumes: Task 1's served trigger; Task 0's `TriggerKind`/`sync`/DTO match sites.
- Produces: a plugin-polling `TriggerKind` variant carrying type + rendered properties + variable snapshot; `kind_for` maps a served `kestra.*` polling trigger to it; `sync.rs` recognises it as a poller; all match sites + the DTO handle it; `openapi.json` regenerated.

- [ ] **Step 1: Define the variant (failing test).** Add the `TriggerKind` variant + `kind_for` mapping; a test that `kind_for` returns it for a served `kestra.*` polling trigger (and not for a realtime/unknown type).
- [ ] **Step 2: Poller recognition.** `sync.rs`: `is_poller` true for the new kind; the pollers filter + upsert include it. Test.
- [ ] **Step 3: Match sites + DTO.** Handle the variant in `keys.rs`/`switch.rs`/`entry.rs` and add the `TriggerKindDto` variant; regenerate `openapi.json` (`gen:api`). Run `--test routes`.
- [ ] **Step 4: Gates + commit.** `cargo fmt`/`clippy -D`/`check` + `--test routes --test execution_timestamps`. Commit: `feat(workflow): plugin-polling TriggerKind + scheduler sync (#18d-2b)`.

---

## Task 3: `fire_due` drive

**Files:** `scheduler/fire.rs` (the branch + `run_plugin_poll`), tests.

**Interfaces:**
- Consumes: Task 2's kind; Task 0's `fire_http_tick` precedent + `Step::Poll`; #18d-2a's `evaluate_trigger` + `runtime_current()`.
- Produces: `fire_due` drives a due plugin poller — advance `next_execution_date` by `getInterval()`, commit, release, then `run_plugin_poll` (out-of-lock) → `runtime_current()` + `evaluate_trigger`; `fired:false` advances state with no start; a host error → `failOnTriggerError`; `runtime_current()` None → log+skip.

- [ ] **Step 1: Failing test.** A due plugin poller with a stubbed `evaluate_trigger` (via the 18d-2a seam / a Spy runtime) returning `fired:false` advances `next_execution_date` and starts nothing; a not-due one is skipped.
- [ ] **Step 2: Add the branch.** In `fire_due` beside `fire_http_tick`: for the plugin-polling kind, advance + commit + release the lock, then `run_plugin_poll` out-of-lock. `run_plugin_poll` gets the runtime via `runtime_current()` (log+skip if `None`), builds the `TriggerContext` from persisted state, calls `evaluate_trigger` (120s-bounded, 18d-2a). On `fired:false`: nothing starts (Task 4 adds the fire path behind a guard).
- [ ] **Step 3: Error path.** A host exit 2/3/4/timeout → `failOnTriggerError` (skip+log vs fail per the flow); lock already released; `next_execution_date` advanced (no hot-loop). Test each.
- [ ] **Step 4: Gates + commit.** Scoped suites incl. `--test routes --test execution_timestamps`. Commit: `feat(workflow): drive plugin polling triggers in fire_due (#18d-2b)`.

---

## Task 4: Execution start on fire + `when:`/`stopAfter` + e2e

**Files:** `scheduler/fire.rs` / `trigger/` (the fire→start path, `when:`, `stop_after.rs`), in-crate e2e.

**Interfaces:**
- Consumes: Task 3's drive (the `fired:true` guard); `start_execution_with_trigger_labels` (Task 0 signature); the `when:`/`stopAfter` reuse.
- Produces: a `fired:true` marker starts an execution with `trigger.*` = the outputs + labels (minus `system.correlationId`; `system.from` per Task 0); `when:` gates the start; `stopAfter` disables after the configured states; the full schedule→host→start path e2e-verified.

- [ ] **Step 1: Write the failing e2e.** Against the throwaway PG: a flow whose trigger is `kestra.io.kestra.plugin.jdbc.postgresql.Trigger` selecting from a seeded table; one `fire_due` pass → an execution started with `trigger.*` = the rows; truncate → no execution; assert `system.correlationId` absent from the started execution's labels.
- [ ] **Step 2: Implement the start.** In the `fired:true` branch, `start_execution_with_trigger_labels(pool, ws, flow, source=plugin-trigger, inputs=none, trigger_outputs=marker.outputs, labels=marker.labels − system.correlationId [± system.from per Task 0])`; advance state after.
- [ ] **Step 3: `when:` + `stopAfter`.** Route the fire through the same `when:` gate native triggers use (false → no start, state advances); add the plugin type to the `stop_after.rs` allow-list (disable after the configured states). Tests reuse #11's, extended.
- [ ] **Step 4: Run the e2e + gates.** `EGRET_TEST_PLUGIN_HOST=1 JAVA_HOME=…corretto-25 DATABASE_URL=…55435 cargo test …` — fired→started, empty→none, correlationId dropped; scoped suites incl. `--test routes --test execution_timestamps` green.
- [ ] **Step 5 (controller commits).** Stage by explicit path. Commit: `feat(workflow): start executions from plugin polling triggers + when/stopAfter (#18d-2b)`.

---

## Task 5: Roadmap bookkeeping (docs-only)

**Files:** `docs/en/plans/2026-10-18-workflow-kestra-parity-roadmap.md`.

- [ ] **Step 1: Roadmap.** #18 row: polling plugin triggers **fire in production since #18d-2b** (served + scheduled + execution start + `when:`/`stopAfter`/`allowConcurrent`); **realtime is the only remaining #18 piece** (future package). Factual; keep the table structure.
- [ ] **Step 2: Gate + commit.** `cargo check -p egret-workflow`. Commit: `docs(workflow): record #18d-2b polling triggers in production in roadmap (#18d-2b)`.

---

## Whole-branch review + finish

After Task 5, dispatch the whole-branch review (most capable model). On MERGEABLE: controller rebases onto fresh `main` **once #18d-2a has merged**, opens the PR (`feat(workflow): plugin polling-trigger scheduler drive [#18d-2b]`), runs CI, merges on green (squash, `--delete-branch`, NO `--admin`) after the user's approval. After #18d-2b merges, **#18 is complete except realtime plugin triggers** (a named future package); remove the throwaway PG `egret-18c-ci-pg` (last package needing it). The owed #18 docs follow-up Part B (plugin triggers) can then be written.

---

## Self-review (writing-plans)

- **Spec coverage:** §2→Task 0; §3.1 (TriggerKind)→Task 2; §3.2 (fire_due drive)→Task 3; §3.3 (execution start)→Task 4; §3.4 (#18c flip + gate)→Task 1; §4 (error handling)→Global Constraints + Task 3 Step 3; §5 (testing)→each task + Task 4 e2e; §6 (risks: #11 overlap, JVM inline, DTO regen, token migration)→Global Constraints; §7→Task 5. No gap.
- **Type consistency:** token names `trigger-polling`/`trigger-realtime` identical in Task 1 (Java + Rust); `TriggerKind` variant used in Tasks 2–4; `evaluate_trigger`/`runtime_current` from 18d-2a used in Task 3; `start_execution_with_trigger_labels` in Task 4 per Task 0 signature; `system.correlationId` dropped + `system.from`-per-Task-0 consistent across Global Constraints + Task 4.
- **Placeholder scan:** exact engine signatures (the `TriggerKind` variant, the `fire_due` branch site, `start_execution_with_trigger_labels` params, the trigger-site validation function, the gate) are deferred to Task 0, which runs against the **merged** #18d-2a + the then-current `fire.rs`/`sync.rs`/`validate.rs` — the measured-deferral pattern #18b–#18d-2a used, and necessary because the engine seams are not on main yet. Every step names its concrete seam + test. **Does not execute until #18d-2a is merged (Global Constraints).**
