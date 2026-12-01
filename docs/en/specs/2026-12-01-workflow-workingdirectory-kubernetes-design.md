# Workflow WorkingDirectory on Kubernetes — package #17b design

**Status:** approved 2026-12-01. No Kestra OSS oracle (see §2.1); measured against egret + public
behaviour.
**Roadmap:** egret-workflow Kestra-parity, package **#17** ("runners / languages"), **sub-package
#17b**. The 2026-10-18 roadmap explicitly scopes "**WorkingDirectory on Kubernetes**" into #17 (line
90; line 438 records today's "Docker runner only, refused on Kubernetes"). (Decomposition
2026-12-01: 17a Docker props, **17b this**, 17c outputFiles **[merged]**, 17d Python resolver, 17e
runner/targetOS **[in execution]**.)
**Base:** branches off fresh `main`. Independent of 17a/17d (touches `worker/k8s/*` +
`worker/handlers/script.rs`, not the Docker runner-prop parsing). Task 0 records BASE.

## 1. Goal

Two things, both already promised by the roadmap:

1. **Run a `WorkingDirectory` flowable's children on the Kubernetes runner.** Today egret supports
   `WorkingDirectory` only on Docker and **fails the task** on Kubernetes
   (`worker/handlers/script.rs:751-762`: *"a child of a WorkingDirectory runs on the Docker runner
   only"*). This closes that gap by implementing the snapshot copy-in / copy-out on the Kubernetes
   runner, reusing the tar machinery the K8s runner already has.
2. **Make the Kubernetes runner-property refusals accurate.** Today any `taskRunner` key beyond
   `delete` / `pullPolicy` / `resources` hits one blanket message (*"accepts only pullPolicy,
   resources and delete"*). Split it so the well-known identity/placement/security PodSpec keys get a
   **§3.1 kept-design** message ("egret sets these from operator config, not author-settable") and
   genuinely unknown keys keep the generic "unknown" message.

**Explicit non-goal (user decision 2026-12-01):** do **not** invent a new author-settable Kubernetes
property surface. Kestra's Kubernetes runner is Enterprise-only (§2.1), so there is no OSS oracle to
port; all identity/placement/security stays in operator config, as it is today.

## 2. Measurement

### 2.1 Kestra: NOT FOUND in OSS checkout

`io.kestra.plugin.ee.kubernetes.runner.Kubernetes` is **Enterprise-only**. A grep of the pinned OSS
tree (`96893b589`) finds no Kubernetes runner class — only comments
(`core/.../TaskRunner.java:73`, `ScriptService.java`, `AbstractExecScript.java:100`) and the EE
compile-check action. There is **no OSS oracle** for Kubernetes runner properties. egret's own
`worker/k8s/mod.rs:1-6` already records this and models its pod on the OSS `plugin-kubernetes`
`PodCreate` (read via `javap`), not an egret-settable author surface. **So #17b's property work is a
refusal-accuracy change, not a parity port**, and WorkingDirectory-on-K8s is the substantive feature.

### 2.2 egret today

- `KUBERNETES_IMPLEMENTED` (`scripts/mod.rs:264`): `delete, pullPolicy, resources, type`.
  `KUBERNETES_RESOURCE_PATHS`: `limit.cpu`, `limit.memory`, `request.cpu`, `request.memory`. There is
  **no `KUBERNETES_REFUSED` list** — every other key falls to the blanket branch
  (`scripts/mod.rs:757-762`).
- Pod build `pod_spec::build` (`worker/k8s/pod_spec.rs:314-445`), a pure fn: `restartPolicy Never`,
  `automountServiceAccountToken false`, pod securityContext `runAsNonRoot`/`runAsUser cfg.run_as_user`
  (>0 validated), seccomp `RuntimeDefault`, `imagePullSecrets` from config; **no** `serviceAccountName`,
  `nodeSelector`, `tolerations`, `affinity`, `hostNetwork`, `hostPath`, `priorityClassName`. Main
  container drops ALL caps, `allowPrivilegeEscalation false`, `privileged false`. Three emptyDirs
  (working dir, markers 1Mi, streams), `sizeLimit` = the ephemeral-storage limit. All identity /
  placement / hardening come from `workflow.kubernetes.*` operator config (`PodConfig`), never the
  author.
- Runner (`worker/k8s/runner.rs`): one pod per `(run, attempt)`; upload via `exec + tar` into the
  `files-in` init container then the `ready` marker; download via `tar` from the `files-out` sidecar
  then the `ended` marker; re-attach by name; `sweep_orphans`.
- **WorkingDirectory on K8s: not supported.** `worker/handlers/script.rs:751-762` fails the task when
  `task.working_dir.is_some() && spec.kind != RunnerKind::Docker`. The Docker implementation lives in
  `DockerRunner`: `copy_in_snapshot` (`commands.rs ~2035-2075`: object-store tar → `snapshot::admit`
  → `docker cp - c:<wd>` before `start`) and `carry_out_snapshot` (`~2090-2135`: `docker cp c:<wd>/. -`
  → `admit` → `ObjectStore put_stream`), keyed on `task.working_dir`. The K8s runner has **no**
  reference to `working_dir`. Block prepare/finish claims are runner-agnostic
  (`worker/working_dir.rs:1-14`).
- The building blocks for a K8s collector already exist: `files-in` tar-stdin upload and `files-out`
  `tar -c` streamed to storage (`worker/k8s/mod.rs:18-25`), and `snapshot::admit` is runner-agnostic.

## 3. Design

### 3.1 WorkingDirectory copy-in / copy-out on the Kubernetes runner

Add to `KubernetesRunner` the two operations `DockerRunner` already has, keyed on `task.working_dir`:

- **Copy-in (snapshot restore):** before the `ready` marker, stream the parent WorkingDirectory
  snapshot from the object store as a tar into the working-dir emptyDir via the existing `files-in`
  path (`exec … tar -x -C <WORKING_DIR>`), gated through `snapshot::admit` (same safety checks as
  Docker: path traversal, size).
- **Copy-out (snapshot capture):** before the `ended` marker, `tar -c .` of `WORKING_DIR` from the
  `files-out` sidecar (which already mounts the working-dir volume), pipe through `snapshot::admit`,
  and `ObjectStore::put_stream` — identical shape to `carry_out_snapshot`.

Then **lift the refusal** at `script.rs:756` so a WorkingDirectory child may run on Kubernetes. Each
child runs as its own pod restoring the snapshot — this fits egret's one-pod-per-attempt model
(pod-per-child). The snapshot size cap is the working-dir emptyDir `sizeLimit`
(= ephemeral-storage limit); confirm this is the right ceiling in Task 0.

**V3 rule (roadmap note 9, roadmap:189):** the WorkingDirectory V3 rule ("a failed prepare/finish
makes the block FAILED without errors/finally") was written "revisit with the Kubernetes runner."
Verify it holds for the K8s path (prepare/finish claims are runner-agnostic, so it should) and add a
K8s test for it.

### 3.2 Split the Kubernetes runner refusal

Introduce a `KUBERNETES_REFUSED` list of the well-known identity / placement / security PodSpec keys
an EE-Kubernetes author might reach for, and refuse each with a **§3.1 kept-design** message naming
that egret sets it from operator config:

```
namespace, serviceAccountName, nodeSelector, tolerations, affinity,
hostNetwork, hostPath, securityContext, privileged, priorityClassName, volumes
```

Message, e.g.: *"`serviceAccountName` is set by the egret operator (`workflow.kubernetes.*`), not by
the task (roadmap §3.1)."* Any key **not** in `KUBERNETES_IMPLEMENTED` and **not** in
`KUBERNETES_REFUSED` keeps the existing generic message (now reworded to name the accepted set and
"unknown to both Kestra EE and egret"). Record the `KUBERNETES_REFUSED` keys in roadmap §3.1 with the
"operator-config, not author-settable" reason.

This list is **not** an oracle-backed parity claim — it is egret's deliberate security posture made
legible. It does not make any key author-settable.

### 3.3 Census

WorkingDirectory-on-K8s changes behaviour, not a property-treatment cell (WorkingDirectory is already
honoured; the Docker-only limitation was a runtime refusal, not a census entry). The
`KUBERNETES_REFUSED` split changes refusal *messages*, not honoured/refused *counts* (those keys were
already refused by the blanket branch). So **no census move is expected**; Task 0 confirms, and Task N
runs the census goldens to prove byte-identical (as #17c did).

## 4. Decisions made

1. **Scope = WorkingDirectory-on-K8s + refusal-accuracy split only**; no invented K8s author-prop
   surface. (user, 2026-12-01)
2. Copy-in/out reuse `files-in`/`files-out` tar + `snapshot::admit`; lift the `!= Docker` refusal;
   pod-per-child.
3. `KUBERNETES_REFUSED` = the known identity/placement/security PodSpec keys → §3.1 "operator config,
   not author-settable"; unknown keys keep the generic message.
4. Snapshot cap = working-dir emptyDir `sizeLimit`; revisit the V3 rule for K8s.

## 5. Out of scope / known limitations

- **No live K8s verification in this environment** (no cluster) — the shared snapshot/`admit` path is
  the same one the live Docker suite exercises; the K8s tar wiring is covered by unit tests + a gated
  live K8s test, as #17c did for the K8s `find` collector.
- **No author-settable K8s identity/placement/security** — permanently operator-config (§3.1).
- **Docs:** WorkingDirectory-on-Kubernetes is user-visible (it lifts a documented limitation); the
  bilingual `egret-data/docs` update is owed as the combined #17 follow-up docs PR.

## 6. Task outline (for the plan)

- **T0 measure:** the exact `files-in`/`files-out` hooks and marker ordering in `worker/k8s/runner.rs`;
  `snapshot::admit` signature; the `DockerRunner` copy-in/out invocation sites to mirror; the
  emptyDir `sizeLimit` source; whether `property-treatment.json` tracks nested K8s runner props
  (decides §3.3); BASE.
- **T1 K8s copy-in/out:** implement the two operations on `KubernetesRunner`; unit test the tar/relative
  path handling (as #17c's `find_output_to_relative`); gated live K8s test.
- **T2 lift the refusal:** remove the `!= Docker` guard at `script.rs:756`; wire copy-in before
  `ready`, copy-out before `ended`; WorkingDirectory-on-K8s integration test (gated) + the V3-rule
  test.
- **T3 refusal split:** add `KUBERNETES_REFUSED` + §3.1 messages; rework the generic message; update
  roadmap §3; tests per class; grep `tests/` for the old blanket message (the #17c scoped-bar lesson).
- **T4 census reconcile:** confirm no move; full gate set.
