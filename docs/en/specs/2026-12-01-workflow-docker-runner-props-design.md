# Workflow Docker runner properties — package #17a design

**Status:** approved 2026-12-01. Measured against Kestra `96893b589`.
**Roadmap:** egret-workflow Kestra-parity, package **#17** ("runners / languages"), **sub-package
#17a**. (Decomposition 2026-12-01: **17a this**, 17b Kubernetes WorkingDirectory, 17c outputFiles
globbing **[merged, PR #931]**, 17d Python resolver, 17e deprecated runner/targetOS
**[in execution]**.)
**Base:** branches off fresh `main` after 17e merges (17a touches `scripts/mod.rs` runner-property
parsing, which 17e also edits — serialise to avoid conflicts). Task 0 records the real BASE.

## 1. Goal

Kestra's Docker task runner (`io.kestra.plugin.scripts.runner.docker.Docker`) exposes ~22 properties.
egret implements five today (`cpu`, `delete`, `memory`, `pullPolicy`, `type`) and refuses the other
eighteen with a single message: *"accepted by Kestra but not implemented by egret (roadmap package
#17)"* (`CODE_RUNNER_PROPERTY_NOT_IMPLEMENTED`). That message is a placeholder: the roadmap rule
(2026-10-18 roadmap, line 3) is **no refusal is permanent unless §3 says why**. #17a replaces the
placeholder with the truth for each property:

- **Honour** the six low-risk resource knobs Docker still supports, each bounded by a new operator
  cap (mirroring the Kubernetes `max_resources` pattern).
- **Refuse by kept-design**, citing **§3.1 (security)** or **§3.2 (egret execution model)**, the
  properties egret will never honour — each recorded in the roadmap §3 with its reason.
- **Refuse as unsupported** the one property modern Docker itself removed (`kernelMemory`).

The Docker runner is **dev/test only** — the Helm chart refuses it in production (2026-10-18 roadmap
§3.1 / §8 item 2). So this package's blast radius is small; its value is **honest, specific refusals
and a few genuinely useful resource knobs**, not broad feature parity.

## 2. Measurement

### 2.1 Kestra `Docker.java` (`script/src/main/java/io/kestra/plugin/scripts/runner/docker/Docker.java`)

Properties (line): `host` 165, `config` 173, `credentials` 179 (registry/username/password/token),
`image` 183 (hidden), `user` 189, `entryPoint` 196 (default `[""]`), `extraHosts` 202,
`networkMode` 208, `portBindings` 219, `volumes` 240 (gated off by default via plugin config
`volume-enabled`), `pullPolicy` 250 (default `IF_NOT_PRESENT`), `deviceRequests` 256
(driver/count/deviceIds/capabilities/options), `cpu` 264 (`cpus`), `memory` 275
(`memory`/`memorySwap`/`memorySwappiness`/`memoryReservation`/`kernelMemory`/`oomKillDisable`),
`shmSize` 282, `privileged` 287, `fileHandlingStrategy` 298 (`VOLUME` default | `MOUNT`), `delete`
305 (default true), `wait` 312 (default true), `killGracePeriod` 320 (Duration, default 0), `resume`
328 (default true). `configure()` (:836-972) maps each to a `docker-java` HostConfig call. CMD is
`taskCommands.getCommands()` (:972); entryPoint default `[""]`. Files default to a created named
volume with tar upload. No `capAdd`/`securityOpt`/`readOnly`/`pids` fields exist in Kestra.

### 2.2 egret today

- `DOCKER_IMPLEMENTED` (`scripts/mod.rs:229`): `cpu, delete, memory, pullPolicy, type`.
- `DOCKER_REFUSED` (`:232-251`, 18 keys): config, credentials, deviceRequests, entryPoint,
  extraHosts, fileHandlingStrategy, host, image, killGracePeriod, networkMode, portBindings,
  privileged, resume, shmSize, user, version, volumes, wait.
