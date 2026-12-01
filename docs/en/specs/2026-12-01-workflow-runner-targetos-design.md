# Workflow deprecated `runner` + `targetOS` — package #17e design

**Status:** approved 2026-12-01. Measured against Kestra `96893b589` (and Java 21 for glob, n/a here).
**Roadmap:** egret-workflow Kestra-parity, package **#17** ("runners / languages"), **sub-package
#17e** — the last slice. (Decomposition 2026-12-01: 17a Docker runner props, 17b Kubernetes runner
props, 17c outputFiles globbing **[merged, PR #931]**, 17d Python language resolver, **17e this**.)
**Base:** branches off fresh `main`. At design time main is `e4498a00a`; **rebase onto `main` once
#17c (PR #931) merges** — Task 0 records the real BASE. The PR targets `main`.

## 1. Goal

Honour two script-task properties egret refuses today with `(roadmap package #17)` on all four
script types (`io.kestra.plugin.scripts.{shell,python}.{Commands,Script}`):

- **`runner`** — Kestra's deprecated `RunnerType { PROCESS, DOCKER }`, "only used if the `taskRunner`
  property is not set." It is an alias for a task runner.
- **`targetOS`** — `TargetOS { LINUX, WINDOWS, AUTO }`, which chooses the line separator used to join
  the task's commands (and, on Kestra, Windows path handling under the Process runner).

Both become **honoured** at the property level. Values that cannot exist in egret's execution model
(it runs tasks only in **Linux containers / pods** — there is no Process or Windows runner) are
refused **by name**: `runner: PROCESS` keeps the existing security refusal; `targetOS: WINDOWS` is a
§3 kept-design refusal. This is a **census-moving** package (`runner`, `targetOS`: refused →
honoured, ×4 types).

## 2. Measurement

### 2.1 Kestra `96893b589`

- `RunnerType` (`core/.../models/tasks/runners/RunnerType.java` / `script` module `models/RunnerType.java`)
  has exactly `PROCESS, DOCKER`.
- `AbstractExecScript` (`script/.../exec/AbstractExecScript.java`): `@Deprecated protected RunnerType
  runner;` — "Only used if the `taskRunner` property is not set." The `taskRunner` default is DOCKER.
  The concrete `RunnerType → taskRunner` mapping lives in external per-language plugins (not in this
  OSS tree), but the semantics are fixed: `runner` is a deprecated alias, ignored when `taskRunner`
  is set; `DOCKER` → the Docker runner; `PROCESS` → the Process runner.
- `TargetOS` (`core/.../models/tasks/runners/TargetOS.java`): `LINUX("\n")`, `WINDOWS("\r\n")`,
  `AUTO(System.lineSeparator())`. `targetOS` defaults to `AUTO`.
- `ScriptService.scriptCommands(...)` joins `beforeCommands ++ commands` with the targetOS line
  separator. Windows is only reached by `targetOS == WINDOWS || (AUTO && IS_OS_WINDOWS && runner
  instanceof Process)` (repeated at `TaskRunner.toAbsolutePath`, `AbstractExecScript.getExitOnErrorCommands`,
  `CommandsWrapper.isWindowsTarget`). So **for the Docker and Kubernetes runners, AUTO never resolves
  to Windows** — only a Process runner on a Windows host does.

### 2.2 egret's current treatment

- `COMMON_REFUSED` (`crates/egret-workflow/src/scripts/mod.rs:208`) lists `runner` (`:211`) and
  `targetOS` (`:212`) among the six properties refused on all four script types. A refused property
  is reported by `parse` with code `CODE_NOT_IMPLEMENTED` and the message
  `"property '{key}' is accepted by Kestra on {ty} but is not implemented by egret ({lift}); remove
  it"`, where `{lift}` comes from `keys::lift_of`.
- `keys::lift_of` (`crates/egret-workflow/src/spec/keys.rs:152`): `"runner" | "targetOS" => return
  Some(Package(17))`. Tests `lift_of_script_and_plugin_rows` (keys.rs:1329-1330) and
  `a_refused_script_property_names_the_package_that_lifts_it` (scripts/mod.rs:1024-1061) assert this.
- Command join: `TaskCommands::argv` (`crates/egret-workflow/src/worker/commands.rs:481`) hardcodes
  `script.join("\n")` — `TargetOS.LINUX`'s separator. egret's `TaskCommands` has **no `targetOS`
  field** (module doc commands.rs:105: "No `targetOS`. It needs a seam this crate does not have"). All
  tasks run in Linux containers (`DockerRunner`) or pods (`KubernetesRunner`).
- Runner selection: `parse_runner` (`scripts/mod.rs:655`) reads `taskRunner:`; `RunnerKind` is
  `{ Docker, Kubernetes }` only (scripts/mod.rs:271). `io.kestra.plugin.core.runner.Process` is
  refused at parse (scripts/mod.rs:675, `CODE_RUNNER_REFUSED` / `PROCESS_RUNNER` const): "it would
  run the task's commands inside the egret server." The default runner when `taskRunner:` is absent is
  the deployment's `workflow.container_runner` config (`ContainerRunner { None, Docker, Kubernetes }`,
  egret-config); a task naming a runner the deployment lacks → `runner_unavailable`.
- Census: `property-treatment.json` marks `runner` and `targetOS` **refused** on all four script
  types (built by `spec/schema/measure.rs`).

## 3. Architecture

### 3.1 `runner` (deprecated alias)

In `parse` (scripts/mod.rs), stop refusing `runner`; parse it as a deprecated `RunnerType`:

- Accept only `DOCKER` / `PROCESS` (case per Kestra enum). Any other value → an "unknown runner
  type" refusal naming the two.
