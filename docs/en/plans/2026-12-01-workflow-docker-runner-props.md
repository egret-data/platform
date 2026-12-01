# Workflow Docker runner properties — package #17a Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking. **In subagent-driven execution the controller does all git** (`git add`/`git commit` blocks below are the controller's); implementers implement and test only.

**Goal:** Replace the placeholder refusal *"accepted by Kestra but not implemented by egret (roadmap package #17)"* on the Docker task runner with the truth for each property: honour the six low-risk resource knobs (bounded by a new operator cap `workflow.docker.max_resources`), refuse the security and execution-model properties by kept-design with their reason recorded in the roadmap §3, and refuse `kernelMemory` as unsupported by modern Docker.

**Architecture:** Spec: `docs/en/specs/2026-12-01-workflow-docker-runner-props-design.md`. `scripts::parse_runner` moves `memory.{memorySwap,memoryReservation,memorySwappiness,oomKillDisable}`, `shmSize` and `killGracePeriod` to implemented, validating values at publish (Docker size spelling, 0–100 swappiness, non-negative ISO duration, "requires `memory`"). `RunnerSpec` carries them. A new pure module `scripts/docker_resources.rs` parses Docker size strings and holds `DockerCaps` (built once from `egret_config::WorkflowDockerConfig`, mirroring Kubernetes `max_resources`): `DockerCaps::clamp(&RunnerSpec)` lowers an author value above its ceiling; `DockerRunner` applies it just before `create_args_with`, which emits the new `docker create` flags. `killGracePeriod` reaches the kill path through `Script::cancel` (`docker stop --time`). The refusal taxonomy is a pair of reason tables (`DOCKER_SECURITY_REFUSED` → roadmap §3.1, `DOCKER_DESIGN_REFUSED` → §3.2) read by the existing refusal branch; the error code is unchanged, only the wording moves.

**Tech Stack:** Rust. Measured against Kestra `96893b589` (`Docker.java`). The runner shells out to the `docker` CLI (never bollard).

## Global Constraints

