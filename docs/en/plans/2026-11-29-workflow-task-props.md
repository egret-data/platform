# Workflow task properties (package #13) — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development. Steps use `- [ ]`.
> DRAFT in scratchpad — formalize to `docs/{en,vi}/plans/2026-11-29-workflow-task-props.md` on the #13 worktree (off main-after-#12b `1379dd3bc`) before executing.

**Goal:** Honour three task-level properties egret ignores — `warningOnRetry`, `logLevel`, `logToFile` — each at its existing seam. (`taskCache` → #13b, a caching subsystem.)

**Architecture:** `warningOnRetry` maps a retried-then-succeeded run's terminal SUCCESS→WARNING in `executor/retry.rs`; `logLevel` wires the task's declared level into the existing `logs::LogLevel`/`min_level` filter; `logToFile` redirects a task's log lines to a file in the execution's storage (one URI line, not the DB log store). Behaviour lands in Tasks 1–3; Task 4 reconciles the census once.

**Tech Stack:** Rust, axum, sqlx/Postgres. Crate `crates/egret-workflow`.

## Global Constraints

- **Measurement-first:** Task 0 pins each key's Kestra semantics (local pinned source `/Users/1pro-l4r8/Documents/github/data-portal/kestra` @ `96893b589`) and the exact egret seams before any code.
- **D1** #13 = `warningOnRetry` + `logLevel` + `logToFile`; `taskCache` → #13b. **D2** `logLevel` reuses `logs::LogLevel` + the existing `min_level` `>=` filter. **D3** `logToFile` reuses the execution-files storage (task lines → a storage file + one URI line, not the DB log store). **D4** `warningOnRetry` maps a retried-then-succeeded run SUCCESS→WARNING (a first-try success stays SUCCESS; reuse retry.rs's own→ancestor→flow policy resolution). **D5** the refused-13 for `logLevel`/`logToFile` is resolved per Task 0 (honour where the base keys apply; stay refused only where genuinely N/A). **D6** migration-free expected (Task 0 confirms; fallback only if the log pipeline needs a persisted per-task flag). **D7** census moves once, in Task 4; Tasks 1–3 do not touch `keys.rs`/`measure.rs`/`property-treatment.json`.
- **Census:** `property-treatment.json` golden-tested; baseline post-#12b **1262 honoured / 3 warned / 362 ignored / 120 refused / 1747 total**. Adding a base-task struct field moves the MEASURED census (via `wire_fields_of`), so the census self-check goes stale until Task 4 — that is expected (the #12/#12b pattern); Tasks 1–3 leave census files untouched and Task 4 regenerates.
- **Scoped runs** include the logs/executor/retry/routes/execution_timestamps suites + each key's test file.
- Commit trailer `Co-Authored-By: Claude Opus 4.8 <noreply@anthropic.com>`; Conventional Commits; `Closes #N` in PR body only. Before done per task: `cargo fmt --all --check`, **`cargo clippy --all-targets -- -D warnings`** (CI runs full-workspace clippy; `cargo check` alone missed `large_enum_variant` in 11e), `cargo check -p egret-workflow`. Foreground builds, one at a time.

---

### Task 0: Measure — Kestra semantics + egret seams + refused-13 (load-bearing, report only)

**Files:** none (report).

- [ ] **Step 1 — warningOnRetry.** Kestra `AbstractRetry.java:37` + the executor retry path: the EXACT rule (WARNING only on retried-then-succeeded? a first-try success stays SUCCESS?); interaction with `allowFailure`/`allowWarning`; the exact point in `executor/retry.rs` where a retried run's success terminal is decided (so Task 1 maps it), and how the effective retry policy (own → nearest-ancestor-flowable → flow) is resolved there.
- [ ] **Step 2 — logLevel.** The exact per-run `min_level` seam in `logs/` (`logs/mod.rs:79-81` `>=` gate; where a run's `min_level` is set — `logs/run_log.rs`/`writer.rs`); how the task's declared `logLevel` reaches that point (the run context / task model); whether it filters at emit or query; the default when unset.
- [ ] **Step 3 — logToFile.** The exact redirect seam in `logs/writer.rs`/`run_log.rs`; the execution-storage write path + URI convention to reuse (the 7d execution-files store); how a `logToFile` task's lines are collected and flushed to the file (buffer-then-flush on run end vs stream); the single URI log line Kestra emits (`Task.java:85` + the runner that honours logToFile).
- [ ] **Step 4 — the refused-13.** Grep the refusal site (keys.rs/validate.rs) for WHY `logLevel`/`logToFile` are `refused` on 13 types and WHICH 13 (script/plugin/flowable?). Decide per key: on lift, do they become honoured on those 13 (if genuine base keys) or stay refused (with accurate wording)? Record the verdict + the exact sites.
- [ ] **Step 5 — census + lift map + migration.** Baseline 1262/3/362/120/1747; the three keys' `measure.rs` read-set entries + `keys.rs` lift sites (incl. the `warningOnRetry` warn at keys.rs:1166-1172 and the task-base lift at :133); the warning-assertion tests to flip; `taskCache`'s lift to RE-POINT to #13b (keep warned); migration verdict (expect free). Record a BASE commit.

---

### Task 1: `warningOnRetry` — retried-then-succeeded ends WARNING

**Files:**
- Modify: `crates/egret-workflow/src/models/*` (parse `warningOnRetry` on the retry model if not already — grep; keys.rs:1155 says it is on `AbstractRetry`)
- Modify: `crates/egret-workflow/src/executor/retry.rs` (the retried-success terminal map)
- Test: `crates/egret-workflow/tests/retry*.rs` or `tests/executor.rs` (the file Task 0 names)

**Interfaces:** Consumes Task 0 §1 (the terminal-decision seam + policy resolution). Produces nothing downstream.

- [ ] **Step 1 — Failing test.** A task with `retry: { maxAttempts: 2, warningOnRetry: true }` that FAILS its first attempt then SUCCEEDS on retry → the run ends **WARNING**. Controls: same without `warningOnRetry` → SUCCESS; a first-try success (no retry) with `warningOnRetry: true` → SUCCESS.

```rust
#[tokio::test]
async fn retried_then_succeeded_with_warning_on_retry_ends_warning() {
    // task fails attempt 1, succeeds attempt 2; retry.warningOnRetry = true
    // assert final run state == WARNING; task_runs show attempt_number 2
}
```

- [ ] **Step 2 — Run → fail.** `cargo test -p egret-workflow --test <retry test> retried_then_succeeded`. Expected: FAIL (ends SUCCESS).
- [ ] **Step 3 — Implement.** Parse `warningOnRetry` on the retry model. At the retried-success terminal point (Task 0 §1), when the run succeeded after ≥1 prior attempt AND the effective retry policy (resolved own→ancestor→flow) has `warningOnRetry: true`, set the run's terminal to WARNING instead of SUCCESS.
- [ ] **Step 4 — Run → pass** all three.
- [ ] **Step 5 — Scoped + fmt + clippy.** `cargo test -p egret-workflow --test <retry/executor> --test routes --test execution_timestamps` green; `cargo fmt --all --check`; `cargo clippy --all-targets -- -D warnings`.
- [ ] **Step 6 — Commit.** `feat(workflow): warningOnRetry — a retried-then-succeeded run ends WARNING`

---

### Task 2: `logLevel` — filter a task's log lines by level

**Files:**
- Modify: `crates/egret-workflow/src/models/task.rs` (parse `logLevel` on the base task model)
- Modify: the `logs/` seam Task 0 §2 names (`logs/run_log.rs`/`writer.rs`) + wherever a run's `min_level` is set
- Test: `crates/egret-workflow/tests/<logs test file>.rs`

**Interfaces:** Consumes Task 0 §2 (the `min_level` seam). Produces nothing downstream.

- [ ] **Step 1 — Failing test.** A `core.log` (or a task that logs) declaring `logLevel: WARN` that emits an INFO and a WARN line → only the WARN line is stored; default (no `logLevel`) stores both.
- [ ] **Step 2 — Run → fail.**
- [ ] **Step 3 — Implement.** Parse `logLevel` (a `logs::LogLevel`) on the base task model. Thread the task's declared level into the per-run `min_level` the pipeline already applies (Task 0 §2), so a line below it is dropped. Unset → today's behaviour (all lines).
- [ ] **Step 4 — Run → pass.**
- [ ] **Step 5 — Scoped + fmt + clippy.** The logs/routes/execution_timestamps suites green; fmt + clippy clean.
- [ ] **Step 6 — Commit.** `feat(workflow): logLevel — store only a task's log lines at or above its level`

---

### Task 3: `logToFile` — redirect a task's logs to execution storage

**Files:**
- Modify: `crates/egret-workflow/src/models/task.rs` (parse `logToFile: bool`)
- Modify: the `logs/writer.rs`/`run_log.rs` redirect seam + the execution-files storage write (Task 0 §3)
- Test: `crates/egret-workflow/tests/<logs test file>.rs`

**Interfaces:** Consumes Task 0 §3 (the redirect seam + storage path/URI). Produces nothing downstream.

- [ ] **Step 1 — Failing test.** A task with `logToFile: true` that logs several lines → the lines are written to a file in the execution's storage (assert the file exists + contains the lines), NOT to the DB log store (assert the store has only the single URI line), and one log line carries the file URI. A normal task (`logToFile` unset/false) is unchanged (lines in the store).
- [ ] **Step 2 — Run → fail.**
- [ ] **Step 3 — Implement.** Parse `logToFile`. For a task with `logToFile: true`, collect its log lines and write them to a file in the execution's storage (reuse the execution-files store + the URI convention, Task 0 §3) instead of the DB log store; emit one store line with the URI. Flush on run end (Task 0 §3 pins buffer-vs-stream).
- [ ] **Step 4 — Run → pass.**
- [ ] **Step 5 — Scoped + fmt + clippy.** The logs/storage/routes/execution_timestamps suites green; fmt + clippy clean.
- [ ] **Step 6 — Commit.** `feat(workflow): logToFile — write a task's logs to execution storage`

---

### Task 4: Reconcile — lift the three keys, re-point taskCache, census, docs

**Files:**
- Modify: `crates/egret-workflow/src/spec/schema/measure.rs` (read-set), `crates/egret-workflow/src/spec/keys.rs` (lift_of + the warningOnRetry warn site + taskCache re-point), `crates/egret-workflow/src/spec/schema/property-treatment.json` (regen), `crates/egret-workflow/src/spec/schema/README.md`
- Create: docs in egret-data/docs (separate PR, controller-handled)

**Interfaces:** Consumes Task 0 §5 lift map + §4 refused-13 verdict.

- [ ] **Step 1 — Read-set + lift.** In `measure.rs`, add `warningOnRetry`/`logLevel`/`logToFile` to the read-set per Task 0. In `keys.rs`, drop the Package(13) warning for these three (incl. the `warningOnRetry` warn at ~:1166); apply the refused-13 verdict (honour on those types, or keep refused with accurate wording). **Re-point `taskCache`'s lift to #13b** (keep it warned, message → "package #13b lifts it") — do NOT lift taskCache.
- [ ] **Step 2 — Warning-assertion tests.** Update every test Task 0 §5 listed (incl. keys.rs:1348/1553/1568 logLevel+warningOnRetry assertions) to the new treatment; grep `src/ tests/` for any other assertion of these keys' #13 warning.
- [ ] **Step 3 — Regen census.** `EGRET_WRITE_PROPERTY_TREATMENT=1`, then re-run without. Record the new aggregate (honoured rises by the lifted cells across the base-task rows; taskCache stays warned). Update README rows + Result line.
- [ ] **Step 4 — Run** `cargo test -p egret-workflow spec::keys` + the census golden + `--test routes --test execution_timestamps` green; `cargo clippy --all-targets -- -D warnings`; `cargo fmt --all --check`.
- [ ] **Step 5 — Docs (egret-data/docs, separate PR).** Document the three task props + any refused-13 divergences + the logToFile storage/URI behaviour; note taskCache is coming in #13b. Bilingual.
- [ ] **Step 6 — Commit.** `feat(workflow): lift warningOnRetry/logLevel/logToFile + reconcile census (package #13)`

---

## Self-Review notes

- **Spec coverage:** warningOnRetry → T1; logLevel → T2; logToFile → T3; census/lift/taskCache-re-point/docs → T4; measurement + refused-13 → T0. taskCache → #13b. D1–D7 are Global Constraints.
- **Census discipline:** adding base-task struct fields moves the measured census immediately (the #12/#12b pattern) — Tasks 1–3 leave census files untouched (self-check red is the expected intermediate), Task 4 is the single census move + makes it green.
- **Migration:** expected free; if Task 0 §3 finds logToFile needs a persisted per-task flag or the log pipeline needs a column, insert a migration step in Task 3 (next free after 0246).
- **Risk:** logToFile (T3) is the heaviest (storage redirect); the refused-13 handling (T0 §4/T4) is the fiddliest. If logToFile over-runs, its storage write + the store-redirect are separable but kept one task for one gate.