- **`taskRunner` present:** `runner` is **ignored** (Kestra precedence — "only used if `taskRunner`
  not set"); no warning (parity). It does not override the explicit `taskRunner`.
- **`taskRunner` absent, `runner: DOCKER`:** resolve to the Docker runner, exactly as
  `taskRunner: { type: <Docker FQCN> }` would (so a deployment without Docker → the existing
  `runner_unavailable`). It overrides the config default, as Kestra's explicit `runner` does.
- **`runner: PROCESS`:** refuse with the **existing Process refusal** (reuse `PROCESS_RUNNER` /
  `CODE_RUNNER_REFUSED` wording — "it would run the task's commands inside the egret server; use
  Docker or Kubernetes"). This is the §3 security difference; unchanged.
- Property `runner` → census **honoured** (egret implements the alias; `PROCESS` is a value-level
  security refusal, as `taskRunner: Process` already is).

### 3.2 `targetOS`

Stop refusing `targetOS`; parse it as a `TargetOS`:

- Accept `LINUX` and `AUTO` as a **no-op**: egret already joins with `"\n"`, which is `LINUX`'s
  separator and the only value `AUTO` resolves to for a container/pod runner (§2.1). No new
  `TaskCommands` field or Windows seam is added.
- Refuse `WINDOWS` **by name** as a **§3 kept-design** difference: egret runs tasks only in Linux
  containers/pods — there is no Windows runner, so a `\r\n`-joined script and Windows path handling
  have no valid target. Message names §3 (not a future package). (Mechanically: a new `Lift::KeptDesign`
  reason, or a direct value-refusal message.)
- Any other value → an "unknown targetOS" refusal naming the three.
- Property `targetOS` → census **honoured**.

### 3.3 `keys::lift_of` + refusal plumbing

Remove `"runner" | "targetOS" => Package(17)` from `lift_of` (keys.rs:152) — they are no longer
property-level refusals. The value-level refusals (`runner: PROCESS`, `targetOS: WINDOWS`, unknown
values) carry their own messages from `parse`, not from `lift_of`.

### 3.4 Census reconcile

`property-treatment.json`: `runner` and `targetOS` move **refused → honoured** on all four script
types (8 cells). Regenerate the golden, recount `spec/schema/README.md` from it, and update any
`measure.rs` note. This is the one census-moving step; it lands in its own task (the #14b/#16
pattern).

## 4. Decisions

1. **`targetOS: WINDOWS` → refused as §3 kept-design** (no Windows runner), not a numbered package.
   (user, 2026-12-01)
2. **`runner` ignored when `taskRunner` is set**, no warning (Kestra precedence). (user, 2026-12-01)
3. **`runner: PROCESS` keeps the existing Process security refusal** (§3; unchanged).
4. `runner: DOCKER` (no `taskRunner`) overrides the config default and resolves to the Docker
   runner; a deployment without Docker → `runner_unavailable` (existing behavior).
5. No new `TaskCommands.targetOS` field / Windows seam — `LINUX`/`AUTO` are the current `\n` behavior.
6. Census moves only in the reconcile task.

## 5. Task 0 — load-bearing measurement

- Pin the exact `parse` site where `COMMON_REFUSED` properties are rejected, and where `taskRunner`
  is parsed (`parse_runner`), so `runner`/`targetOS` parsing slots in correctly and `runner`'s
  interaction with `taskRunner`/config-default is exact.
- Pin the Process refusal const/message (`PROCESS_RUNNER`, `CODE_RUNNER_REFUSED`) to reuse for
  `runner: PROCESS`.
- Confirm `keys::lift_of:152` and every test that asserts `runner`/`targetOS` → Package(17)
  (keys.rs:1329-1330; scripts/mod.rs:1024-1061) so all move together.
- Confirm the `Lift` enum shape for the `targetOS: WINDOWS` §3 message (`KeptDesign`).
- Census baseline for the four script types' `runner`/`targetOS` rows; the exact README Result line
  + per-row counts to recount.
- Migration verdict (expect free). BASE = fresh `main` after #931.

## 6. Testing

- `parse` tests (scripts/mod.rs): `runner: DOCKER` (no taskRunner) resolves to Docker;
  `runner: PROCESS` → the Process security refusal; `runner` + an explicit `taskRunner` → `runner`
  ignored, the `taskRunner` wins; an unknown `runner` value refused; `targetOS: LINUX`/`AUTO`
  accepted (no error); `targetOS: WINDOWS` refused naming §3; unknown `targetOS` refused.
- `keys.rs` tests: `lift_of` no longer returns Package(17) for `runner`/`targetOS`; update
  `lift_of_script_and_plugin_rows`.
- `scripts/mod.rs` roadmap-package test: drop the `runner`→#17 case (it is honoured now); keep the
  others.
- Census: regenerate `property-treatment.json`; `property_treatment` / `measure` goldens green;
  README recounted; full gate set per the #16 census lesson (a census move can break integration
  gates).
- Gate: `cargo fmt --all --check`; `cargo clippy --workspace --all-targets -- -D warnings`; scoped
  `--test worker --test routes --test execution_timestamps`.

## 7. Divergences (to document in egret-data/docs)

- `runner` (deprecated) is honoured as an alias: `DOCKER` → Docker runner, ignored when `taskRunner`
  is set; `PROCESS` is refused (egret runs tasks in containers/pods, not in-server — §3 security).
- `targetOS`: `LINUX`/`AUTO` honoured; `WINDOWS` refused (egret has no Windows runner — §3 kept
  design).
- Bilingual `egret-data/docs` update owed as the combined #17 follow-up docs PR.