- **Base:** branches off fresh `main` **AFTER #17e merges** — 17a edits the same `scripts/mod.rs` runner-property parsing that 17e touches, so the two are serialised. Task 0 records the real BASE (`git rev-parse HEAD` after the rebase).
- **Migration-free** (config + parser + runner only). Task 0 confirms.
- **Census moves ONLY in the reconcile task (Task 3).** Tasks 1 and 2 must NOT regenerate `spec/schema/property-treatment.json` / `README.md` and must NOT run the `spec::schema` / `property_treatment` / `measure` goldens. Task 0 decides whether the census tracks nested `taskRunner.*` properties at all; if not (expected), Task 3 only proves the goldens still pass untouched.
- Before any push: `cargo fmt --all --check` AND `cargo clippy --workspace --all-targets -- -D warnings` clean.
- Scoped test runs include `--test worker --test routes --test execution_timestamps` AND **`--test scripts_gate --test publish`**. The last two are **MANDATORY** because this package edits the Docker property lists and runner-property validation in `scripts/mod.rs`: those suites encode the old refusal contract, are invisible to diff-based review, and red the full CI if omitted (the #17c PR #931 lesson). Task 0 must `grep -rn` all of `crates/egret-workflow/tests/` for the changed Docker keys and the old `(roadmap package #17)` runner-property message **before** lifting, and name every hit's test binary so it is added to the scoped bar.
- Read the real `test result:` line, never a `| tail`'d exit code. No `timeout` (not on macOS). Postgres for DB-gated tests: `DATABASE_URL=postgres://egret:egret@localhost:55434/egret`.
- English code and commits. Conventional Commits. **No `Closes #N`** (PR description only). Commit trailer `Co-Authored-By: Claude Opus 4.8 <noreply@anthropic.com>`. Stage by explicit path; never `git add -A`.
- **Behaviour that must not change:** a deployment that sets no `workflow.docker.max_resources` behaves exactly as today for `cpu`/`memory`; `delete`, `pullPolicy`, `type` untouched; Kubernetes runner refusals untouched (they still say `(roadmap package #17)` — that is package 17b); `image` and `version` keep their existing Docker refusal wording (spec §3.3, last paragraph).
- The refusal **code** stays `CODE_RUNNER_PROPERTY_NOT_IMPLEMENTED` for every still-refused Docker key (kept-design and unsupported alike); only the message changes. No new API contract.
- Docs: user-visible; the bilingual `egret-data/docs` update is owed as the combined #17 follow-up docs PR (out of scope here; tracked). No Helm chart key: Docker is chart-refused in production, the cap is env/TOML only (`EGRET_WORKFLOW__DOCKER__MAX_RESOURCES__MEMORY=2g`).
- Line numbers below are as read on the pre-17e tree; `scripts/mod.rs` is being edited by 17e, so **anchor on the symbol names**, not the numbers.

---

## File Structure

- `crates/egret-config/src/lib.rs` *(modify)* — `WorkflowDockerConfig` + `DockerMaxResources`; `WorkflowConfig.docker` field (beside `kubernetes`, ~:1288); `default_workflow()` literal (~:2079); config tests.
- `crates/egret-workflow/src/scripts/docker_resources.rs` *(create)* — `parse_bytes`, `parse_cpus`, `DockerCaps` (`from_config`, `clamp`).
- `crates/egret-workflow/src/scripts/mod.rs` *(modify)* — `pub mod docker_resources;`; `DOCKER_IMPLEMENTED` (:225), `DOCKER_REFUSED` (:228), `DOCKER_MEMORY_IMPLEMENTED` (:251), `DOCKER_MEMORY_REFUSED` (:252); `RunnerSpec` + `defaults` (:313-340); `parse_runner` (:~705-835), `closed_object` (:~838); new `DOCKER_SECURITY_REFUSED` / `DOCKER_DESIGN_REFUSED` tables and `docker_refusal_why`; unit tests incl. `a_refused_runner_property_names_roadmap_package_17` (:~1214).
- `crates/egret-workflow/src/worker/commands.rs` *(modify)* — `DockerRunner.caps` + `with_caps` + `create_argv`; `create_and_run` call site (:~1817); `create_args_with` (:~3016) new flags; `cancel` docs (:~1653); module doc (:~112-115); unit tests (`create_args_carry_the_docker_runner_properties` :~3679).
- `crates/egret-workflow/src/worker/handlers/script.rs` *(modify)* — `Script::cancel` (:~855-866) passes `killGracePeriod`; test beside `cancel_asks_the_configured_runner_to_stop_the_attempt` (:~1846).
- `crates/egret-workflow/src/runtime.rs` *(modify)* — Docker arm of `handlers_for` (:~896) builds the caps; test beside `served_for_docker_is_what_handlers_for_registers`.
- `crates/egret-workflow/src/spec/schema/egret-task-schemas.json` *(modify)* — the hand-written Docker `taskRunner` schema (:~72-96) gains the six knobs.
- `crates/egret-workflow/tests/scripts_gate.rs` *(modify)* — `the_docker_runner_matches_the_fixture` (:~341): fixture-vs-lists partition adjusted **in test code** (the fixture `oracle-exec/w5a-scripts.json` is oracle-measured and is NOT edited — same precedent as #17e).
- `docs/en/plans/2026-10-18-workflow-kestra-parity-roadmap.md` *(modify, Task 2)* — §3.1 and §3.2 entries.
- `crates/egret-workflow/src/spec/schema/property-treatment.json`, `README.md`, `measure.rs` *(Task 3 only, and only if Task 0 finds nested runner props tracked)*.

---

## Task 0: Load-bearing measurement

**Files:** none (read-only). Record every finding in the task report.

- [ ] **BASE and migration verdict.** `git rev-parse HEAD` after rebasing onto fresh `main` post-#17e; confirm `git log --oneline main -5` shows 17e merged. Confirm no migration is needed (`ls crates/egret-db/migrations | tail -3`, nothing in this package touches SQL).
- [ ] **Grep-all-tests sweep (the reliable defence).** Before lifting anything, run from the worktree root and record every hit's file **and test binary** (`tests/<name>.rs` → `--test <name>`; `src/…` → `--lib`):

```bash
cd crates/egret-workflow
grep -rnE "memorySwap|memoryReservation|memorySwappiness|oomKillDisable|kernelMemory|shmSize|killGracePeriod" tests src oracle-exec/driver.rs
grep -rnE "roadmap package #17" tests src
grep -rnE "DOCKER_REFUSED|DOCKER_IMPLEMENTED|DOCKER_MEMORY_(IMPLEMENTED|REFUSED)" tests src
grep -rnE "privileged|networkMode|extraHosts|portBindings|deviceRequests|fileHandlingStrategy|entryPoint|\"wait\"|\"resume\"" tests/scripts_gate.rs tests/publish.rs tests/flow_schema.rs tests/worker.rs
```

Expected (pre-measured): `tests/scripts_gate.rs` `the_docker_runner_matches_the_fixture` (:341-436, reads all four lists and asserts every fixture-refused key is refused with `CODE_RUNNER_PROPERTY_NOT_IMPLEMENTED`); `src/scripts/mod.rs` `a_refused_runner_property_names_roadmap_package_17` (:~1214, asserts the exact Docker `volumes` and `memory.kernelMemory` messages); `tests/container_docker_live.rs:848` (comment only, still true). Report anything beyond these, and confirm `tests/publish.rs` has no hit (it stays in the bar anyway).
- [ ] **Census mechanism (decides §3.4).** `grep -n "runner.docker\|memorySwap\|taskRunner" crates/egret-workflow/src/spec/schema/property-treatment.json`. Pre-measured: only `"taskRunner": "honoured"` ×4 (:1589, :1628, :1663, :1695) — one top-level row per script type, no nested keys. Confirm `measure.rs` reads `scripts::{refused,implemented}_properties()` for the script-type rows only and never `DOCKER_*`. Verdict: **nested runner properties are NOT tracked** → no census move (Task 3 takes its "no move" branch). Also confirm whether anything reads `egret-task-schemas.json` against `DOCKER_IMPLEMENTED` (`grep -rn "egret-task-schemas" crates/egret-workflow/src crates/egret-workflow/tests`) — if a test cross-checks the two, add it to the scoped bar and to Task 1's schema step.
- [ ] **Insertion points.** Confirm by reading (record the current lines): `DOCKER_*` lists in `scripts/mod.rs` (:225-259); `RunnerSpec` + `RunnerSpec::defaults` (:313-340); `parse_runner`'s Docker refused branch (`RunnerKind::Docker if DOCKER_REFUSED.contains(&key)`, :~763), the `"memory"` arm calling `closed_object(.., DOCKER_MEMORY_IMPLEMENTED, DOCKER_MEMORY_REFUSED, ..)` (:~808) and `closed_object`'s refused branch (:~850); `create_args_with` — the `--cpus`/`--memory` block (:~3038-3045) is where the new flags go, **before** the `for (k, v) in labels(task)` loop; `create_and_run` calls `create_args_with` at :~1817; `DockerRunner::new()` field list (:~1283).
- [ ] **Kill path for `killGracePeriod`.** Confirm: `Script::cancel` (`worker/handlers/script.rs:~855`) is the only production caller that passes a grace, currently `Duration::ZERO` (:~865); `DockerRunner::cancel` (`commands.rs:~1685`) already does `docker stop -t <secs>` then `rm --force` (or stop-only when `delete: false`); `release` (:~1734) passes `ZERO` on purpose (the outcome has committed) and must keep doing so; `Spy.cancel_graces` exists in the script handler tests. Also confirm `crate::executor::retry::parse_duration` is reachable from `scripts/mod.rs` (`pub fn`, ISO-8601 `PT..`, case-insensitive, rejects a leading `-`).
- [ ] **egret-config shape.** Confirm `WorkflowConfig.kubernetes` (`#[serde(default)] pub kubernetes: WorkflowKubernetesConfig`, :~1288), `WorkflowKubernetesConfig` derives `Deserialize, Serialize, PartialEq, Eq` with `#[serde(deny_unknown_fields)]` (:~1658), `default_workflow()` builds the struct literally (:~2079, so a new field must be added there too), and `WorkflowConfig {` has no other literal in the workspace (`grep -rn "WorkflowConfig {" crates` — pre-measured: none outside egret-config). The Helm chart mirrors `kubernetes.*` (`deploy/helm/egret/values.yaml`, `templates/configmap-env.yaml`); **no chart mirror is added** for Docker (chart-refused in production).
- [ ] **Daemon facts (live, no repo change).** With the local daemon up, record the daemon version and prove the flags this plan emits (`docker` = the real CLI):

```bash
docker version --format '{{.Server.Version}}'
docker create --name egret-17a-probe --shm-size 128m --memory 256m --memory-swap 512m \
  --memory-reservation 128m --memory-swappiness 10 --oom-kill-disable alpine:3.20 true
docker inspect --format '{{.HostConfig.ShmSize}} {{.HostConfig.Memory}} {{.HostConfig.MemorySwap}} {{.HostConfig.MemoryReservation}} {{.HostConfig.MemorySwappiness}} {{.HostConfig.OomKillDisable}}' egret-17a-probe
docker rm --force egret-17a-probe
docker create --name egret-17a-probe2 --kernel-memory 64m alpine:3.20 true; docker rm --force egret-17a-probe2
```

Expected: the inspect line is `134217728 268435456 536870912 134217728 10 true`; the `--kernel-memory` create is rejected or ignored with a warning (record the exact daemon text — it is the evidence for refusing `kernelMemory` as unsupported). If no daemon is available, record that and skip (Task 1's unit tests do not need one). Also confirm `docker stop --time <s>` is the spelling `DockerRunner::stop` already uses (`stop -t <secs>`).

---

## Task 1: Honour the six resource knobs + the operator cap

**Files:**
- Modify: `crates/egret-config/src/lib.rs`, `crates/egret-workflow/src/scripts/mod.rs`, `crates/egret-workflow/src/worker/commands.rs`, `crates/egret-workflow/src/worker/handlers/script.rs`, `crates/egret-workflow/src/runtime.rs`, `crates/egret-workflow/src/spec/schema/egret-task-schemas.json`, `crates/egret-workflow/tests/scripts_gate.rs`
- Create: `crates/egret-workflow/src/scripts/docker_resources.rs`
- Test: each file's `#[cfg(test)]` module, plus `tests/scripts_gate.rs`

**Interfaces:**
- Produces (config): `egret_config::WorkflowDockerConfig { max_resources: DockerMaxResources }`, `egret_config::DockerMaxResources { cpus, memory, memory_swap, memory_reservation, shm_size: Option<String> }`, `WorkflowConfig.docker`.
- Produces (workflow): `RunnerSpec` gains `memory_swap: Option<String>`, `memory_reservation: Option<String>`, `memory_swappiness: Option<u8>`, `oom_kill_disable: bool`, `shm_size: Option<String>`, `kill_grace_period: Option<std::time::Duration>`; `scripts::docker_resources::{parse_bytes, parse_cpus, DockerCaps}`; `DockerRunner::with_caps`; `DockerRunner::create_argv`.
- Consumes: `closed_object`, `scalar`, `boolean`, `refusal`, `CODE_INVALID`, `CODE_RUNNER_PROPERTY_NOT_IMPLEMENTED` (existing).

### Part A — config key `workflow.docker.max_resources`

- [ ] **Step A1: Failing tests.** In `egret-config/src/lib.rs`'s test module, next to `container_runner_defaults_to_none_and_kubernetes_to_its_documented_values`:

```rust
    /// Package #17a: `[workflow.docker.max_resources]` exists, defaults to no
    /// ceiling at all (the dev default is unchanged), and the serde fallback
    /// for a `[workflow]` section that predates it agrees.
    #[test]
    fn docker_max_resources_defaults_to_unbounded() {
        figment::Jail::expect_with(|_jail| {
            let cfg: Config = Config::figment().extract()?;
            assert_eq!(cfg.workflow.docker, WorkflowDockerConfig::default());
            let m = &cfg.workflow.docker.max_resources;
            assert_eq!(m.cpus, None);
            assert_eq!(m.memory, None);
            assert_eq!(m.memory_swap, None);
            assert_eq!(m.memory_reservation, None);
            assert_eq!(m.shm_size, None);
            assert_eq!(default_workflow().docker, WorkflowDockerConfig::default());
            Ok(())
        });
    }

    /// Package #17a: every `max_resources` ceiling is reachable from the
    /// environment, spelled snake_case like every other key here.
    #[test]
    fn docker_max_resources_is_settable_from_env() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("EGRET_WORKFLOW__DOCKER__MAX_RESOURCES__CPUS", "2");
            jail.set_env("EGRET_WORKFLOW__DOCKER__MAX_RESOURCES__MEMORY", "2g");
            jail.set_env("EGRET_WORKFLOW__DOCKER__MAX_RESOURCES__MEMORY_SWAP", "3g");
            jail.set_env(
                "EGRET_WORKFLOW__DOCKER__MAX_RESOURCES__MEMORY_RESERVATION",
                "1g",
            );
            jail.set_env("EGRET_WORKFLOW__DOCKER__MAX_RESOURCES__SHM_SIZE", "256m");
            let cfg: Config = Config::figment().extract()?;
            let m = &cfg.workflow.docker.max_resources;
            assert_eq!(m.cpus.as_deref(), Some("2"));
            assert_eq!(m.memory.as_deref(), Some("2g"));
            assert_eq!(m.memory_swap.as_deref(), Some("3g"));
            assert_eq!(m.memory_reservation.as_deref(), Some("1g"));
            assert_eq!(m.shm_size.as_deref(), Some("256m"));
            Ok(())
        });
    }
```

- [ ] **Step A2: Run — fails.** `cargo test -p egret-config docker_max_resources` → compile error (`WorkflowDockerConfig` does not exist). That is the red.

- [ ] **Step A3: Implement.** In `egret-config/src/lib.rs`, add the field to `WorkflowConfig` directly after `kubernetes`:

```rust
    /// `[workflow.docker]` -- the Docker runner's operator bounds, read only
    /// when [`WorkflowConfig::container_runner`] is `docker` (a dev/test
    /// runner; the chart refuses it in production). None of it is
    /// author-settable. `EGRET_WORKFLOW__DOCKER__MAX_RESOURCES__MEMORY=2g`.
    #[serde(default)]
    pub docker: WorkflowDockerConfig,
```

Add the two structs directly after `WorkflowKubernetesConfig`'s `Default` impl block (before `TaskResources`):

```rust
/// `[workflow.docker]`: egret's side of every Docker task container
/// (package #17a). Mirrors [`WorkflowKubernetesConfig`]'s `max_resources`.
#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct WorkflowDockerConfig {
    /// The most a task container may ask for. See [`DockerMaxResources`].
    #[serde(default)]
    pub max_resources: DockerMaxResources,
}

/// The ceilings for the Docker runner's resource knobs. An author's value
/// above its ceiling is **lowered to it** (never refused), exactly as a
/// Kubernetes request or limit is capped. An unset ceiling leaves that knob
/// unbounded, so a deployment that sets none behaves as it always did.
///
/// Values use Docker's spelling: sizes are `512m`, `2g`, `1gb` (`b`, `k`, `m`,
/// `g`, `t`, with an optional `b` or `ib`; a bare number is bytes), `cpus` is a
/// decimal such as `1.5`. A malformed ceiling refuses to start the Docker runner.
#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DockerMaxResources {
    /// Ceiling for `cpu.cpus`.
    #[serde(default)]
    pub cpus: Option<String>,
    /// Ceiling for `memory.memory`.
    #[serde(default)]
    pub memory: Option<String>,
    /// Ceiling for `memory.memorySwap` (memory + swap; an author's `-1`,
    /// unlimited swap, is lowered to it). Must not be below `memory`.
    #[serde(default)]
    pub memory_swap: Option<String>,
    /// Ceiling for `memory.memoryReservation`.
    #[serde(default)]
    pub memory_reservation: Option<String>,
    /// Ceiling for `shmSize`.
    #[serde(default)]
    pub shm_size: Option<String>,
}
```

And in `default_workflow()` add after `kubernetes: WorkflowKubernetesConfig::default(),`:

```rust
        docker: WorkflowDockerConfig::default(),
```

- [ ] **Step A4: Run — passes.** `cargo test -p egret-config` → both new tests PASS and the real `test result: ok.` line shows no failures (the chart tests in the same crate must stay green: no chart file was touched).

- [ ] **Step A5: fmt + clippy + commit (controller).**

```bash
cargo fmt --all --check
cargo clippy -p egret-config --all-targets -- -D warnings
git add crates/egret-config/src/lib.rs
git commit -m "feat(config): workflow.docker.max_resources — operator ceilings for the Docker runner"
```

### Part B — `RunnerSpec` fields + the pure size/cap module

- [ ] **Step B1: Failing tests.** Create `crates/egret-workflow/src/scripts/docker_resources.rs` containing only the module doc and the test module below (no stubs of the implementation), and let the compile fail:

```rust
//! Docker runner resource values (package #17a): Docker's size spelling and
//! the operator's ceilings, `workflow.docker.max_resources`.

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scripts::{RunnerKind, RunnerSpec};

    fn spec() -> RunnerSpec {
        RunnerSpec::defaults(RunnerKind::Docker)
    }

    fn caps(f: impl FnOnce(&mut egret_config::DockerMaxResources)) -> DockerCaps {
        let mut cfg = egret_config::DockerMaxResources::default();
        f(&mut cfg);
        DockerCaps::from_config(&cfg).expect("valid ceilings")
    }

    #[test]
    fn parse_bytes_reads_dockers_spelling() {
        for (raw, want) in [
            ("512", 512),
            ("512b", 512),
            ("1k", 1024),
            ("1kb", 1024),
            ("1KiB", 1024),
            ("256m", 256 << 20),
            ("512MB", 512 << 20),
            ("2g", 2 << 30),
            ("1.5g", 3 << 29),
            ("1t", 1 << 40),
            (" 64m ", 64 << 20),
        ] {
            assert_eq!(parse_bytes(raw), Some(want), "{raw}");
        }
    }

    #[test]
    fn parse_bytes_refuses_what_is_not_a_size() {
        for raw in ["", "m", "-1", "1x", "1.2.3g", "1e3", "abc", "1 gb", "99999999999t"] {
            assert_eq!(parse_bytes(raw), None, "{raw}");
        }
    }

    #[test]
    fn parse_cpus_is_millicpus_and_positive() {
        assert_eq!(parse_cpus("1.5"), Some(1500));
        assert_eq!(parse_cpus("2"), Some(2000));
        assert_eq!(parse_cpus("0.25"), Some(250));
        for raw in ["0", "-1", "nan", "inf", "x", ""] {
            assert_eq!(parse_cpus(raw), None, "{raw}");
        }
    }

    /// No ceilings configured: the spec comes back untouched.
    #[test]
    fn no_caps_clamps_nothing() {
        let author = RunnerSpec {
            cpu: Some("64".into()),
            memory: Some("9t".into()),
            shm_size: Some("1t".into()),
            ..spec()
        };
        assert_eq!(DockerCaps::default().clamp(&author), author);
    }

    /// A value above its ceiling is lowered to the ceiling, as written by the
    /// operator; a value at or below it is left exactly as the author wrote it.
    #[test]
    fn a_value_above_its_ceiling_is_lowered_and_one_below_is_kept() {
        let c = caps(|m| {
            m.cpus = Some("2".into());
            m.memory = Some("2g".into());
            m.memory_swap = Some("3g".into());
            m.memory_reservation = Some("1g".into());
            m.shm_size = Some("256m".into());
        });
        let above = RunnerSpec {
            cpu: Some("8".into()),
            memory: Some("16g".into()),
            memory_swap: Some("32g".into()),
            memory_reservation: Some("4g".into()),
            shm_size: Some("1g".into()),
            ..spec()
        };
        let got = c.clamp(&above);
        assert_eq!(got.cpu.as_deref(), Some("2"));
        assert_eq!(got.memory.as_deref(), Some("2g"));
        assert_eq!(got.memory_swap.as_deref(), Some("3g"));
        assert_eq!(got.memory_reservation.as_deref(), Some("1g"));
        assert_eq!(got.shm_size.as_deref(), Some("256m"));

        let below = RunnerSpec {
            cpu: Some("1.5".into()),
            memory: Some("512MB".into()),
            memory_swap: Some("1g".into()),
            memory_reservation: Some("256m".into()),
            shm_size: Some("64m".into()),
            ..spec()
        };
        assert_eq!(c.clamp(&below), below, "below the ceiling: untouched");
    }

    /// `memorySwap: -1` is unlimited swap, above every ceiling; with no swap
    /// ceiling it passes through (nothing bounds it).
    #[test]
    fn unlimited_swap_is_lowered_to_a_swap_ceiling_and_passes_without_one() {
        let author = RunnerSpec {
            memory: Some("1g".into()),
            memory_swap: Some("-1".into()),
            ..spec()
        };
        let capped = caps(|m| m.memory_swap = Some("2g".into()));
        assert_eq!(capped.clamp(&author).memory_swap.as_deref(), Some("2g"));
        assert_eq!(
            DockerCaps::default().clamp(&author).memory_swap.as_deref(),
            Some("-1")
        );
    }

    /// An absent author value is NOT filled from the ceiling (spec §3.1: a
    /// ceiling lowers what the author wrote; it does not invent a limit).
    #[test]
    fn an_absent_value_is_not_filled_from_the_ceiling() {
        let c = caps(|m| m.memory = Some("2g".into()));
        assert_eq!(c.clamp(&spec()).memory, None);
    }

    /// A value the ceiling cannot be compared with fails closed to the ceiling.
    #[test]
    fn an_unparseable_value_fails_closed_to_the_ceiling() {
        let c = caps(|m| m.memory = Some("2g".into()));
        let author = RunnerSpec {
            memory: Some("lots".into()),
            ..spec()
        };
        assert_eq!(c.clamp(&author).memory.as_deref(), Some("2g"));
    }

    #[test]
    fn a_malformed_ceiling_is_refused_at_start() {
        let cfg = egret_config::DockerMaxResources {
            memory: Some("lots".into()),
            ..Default::default()
        };
        let err = DockerCaps::from_config(&cfg).expect_err("malformed");
        assert!(err.contains("max_resources.memory"), "{err}");
        assert!(err.contains("lots"), "{err}");
    }

    #[test]
    fn a_swap_ceiling_below_the_memory_ceiling_is_refused_at_start() {
        let cfg = egret_config::DockerMaxResources {
            memory: Some("2g".into()),
            memory_swap: Some("1g".into()),
            ..Default::default()
        };
        let err = DockerCaps::from_config(&cfg).expect_err("swap < memory");
        assert!(err.contains("memory_swap"), "{err}");
    }
}
```

- [ ] **Step B2: Run — fails.** Register the module (a one-line `pub mod docker_resources;` after `pub mod gate;` in `scripts/mod.rs`, which is part of Step B3) and run `cargo test -p egret-workflow --lib scripts::docker_resources` → compile errors (`parse_bytes`, `parse_cpus`, `DockerCaps`, `RunnerSpec.memory_swap` … do not exist). That is the red.

- [ ] **Step B3: Implement.**
  - In `scripts/mod.rs`, after `pub mod gate;` add `pub mod docker_resources;`.
  - Extend `RunnerSpec` (:~313) and `RunnerSpec::defaults` (:~330):

```rust
    /// Docker only: `memory.memorySwap`, as written (`-1` is unlimited swap).
    pub memory_swap: Option<String>,
    /// Docker only: `memory.memoryReservation`, as written.
    pub memory_reservation: Option<String>,
    /// Docker only: `memory.memorySwappiness`, 0–100.
    pub memory_swappiness: Option<u8>,
    /// Docker only: `memory.oomKillDisable`. Only ever `true` together with
    /// `memory` (the parser refuses it otherwise: a container whose OOM killer
    /// is off and whose memory is unbounded can exhaust the host).
    pub oom_kill_disable: bool,
    /// Docker only: `shmSize`, as written.
    pub shm_size: Option<String>,
    /// Docker only: `killGracePeriod`, the time `docker stop` gives the
    /// container before SIGKILL when the task is killed. `None` is Kestra's
    /// default `PT0S` (kill at once).
    pub kill_grace_period: Option<std::time::Duration>,
```

and in `defaults`:

```rust
            memory_swap: None,
            memory_reservation: None,
            memory_swappiness: None,
            oom_kill_disable: false,
            shm_size: None,
            kill_grace_period: None,
```

  - Write the module body of `scripts/docker_resources.rs` **above** the test module:

```rust
use super::RunnerSpec;

/// Bytes in a Docker size string: digits (optionally one decimal point) then
/// an optional unit `b`, `k`, `m`, `g` or `t` with an optional trailing `b` or
/// `ib`, case-insensitive, binary multiples (`1g` is 2^30) -- Docker's own
/// `RAMInBytes`. A bare number is bytes. `None` for anything else, including
/// a sign (`-1` is handled by the caller where it is meaningful) and a value
/// that overflows `u64`.
pub fn parse_bytes(raw: &str) -> Option<u64> {
    let s = raw.trim();
    let split = s
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(s.len());
    let (num, unit) = s.split_at(split);
    if num.is_empty() || num.matches('.').count() > 1 {
        return None;
    }
    let multiplier: u64 = match unit.to_ascii_lowercase().as_str() {
        "" | "b" => 1,
        "k" | "kb" | "kib" => 1 << 10,
        "m" | "mb" | "mib" => 1 << 20,
        "g" | "gb" | "gib" => 1 << 30,
        "t" | "tb" | "tib" => 1 << 40,
        _ => return None,
    };
    let bytes = num.parse::<f64>().ok()? * multiplier as f64;
    if !bytes.is_finite() || bytes >= u64::MAX as f64 {
        return None;
    }
    Some(bytes as u64)
}

/// `cpus` in thousandths of a CPU (`1.5` is `1500`). Positive and finite.
pub fn parse_cpus(raw: &str) -> Option<u64> {
    let n = raw.trim().parse::<f64>().ok()?;
    if !n.is_finite() || n <= 0.0 {
        return None;
    }
    let milli = (n * 1000.0).round();
    if milli < 1.0 || milli >= u64::MAX as f64 {
        return None;
    }
    Some(milli as u64)
}

/// One ceiling: the operator's spelling (what the daemon is given) and its
/// comparable value.
type Ceiling = Option<(String, u64)>;

/// The operator's ceilings (`workflow.docker.max_resources`), parsed once at
/// start so a malformed one stops the runner instead of failing a task.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DockerCaps {
    cpus: Ceiling,
    memory: Ceiling,
    memory_swap: Ceiling,
    memory_reservation: Ceiling,
    shm_size: Ceiling,
}

impl DockerCaps {
    /// Parse the configured ceilings. `Err` names the key and the value.
    pub fn from_config(cfg: &egret_config::DockerMaxResources) -> Result<Self, String> {
        let caps = Self {
            cpus: ceiling("cpus", &cfg.cpus, parse_cpus)?,
            memory: ceiling("memory", &cfg.memory, parse_bytes)?,
            memory_swap: ceiling("memory_swap", &cfg.memory_swap, parse_bytes)?,
            memory_reservation: ceiling(
                "memory_reservation",
                &cfg.memory_reservation,
                parse_bytes,
            )?,
            shm_size: ceiling("shm_size", &cfg.shm_size, parse_bytes)?,
        };
        if let (Some((_, memory)), Some((_, swap))) = (&caps.memory, &caps.memory_swap) {
            if swap < memory {
                return Err(
                    "max_resources.memory_swap must not be below max_resources.memory \
                     (swap is memory plus swap)"
                        .to_string(),
                );
            }
        }
        Ok(caps)
    }

    /// `spec` with every author value above its ceiling lowered to it. A value
    /// at or below the ceiling is kept exactly as written; an absent value
    /// stays absent; one that cannot be compared (`-1` unlimited swap, a
    /// string the parser does not read) fails closed to the ceiling.
    pub fn clamp(&self, spec: &RunnerSpec) -> RunnerSpec {
        RunnerSpec {
            cpu: lower(&spec.cpu, &self.cpus, parse_cpus),
            memory: lower(&spec.memory, &self.memory, parse_bytes),
            memory_swap: lower(&spec.memory_swap, &self.memory_swap, parse_bytes),
            memory_reservation: lower(
                &spec.memory_reservation,
                &self.memory_reservation,
                parse_bytes,
            ),
            shm_size: lower(&spec.shm_size, &self.shm_size, parse_bytes),
            ..spec.clone()
        }
    }
}

fn ceiling(
    what: &str,
    raw: &Option<String>,
    parse: fn(&str) -> Option<u64>,
) -> Result<Ceiling, String> {
    match raw {
        None => Ok(None),
        Some(s) => parse(s)
            .map(|n| Some((s.clone(), n)))
            .ok_or_else(|| format!("max_resources.{what} '{s}' is not a valid value")),
    }
}

fn lower(
    value: &Option<String>,
    cap: &Ceiling,
    parse: fn(&str) -> Option<u64>,
) -> Option<String> {
    match (value, cap) {
        (Some(v), Some((cap_text, cap_n))) => match parse(v) {
            Some(n) if n <= *cap_n => Some(v.clone()),
            _ => Some(cap_text.clone()),
        },
        (v, _) => v.clone(),
    }
}
```

- [ ] **Step B4: Run — passes.** `cargo test -p egret-workflow --lib scripts::docker_resources` → all PASS. (`cargo check -p egret-workflow` also confirms every `RunnerSpec { .. }` literal in the tree already used `..RunnerSpec::defaults(..)`; Task 0 found none that lists every field. If one does, add the six fields there.)

- [ ] **Step B5: fmt + clippy + commit (controller).**

```bash
cargo fmt --all --check
cargo clippy -p egret-workflow --all-targets -- -D warnings
git add crates/egret-workflow/src/scripts/docker_resources.rs crates/egret-workflow/src/scripts/mod.rs
git commit -m "feat(workflow): Docker size parsing and operator ceilings (DockerCaps)"
```

### Part C — parse: move the six knobs to implemented, with their validation

- [ ] **Step C1: Failing tests.** In `scripts/mod.rs`'s test module add (reusing the file's `parse`, `SHELL_COMMANDS`, `json!`):

```rust
    /// Runs `parse` on a shell task whose Docker `taskRunner` is `props` plus
    /// the type, and returns the parsed runner.
    fn docker_runner(props: serde_json::Value) -> Result<RunnerSpec, Vec<ScriptRefusal>> {
        let mut runner = props;
        runner["type"] = json!(DOCKER_RUNNER);
        parse(
            SHELL_COMMANDS,
            &json!({"commands": ["x"], "taskRunner": runner}),
        )
        .map(|t| t.task_runner.expect("a taskRunner was written"))
    }

    #[test]
    fn the_six_resource_knobs_are_read() {
        let r = docker_runner(json!({
            "memory": {
                "memory": "512m", "memorySwap": "1g", "memoryReservation": "256m",
                "memorySwappiness": 10, "oomKillDisable": true
            },
            "shmSize": "128m",
            "killGracePeriod": "PT5S"
        }))
        .expect("accepted");
        assert_eq!(r.memory.as_deref(), Some("512m"));
        assert_eq!(r.memory_swap.as_deref(), Some("1g"));
        assert_eq!(r.memory_reservation.as_deref(), Some("256m"));
        assert_eq!(r.memory_swappiness, Some(10));
        assert!(r.oom_kill_disable);
        assert_eq!(r.shm_size.as_deref(), Some("128m"));
        assert_eq!(r.kill_grace_period, Some(std::time::Duration::from_secs(5)));
    }

    #[test]
    fn the_knobs_default_to_unset() {
        let r = docker_runner(json!({})).expect("accepted");
        assert_eq!(r.memory_swap, None);
        assert_eq!(r.memory_reservation, None);
        assert_eq!(r.memory_swappiness, None);
        assert!(!r.oom_kill_disable);
        assert_eq!(r.shm_size, None);
        assert_eq!(r.kill_grace_period, None);
    }

    #[test]
    fn swappiness_is_zero_to_one_hundred() {
        for ok in [json!(0), json!(100), json!("60")] {
            assert!(
                docker_runner(json!({"memory": {"memorySwappiness": ok}})).is_ok(),
                "{ok}"
            );
        }
        for bad in [json!(101), json!(-1), json!("lots"), json!("1.5")] {
            let errs =
                docker_runner(json!({"memory": {"memorySwappiness": bad}})).expect_err("refused");
            assert_eq!(errs.len(), 1, "{bad}: {errs:?}");
            assert_eq!(errs[0].code, CODE_INVALID);
            assert_eq!(errs[0].path, "taskRunner.memory.memorySwappiness");
        }
    }

    #[test]
    fn memory_swap_requires_memory() {
        let errs = docker_runner(json!({"memory": {"memorySwap": "1g"}})).expect_err("refused");
        assert_eq!(errs.len(), 1, "{errs:?}");
        assert_eq!(errs[0].code, CODE_INVALID);
        assert_eq!(errs[0].path, "taskRunner.memory.memorySwap");
        assert!(errs[0].message.contains("requires"), "{}", errs[0].message);
        assert!(errs[0].message.contains("memory.memory"), "{}", errs[0].message);
    }

    /// Host-OOM safety: with the OOM killer off and no memory limit a task can
    /// take the host down, so `oomKillDisable: true` needs `memory`.
    /// `false` is the default and is harmless alone.
    #[test]
    fn oom_kill_disable_requires_memory() {
        let errs =
            docker_runner(json!({"memory": {"oomKillDisable": true}})).expect_err("refused");
        assert_eq!(errs.len(), 1, "{errs:?}");
        assert_eq!(errs[0].path, "taskRunner.memory.oomKillDisable");
        assert!(errs[0].message.contains("requires"), "{}", errs[0].message);
        assert!(docker_runner(json!({"memory": {"oomKillDisable": false}})).is_ok());
        assert!(
            docker_runner(json!({"memory": {"memory": "1g", "oomKillDisable": true}})).is_ok()
        );
    }

    #[test]
    fn sizes_are_dockers_spelling_and_positive() {
        let with_memory = |sub: serde_json::Value| {
            let mut m = json!({"memory": "1g"});
            for (k, v) in sub.as_object().expect("object") {
                m[k] = v.clone();
            }
            docker_runner(json!({"memory": m}))
        };
        assert!(with_memory(json!({"memorySwap": "-1"})).is_ok(), "-1 is unlimited swap");
        assert!(with_memory(json!({"memoryReservation": "512MB"})).is_ok());
        for (key, bad) in [
            ("memorySwap", "lots"),
            ("memorySwap", "0"),
            ("memoryReservation", "-1"),
            ("memoryReservation", "1x"),
        ] {
            let errs = with_memory(json!({ key: bad })).expect_err("refused");
            assert_eq!(errs.len(), 1, "{key}={bad}: {errs:?}");
            assert_eq!(errs[0].code, CODE_INVALID);
            assert_eq!(errs[0].path, format!("taskRunner.memory.{key}"));
        }
        assert!(docker_runner(json!({"shmSize": "64m"})).is_ok());
        for bad in ["0", "-1", "big", "1 gb"] {
            let errs = docker_runner(json!({"shmSize": bad})).expect_err("refused");
            assert_eq!(errs[0].code, CODE_INVALID, "{bad}");
            assert_eq!(errs[0].path, "taskRunner.shmSize");
        }
    }

    #[test]
    fn kill_grace_period_is_a_non_negative_iso_duration() {
        for (raw, secs) in [("PT0S", 0), ("PT30S", 30), ("PT2M", 120), ("pt1h", 3600)] {
            let r = docker_runner(json!({"killGracePeriod": raw})).expect(raw);
            assert_eq!(
                r.kill_grace_period,
                Some(std::time::Duration::from_secs(secs)),
                "{raw}"
            );
        }
        for bad in ["-PT5S", "5", "soon", "PT"] {
            let errs = docker_runner(json!({"killGracePeriod": bad})).expect_err("refused");
            assert_eq!(errs.len(), 1, "{bad}: {errs:?}");
            assert_eq!(errs[0].code, CODE_INVALID, "{bad}");
            assert_eq!(errs[0].path, "taskRunner.killGracePeriod");
        }
        assert!(docker_runner(json!({"killGracePeriod": "-PT5S"}))
            .expect_err("refused")[0]
            .message
            .contains("negative"));
    }
```

- [ ] **Step C2: Run — fails.** `cargo test -p egret-workflow --lib scripts::` → the new tests FAIL (the keys are still refused as `(roadmap package #17)`).

- [ ] **Step C3: Implement.**
  - Lists (:225-259):

```rust
/// Docker runner: implemented properties (Task 1; package #17a added
/// `killGracePeriod` and `shmSize`).
pub const DOCKER_IMPLEMENTED: &[&str] = &[
    "cpu",
    "delete",
    "killGracePeriod",
    "memory",
    "pullPolicy",
    "shmSize",
    "type",
];
/// Docker runner: accepted by the artifact, refused by egret. Each is refused by
/// kept-design (`DOCKER_SECURITY_REFUSED` -> roadmap section 3.1,
/// `DOCKER_DESIGN_REFUSED` -> section 3.2) except the schema-hidden `image`
/// Kestra still accepts and the base-`Task` `version`.
pub const DOCKER_REFUSED: &[&str] = &[
    "config",
    "credentials",
    "deviceRequests",
    "entryPoint",
    "extraHosts",
    "fileHandlingStrategy",
    "host",
    "image",
    "networkMode",
    "portBindings",
    "privileged",
    "resume",
    "user",
    "version",
    "volumes",
    "wait",
];
/// Docker `cpu`: a closed object with one property, implemented.
pub const DOCKER_CPU_IMPLEMENTED: &[&str] = &["cpus"];
/// Docker `memory`: five of the six sub-properties are implemented
/// (package #17a); `kernelMemory` is refused as unsupported.
pub const DOCKER_MEMORY_IMPLEMENTED: &[&str] = &[
    "memory",
    "memoryReservation",
    "memorySwap",
    "memorySwappiness",
    "oomKillDisable",
];
pub const DOCKER_MEMORY_REFUSED: &[&str] = &["kernelMemory"];
```

  - `closed_object`'s refused branch keeps its current generic message for now (Task 2 rewrites it); `cpu` still passes `&[]`.
  - Add helpers after `closed_object`:

```rust
/// A Docker size at `path` (`512m`, `2g`, ...), positive; `allow_unlimited`
/// also accepts `-1` (`memorySwap`'s unlimited swap).
fn check_size(
    raw: String,
    path: &str,
    allow_unlimited: bool,
    errs: &mut Vec<ScriptRefusal>,
) -> Option<String> {
    let ok = (allow_unlimited && raw.trim() == "-1")
        || docker_resources::parse_bytes(&raw).is_some_and(|n| n > 0);
    if ok {
        return Some(raw);
    }
    errs.push(refusal(
        CODE_INVALID,
        path,
        format!(
            "'{path}' must be a positive Docker size such as 512m or 2g (units b, k, m, g, t){}, \
             got '{raw}'",
            if allow_unlimited { " or -1" } else { "" }
        ),
    ));
    None
}

fn take_size(
    members: &mut BTreeMap<String, String>,
    key: &str,
    allow_unlimited: bool,
    parent: &str,
    errs: &mut Vec<ScriptRefusal>,
) -> Option<String> {
    let raw = members.remove(key)?;
    check_size(raw, &format!("{parent}.{key}"), allow_unlimited, errs)
}
```

  - Replace the `"memory"` arm of `parse_runner` and add the two new arms (the `other => unreachable!` arm stays last):

```rust
            "memory" => {
                if let Some(mut m) = closed_object(
                    value,
                    &path,
                    DOCKER_MEMORY_IMPLEMENTED,
                    DOCKER_MEMORY_REFUSED,
                    errs,
                ) {
                    spec.memory = m.remove("memory");
                    spec.memory_swap = take_size(&mut m, "memorySwap", true, &path, errs);
                    spec.memory_reservation =
                        take_size(&mut m, "memoryReservation", false, &path, errs);
                    if let Some(raw) = m.remove("memorySwappiness") {
                        match raw.trim().parse::<u8>() {
                            Ok(n) if n <= 100 => spec.memory_swappiness = Some(n),
                            _ => errs.push(refusal(
                                CODE_INVALID,
                                format!("{path}.memorySwappiness"),
                                format!(
                                    "'{path}.memorySwappiness' must be a whole number from 0 to \
                                     100, got '{raw}'"
                                ),
                            )),
                        }
                    }
                    match m.remove("oomKillDisable").as_deref() {
                        Some("true") => spec.oom_kill_disable = true,
                        Some("false") | None => {}
                        Some(other) => errs.push(refusal(
                            CODE_INVALID,
                            format!("{path}.oomKillDisable"),
                            format!(
                                "'{path}.oomKillDisable' must be true or false, got '{other}'"
                            ),
                        )),
                    }
                }
            }
            "shmSize" => {
                spec.shm_size =
                    scalar(value, &path, errs).and_then(|raw| check_size(raw, &path, false, errs))
            }
            "killGracePeriod" => {
                if let Some(raw) = scalar(value, &path, errs) {
                    if raw.trim_start().starts_with('-') {
                        errs.push(refusal(
                            CODE_INVALID,
                            path.clone(),
                            format!("'{path}' must not be negative, got '{raw}'"),
                        ));
                    } else if let Some(d) = crate::executor::retry::parse_duration(&raw) {
                        spec.kill_grace_period = Some(d);
                    } else {
                        errs.push(refusal(
                            CODE_INVALID,
                            path.clone(),
                            format!(
                                "'{path}' must be an ISO-8601 duration such as PT30S or PT2M, \
                                 got '{raw}'"
                            ),
                        ));
                    }
                }
            }
```

  - After the `for (key, value) in map` loop and **before** `(errs.len() == before).then_some(spec)`, add the "requires memory" rules (Docker only):

```rust
    if kind == RunnerKind::Docker && spec.memory.is_none() {
        // `docker create --memory-swap` is meaningless without `--memory`, and
        // `--oom-kill-disable` without it lets a task take the host down.
        if spec.memory_swap.is_some() {
            errs.push(refusal(
                CODE_INVALID,
                "taskRunner.memory.memorySwap",
                "'taskRunner.memory.memorySwap' requires 'taskRunner.memory.memory' to be set",
            ));
        }
        if spec.oom_kill_disable {
            errs.push(refusal(
                CODE_INVALID,
                "taskRunner.memory.oomKillDisable",
                "'taskRunner.memory.oomKillDisable: true' requires \
                 'taskRunner.memory.memory' to be set, or the task can exhaust the host's memory",
            ));
        }
    }
```

  - `tests/scripts_gate.rs`, `the_docker_runner_matches_the_fixture` (:~341). The fixture is NOT edited; the moves are applied in test code. Replace from `let e = expected();` through the `cpu_properties` assertion with:

```rust
    let e = expected();
    let d = &e["task_runners"][scripts::DOCKER_RUNNER];
    // Package #17a moved these out of the fixture's `refused_in_w5a` (the
    // fixture records what W5a refused; the moves are applied here, as
    // `outputDirectory`/`namespaceFiles`/`runner` were).
    let moved: BTreeSet<String> = owned(&["killGracePeriod", "shmSize"]);
    let moved_memory: BTreeSet<String> = owned(&[
        "memoryReservation",
        "memorySwap",
        "memorySwappiness",
        "oomKillDisable",
    ]);
    let fixture_refused = set(&d["refused_in_w5a"]);
    let still_refused: BTreeSet<String> = fixture_refused.difference(&moved).cloned().collect();
    let implemented: BTreeSet<String> = set(&d["implemented_in_w5a"])
        .union(&moved)
        .cloned()
        .collect();
    assert_eq!(implemented, owned(scripts::DOCKER_IMPLEMENTED));
    assert_eq!(still_refused, owned(scripts::DOCKER_REFUSED));
    let union: BTreeSet<String> = owned(scripts::DOCKER_IMPLEMENTED)
        .union(&owned(scripts::DOCKER_REFUSED))
        .cloned()
        .collect();
    assert_eq!(union, set(&d["accepted_properties"]));
    let memory_implemented: BTreeSet<String> = set(&d["memory_properties"]["implemented_in_w5a"])
        .union(&moved_memory)
        .cloned()
        .collect();
    let memory_refused: BTreeSet<String> = set(&d["memory_properties"]["refused_in_w5a"])
        .difference(&moved_memory)
        .cloned()
        .collect();
    assert_eq!(memory_implemented, owned(scripts::DOCKER_MEMORY_IMPLEMENTED));
    assert_eq!(memory_refused, owned(scripts::DOCKER_MEMORY_REFUSED));
    assert_eq!(
        set(&d["cpu_properties"]["implemented_in_w5a"]),
        owned(scripts::DOCKER_CPU_IMPLEMENTED)
    );
```

  and change the two refusal loops to iterate the still-refused sets: `for prop in set(&d["refused_in_w5a"])` → `for prop in &still_refused` (use `prop.clone()` where the old code cloned), and `for sub in set(&d["memory_properties"]["refused_in_w5a"])` → `for sub in &memory_refused`. (`owned(&[..])` takes `&[&str]` like the existing helper; `set`'s return and the loops keep their assertions unchanged.)

- [ ] **Step C4: Run — passes.** `cargo test -p egret-workflow --lib scripts::` → PASS. (Do NOT run `spec::schema` — census moves in Task 3.) Then the scripts_gate partition: `DATABASE_URL=postgres://egret:egret@localhost:55434/egret cargo test -p egret-workflow --test scripts_gate the_docker_runner_matches_the_fixture` → PASS.

- [ ] **Step C5: Scoped bar + fmt + clippy + commit (controller).**

```bash
DATABASE_URL=postgres://egret:egret@localhost:55434/egret cargo test -p egret-workflow --test worker --test routes --test execution_timestamps --test scripts_gate --test publish
cargo fmt --all --check
cargo clippy -p egret-workflow --all-targets -- -D warnings
git add crates/egret-workflow/src/scripts/mod.rs crates/egret-workflow/tests/scripts_gate.rs
git commit -m "feat(workflow): honour the Docker memorySwap/memoryReservation/memorySwappiness/oomKillDisable/shmSize/killGracePeriod properties"
```

### Part D — flags in `docker create`, the cap on the create path, the schema

- [ ] **Step D1: Failing tests.** In `commands.rs`'s test module, next to `create_args_carry_the_docker_runner_properties`:

```rust
    /// **The six resource knobs reach `docker create`** (package #17a), each as
    /// its own flag, and a default spec carries none of them.
    #[test]
    fn create_args_carry_the_resource_knobs() {
        let task = leased(1_700_000_000);
        let cmds = TaskCommands {
            container_image: "alpine:3.20".into(),
            commands: vec!["echo hi".into()],
            ..TaskCommands::default()
        };
        let pair = |args: &[String], flag: &str| -> Option<String> {
            args.iter()
                .position(|a| a == flag)
                .map(|i| args[i + 1].clone())
        };

        let d = create_args(
            &task,
            &cmds,
            &RunnerSpec::defaults(crate::scripts::RunnerKind::Docker),
            "n",
        );
        for flag in [
            "--memory-swap",
            "--memory-reservation",
            "--memory-swappiness",
            "--oom-kill-disable",
            "--shm-size",
        ] {
            assert!(!d.iter().any(|a| a == flag), "{flag} is absent by default: {d:?}");
        }

        let spec = RunnerSpec {
            memory: Some("512m".into()),
            memory_swap: Some("1g".into()),
            memory_reservation: Some("256m".into()),
            memory_swappiness: Some(0),
            oom_kill_disable: true,
            shm_size: Some("128m".into()),
            ..RunnerSpec::defaults(crate::scripts::RunnerKind::Docker)
        };
        let a = create_args(&task, &cmds, &spec, "n");
        assert_eq!(pair(&a, "--memory").as_deref(), Some("512m"));
        assert_eq!(pair(&a, "--memory-swap").as_deref(), Some("1g"));
        assert_eq!(pair(&a, "--memory-reservation").as_deref(), Some("256m"));
        assert_eq!(pair(&a, "--memory-swappiness").as_deref(), Some("0"));
        assert_eq!(pair(&a, "--shm-size").as_deref(), Some("128m"));
        assert!(a.iter().any(|x| x == "--oom-kill-disable"), "{a:?}");
        // Still a flag-shaped image can never be a flag: the flags end at `--`.
        let at = a.iter().position(|x| x == "alpine:3.20").expect("the image");
        assert_eq!(a[at - 1], "--", "{a:?}");
        assert!(a[..at - 1].iter().position(|x| x == "--").is_none(), "{a:?}");
    }

    /// **The operator's ceilings apply to what `docker create` is given**: the
    /// runner clamps the author's spec (package #17a). A runner with no caps
    /// passes the author's values through.
    #[test]
    fn the_runner_clamps_the_authors_values_to_its_ceilings() {
        let task = leased(1_700_000_000);
        let cmds = TaskCommands {
            container_image: "alpine:3.20".into(),
            commands: vec!["echo hi".into()],
            ..TaskCommands::default()
        };
        let pair = |args: &[String], flag: &str| -> Option<String> {
            args.iter()
                .position(|a| a == flag)
                .map(|i| args[i + 1].clone())
        };
        let author = RunnerSpec {
            cpu: Some("8".into()),
            memory: Some("16g".into()),
            memory_swap: Some("-1".into()),
            memory_reservation: Some("4g".into()),
            shm_size: Some("1g".into()),
            ..RunnerSpec::defaults(crate::scripts::RunnerKind::Docker)
        };
        let cfg = egret_config::DockerMaxResources {
            cpus: Some("2".into()),
            memory: Some("2g".into()),
            memory_swap: Some("3g".into()),
            memory_reservation: Some("1g".into()),
            shm_size: Some("256m".into()),
        };
        let capped = DockerRunner::new()
            .with_caps(crate::scripts::docker_resources::DockerCaps::from_config(&cfg).expect("caps"));

        let a = capped.create_argv(&task, &cmds, &author, "n", None);
        assert_eq!(pair(&a, "--cpus").as_deref(), Some("2"));
        assert_eq!(pair(&a, "--memory").as_deref(), Some("2g"));
        assert_eq!(pair(&a, "--memory-swap").as_deref(), Some("3g"));
        assert_eq!(pair(&a, "--memory-reservation").as_deref(), Some("1g"));
        assert_eq!(pair(&a, "--shm-size").as_deref(), Some("256m"));

        let open = DockerRunner::new().create_argv(&task, &cmds, &author, "n", None);
        assert_eq!(pair(&open, "--cpus").as_deref(), Some("8"));
        assert_eq!(pair(&open, "--memory").as_deref(), Some("16g"));
        assert_eq!(pair(&open, "--memory-swap").as_deref(), Some("-1"));
    }
```

In `runtime.rs`'s tests, next to `served_for_docker_is_what_handlers_for_registers`:

```rust
    /// A malformed `workflow.docker.max_resources` stops the Docker runner at
    /// start with the key and the value, instead of failing every task.
    #[tokio::test]
    async fn a_malformed_docker_ceiling_refuses_to_start_the_docker_runner() {
        let mut cfg = cfg(egret_config::ContainerRunner::Docker);
        cfg.docker.max_resources.memory = Some("lots".into());
        let err = handlers_for(&cfg, unconnected_pool(), Arc::new(NoSecrets), Arc::new(NoQuery))
            .await
            .map(|_| ())
            .expect_err("a malformed ceiling");
        let text = err.to_string();
        assert!(text.contains("workflow.docker.max_resources"), "{text}");
        assert!(text.contains("lots"), "{text}");
    }
```

- [ ] **Step D2: Run — fails.** `cargo test -p egret-workflow --lib create_args_carry_the_resource_knobs the_runner_clamps a_malformed_docker_ceiling` (run each filter with its own `cargo test … <name>` if the CLI rejects several filters) → compile errors (`with_caps`, `create_argv` missing) / assertion failures. That is the red.

- [ ] **Step D3: Implement.**
  - `commands.rs`, `create_args_with`: after the `--memory` block add (before `for (k, v) in labels(task)`):

```rust
    if let Some(swap) = &spec.memory_swap {
        create.push("--memory-swap".into());
        create.push(swap.clone());
    }
    if let Some(reservation) = &spec.memory_reservation {
        create.push("--memory-reservation".into());
        create.push(reservation.clone());
    }
    if let Some(swappiness) = spec.memory_swappiness {
        create.push("--memory-swappiness".into());
        create.push(swappiness.to_string());
    }
    if spec.oom_kill_disable {
        create.push("--oom-kill-disable".into());
    }
    if let Some(shm) = &spec.shm_size {
        create.push("--shm-size".into());
        create.push(shm.clone());
    }
```

  Update the doc comment above `create_args` (the `cpu.cpus → --cpus` bullet) to add: `memory.{memorySwap,memoryReservation,memorySwappiness,oomKillDisable}` → `--memory-swap` / `--memory-reservation` / `--memory-swappiness` / `--oom-kill-disable`, `shmSize` → `--shm-size`, all as written (the operator ceilings are applied before, by [`DockerRunner::create_argv`]).
  - `DockerRunner`: add the field `caps: crate::scripts::docker_resources::DockerCaps,` (doc: "The operator's ceilings, applied to every spec before `docker create`; `Default` bounds nothing.") initialised `caps: Default::default(),` in `new()` (and in `with_binary` if it builds the struct separately — it must, grep the other constructor), then:

```rust
    /// The same runner, clamping every task's resource values to `caps`
    /// (`workflow.docker.max_resources`, package #17a). The default bounds nothing.
    pub fn with_caps(mut self, caps: crate::scripts::docker_resources::DockerCaps) -> Self {
        self.caps = caps;
        self
    }

    /// `docker create`'s argv for `spec` **after** the operator's ceilings.
    pub(crate) fn create_argv(
        &self,
        task: &TaskInput,
        commands: &TaskCommands,
        spec: &RunnerSpec,
        name: &str,
        env_file: Option<&std::path::Path>,
    ) -> Vec<String> {
        create_args_with(task, commands, &self.caps.clamp(spec), name, env_file)
    }
```

  - In `create_and_run` replace the `create_args_with(task, commands, spec, name, env_file.as_ref().map(SecretEnvFile::path))` call with `self.create_argv(task, commands, spec, name, env_file.as_ref().map(SecretEnvFile::path))`.
  - Update the module doc (`commands.rs` :~112-115): replace "No registry credentials, no `shmSize`, `deviceRequests`, `privileged`, `networkMode`, volumes. W5a Task 5 implements `pullPolicy`, `cpu.cpus`, `memory.memory` and `delete`" with: "**Only the resource knobs, never the daemon's reach.** `pullPolicy`, `cpu.cpus`, `memory.{memory,memorySwap,memoryReservation,memorySwappiness,oomKillDisable}`, `shmSize`, `killGracePeriod` and `delete` are implemented (see [`create_args_with`]), under the operator's `workflow.docker.max_resources`; every other Kestra `Docker` property is refused at save by `scripts::parse`, never ignored, each with its reason in the roadmap §3."
  - `runtime.rs`, Docker arm of `handlers_for`: build the caps before the runner and pass them:

```rust
            egret_config::ContainerRunner::Docker => {
                let caps = crate::scripts::docker_resources::DockerCaps::from_config(
                    &cfg.docker.max_resources,
                )
                .map_err(|e| {
                    egret_core::Error::Internal(anyhow::anyhow!("workflow.docker.{e}"))
                })?;
                let mut r = DockerRunner::new()
                    .with_logs(LogRepo::new(pool.clone()))
                    .with_kept_retention(kept_retention)
                    .with_caps(caps);
```

  (the rest of the arm is unchanged.)
  - `spec/schema/egret-task-schemas.json`: in the Docker `oneOf` member, replace the `"memory"` property and add `shmSize` / `killGracePeriod` (keep the file's one-line style):

```json
      "memory": {
       "type": "object",
       "title": "Limits the memory usage.",
       "properties": {
        "memory": {"type": "string", "title": "The hard memory limit, e.g. 512m or 2g."},
        "memorySwap": {"type": "string", "title": "Memory plus swap, e.g. 1g, or -1 for unlimited swap. Needs memory."},
        "memoryReservation": {"type": "string", "title": "The soft memory limit, e.g. 256m."},
        "memorySwappiness": {"type": ["integer", "string"], "title": "How eagerly the kernel swaps the container's pages, 0 to 100."},
        "oomKillDisable": {"type": "boolean", "title": "Keep the kernel's OOM killer off for this container. Needs memory."}
       },
       "additionalProperties": false
      },
      "shmSize": {"type": "string", "title": "Size of /dev/shm, e.g. 128m. The operator may cap it."},
      "killGracePeriod": {"type": "string", "format": "duration", "default": "PT0S", "title": "How long a killed task's container gets to stop (SIGTERM) before it is killed, e.g. PT30S."}
```

- [ ] **Step D4: Run — passes.** `cargo test -p egret-workflow --lib` for the three new tests and `scripts::` → PASS. Then `DATABASE_URL=postgres://egret:egret@localhost:55434/egret cargo test -p egret-workflow --test flow_schema` (the served schema changed; if Task 0 found a test cross-checking `egret-task-schemas.json`, run that binary too) → PASS.

- [ ] **Step D5: Live flag check (if a daemon is up).** Re-run Task 0's `docker create … && docker inspect …` probe with the exact flags the runner now emits and confirm the same inspect line; this is the proof the flag spellings are the daemon's, not just the test's. Record the result; skip with a note if no daemon.

- [ ] **Step D6: fmt + clippy + commit (controller).**

```bash
cargo fmt --all --check
cargo clippy -p egret-workflow --all-targets -- -D warnings
git add crates/egret-workflow/src/worker/commands.rs crates/egret-workflow/src/runtime.rs crates/egret-workflow/src/spec/schema/egret-task-schemas.json
git commit -m "feat(workflow): Docker resource flags on docker create, clamped to workflow.docker.max_resources"
```

### Part E — `killGracePeriod` reaches the kill path

- [ ] **Step E1: Failing test.** In `worker/handlers/script.rs`'s tests, directly after `cancel_asks_the_configured_runner_to_stop_the_attempt`:

```rust
    /// **`taskRunner.killGracePeriod` is the grace the runner is asked to stop
    /// with** (package #17a): `docker stop --time <grace>` before the removal.
    /// A task that sets none keeps W5a's grace 0 (the test above).
    #[tokio::test]
    async fn cancel_passes_the_kill_grace_period_to_the_runner() {
        let spy = Spy::ok(CommandsResult::default());
        let task = TaskInput {
            run_id: uuid::Uuid::from_u128(9),
            ..input(
                scripts::ALIAS_CONTAINER,
                serde_json::json!({
                    "image": "alpine:3.20",
                    "commands": ["echo one"],
                    "taskRunner": {
                        "type": scripts::DOCKER_RUNNER,
                        "killGracePeriod": "PT7S"
                    }
                }),
            )
        };
        open(spy.clone())
            .cancel(&task)
            .await
            .expect("a container can be stopped");
        assert_eq!(
            spy.cancel_graces.lock().unwrap().as_slice(),
            [std::time::Duration::from_secs(7)]
        );
    }
```

(Use whatever the neighbouring tests use to build the `TaskInput`; the `alias_spec()` fixture is `{"image", "commands"}` — the extra `taskRunner` key is the only difference.)

- [ ] **Step E2: Run — fails.** `cargo test -p egret-workflow --lib cancel_passes_the_kill_grace_period_to_the_runner` → FAIL (`[0s]`, not `[7s]`).

- [ ] **Step E3: Implement.** In `Script::cancel`, replace the runner call:

```rust
        // `killGracePeriod` is the author's: the container gets that long to
        // stop (`docker stop --time`) before it is killed. Unset is Kestra's
        // default `PT0S`. `release` (after the outcome committed) keeps grace 0.
        let grace = spec.kill_grace_period.unwrap_or(std::time::Duration::ZERO);
        self.rt.runner.cancel(task, grace, &spec).await
```

and update the `cancel` doc on `DockerRunner` (`commands.rs`, "A grace period is deliberately not offered.") to: "The grace is the task's `taskRunner.killGracePeriod` (package #17a), `0` when unset, which is W5a's path exactly."

- [ ] **Step E4: Run — passes.** `cargo test -p egret-workflow --lib` for that test plus `cancel_asks_the_configured_runner_to_stop_the_attempt` → both PASS (the default-grace-zero assertion is the control).

- [ ] **Step E5: Scoped bar + fmt + clippy + commit (controller).**

```bash
DATABASE_URL=postgres://egret:egret@localhost:55434/egret cargo test -p egret-workflow --test worker --test routes --test execution_timestamps --test scripts_gate --test publish
cargo fmt --all --check
cargo clippy -p egret-workflow --all-targets -- -D warnings
git add crates/egret-workflow/src/worker/handlers/script.rs crates/egret-workflow/src/worker/commands.rs
git commit -m "feat(workflow): killGracePeriod gives a killed Docker task a docker stop grace"
```

---

## Task 2: Kept-design refusal taxonomy + roadmap §3

**Files:**
- Modify: `crates/egret-workflow/src/scripts/mod.rs`, `crates/egret-workflow/tests/scripts_gate.rs`, `docs/en/plans/2026-10-18-workflow-kestra-parity-roadmap.md`
- Test: `src/scripts/mod.rs` (`#[cfg(test)]`) + `tests/scripts_gate.rs`

**Interfaces:**
- Produces: every still-refused Docker runner property refused with a message that names its class — security → `(roadmap §3.1)`, execution model → `(roadmap §3.2)`, `kernelMemory` → "removed in current Docker", `image`/`version` unchanged; code `CODE_RUNNER_PROPERTY_NOT_IMPLEMENTED` throughout. Roadmap §3.1/§3.2 list each with its reason.

- [ ] **Step 1: Failing tests.** In `scripts/mod.rs`'s tests:

```rust
    /// Package #17a: the 16 refused Docker keys split into exactly the
    /// security table, the design table and the two legacy keys -- a key added
    /// to `DOCKER_REFUSED` without a reason (roadmap rule: no refusal is
    /// permanent unless section 3 says why) fails here.
    #[test]
    fn every_refused_docker_property_has_exactly_one_reason() {
        let security: Vec<&str> = DOCKER_SECURITY_REFUSED.iter().map(|(k, _)| *k).collect();
        let design: Vec<&str> = DOCKER_DESIGN_REFUSED.iter().map(|(k, _)| *k).collect();
        for key in DOCKER_REFUSED {
            let n = [
                security.contains(key),
                design.contains(key),
                DOCKER_LEGACY_REFUSED.contains(key),
            ]
            .iter()
            .filter(|b| **b)
            .count();
            assert_eq!(n, 1, "'{key}' needs exactly one class");
        }
        let classed = security.len() + design.len() + DOCKER_LEGACY_REFUSED.len();
        assert_eq!(classed, DOCKER_REFUSED.len(), "a table names a key DOCKER_REFUSED lacks");
    }

    #[test]
    fn a_security_refusal_stays_refused_and_cites_roadmap_3_1() {
        for key in [
            "privileged", "host", "networkMode", "extraHosts", "deviceRequests", "volumes",
            "portBindings", "config", "credentials", "user",
        ] {
            let errs = docker_runner(json!({ key: "x" })).expect_err("refused");
            assert_eq!(errs.len(), 1, "{key}: {errs:?}");
            assert_eq!(errs[0].code, CODE_RUNNER_PROPERTY_NOT_IMPLEMENTED, "{key}");
            assert_eq!(errs[0].path, format!("taskRunner.{key}"));
            assert!(errs[0].message.contains("stays refused"), "{key}: {}", errs[0].message);
            assert!(errs[0].message.contains("(roadmap \u{a7}3.1)"), "{key}: {}", errs[0].message);
            assert!(
                !errs[0].message.contains("roadmap package #17"),
                "the placeholder is gone: {}",
                errs[0].message
            );
        }
    }

    #[test]
    fn an_execution_model_refusal_cites_roadmap_3_2() {
        for key in ["entryPoint", "fileHandlingStrategy", "wait", "resume"] {
            let errs = docker_runner(json!({ key: "x" })).expect_err("refused");
            assert_eq!(errs.len(), 1, "{key}: {errs:?}");
            assert_eq!(errs[0].code, CODE_RUNNER_PROPERTY_NOT_IMPLEMENTED, "{key}");
            assert!(errs[0].message.contains("stays refused"), "{key}: {}", errs[0].message);
            assert!(errs[0].message.contains("(roadmap \u{a7}3.2)"), "{key}: {}", errs[0].message);
        }
        let errs = docker_runner(json!({"entryPoint": ["/bin/sh"]})).expect_err("refused");
        assert!(
            errs[0].message.contains("entrypoint"),
            "it says what egret spends it on: {}",
            errs[0].message
        );
    }

    /// `kernelMemory` is a Docker limitation, not an egret choice, so it cites
    /// neither section of the roadmap.
    #[test]
    fn kernel_memory_is_refused_as_removed_in_docker() {
        let errs = docker_runner(json!({"memory": {"kernelMemory": "64m"}})).expect_err("refused");
        assert_eq!(errs.len(), 1, "{errs:?}");
        assert_eq!(errs[0].code, CODE_RUNNER_PROPERTY_NOT_IMPLEMENTED);
        assert_eq!(errs[0].path, "taskRunner.memory.kernelMemory");
        assert_eq!(
            errs[0].message,
            "'taskRunner.memory.kernelMemory' is removed in current Docker and cannot be honoured"
        );
    }

    /// `image` (schema-hidden legacy) and `version` (base-`Task`) keep their
    /// existing refusal exactly (spec 3.3).
    #[test]
    fn image_and_version_keep_their_existing_docker_refusal() {
        for key in ["image", "version"] {
            let errs = docker_runner(json!({ key: "x" })).expect_err("refused");
            assert_eq!(
                errs[0].message,
                format!(
                    "task runner property '{key}' on {DOCKER_RUNNER} is accepted by Kestra but is \
                     not implemented by egret (roadmap package #17)"
                )
            );
        }
    }
```

and **edit** the existing `a_refused_runner_property_names_roadmap_package_17`: delete its two Docker cases (`volumes`, `memory.kernelMemory` — their wording is now asserted above) and change its doc comment to "the Kubernetes runner's closed set and `resources` say `(roadmap package #17)` (package 17b lifts them); the Docker runner's refusals are classified, see `a_security_refusal_stays_refused_and_cites_roadmap_3_1`". The four Kubernetes cases stay verbatim.

In `tests/scripts_gate.rs`, inside `the_docker_runner_matches_the_fixture`'s `for prop in &still_refused` loop, after the `path` assertion add:

```rust
        assert!(
            errs[0].message.contains("(roadmap \u{a7}3.1)")
                || errs[0].message.contains("(roadmap \u{a7}3.2)")
                || errs[0].message.contains("(roadmap package #17)"),
            "{prop} names where its refusal is recorded: {}",
            errs[0].message
        );
```

- [ ] **Step 2: Run — fails.** `cargo test -p egret-workflow --lib scripts::` → the new tests FAIL (`DOCKER_SECURITY_REFUSED` etc. do not exist; messages still say `#17`).

- [ ] **Step 3: Implement.** In `scripts/mod.rs`, after `DOCKER_MEMORY_REFUSED`:

```rust
/// Docker runner properties egret refuses **for security**, each with its reason
/// (roadmap section 3.1). They stay refused: the roadmap rule is that no
/// refusal is permanent unless section 3 says why, and these are listed there.
pub const DOCKER_SECURITY_REFUSED: &[(&str, &str)] = &[
    ("config", "registry credentials and daemon configuration are the operator's, not the author's"),
    ("credentials", "registry credentials are the operator's, not the author's"),
    ("deviceRequests", "it passes host devices and GPUs through to the task"),
    ("extraHosts", "it can alias internal names (SSRF, host.docker.internal)"),
    ("host", "it would repoint the worker at another Docker daemon"),
    ("networkMode", "host and container: modes break network isolation"),
    ("portBindings", "it publishes host ports, which a batch task has no use for"),
    ("privileged", "it would give the task full control of the host"),
    ("user", "it can run the task as any uid, root included; egret controls the identity a task runs as"),
    ("volumes", "a host bind mount is full access to the host filesystem"),
];
/// Docker runner properties egret refuses because egret's **execution model**
/// has no seam for them (roadmap section 3.2).
pub const DOCKER_DESIGN_REFUSED: &[(&str, &str)] = &[
    ("entryPoint", "egret spends the container entrypoint on the script interpreter"),
    ("fileHandlingStrategy", "egret stages files with `docker cp`, never a bind mount or a named volume"),
    ("resume", "egret always re-attaches to the attempt's container by name"),
    ("wait", "an egret run always attaches to the container and collects its outputs"),
];
/// Refused as before, wording unchanged: `image` is the schema-hidden legacy
/// alias, `version` the base-`Task` property.
pub const DOCKER_LEGACY_REFUSED: &[&str] = &["image", "version"];

/// What follows `task runner property '<key>' on <type> ` for a refused Docker
/// property: its class and, for a kept-design refusal, the roadmap section.
fn docker_refusal_why(key: &str) -> String {
    if let Some((_, reason)) = DOCKER_SECURITY_REFUSED.iter().find(|(k, _)| *k == key) {
        return format!("is refused by egret and stays refused: {reason} (roadmap \u{a7}3.1)");
    }
    if let Some((_, reason)) = DOCKER_DESIGN_REFUSED.iter().find(|(k, _)| *k == key) {
        return format!("is refused by egret and stays refused: {reason} (roadmap \u{a7}3.2)");
    }
    "is accepted by Kestra but is not implemented by egret (roadmap package #17)".to_string()
}
```

  In `parse_runner`, make `why` a `String` and use the function:

```rust
            let (code, why) = match kind {
                RunnerKind::Docker if DOCKER_REFUSED.contains(&key) => (
                    CODE_RUNNER_PROPERTY_NOT_IMPLEMENTED,
                    docker_refusal_why(key),
                ),
                RunnerKind::Docker => (
                    CODE_RUNNER_PROPERTY_UNKNOWN,
                    "is unknown: neither Kestra nor egret accepts it".to_string(),
                ),
                RunnerKind::Kubernetes => (
                    CODE_RUNNER_PROPERTY_NOT_IMPLEMENTED,
                    "is not implemented by egret (roadmap package #17); the Kubernetes runner accepts only \
                     pullPolicy, resources and delete"
                        .to_string(),
                ),
            };
```

  (keep the existing message text of the Kubernetes arm exactly as it is on the tree — only `.to_string()` is added.) Then give `closed_object` a reasoned refused list so `kernelMemory` says why: change its `refused: &[&str]` parameter to `refused: &[(&str, &str)]` (key, the text after `'{sub}' `), the refused branch to

```rust
        } else if let Some((_, why)) = refused.iter().find(|(k, _)| *k == key.as_str()) {
            errs.push(refusal(
                CODE_RUNNER_PROPERTY_NOT_IMPLEMENTED,
                sub.clone(),
                format!("'{sub}' {why}"),
            ));
        }
```

  the `cpu` call passes `&[]` (unchanged), and the `memory` call passes `&[("kernelMemory", "is removed in current Docker and cannot be honoured")]` — keep `DOCKER_MEMORY_REFUSED` (`&["kernelMemory"]`) as the name list `scripts_gate` reads, and add beside it `const DOCKER_MEMORY_REFUSED_WHY: &[(&str, &str)] = &[("kernelMemory", "is removed in current Docker and cannot be honoured")];` passed to `closed_object` (add a unit test line asserting both name lists agree: `DOCKER_MEMORY_REFUSED.iter().eq(DOCKER_MEMORY_REFUSED_WHY.iter().map(|(k, _)| k))`).

- [ ] **Step 4: Roadmap §3 update.** In `docs/en/plans/2026-10-18-workflow-kestra-parity-roadmap.md` append to **§3.1** (after the `Runners:` bullet) and to **§3.2** (after the last bullet of that list):

```markdown
- **Docker runner properties (decided in #17a, 2026-12-01).** `taskRunner` on the Docker runner honours only the resource knobs (`cpu`, `memory.*` except `kernelMemory`, `shmSize`, `killGracePeriod`, `delete`, `pullPolicy`), each bounded by the operator's `workflow.docker.max_resources`. These stay refused because they hand the author the host: `privileged` (full host takeover), `host` (another Docker daemon), `networkMode` (`host`/`container:` break network isolation), `extraHosts` (aliases internal names, SSRF), `deviceRequests` (host device and GPU passthrough), `volumes` (a host bind mount is the host filesystem; Kestra itself gates it off by default), `portBindings` (host ports, no use for a batch task), `config`/`credentials` (registry secrets and daemon config belong to the operator), `user` (any uid, root included; egret controls the identity a task runs as). The Docker runner is development and test only (the chart refuses it in production), so none of this is deferred: it is the design.
```

```markdown
- **Docker runner properties with no seam (decided in #17a, 2026-12-01).** `entryPoint` (egret spends `--entrypoint` on the interpreter head; honouring it needs an argv rework, user ruling 2026-12-01: keep refused), `fileHandlingStrategy` (egret stages files with `docker cp`, never a bind mount or volume, and `MOUNT` would bind a worker directory egret has no concept of), `wait: false` (a run always attaches and collects outputs, so a detached run has no output path) and `resume: false` (egret always re-attaches by `(run, attempt)` name, the lease-takeover design). `kernelMemory` is refused for a different reason: current Docker removed `--kernel-memory`, so it is a Docker limitation, not an egret choice, and is not a §3 entry.
```

  Also edit the §2 row for #17 (:90) only if it still says the Docker options are "refused today" as a package to do: change "The Docker options and targetOS that are refused today" to note "Docker options: done in #17a (resource knobs honoured, the rest kept by design, §3.1/§3.2)". Leave the rest of the row as 17b–17e own it.

- [ ] **Step 5: Run — passes.** `cargo test -p egret-workflow --lib scripts::` → PASS (do NOT run `spec::schema`). `DATABASE_URL=postgres://egret:egret@localhost:55434/egret cargo test -p egret-workflow --test scripts_gate` → PASS.

- [ ] **Step 6: Scoped bar + fmt + clippy + commit (controller).**

```bash
DATABASE_URL=postgres://egret:egret@localhost:55434/egret cargo test -p egret-workflow --test worker --test routes --test execution_timestamps --test scripts_gate --test publish
cargo fmt --all --check
cargo clippy -p egret-workflow --all-targets -- -D warnings
git add crates/egret-workflow/src/scripts/mod.rs crates/egret-workflow/tests/scripts_gate.rs docs/en/plans/2026-10-18-workflow-kestra-parity-roadmap.md
git commit -m "feat(workflow): classify Docker runner refusals as kept-design (roadmap 3.1/3.2) or unsupported"
```

---

## Task 3: Census reconcile

**Files:** `crates/egret-workflow/src/spec/schema/property-treatment.json`, `README.md`, `measure.rs` — **only if Task 0 found nested runner properties tracked.**

Task 0's expected verdict: the census has one `"taskRunner": "honoured"` row per script type and **no nested `taskRunner.*` keys** (the Docker/Kubernetes property sets are the hand-written `egret-task-schemas.json`, not measured rows). So the six knobs and the reworded refusals move **no census cell**, and parity is proven by the removed `#17` placeholders and the tests above — exactly as #17c (outputFiles) was. Follow Branch A; take Branch B only if Task 0 recorded otherwise.

- [ ] **Step 1 (Branch A — no nested tracking): prove nothing moved.** Run the census goldens WITHOUT regenerating anything:

```bash
cargo test -p egret-workflow --lib spec::schema
cargo test -p egret-workflow --lib property_treatment
cargo test -p egret-workflow measure
```

Expected: PASS with `property-treatment.json` and `README.md` untouched (the controller confirms `git status --short crates/egret-workflow/src/spec/schema/` lists only `egret-task-schemas.json` from Task 1). If a golden FAILS, Task 0's verdict was wrong: stop and take Branch B.

- [ ] **Step 2 (Branch A): README.** The README sentence about `taskRunner` (`README.md` :~354, "replaced by the two runners and the properties egret implements on each (`scripts::DOCKER_IMPLEMENTED`, `scripts::KUBERNETES_IMPLEMENTED`)") stays true; add one clause after it: "(Docker's `memory` sub-properties and `shmSize` / `killGracePeriod` are in the schema since package #17a; the census does not track nested runner properties, so it did not move)." No count changes.

- [ ] **Step 2 (Branch B — nested tracked; only if Task 0 says so).** Regenerate `property-treatment.json` with the bless/update path Task 0 recorded; the six knobs move refused→honoured on the Docker runner row, the kept-design rewording moves no cell. Recount `README.md`'s Result line and per-row table **from the regenerated JSON** (do not hand-adjust; verify honoured + warned + ignored + refused = total per row and overall) and update any `measure.rs` note naming these keys.

- [ ] **Step 3: Full gates.**

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
DATABASE_URL=postgres://egret:egret@localhost:55434/egret cargo test -p egret-workflow --test worker --test routes --test execution_timestamps --test scripts_gate --test publish --test flow_schema
cargo test -p egret-config
cargo test -p egret-workflow --lib
```

Read each real `test result:` line. Per `egret-workflow scoped tests miss routes+timestamps`: `routes` and `execution_timestamps` stay in the bar although nothing here adds a route.

- [ ] **Step 4: Commit (controller).**

```bash
git add crates/egret-workflow/src/spec/schema/README.md
git commit -m "docs(workflow): record that the census does not track nested Docker runner properties (#17a)"
```

(Branch B adds `property-treatment.json` and `measure.rs` to the `git add` and uses `chore(workflow): census — Docker runner knobs refused to honoured (#17a)`.)

---

## Self-Review

**Spec coverage.** §3.1 six knobs + cap → Task 1 (A config, B module+fields, C parse rules incl. "requires memory" and 0–100, D flags + clamp + schema, E killGracePeriod); the `kernelMemory` unsupported wording → Task 2 Step 3; §3.2 security table (privileged, host, networkMode, extraHosts, deviceRequests, volumes, portBindings, config/credentials, user) → `DOCKER_SECURITY_REFUSED` + roadmap §3.1 entry; §3.3 design table (entryPoint, fileHandlingStrategy, wait, resume) → `DOCKER_DESIGN_REFUSED` + roadmap §3.2 entry, `image`/`version` unchanged → `DOCKER_LEGACY_REFUSED`; §3.4 census → Task 0 verdict + Task 3 branches; §4 decisions 1–5 → honoured across tasks (honour-set, cap clamp-not-refuse with cpu/memory brought under it, entryPoint refused, taxonomy recorded in the roadmap, no daemon-facing features beyond the knobs); §5 limits (no bollard, GPU permanently refused, Docker chart-refused, docs PR owed) → Global Constraints; §6 outline T0–T3 → Tasks 0–3. Mandatory `scripts_gate` + `publish` in every scoped bar, and Task 0's grep sweep, per the Global Constraints.

**Placeholder scan.** No TBD/"add error handling"/"similar to Task N"; every code step carries the code. The two Task 3 branches are both concrete and Task 0 picks one with evidence (the grep and the daemon probe commands are written out). The only deliberate "if" is Task 0 findings that Task 3/Part D branch on.

**Type consistency.** `RunnerSpec` fields (`memory_swap`, `memory_reservation`, `memory_swappiness: Option<u8>`, `oom_kill_disable: bool`, `shm_size`, `kill_grace_period: Option<Duration>`) are defined in Part B and used by `parse_runner` (C), `DockerCaps::clamp` (B), `create_args_with` (D) and `Script::cancel` (E). `DockerCaps::from_config(&egret_config::DockerMaxResources)` (B) is the call in `handlers_for` (D); `DockerRunner::with_caps`/`create_argv` are defined and used in D. `docker_runner` (test helper, C) is reused by Task 2's tests. `DOCKER_MEMORY_REFUSED` stays a `&[&str]` name list (read by `scripts_gate`) with `DOCKER_MEMORY_REFUSED_WHY` carrying the text for `closed_object`; the `cpu` call passes `&[]` for the new `&[(&str, &str)]` parameter. `CODE_INVALID`, `CODE_RUNNER_PROPERTY_NOT_IMPLEMENTED`, `scalar`, `boolean`, `refusal`, `closed_object`, `Spy.cancel_graces`, `leased`, `create_args`, `unconnected_pool`, `NoSecrets`, `NoQuery` are existing symbols (Task 0 confirms each is in scope in its test module).

**Spec gaps and ambiguities resolved here (for the reviewer to verify):**
1. *cpu ceiling.* Spec §3.1 lists ceilings for `memory`, `memorySwap`, `memoryReservation`, `shmSize` but says "existing cpu/memory honouring is brought under the same cap" — `DockerMaxResources` therefore also has `cpus`.
2. *Clamp-only, no fill.* The cap lowers an author value; an absent value is NOT filled from the ceiling (Kubernetes fills an unset limit; the spec says only "clamped down"). A ceiling therefore does not bound a task that omits the knob.
3. *Where the clamp lives.* `RunnerSpec` is parsed without config, so the clamp is applied in `DockerRunner` (`create_argv`) at create time, not at publish; the author's saved value is unchanged.
4. *Publish-time validation of the new knobs only.* Size/swappiness/duration values are validated at save; the existing `memory`/`cpu` stay "as written" (no tightening). An uncomparable value fails closed to the ceiling when one is set.
5. *Same error code.* Kept-design and unsupported refusals keep `CODE_RUNNER_PROPERTY_NOT_IMPLEMENTED`; only the message changes (the spec asks for "kept-design messages", not new codes).
6. *`image`/`version`.* Spec says "unchanged", so they still say `(roadmap package #17)`; the placeholder survives for those two keys only.
7. *`killGracePeriod` is not capped* (spec lists no ceiling) — a large grace holds a cancel for that long (dev-only runner). It applies to `cancel` only; `release` stays grace 0.
8. *Operator-ceiling consistency.* `memory_swap` ceiling below `memory` ceiling is refused at runner start (Docker semantics: swap is memory + swap); a malformed ceiling refuses to start the Docker runner.
9. *Schema file.* The hand-written `egret-task-schemas.json` (served to editors) is updated in Task 1 although the spec does not name it; it is not a census file.
10. *Order of tasks vs spec §6.* The kill-grace wiring and the schema edit are in Task 1 (Parts D/E) rather than separate tasks; commits are per Part.