- Nested: `DOCKER_CPU_IMPLEMENTED = [cpus]`; `DOCKER_MEMORY_IMPLEMENTED = [memory]`;
  `DOCKER_MEMORY_REFUSED = [kernelMemory, memoryReservation, memorySwap, memorySwappiness,
  oomKillDisable]`.
- Launch path: the `docker` **CLI** (not bollard), via `DockerRunner` (`worker/commands.rs`): verbs
  `create` / `cp` (tar over stdin/stdout — no bind mounts, no volumes) / `start --attach` /
  `logs --follow` / `inspect` / `rm --force` / `ps`. `create_args_with` (~:3015-3082) builds:
  `create --name … --workdir WORKING_DIR --pull missing|always|never [--cpus X] [--memory Y]
  --label … --env … [--env-file <0600 secrets>] --entrypoint <interpreter head> -- <image>
  <interpreter tail + joined script>`. No `--user`, `--network`, `--privileged`, `--add-host`, `-v`,
  `--device`, `--shm-size`, `-p`, `--cap-*`, `--security-opt`.
- Refusal wording for a `DOCKER_REFUSED` key: `CODE_RUNNER_PROPERTY_NOT_IMPLEMENTED` *"…not
  implemented by egret (roadmap package #17)"* (`scripts/mod.rs:750-754`); any unknown Docker key →
  `CODE_RUNNER_PROPERTY_UNKNOWN`.
- No disk bound on Docker; cpu/memory are currently honoured **without a cap**.

## 3. Design

### 3.1 Honour: six resource knobs, each operator-capped

Move these from `DOCKER_MEMORY_REFUSED` / `DOCKER_REFUSED` to implemented, each wired to a `docker`
CLI flag in `create_args_with` (and `killGracePeriod` into the kill/cancel path):

| Property | Flag | Rule |
|---|---|---|
| `memory.memorySwap` | `--memory-swap` | requires `memory` set; capped by operator (see below) |
| `memory.memoryReservation` | `--memory-reservation` | capped |
| `memory.memorySwappiness` | `--memory-swappiness` | 0–100 |
| `memory.oomKillDisable` | `--oom-kill-disable` | **requires `memory` set** (host-OOM safety) |
| `shmSize` | `--shm-size` | capped |
| `killGracePeriod` | `docker stop --time <s>` | non-negative Duration |

**Operator cap (user decision 2026-12-01).** Add a config block
`workflow.docker.max_resources` (egret-config), mirroring the Kubernetes `max_resources` pattern:
ceilings for `memory`, `memorySwap`, `memoryReservation`, `shmSize`. An author value **above** the
cap is **clamped down** (lowered, not refused) — exactly as Kubernetes resources are clamped
(`pod_spec::effective_resources`). Defaults leave the knobs effectively unbounded unless the operator
sets ceilings, so the dev default behaviour is unchanged. The existing `cpu`/`memory` honouring is
brought under the same cap for consistency.

`kernelMemory` stays **refused as unsupported** — modern Docker removed `--kernel-memory`; honouring
it would emit a flag the daemon rejects. Message: *"`kernelMemory` is removed in current Docker and
cannot be honoured"* (a distinct, non-§3 wording; it is a Docker limitation, not an egret choice).

### 3.2 Refuse by kept-design — security (roadmap §3.1)

These stay refused forever. Each is added to the roadmap §3.1 list with its reason, and its parse
refusal changes from `(roadmap package #17)` to a **kept-design** message naming §3.1:

| Property | Reason (→ roadmap §3.1) |
|---|---|
| `privileged` | full host takeover (`--privileged`) |
| `host` | repoints the worker at another Docker daemon |
| `networkMode` | `host`/`container:` breaks network isolation |
| `extraHosts` | aliases internal names (SSRF / `host.docker.internal`) |
| `deviceRequests` | host device / GPU passthrough |
| `volumes` | host bind mounts = full host FS access (Kestra itself gates these off by default) |
| `portBindings` | exposes host ports; no use for batch tasks |
| `config` / `credentials` | registry secrets / daemon config supplied by the author |
| `user` | arbitrary uid incl. `root`; egret controls the run identity |

### 3.3 Refuse by kept-design — egret execution model (roadmap §3.2)

These are not security risks but have **no seam** in egret's execution model (docker cp + re-attach
by name + interpreter-as-entrypoint). Refused with a §3.2 kept-design message:

