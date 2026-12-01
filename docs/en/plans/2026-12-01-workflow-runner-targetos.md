# Workflow deprecated `runner` + `targetOS` — package #17e Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Honour the deprecated `runner` (RunnerType alias) and `targetOS` properties on the four script task types, refusing only the values that cannot exist in egret's Linux-container execution model.

**Architecture:** In `scripts::parse`, move `runner`/`targetOS` from `COMMON_REFUSED` to `COMMON_IMPLEMENTED` and add match arms. `runner` resolves post-loop (order-independent): `DOCKER`→Docker `RunnerSpec` when `taskRunner` is absent (overrides the config default; a deployment without Docker → the existing `runner_unavailable`), `PROCESS`→the existing Process security refusal, ignored when `taskRunner` is set. `targetOS`: `LINUX`/`AUTO` are a no-op (egret already joins with `"\n"`), `WINDOWS` is refused as a §3.2 kept-design. Then the census reconcile (refused→honoured, ×4 types).

**Tech Stack:** Rust. Measured against Kestra `96893b589`.

## Global Constraints

- Base branch `worktree-runners-17e-runner-targetos`; off fresh `main`. At plan time main is `e4498a00a`; **rebase onto `main` once #17c (PR #931) merges** — Task 0 records the real BASE. The PR targets `main`.
- **Migration-free.** Task 0 confirms.
- **Census moves ONLY in the reconcile task (Task 3).** Tasks 1–2 change the `COMMON_REFUSED`/`COMMON_IMPLEMENTED` lists and parse logic and run the SCOPED + unit tests, but do NOT regenerate `spec/schema/property-treatment.json` / `README.md` and do NOT run the `spec::schema` / `property_treatment` / `measure` goldens (which depend on those lists). Task 3 regenerates the JSON, recounts the README, and runs the full gate set (the #16 census lesson).
- `runner`/`targetOS` are refused today with `(roadmap package #17)` via `keys::lift_of:152`; after this package they are honoured. The `keys::lift_of` change + its unit tests + the roadmap-package test live in Tasks 1/2 (they are unit tests, not the census golden).
- **Process runner stays refused** (security, §3) — `runner: PROCESS` reuses the existing `CODE_RUNNER_REFUSED` / `PROCESS_RUNNER` wording. **No Windows runner** — `targetOS: WINDOWS` is a §3.2 kept-design refusal. No new `TaskCommands.targetOS` field / Windows seam (`LINUX`/`AUTO` are the current `\n` behavior).
- Conventional Commits; English. **No `Closes #N`** in the PR body. Commit trailer `Co-Authored-By: Claude Opus 4.8 <noreply@anthropic.com>`. Stage by explicit path; never `git add -A`.
- Before any push: `cargo fmt --all --check` AND `cargo clippy --workspace --all-targets -- -D warnings` clean.
- Scoped test runs include `--test worker --test routes --test execution_timestamps --test scripts_gate --test publish`; Task 3 adds the census goldens. **`scripts_gate` + `publish` are mandatory here** because this package edits `COMMON_REFUSED` (`scripts/mod.rs`) + the roadmap-package test + `keys::lift_of`: those two suites encode the OLD `runner`/`targetOS` refusal contract and go red when it is lifted, but are invisible to the diff-based SDD reviews (lesson from #17c PR #931). Read the real `test result:` line, never a `| tail`'d exit code. No `timeout` (not on macOS). Postgres for DB-gated tests: `DATABASE_URL=postgres://egret:egret@localhost:55434/egret`.
- Docs: user-visible; the bilingual `egret-data/docs` update is owed as the combined #17 follow-up docs PR (out of scope here; tracked).

---

## File Structure

- `crates/egret-workflow/src/scripts/mod.rs` *(modify)* — `COMMON_REFUSED` (:208) / `COMMON_IMPLEMENTED` (:165) membership; `parse` (:455) match arms + a `legacy_runner` local + post-loop resolution; a `parse_legacy_runner` helper and a `check_target_os` helper; parse unit tests; the roadmap-package test (:1024).
- `crates/egret-workflow/src/spec/keys.rs` *(modify)* — `lift_of` (:152) drops `runner`/`targetOS`; `lift_of_script_and_plugin_rows` test (:1329-1330).
- `crates/egret-workflow/src/spec/schema/property-treatment.json` *(modify, Task 3 only)* — `runner`/`targetOS` refused→honoured, ×4 script types.
- `crates/egret-workflow/src/spec/schema/README.md` *(modify, Task 3 only)* — recount.
- `crates/egret-workflow/src/spec/schema/measure.rs` *(modify, Task 3 only if it carries a runner/targetOS note)*.

---

## Task 0: Load-bearing measurement

**Files:** none (read-only). Record findings in the task report.

- [ ] **Parse flow.** Confirm the `parse` property loop (`scripts/mod.rs:500`): order is null-skip → `HANDLED_BY_TASK_MODEL` → `image` alias → `refused.contains(key)` (→ `CODE_NOT_IMPLEMENTED` with `lift_of(...).short()`, :514-523) → `!implemented.contains(key)` (→ `CODE_UNKNOWN`) → `match key`. Confirm the `taskRunner` match arm (`"taskRunner" => out.task_runner = parse_runner(value, &mut errs)`) and its exact line. So a property must be in `COMMON_IMPLEMENTED` AND have a match arm to be handled.
- [ ] **Runner types.** `RunnerKind { Docker, Kubernetes }` (:272); `RunnerSpec::defaults(kind)` (:333); `RunnerKind::Docker`/`Kubernetes` FQCN consts `DOCKER_RUNNER`/`KUBERNETES_RUNNER`; `PROCESS_RUNNER` const (:76) + `CODE_RUNNER_REFUSED` (:433) + the exact Process refusal message (parse_runner :675-686) to mirror for `runner: PROCESS`. The RunnerType enum values are exactly `DOCKER` and `PROCESS` (Kestra `RunnerType`).
- [ ] **taskRunner vs runner precedence.** Confirm `out.task_runner` is `Option<RunnerSpec>` (:370) set by the `taskRunner` arm; confirm resolving `runner` AFTER the loop (reading `out.task_runner.is_none()`) is order-independent vs where `runner`/`taskRunner` appear in the map.
- [ ] **lift_of + coherence.** `keys::lift_of:152` `"runner" | "targetOS" => Some(Package(17))`; tests `lift_of_script_and_plugin_rows` (keys.rs:1329-1330) and `a_refused_script_property_names_the_package_that_lifts_it` (scripts/mod.rs:1024-1061, the `runner`→#17 case). Grep for any test asserting "every refused property has a lift_of row" / "every lift_of row is refused" coherence, so the list move + lift_of change stay consistent. Confirm `Lift` enum (keys.rs:59-93) has `KeptDesign(&str)` → "`{why} (roadmap §3.2)`" for the targetOS:WINDOWS wording reference.
- [ ] **Census mechanism + baseline.** How `measure.rs` classifies a property (reads `refused_properties()`/`implemented_properties()`), and the exact command to regenerate `property-treatment.json` (the bless/update path — grep `property-treatment` in measure.rs / schema README). Record the current `runner`/`targetOS` rows (refused ×4 types) and the README Result line + per-row counts to recount (expect +8 honoured / −8 refused cells across the 4 script rows).
- [ ] **Grep-all-tests sweep (the #17c-lesson reliable defence).** Before lifting, `grep -rn` the lifted keys and old refusal across **all** of `crates/egret-workflow/tests/` AND `src/`: `runner`, `targetOS`, `roadmap package #17`, `CODE_NOT_IMPLEMENTED`-on-runner/targetOS. Record every hit's test binary so Tasks 1–3 run it — the diff-based SDD reviews cannot see a pre-existing test that the lift invalidates. Expect `scripts_gate` + `publish` hits (now in the scoped bar); report any beyond those.
- [ ] **Migration verdict** (expect free) and BASE (`git rev-parse HEAD` after rebase onto fresh main post-#931).

---

## Task 1: `runner` — honour the deprecated alias

**Files:**
- Modify: `crates/egret-workflow/src/scripts/mod.rs`, `crates/egret-workflow/src/spec/keys.rs`, `crates/egret-workflow/tests/scripts_gate.rs`
- Test: `src/scripts/mod.rs` + `src/spec/keys.rs` (`#[cfg(test)]`) AND `tests/scripts_gate.rs` (W5a partition + refused-by-name count)

**Interfaces:**
- Produces: `runner` accepted on all four script types; `DOCKER`→Docker `RunnerSpec` (when `taskRunner` absent), `PROCESS`→refused, ignored when `taskRunner` set, unknown value refused.

- [ ] **Step 1: Failing tests.** In `scripts/mod.rs` tests (reuse the `parse(ty, &json!({...}))` helper the neighbouring tests use):

```rust
#[test]
fn runner_docker_selects_the_docker_runner() {
    let t = parse(SHELL_COMMANDS, &json!({"commands": ["x"], "runner": "DOCKER"})).expect("ok");
    assert_eq!(t.task_runner.as_ref().map(|r| r.kind), Some(RunnerKind::Docker));
}
#[test]
fn runner_process_is_refused_for_security() {
    let errs = parse(SHELL_COMMANDS, &json!({"commands": ["x"], "runner": "PROCESS"})).expect_err("refused");
    assert_eq!(errs.len(), 1);
    assert_eq!(errs[0].code, CODE_RUNNER_REFUSED);
    assert!(errs[0].message.contains("inside the egret server"), "{}", errs[0].message);
}
#[test]
fn runner_is_ignored_when_task_runner_is_set() {
    // explicit taskRunner wins; runner (even PROCESS) is dominated, no error
    let t = parse(SHELL_COMMANDS, &json!({
        "commands": ["x"], "runner": "PROCESS",
        "taskRunner": {"type": KUBERNETES_RUNNER}
    })).expect("ok");
    assert_eq!(t.task_runner.as_ref().map(|r| r.kind), Some(RunnerKind::Kubernetes));
}
#[test]
fn runner_unknown_value_is_refused() {
    assert!(parse(SHELL_COMMANDS, &json!({"commands": ["x"], "runner": "BANANA"})).is_err());
}
```

- [ ] **Step 2: Run — fails.** `cargo test -p egret-workflow --lib scripts::` → the four FAIL (`runner` currently refused as `#17`).

- [ ] **Step 3: Implement.**
  - In `COMMON_REFUSED` (:208) remove `"runner"`; in `COMMON_IMPLEMENTED` (:165) add `"runner"` (keep the list sorted).
  - Add a local enum + capture in `parse`:

```rust
enum LegacyRunner { Docker, Process }
// ... in parse, before the for loop:
let mut legacy_runner: Option<LegacyRunner> = None;
```
  - Add the match arm (in the `match key` block):

```rust
"runner" => {
    match value.as_str() {
        Some("DOCKER") => legacy_runner = Some(LegacyRunner::Docker),
        Some("PROCESS") => legacy_runner = Some(LegacyRunner::Process),
        _ => errs.push(refusal(
            CODE_INVALID, key,
            format!("'runner' is a deprecated RunnerType; egret accepts 'DOCKER' or 'PROCESS' \
                     (prefer 'taskRunner')"),
        )),
    }
}
```
  - After the for loop (before building the final `out`/returning), resolve precedence:

```rust
// Kestra: `runner` is used only when `taskRunner` is not set.
if let Some(lr) = legacy_runner {
    if out.task_runner.is_none() {
        match lr {
            LegacyRunner::Docker => out.task_runner = Some(RunnerSpec::defaults(RunnerKind::Docker)),
            LegacyRunner::Process => errs.push(refusal(
                CODE_RUNNER_REFUSED, "runner",
                format!("runner 'PROCESS' is refused by egret: it would run the task's commands \
                         inside the egret server; use '{DOCKER_RUNNER}' or '{KUBERNETES_RUNNER}'"),
            )),
        }
    }
    // taskRunner set → runner ignored (deprecated-field precedence).
}
```
  - In `keys::lift_of` (:152) change `"runner" | "targetOS" => Some(Package(17))` to `"targetOS" => Some(Package(17))` (drop `runner`; `targetOS` leaves in Task 2).
  - Update `lift_of_script_and_plugin_rows` (keys.rs:1329): remove the `lift_of(Site::Task(sh), "runner") == Some(Package(17))` assertion (runner is honoured now).
  - Update `a_refused_script_property_names_the_package_that_lifts_it` (scripts/mod.rs:1024): drop the `(SHELL_COMMANDS, "runner", "roadmap package #17")` case.
  - **`tests/scripts_gate.rs` (forced by the refused→implemented move; the fixture `oracle-exec/w5a-scripts.json` is NOT edited — moves are applied in test code, per the outputDirectory/namespaceFiles/logLevel precedent):**
    - `the_three_property_sets_partition_what_kestra_accepts` (~:99): add `"runner"` to the `for moved in ["outputDirectory", "namespaceFiles"]` loop (moves it refused→implemented).
    - `every_refused_property_is_refused_by_name` (~:140): add `"runner"` to the skip list (the `if prop == ... { continue; }` guards) and change `assert_eq!(checked, 38, ...)` to `34` (runner is in all four types' `refused_in_w5a`). Update the count comment.

- [ ] **Step 4: Run — passes.** `cargo test -p egret-workflow --lib scripts:: keys::` → PASS (do NOT run `spec::schema` — census moves in Task 3).

- [ ] **Step 5: Scoped + clippy + commit.**

```bash
DATABASE_URL=postgres://egret:egret@localhost:55434/egret cargo test -p egret-workflow --test worker --test routes --test execution_timestamps --test scripts_gate --test publish
cargo fmt --all --check
cargo clippy -p egret-workflow --all-targets -- -D warnings
git add crates/egret-workflow/src/scripts/mod.rs crates/egret-workflow/src/spec/keys.rs crates/egret-workflow/tests/scripts_gate.rs
git commit -m "feat(workflow): honour deprecated runner (DOCKER alias; PROCESS refused; taskRunner wins)"
```

---

## Task 2: `targetOS` — honour LINUX/AUTO, refuse WINDOWS (§3.2)

**Files:**
- Modify: `crates/egret-workflow/src/scripts/mod.rs`, `crates/egret-workflow/src/spec/keys.rs`, `crates/egret-workflow/tests/scripts_gate.rs`
- Test: same files + `tests/scripts_gate.rs` (partition, refused-by-name count, targetOS save-refusal case)

**Interfaces:**
- Produces: `targetOS` accepted on all four types; `LINUX`/`AUTO` no-op, `WINDOWS` refused (§3.2), unknown refused.

- [ ] **Step 1: Failing tests.**

```rust
#[test]
fn target_os_linux_and_auto_are_accepted() {
    for v in ["LINUX", "AUTO"] {
        assert!(parse(SHELL_COMMANDS, &json!({"commands": ["x"], "targetOS": v})).is_ok(), "{v}");
    }
}
#[test]
fn target_os_windows_is_refused_as_kept_design() {
    let errs = parse(SHELL_COMMANDS, &json!({"commands": ["x"], "targetOS": "WINDOWS"})).expect_err("refused");
    assert_eq!(errs.len(), 1);
    assert!(errs[0].message.contains("§3.2"), "{}", errs[0].message);
    assert!(errs[0].message.to_lowercase().contains("windows"), "{}", errs[0].message);
}
#[test]
fn target_os_unknown_value_is_refused() {
    assert!(parse(SHELL_COMMANDS, &json!({"commands": ["x"], "targetOS": "SOLARIS"})).is_err());
}
```

- [ ] **Step 2: Run — fails.** `cargo test -p egret-workflow --lib scripts::` → FAIL (`targetOS` currently refused as `#17`).

- [ ] **Step 3: Implement.**
  - `COMMON_REFUSED` (:208) remove `"targetOS"`; `COMMON_IMPLEMENTED` (:165) add `"targetOS"` (keep sorted).
  - Match arm:

```rust
"targetOS" => match value.as_str() {
    // egret joins commands with "\n" (TargetOS.LINUX); AUTO never resolves to
    // Windows for a container/pod runner, so both are the current behaviour.
    Some("LINUX") | Some("AUTO") => {}
    Some("WINDOWS") => errs.push(refusal(
        CODE_NOT_IMPLEMENTED, key,
        "targetOS 'WINDOWS' is not supported by egret: it runs tasks in Linux containers and \
         pods and has no Windows runner (roadmap §3.2)".to_string(),
    )),
    _ => errs.push(refusal(
        CODE_INVALID, key,
        "'targetOS' accepts 'LINUX' or 'AUTO' (egret runs tasks in Linux containers/pods)".to_string(),
    )),
},
```
  - `keys::lift_of` (:152): remove the `"targetOS" => Some(Package(17))` arm entirely (both runner and targetOS are now gone from it).
  - `lift_of_script_and_plugin_rows` (keys.rs:1330): remove the `targetOS` → `Package(17)` assertion.
  - **`tests/scripts_gate.rs` (forced by the move + the LINUX no-op; fixture NOT edited):**
    - `the_three_property_sets_partition_what_kestra_accepts` (~:99): add `"targetOS"` to the `for moved in [...]` refused→implemented loop (now `["outputDirectory", "namespaceFiles", "runner", "targetOS"]`).
    - `every_refused_property_is_refused_by_name` (~:140): add `"targetOS"` to the skip list and change the count `34` → `30`. Update the count comment.
    - `targetOS: LINUX` save-refusal case (~:938-947): this test used `targetOS: LINUX` as its "unimplemented property, by name" example — 17e makes LINUX a no-op (publishes OK), so **replace it with a still-refused property**, e.g. `version` (assert BAD_REQUEST + `body.contains("property 'version'")`), mirroring how `namespaceFiles` was replaced when it was implemented. Update the comment (drop the "`targetOS` still is" clause).

- [ ] **Step 4: Run — passes.** `cargo test -p egret-workflow --lib scripts:: keys::` → PASS (not `spec::schema`).

- [ ] **Step 5: Scoped + clippy + commit.**

```bash
DATABASE_URL=postgres://egret:egret@localhost:55434/egret cargo test -p egret-workflow --test worker --test routes --test execution_timestamps --test scripts_gate --test publish
cargo fmt --all --check
cargo clippy -p egret-workflow --all-targets -- -D warnings
git add crates/egret-workflow/src/scripts/mod.rs crates/egret-workflow/src/spec/keys.rs crates/egret-workflow/tests/scripts_gate.rs
git commit -m "feat(workflow): honour targetOS LINUX/AUTO; refuse WINDOWS (no Windows runner, §3.2)"
```

---

## Task 3: Census reconcile

**Files:**
- Modify: `crates/egret-workflow/src/spec/schema/property-treatment.json`, `README.md`, and `measure.rs` (only if it names runner/targetOS)

- [ ] **Step 1: Regenerate the census golden.** Run the regeneration command Task 0 recorded (the bless/update path). `runner` and `targetOS` move refused→honoured on all four `io.kestra.plugin.scripts.{shell,python}.{Commands,Script}` rows.

- [ ] **Step 2: Update any measure.rs note** that names `runner`/`targetOS` as refused (search for them).

- [ ] **Step 3: Recount the README.** Update `spec/schema/README.md`'s Result line and per-row table **from the regenerated JSON** (recount, do not hand-adjust — the #13/#14a/#16 lesson). Verify honoured+warned+ignored+refused = total per row and overall; confirm the 8 cells moved refused→honoured.

- [ ] **Step 4: Run the census goldens.**

```bash
cargo test -p egret-workflow --lib spec::schema
cargo test -p egret-workflow --lib property_treatment
cargo test -p egret-workflow measure
```
Expected: PASS (the regenerated JSON matches `measure.rs`'s computed treatment).

- [ ] **Step 5: Full gates (a census move can break integration gates — #16 lesson).**

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
DATABASE_URL=postgres://egret:egret@localhost:55434/egret cargo test -p egret-workflow --test worker --test routes --test execution_timestamps --test scripts_gate --test publish
```

- [ ] **Step 6: Commit.**

```bash
git add crates/egret-workflow/src/spec/schema/property-treatment.json crates/egret-workflow/src/spec/schema/README.md crates/egret-workflow/src/spec/schema/measure.rs
git commit -m "chore(workflow): census — runner + targetOS refused to honoured (#17e)"
```

---

## Self-Review

**Spec coverage:** §3.1 `runner` → Task 1 (DOCKER map, PROCESS refuse, ignore-when-taskRunner, unknown refuse); §3.2 `targetOS` → Task 2 (LINUX/AUTO no-op, WINDOWS §3.2, unknown); §3.3 `keys::lift_of` + tests → Tasks 1/2; §3.4 census reconcile → Task 3; §4 decisions → honoured across tasks; §6 testing → the test steps. No gaps.

**Placeholder scan:** no TBD/TODO. Task 0 pins the regeneration command + exact lines; the regeneration is a real recorded command, not a placeholder.

**Type consistency:** `legacy_runner: Option<LegacyRunner>` + `LegacyRunner { Docker, Process }` defined and used in Task 1; `out.task_runner: Option<RunnerSpec>`, `RunnerSpec::defaults(RunnerKind::Docker)`, `RunnerKind` consistent with the measured signatures. `CODE_RUNNER_REFUSED`, `CODE_NOT_IMPLEMENTED`, `CODE_INVALID`, `DOCKER_RUNNER`, `KUBERNETES_RUNNER`, `PROCESS_RUNNER`, `SHELL_COMMANDS`, `KUBERNETES_RUNNER` are existing symbols (Task 0 confirms). `lift_of` arm edits in Tasks 1 and 2 are disjoint (Task 1 drops `runner`, Task 2 drops `targetOS`), landing at the same line — Task 2 rebases on Task 1's edit.