| Property | Reason (→ roadmap §3.2) |
|---|---|
| `entryPoint` | egret spends `--entrypoint` on the interpreter head; honouring needs an argv rework (author entryPoint → `--entrypoint`, interpreter → CMD). **User decision 2026-12-01: keep refused**, do not rework argv. |
| `fileHandlingStrategy` (incl. `MOUNT`) | egret stages files with `docker cp`, never a bind mount or named volume; `MOUNT` would bind the worker's local dir, which egret has no concept of (files live in the object store) |
| `wait` (`false` = detach) | egret's run always attaches and collects outputs; a detached run has no output path |
| `resume` (`false`) | egret always re-attaches by `(run, attempt)` name (lease-takeover design); `resume:false` contradicts it |

`image` (schema-hidden W4 legacy alias) and `version` (base-`Task` property) keep their existing
refusals unchanged.

### 3.4 Census

`property-treatment.json`: the Docker runner is a **nested `taskRunner.*` surface**, not a top-level
schema row. Confirm in Task 0 whether the census counts nested runner properties at all (the current
census moved only top-level script-type properties). If the census does track them, the six honoured
knobs move refused→honoured on the Docker runner row; the kept-design reword does **not** move a cell
(still refused, only the message changes). If the census does not track nested runner props, there is
no census move and the README is unchanged — parity is then proven by the removed `#17` placeholders
and tests, exactly as #17c (outputFiles) was.

## 4. Decisions made

1. **Honour-set = the six low-risk resource knobs** (§3.1 table above); everything else refused.
   (user, 2026-12-01)
2. **Operator-config cap** `workflow.docker.max_resources`, clamp-down not refuse, mirroring
   Kubernetes `max_resources`; existing cpu/memory brought under it. (user, 2026-12-01)
3. **`entryPoint` stays refused** (§3.2) — no argv rework. (user, 2026-12-01)
4. Security refusals → **§3.1 kept-design**; execution-model refusals → **§3.2 kept-design**;
   `kernelMemory` → **unsupported** (Docker removed it). Each §3 entry is added to the roadmap doc.
5. Docker is **dev-only** (chart refuses it in prod); invest accordingly — no new daemon-facing
   features beyond the resource knobs.

## 5. Out of scope / known limitations

- **No bollard / API-level Docker control** — egret stays on the `docker` CLI.
- **GPU / device passthrough** (`deviceRequests`) is permanently refused (§3.1), not deferred.
- **Docker in production** remains chart-refused; this package does not change that.
- **Docs:** the `taskRunner` Docker-property treatment is user-visible; the bilingual `egret-data/docs`
  update is owed as the combined #17 follow-up docs PR.

## 6. Task outline (for the plan)

- **T0 measure:** exact `create_args_with` insertion points for each flag; the kill/cancel path for
  `killGracePeriod`; whether `property-treatment.json` tracks nested runner props (decides §3.4);
  the egret-config shape to add `workflow.docker.max_resources`; BASE.
- **T1 honour + cap:** move the six knobs to implemented; wire flags + the clamp-down cap; config
  key + tests (accept, clamp, the "requires memory" rules).
- **T2 kept-design refusals:** split the Docker refusal taxonomy (§3.1 security / §3.2 design /
  unsupported); add the `Lift::KeptDesign`-style messages; update roadmap §3; tests per class.
- **T3 census reconcile:** regenerate `property-treatment.json` if nested props are tracked; recount
  README; full gate set.
