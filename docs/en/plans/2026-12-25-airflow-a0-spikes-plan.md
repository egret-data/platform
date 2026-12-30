# Airflow A0: spikes K-1 to K-9 and corrected goldens — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: superpowers:subagent-driven-development (recommended)
> or superpowers:executing-plans, task by task. Steps use checkbox (`- [ ]`) syntax.

**Status:** plan only. Nothing here has been run. No task starts before Egret Sheets is finished.

**Goal:** give each of the nine open questions of the Airflow programme a measured answer, record two
missing goldens from plain Airflow, and update the spec with the results.

**Architecture:** one disposable kind cluster under a hard memory cap holds a small Airflow 3.4.1
installation written as plain manifests. Engines run beside it as capped containers. Each spike is a
script that prints PASS or FAIL per check, plus a findings note. Spikes that can overturn the
architecture run first.

**Tech stack:** Airflow 3.4.1, Cosmos 1.16.1, Python 3.12, dbt-core 1.10.23, dbt-trino 1.10.6,
dbt-starrocks 1.12.3, kind 0.33.0, Calico 3.29.3, Postgres 16, Trino 483, StarRocks 4.2.0-egret.2.

**Spec:** `docs/en/specs/2026-12-25-airflow-cosmos-programme-design.md`, sections 4, 5, 8, 10.3, 12, 16.

**Marks:** [C] read in Egret code or on this machine. [D] read in upstream source at tag 3.4.1 or
Cosmos 1.16.1, or in upstream docs. [A] assumption; the task named beside it checks it.

## Global Constraints

- This is spike code. Nothing under `crates/`, `frontend/`, `deploy/` or `migrations/` changes.
- Egret reads Airflow through `/api/v2` only, never `/ui`.
- MausBot must never be killed for lack of memory. Section "Machine safety" is a precondition of every
  task that starts a container, not advice.
- Never touch these containers: `egret-demo-*`, `egret-dev-postgres-1`, `egret-test-pg-ram`,
  `egret-runners-*`, `egret-engine-*`. No global `docker system prune`.
- The cluster is `egret-airflow-a0`, its kubeconfig is private, and every container we start carries
  the label `egret.io/spike=airflow-a0`.
- No secret in git. Spike keys are generated for each cluster and die with it.
- A measured number states its command, its sample count and the raw output file.
- A question is answered with "yes", "no" or "yes, with this limit". "Seems to work" is not an answer.

## Review Focus

1. **The memory cap does not hold pods**, so a leak in a pod reaches the desktop. Pinned in Task 1,
   check `hog_dies_inside_node`.
2. **The spike proves the happy path only**: the right token works, but the wrong one is accepted too.
   Every K-2 and K-4 check has a refusal twin, and the refusals are written first.
3. **A stale worker hides a bundle failure**, because the code is still on disk from an earlier pod.
   Task 4 uses a marker that differs per release and a fresh pod per task.
4. **The pod comparison measures the engine or a cold image, not the pods.** Task 6 does one warm-up run
   that is thrown away, uses identical models, and reports pod start-up separately from dbt time.
5. **A golden is recorded from Egret again.** Task 2 stores the Airflow run id and image digest beside
   the golden, and a test refuses a golden without them.

---

## Machine safety

### Facts measured on 2026-12-25 [C]

| Item | Value |
|---|---|
| Memory | 59 GB total, 44 to 48 GB available with CI and the demo running |
| Swap | 32 GB file, about half in use: not a reserve |
| CPU | 32 threads |
| Disk `/` | 917 GB free |
| CI containers | runner capped at 20 GB, dind at 10 GB |
| `egret-build` | up to 3 Rust builds of 10 GB, each waits for 14 GB free; it does not know about Docker containers other than the CI ones |
| systemd-oomd | may kill inside `user@1000.service`, where MausBot runs |
| inotify | 128 instances, 65,536 watches per user: low for many pods |

### Which Kubernetes

**kind.** It is installed, `scripts/e2e/dbt-kind.sh` and CI already use it, and with Calico it enforces
NetworkPolicy, which K-4 needs. k3d would be a second pattern for no gain. minikube is not installed.
A cloud cluster costs money and sends test code outside.

It is safe here for these reasons, in order of importance:

1. A kind node is one Docker container. `docker update --memory 14g --memory-swap 14g` therefore puts
   **every pod** under one limit without swap. When it is reached, the kernel kills a process inside
   the node, not MausBot. [A, proven by Task 1 before anything else runs]
2. Docker containers run under `system.slice`, not in the user slice that MausBot shares.
3. The kubelet sees the host's 59 GB, not the cap. The kind config therefore reserves the difference
   (`systemReserved.memory: 46Gi`), so the scheduler leaves pods Pending rather than overfilling.
4. A preflight refuses to start, and a watchdog removes the stack when the host runs short.

### Budget

Only one profile is up at a time.

| Profile | kind node | Engine | Total cap | Used by |
|---|---|---|---|---|
| `core` | 14 GB, 10 CPUs | Trino, 4 GB, 4 CPUs | **18 GB** | K-2 to K-7, K-9 |
| `starrocks` | 12 GB, 10 CPUs | StarRocks, 8 GB, 4 CPUs | **20 GB** | StarRocks part of K-4, K-9 |
| `multi` | 18 GB, 10 CPUs | none | **18 GB** | K-1 |

Task pods: request and limit 512 MiB, limit 1 CPU, at most 12 at once, so at most 6 GB. If 512 MiB is
too little for dbt, raise the limit to 1 GiB and lower the count to 6; do not raise the cluster cap.

Disk: at most 45 GB (images about 25 GB including the copy inside the node, volumes and logs up to
20 GB). [A, measured in Task 1]

### Preflight, watchdog and stop

`preflight <profile>` exits 0 only when all hold:

- `~/.local/bin/egret-ci-busy` says no CI job is running, and no `egret-build` scope is active;
- `MemAvailable` ≥ 32 GB: 20 GB for the largest profile and 12 GB that stays free;
- `/` has ≥ 200 GB free;
- no other container has the label `egret.io/spike=airflow-a0`.

CI can start after the preflight. `watchdog` samples every 5 seconds. After three samples in a row with
`MemAvailable` below 12 GB it runs `docker kill` on our labelled containers and writes the reason. A
killed run is repeated later. Pausing is not enough, because a paused container keeps its memory.

The arithmetic: with 14 GB used now, a full 20 GB profile leaves 25 GB. CI can still add about 21 GB up
to its caps, which leaves about 4 GB in the worst case. That is why the watchdog stops us at 12 GB and
why long measurements run when the CI queue is empty.

---

## File Structure

| Path | Purpose |
|---|---|
| `tests/spikes/airflow/lib/machine.sh` | `preflight`, `watchdog`, `cap_node`, `cleanup` |
| `tests/spikes/airflow/stack` | `up <profile>`, `status`, `load <image>`, `down` |
| `tests/spikes/airflow/kind.yaml` | Cluster without kindnet, with `systemReserved` |
| `tests/spikes/airflow/manifests/` | Namespaces, Postgres, api-server, scheduler, DAG processor, triggerer, RBAC, network policies |
| `tests/spikes/airflow/image/` | Dockerfile; `egret_spike/` package: auth manager, bundle, secrets backend, cluster policy |
| `tests/spikes/airflow/broker/` | Fake Egret: JWKS, broker, bundle download, artifact receiver |
| `tests/spikes/airflow/projects/gen_large.py` | Writes the large dbt project |
| `tests/spikes/airflow/k2.sh` … `k9.sh` | One check script per spike |
| `docs/en/spikes/2026-airflow-a0/k<N>-findings.md` | One note per spike |
| `tests/conformance/…` | Task 2 only |

Plain manifests are used instead of the official chart. The chart in the 3.4.1 tag has version 2.0.0 and
`appVersion` 3.3.2 [D], so it would need an image override, and K-1 must measure the layout Egret will
ship. The spike package is thrown away: A3 and A4 write the real one with their own tests.

### Findings note template

Question; answer; commands to repeat it; table of checks with the measured value; what surprised us;
**what changes in the spec** (section and new text); what was left running (must be "nothing").

### Order

| Order | Task | Spike | Can overturn | Stack |
|---|---|---|---|---|
| 1 | 1 | Safe stack | the plan itself | `core` |
| 2 | 2 | Goldens | — | Compose, not kind |
| 3 | 3 | **K-2** | how Egret talks to Airflow | `core` |
| 4 | 4 | **K-3** | how DAGs are deployed | `core` |
| 5 | 5 | **K-4** | the production boundary | `core`, then `starrocks` |
| 6 | 6 | K-7 and section 10.3 | form default, sizing | `core` |
| 7 | 7 | K-5 | graph and grid | `core`, data of Task 6 |
| 8 | 8 | K-6 | logs | `core` |
| 9 | 9 | K-9 | assets | `core`, `starrocks` |
| 10 | 10 | K-1 | instance count | `multi` |
| 11 | 11 | K-8 | WAP | none: code reading |
| 12 | 12 | Spec update | — | none |

Tasks 3 to 9 share one image and one cluster definition, and run one after another on one stack. K-8
can be done at any time. **Stop rule:** if K-2, K-3 or K-4 fails *and* its fallback fails too, stop and
take the result to the owner before Task 6.

---

## Task 1: Safe, disposable stack

**Files:** create `lib/machine.sh`, `stack`, `kind.yaml`, `manifests/`, `image/Dockerfile`,
`tests/machine_test.sh` under `tests/spikes/airflow/`.

**Interfaces — produces:**
- `machine.sh preflight <core|starrocks|multi>` → 0, or 1 with one reason per line
- `machine.sh watchdog --min-gb 12 --samples 3 --every 5`
- `stack up <profile>`, `stack down` (safe to repeat), `stack status` (JSON: memory used, cap, pods)
- Environment: `A0_CTX=kind-egret-airflow-a0`, `A0_KUBECONFIG` in a private temp directory
- Image `egret-spike-airflow:3.4.1-cosmos1.16.1`

- [ ] **Step 1: write the failing tests.** `machine_test.sh` replaces `docker`, `egret-ci-busy` and
  `/proc/meminfo` with stubs. Assertions:
  - `refuses_when_ci_runs`: exit 1, output contains `CI is running a job`
  - `refuses_below_32gb`: `MemAvailable` of 31 GB → exit 1; of 32 GB → exit 0
  - `refuses_below_200gb_disk`: 199 → exit 1
  - `watchdog_kills_only_our_label`: after three low samples, the stub log has `kill` for the labelled
    ids and no name that starts with `egret-demo` or `egret-runners`
  - `watchdog_ignores_two_low_samples`: no `kill`
- [ ] **Step 2: run** `bash tests/spikes/airflow/tests/machine_test.sh`. Expected: fails, no `machine.sh`.
- [ ] **Step 3: implement** `machine.sh`. Run again. Expected: 5 passed.
- [ ] **Step 4: write `kind.yaml`** from `deploy/k8s/kind-dbt.yaml`, plus a kubelet patch with
  `systemReserved.memory: 46Gi`, `evictionHard: {memory.available: 500Mi}` and
  `kubeReserved.memory: 512Mi`. Change the reserve with the profile: 48Gi for `starrocks`, 42Gi for
  `multi`. The kubelet computes `memory.available` from the host, so its eviction does not protect us:
  the container cap does.
- [ ] **Step 5: `stack up core`.** Create the cluster, apply the cap **before** Calico, then images,
  Postgres, Airflow. Core settings:

```text
AIRFLOW__CORE__EXECUTOR=KubernetesExecutor
AIRFLOW__CORE__PARALLELISM=12
AIRFLOW__CORE__LOAD_EXAMPLES=False
AIRFLOW__KUBERNETES_EXECUTOR__NAMESPACE=af-a
AIRFLOW__KUBERNETES_EXECUTOR__DELETE_WORKER_PODS=True
AIRFLOW__COSMOS__ENABLE_TELEMETRY=False
```

- [ ] **Step 6: prove containment, before Airflow is installed.** Checks in `stack verify`:

| Check | Pass |
|---|---|
| `cap_is_set` | `docker inspect` shows `Memory` = `MemorySwap` = 14 GB |
| `hog_dies_inside_node` | A pod without a limit allocates 20 GB and the node's cgroup kills it at the cap (the kubelet cannot report `OOMKilled`, only a non-zero exit). Pass when: the container exited non-zero; the node's `memory.events` `oom_kill` counter rose during the test, read fresh before and after; `memory.peak` ≤ the cap; `swap.current` 0; host `MemAvailable` fell by at most 15 GB; the node is Ready after; and the hog allocated at least 10 GiB, so a pod that dies at once for another reason does not pass |
| `overcommit_stays_pending` | 40 pods requesting 512 MiB: those over the allocatable amount are Pending |
| `policy_is_enforced` | With a deny rule, a pod cannot reach another pod; without it, it can |
| `forty_pods_start` | 40 pods that only sleep (64 MiB) all run; no `too many open files` |

  If `hog_dies_inside_node` fails, **stop**: no other task may run on this machine.
  If `forty_pods_start` fails on inotify, keep 12 pods and ask the owner for the sysctl change
  (open question 1).
- [ ] **Step 7: `stack down`**, then check: `docker ps -a --filter label=egret.io/spike=airflow-a0`,
  `kind get clusters` and the volume list show nothing of ours.
- [ ] **Step 8: commit** `test(spikes): disposable, memory-capped Airflow stack for A0`.

**Cost:** 14 GB for about 40 minutes; about 25 GB of images.

---

## Task 2: Record the two missing goldens from plain Airflow

Uses the Compose recorder in `tests/conformance`, not kind. Needs Task 1's preflight only. The recorder
runs one Airflow container with LocalExecutor, which gets a `mem_limit` of 6 GB.

**State today [C]:**
- `example_cosmos_cleanup_dag` has no golden. It cannot be recorded as it is: the DAG names
  `/opt/airflow/dbt/jaffle_shop` and the macro `purge_old_rows`, but the folder contains no dbt project,
  and the operator has no `profile_config`.
- `g2_dataset_conditions` has a golden written by Egret's own run.
- The image pins Cosmos 1.16.0.

**Files:**
- Modify: `lib/airflow.Dockerfile` (Cosmos 1.16.1), `lib/airflow` (image tag, docstring, `mem_limit`)
- Create: `projects/example_cosmos_cleanup_dag/dbt/` (`dbt_project.yml`, `macros/purge_old_rows.sql`,
  a seed `events` with 5 rows)
- Modify: `projects/example_cosmos_cleanup_dag/airflow/cleanup_dag.py`, `scenario.yaml`
- Create: `golden/provenance.json` in **every** project; `lib/tests/test_golden_provenance.py`
- Modify: `lib/guard` and its caller in `run.sh`; the README files of both goldens

**Interfaces — produces:**
`provenance.json = {"recorder":"airflow","airflow":"3.4.1","cosmos":"1.16.1","image_id":"sha256:…","dag_runs":["…"],"recorded_at":"…"}`

- [ ] **Step 1: failing tests** in `test_golden_provenance.py`:
  - `test_every_golden_names_airflow_as_recorder`: fails today for all projects
  - `test_g2_has_four_dag_runs_of_the_consumer_scenario`: provenance lists the runs of producers a, b, c
    and exactly two consumer runs
  - `test_a_golden_from_egret_is_refused`: `"recorder":"egret"` → comparison exits non-zero
- [ ] **Step 2: run** `make -C tests/conformance test`. Expected: these three fail.
- [ ] **Step 3: raise Cosmos to 1.16.1** and re-record `basic_cosmos_dag` and `starrocks_jaffle_shop`.
  Expected: `nodes.json`, `tables.json` and `assets.json` do not change. A change is a finding: write it
  down, do not accept it silently.
- [ ] **Step 4: make the cleanup example runnable.** The macro deletes seed rows older than
  `retention_days`, relative to a fixed date passed as an argument, so the golden does not depend on the
  day. Expected golden: 2 of 5 rows left, one node `macro.purge_old_rows` with success, no asset event.
- [ ] **Step 5: teach the recorder more than one DAG** (`g2_dataset_conditions` has four). It loads all
  four, unpauses them, triggers the producers in scenario order and waits for the consumer.
  Expected, from the project's own README: no consumer run after `raw_a` alone; one after `raw_a` and
  `raw_b`; still one after `raw_a` again; a second after `raw_c` alone.
  Plain Airflow may answer differently, because an asset condition resets after each run. If so, the
  Airflow result **is** the golden, and the difference goes into the findings note.
- [ ] **Step 6: reverse the guard.** `assert_no_airflow` becomes `assert_airflow_mode <expected|absent>`.
  The existing Egret-engine suite still needs `absent` until A9, so the default stays `absent`, and the
  recorder and spikes pass `expected`. Test both directions in `run-harness-tests.sh`.
- [ ] **Step 7: record**, run `make test` and `make mutate`. Expected: green, and no mutant survives.
- [ ] **Step 8: commit** `test(conformance): record goldens from plain Airflow 3.4.1 and Cosmos 1.16.1`.

`demo_dwh` is a private repository. Re-record it only where the clone credential already exists;
otherwise its provenance says `"cosmos":"1.16.0"` and the note says why.

**Cost:** 6 GB for Airflow and up to 8 GB for the engine, about 60 minutes.

---

## Task 3: K-2 — REST tokens signed by Egret

**Question:** does Airflow accept REST tokens signed by Egret through a local JWKS that also holds the
instance's key, with our own auth manager?

**What source reading already shows [D]:** `[api_auth] trusted_jwks_url` accepts a local path, excludes
`jwt_secret`, and must contain the public half of `jwt_private_key_path`. A token needs a `kid`. The same
key set validates REST and Execution API tokens; only the audience differs (`apache-airflow` by default
against `urn:airflow.apache.org:task`).

**Setup:** two EC key pairs, `egret-1` and `instance-1`, one JWKS file from a ConfigMap; Egret's private
key only in the fake Egret.

```text
AIRFLOW__API_AUTH__TRUSTED_JWKS_URL=/etc/airflow/jwks/jwks.json
AIRFLOW__API_AUTH__JWT_PRIVATE_KEY_PATH=/etc/airflow/keys/instance-1.pem
AIRFLOW__API_AUTH__JWT_KID=instance-1
AIRFLOW__API_AUTH__JWT_AUDIENCE=egret-airflow-a
AIRFLOW__API_AUTH__JWT_ISSUER=https://egret.example/a
AIRFLOW__CORE__AUTH_MANAGER=egret_spike.auth.EgretAuthManager
```

**Interfaces:** `EgretAuthManager(BaseAuthManager[EgretUser])` with
`deserialize_user(token) -> EgretUser`; `EgretUser(sub: str, email: str, op: "read"|"operate")`. Every
`is_authorized_*` allows `GET` for `read`, and all methods for `operate`, except connections and
variables, which are always refused (Egret owns them, spec 5.5).

- [ ] **Step 1: write `k2.sh` with the refusals first**; run it against stock Airflow. Expected: FAIL.

| Check | Pass |
|---|---|
| `no_token`, `expired`, `wrong_audience`, `wrong_issuer`, `no_kid`, `unknown_kid` | 401 each |
| `other_instance_token` (audience of B) | 401 on A |
| `alg_none`, and HS256 signed with the public key | 401 |
| `rest_token_on_execution_api` | refused |
| `task_token_on_rest_api` | refused |
| `read_token_triggers` | 403 on `POST dagRuns` |
| `read_token_lists` | 200 |
| `operate_token_triggers` | 200; the run records Egret's user in `triggering_user_name` |
| `connections_refused_even_for_operate` | 403 |
| `tasks_still_run` | A two-task DAG succeeds: the instance's own key still works |
| `every_v2_route_is_classified` | For each path in the instance's `/openapi.json`, a call without a token gives 401; the list of exceptions (health, version, login) is written down |

- [ ] **Step 2: implement** the auth manager. Run `k2.sh`. Expected: all PASS.
- [ ] **Step 3: rotation.** Add `egret-2` to the ConfigMap, sign with it, then remove `egret-1`. Measure
  the time until the new key is accepted and until the old one is refused. Pass: both without a restart,
  or the restart needed is written down.
- [ ] **Step 4: speed.** 200 sequential `GET dags` with a fresh token each. Pass: p95 at most 50 ms above
  the same call with a reused token.
- [ ] **Step 5: findings note, commit** `docs(spikes): K-2 findings`.

| Outcome | Change in the spec |
|---|---|
| All pass | 5.1: remove [K-2]; add the exact settings, one audience and issuer per instance, and the rotation steps |
| REST and Execution tokens are interchangeable | 5.1: stop calling the shared key set acceptable; use the fallback |
| Custom auth manager fails | 5.1: Egret exchanges a credential at the auth manager's token endpoint; add its storage to 5.5; run the same table |
| Rotation needs a restart | 10.4: rotation is a rolling restart of the API server |

**Needs:** Task 1. **Cost:** `core`, about 45 minutes.

---

## Task 4: K-3 — the release bundle

**Question:** does an Egret release bundle work across DAG processor, KubernetesExecutor, reruns,
rollback and cleanup?

**Interfaces:**

```python
class EgretReleaseBundle(BaseDagBundle):
    supports_versioning = True
    def __init__(self, *, base_url: str, environment: str, token_file: str, **kwargs): ...
    def initialize(self) -> None: ...            # download, verify SHA-256, unpack, then super()
    @property
    def path(self) -> Path: ...
    def get_current_version(self) -> str | None: ...   # release id, e.g. "r-0002"
    def refresh(self) -> None: ...
```

Fake Egret endpoints: `GET /bundles/{env}/current` → `{"release":"r-0002","sha256":"…"}` and
`GET /bundles/{env}/{release}.tar.gz`. Settings: `refresh_interval=10`,
`stale_bundle_cleanup_age_threshold=60`, `stale_bundle_cleanup_min_versions=1`,
`stale_bundle_cleanup_interval=30`.

Each release's DAG prints a marker, `r-0001` and so on, from the DAG file **and** from a helper module
beside it, so a mix of two versions is visible.

- [ ] **Step 1: write `k3.sh`; run it. Expected: FAIL.**

| Check | Pass |
|---|---|
| `new_release_is_seen` | DAG version changes within 60 s of moving the pointer, without a restart |
| `running_run_keeps_its_code` | A run started on r-0001 whose second task starts after r-0002 prints `r-0001` twice, from both files |
| `rerun_old_run` | Clearing a task of the r-0001 run prints `r-0001`. Record what "run on latest version" does |
| `rollback` | Pointer back to r-0001: the next new run prints `r-0001` |
| `cleanup_spares_running` | With the thresholds above, a run longer than 3 minutes still finishes on its version |
| `rerun_after_cleanup` | An old version removed from disk is downloaded again |
| `broken_import_is_reported` | A release with a syntax error shows in `importErrors`, and the old version still runs |
| `parse_timeout_is_not_success` | A DAG that sleeps past the parse timeout: confirmation (every expected DAG reports the release **and** no import error) says "failed" within 120 s |
| `bad_checksum`, `path_escape` (`../x` or a link in the archive) | Refused; nothing is written outside the bundle folder |
| `egret_down` | With the fake Egret stopped: existing runs whose code is on disk continue; a new worker pod fails with a clear message, and Airflow's retry succeeds afterwards |
| `two_pods_same_node` | 12 pods starting together never see a half-unpacked folder |
| `large_archive` | 1,000 models and 50 MB of packages: download and unpack at most 5 s per pod |

- [ ] **Step 2: implement** the bundle. Unpack into a temporary folder and rename. Run. Expected: PASS.
- [ ] **Step 3:** if `large_archive` fails, measure an archive cache on the node and note the cost.
- [ ] **Step 4: findings note, commit** `docs(spikes): K-3 findings`.

| Outcome | Change in the spec |
|---|---|
| All pass | 5.2: remove [K-3]; add the settings, confirmation time and archive size limit |
| `egret_down` hurts more than expected | 5.2: correct the row "Git host down: runs continue". Every fresh worker pod downloads from Egret, so Egret is now a run-time dependency; consider serving archives from the object store |
| Versioning, rerun or cleanup fails | 5.2: `GitDagBundle` on deploy branches owned by Egret; rerun the same table against it |

**Needs:** Task 1; shares Task 3's stack. **Cost:** `core`, about 75 minutes.

---

## Task 5: K-4 — pod identity, broker, secrets backend, engines

**Question:** do pod identity, broker, secrets backend and dbt work for Trino and StarRocks, including a
run longer than the token lifetime?

**Setup:** two namespaces, `af-a` and `af-b`, stand for two instances. The fake Egret maps `af-a` to
`shop/prod` and `af-b` to `shop/staging`. Worker pods get a projected token: audience `egret-broker`,
`expirationSeconds: 600` (the minimum Kubernetes accepts), and no default service-account token. DAG
processor and triggerer get only the bundle credential.

**Interfaces:**
- `POST /broker/token` with the pod token and `{"environment":"shop/prod"}` →
  `{"token":"<jwt>","user":"svc_dbt_shop_prod","expires_in":3600}`, or 403 `environment_not_mapped`
- `EgretSecretsBackend(BaseSecretsBackend).get_connection(conn_id) -> Connection | None`, set through
  `AIRFLOW__WORKERS__SECRETS_BACKEND`
- StarRocks: a profile with `openid_token_file` pointing at a file written by the same backend

**How the broker checks a pod token is itself a question.** `TokenReview` needs a cluster-wide right,
which contradicts spec 5.6. Checking the signature against the cluster's published keys needs none, but
does not notice that a pod was deleted. Try the published keys first, checking issuer, audience,
namespace and service-account name. Record both.

- [ ] **Step 1: write `k4.sh`. The production boundary comes first. Run it. Expected: FAIL.**

| Check | Pass |
|---|---|
| `a_cannot_get_b` and the reverse | 403, with an audit line in the fake Egret |
| `wrong_audience_pod_token`, `expired_pod_token`, `other_service_account` | 401 |
| `dag_processor_has_no_identity` | A DAG file that tries at parse time finds no token file, and a call with the bundle credential gets 401 |
| `triggerer_has_no_identity` | The same from a trigger |
| `a_cannot_use_b_api` | From `af-a`, the API server and database of `af-b` are unreachable |
| `no_metadata_db_from_task`, `no_kubernetes_api_from_task` | Connection refused or timed out |
| `trino_runs_as_service_account` | `SELECT current_user` in a dbt model gives `svc_dbt_shop_prod` |
| `starrocks_runs_as_service_account` | The same on StarRocks |
| `token_not_in_logs_or_xcom` | The JWT string appears in no log, rendered field or XCom |

- [ ] **Step 2: implement** broker, backend and network policies. Expected: PASS on Trino.
- [ ] **Step 3: long runs.** Engine token lifetime 120 s. Cases: (a) one model that runs 6 minutes;
  (b) 12 models of 40 s, one thread; (c) case b with a lifetime longer than the task timeout. Record for
  each engine at which second it fails and with what message. Expectation [A]: Trino checks every HTTP
  request, so (a) and (b) fail; StarRocks checks at login, so (a) passes and (b) fails when dbt opens a
  new connection. Pass for the question: (c) succeeds on both engines.
- [ ] **Step 4: pod token refresh.** A task that waits 12 minutes, then asks the broker, succeeds.
- [ ] **Step 5:** `stack down`, `stack up starrocks`, repeat the StarRocks rows.
- [ ] **Step 6: a second read.** QA receives the manifests and `k4.sh`, not the conclusions, and tries to
  get B's identity from A in at least two ways of their own.
- [ ] **Step 7: findings note, commit** `docs(spikes): K-4 findings`.

| Outcome | Change in the spec |
|---|---|
| All pass | 5.3: remove [K-4]; engine token lifetime = task timeout + 5 minutes, at most 14,400 s; write how the broker checks pods |
| Pod identity needs a cluster-wide right | 5.3, 5.6: per-instance secret, mounted in worker pods only; rerun the boundary rows |
| A run cannot outlive its token | 5.3: a dbt task has a hard timeout of 4 hours; the form says so |
| StarRocks fails | 8.2, slice A4: Trino first, StarRocks in its own slice |
| **The boundary fails in both forms** | Stop. The architecture has no production boundary |

**Needs:** Tasks 1, 3, 4. **Cost:** `core` 90 minutes, `starrocks` 45 minutes.

---

## Task 6: K-7 — Cosmos modes, cost per model, artifacts, DAG file form

**Question:** does `WATCHER` work with KubernetesExecutor and separate dbt environments, what does one
pod per model cost, can a cluster policy collect artifacts, and what does the portable file look like?

**What source reading already shows [D]:** the `WATCHER` producer does not support Airflow retries. Its
per-model sensors defer into the triggerer by default, so a model can cost two short pods, one to start
and one to finish. Upstream's benchmark (185 models: 8.9 minutes for `LOCAL`, 5.2 for `WATCHER` with 8
threads) used permanent Celery workers. It contains no pod start-up, so it does **not** answer this.

### Part A: section 10.3 comparison

| | Small | Large |
|---|---|---|
| Project | `basic_cosmos_dag` | `gen_large.py --models 300 --layers 6 --tests 300 --seed 1` |
| Tasks | as written | 300 models, one test each |
| Repetitions | 5 | 3 |

`demo_dwh` would be the more realistic large project, but it needs a private clone credential. Generated
models are `SELECT`s over a few rows in Trino's memory catalogue: engine time is almost zero on purpose,
so the result shows overhead. Repeat the large case once with a 10-second model to see how much of the
overhead remains visible in real work.

| Form | What runs |
|---|---|
| A `LOCAL` | One pod per model, one per test |
| B `WATCHER` | One producer with 8 threads, plus sensor pods |
| B2 `WATCHER`, `deferrable=False` | The same, with sensors that hold their pod |
| C single | One `DbtBuildLocalOperator` with `select`, 8 threads |

**Measured for every run:** wall time; number of pods; highest number of pods at once; pod start-up
(created → first line of the task); total CPU seconds and peak memory per pod; memory reserved
(request × lifetime, GB·s); API server and scheduler CPU; database connections. Short pods escape
metrics-server, so the pod template's wrapper copies `/sys/fs/cgroup/cpu.stat` and `memory.peak` to a
node folder on exit.

- [ ] **Step 1: write `k7.sh` and `k7_report.py`** with a unit test on recorded sample files:
  `test_totals_include_pods_that_lived_under_10s`, `test_a_missing_pod_file_fails_the_report`.
  Run. Expected: FAIL.
- [ ] **Step 2: implement; one warm-up run of each form, thrown away; then measure.** Expected raw file
  count = pods seen by the scheduler. A run with a missing pod is repeated, not averaged.
- [ ] **Step 3: compare the results.** Row counts and node outcomes of A, B and C must be equal.
- [ ] **Step 4: break one model** in the middle of the large project. Record for each form: time until
  the failure is visible, what is skipped, and what "clear the failed model" really reruns.

**Decision rule, fixed before measuring:**

| Result on the large project | Form default |
|---|---|
| Best per-model form uses ≤ 3× the CPU seconds **and** ≤ 2× the wall time of C | One task per model |
| Otherwise | One task per model up to N models, one dbt task above. N is where the fitted line crosses 2× wall time, rounded down to a multiple of 25 |
| Small project also misses both limits | One dbt task, with per-model results shown from `run_results.json` |

`WATCHER` replaces `LOCAL` only if Part B passes and it uses at least 25% less CPU or wall time.

### Part B: behaviour

| Check | Pass |
|---|---|
| `watcher_two_dbt_versions` | dbt 1.10 and 1.11 in separate virtual environments, chosen by path, both build |
| `watcher_producer_killed` | Delete the producer pod: no sensor hangs longer than 5 minutes, the run ends as failed or recovers, and no model is built by two processes at once |
| `watcher_clear_one_model` | Clearing one model builds only that model |
| `policy_adds_callback` | `run_results.json` and `manifest.json` reach the receiver, once per dbt call, on success **and** failure |
| `policy_keeps_authors_callback` | The author's own callback also runs, whether given as a function or a list |
| `policy_receiver_down` | The task still succeeds, and a warning is logged |
| `policy_not_bypassed` | Checked for `DbtDag`, `DbtTaskGroup` and a single operator |

- [ ] **Step 5: failing checks, implement the policy, PASS.**

### Part C: the portable file

- [ ] **Step 6:** one file, `orders_daily.py`, unchanged in both places: in the spike instance, and in
  the plain Compose Airflow of `tests/conformance` with an ordinary connection. The project path is
  relative to `__file__`, the manifest is `target/manifest.json` in the archive, the connection is an
  ordinary connection id. Pass: the same bytes run in both; `python -c "import orders_daily"` needs no
  Egret package.
- [ ] **Step 7: findings note** with the raw table, **commit** `docs(spikes): K-7 findings`.

| Outcome | Change in the spec |
|---|---|
| Any | 10.3: replace the open question with the table and the rule's result; 8.5: complete the example file |
| `WATCHER` passes | 8.2: default `WATCHER`, threads 8, with its retry limit explained |
| `WATCHER` fails | 8.2: default `LOCAL` |
| One dbt task wins | 8.2, 8.5 and section 7: the graph shows models from dbt results; clearing one model becomes a dbt `--select` run |
| Policy fails | 8.3: a visible callback line in the file |

**Needs:** Tasks 1, 4, 5 (Trino part). **Cost:** `core`, about 4 hours, the longest spike. It can be
split by form.

---

## Task 7: K-5 — graph, groups and grid from `/api/v2`

**Question:** can Egret build them for a large Cosmos DAG fast enough?

**Setup:** the 300-model DAG of Task 6 and a 1,000-model DAG that is only parsed. The grid needs 25 runs:
create them with the smallest possible task (`EmptyOperator`, same ids), not by building 25 times.

- [ ] **Step 1: write `k5.py`.** Pure functions `build_graph(tasks) -> Graph` and
  `build_grid(runs, task_instances) -> Grid`, tested on saved JSON: nodes, edges and groups equal those
  Airflow has in the DAG object (export them inside the pod with the Python API as the reference).
- [ ] **Step 2: measure**, 30 repetitions each, API server limited to 1 CPU:

| Check | Pass |
|---|---|
| Graph, 300 models | Edges identical; p95 ≤ 1 s |
| Graph, 1,000 models | Edges identical; p95 ≤ 3 s; ≤ 5 MB |
| Groups derived from the id prefix | Correct for Cosmos; list the cases that are wrong (`prefix_group_id=False`, ids with dots) |
| Grid, 25 runs × 600 tasks | p95 ≤ 2 s cold; ≤ 10 calls |
| Following a run by `updated_at` | One call per poll, ≤ 300 ms; no change missed in a full run |
| API server memory | Grows ≤ 200 MB over the test |

- [ ] **Step 3: findings note, commit** `docs(spikes): K-5 findings`.

| Outcome | Change in the spec |
|---|---|
| Pass | Section 7: remove [K-5]; write the calls and page sizes |
| Groups are wrong | Section 7: graph without groups for custom ids; propose the field upstream |
| Too slow | Section 8.3: the grid is served from the projection, and the first version has a simpler graph |

**Needs:** Task 6's project. **Cost:** `core`, about 45 minutes.

---

## Task 8: K-6 — logs

**Question:** live and stored logs through v2, with short-lived storage credentials limited to a prefix.

**Setup:** a labelled, capped RustFS container (1 GB) of our own, never the demo's. Remote logging to
`s3://logs/af-a/`. The broker issues storage credentials for that prefix through STS. Whether RustFS
supports STS with a session policy is unknown [A]; check that first. If not, use MinIO for the spike and
report the gap, because the demo ships RustFS.

- [ ] **Step 1: write `k6.sh`; expected: FAIL.**

| Check | Pass |
|---|---|
| `live_log` | A line printed by a running task is visible through `logs/{try}` within 10 s |
| `stored_log_after_pod_is_gone` | Complete text, 15 s after the pod is deleted |
| `killed_pod_log` | After an OOM kill: write down exactly what is lost |
| `a_cannot_read_b_prefix`, `a_cannot_write_b_prefix` | Access denied |
| `credential_expires` | A task longer than the credential's lifetime still uploads its log |
| `api_server_reads_without_write` | The API server's credential is read-only |
| `no_long_lived_key` | No static storage key in any pod's environment |
| `large_log` | 50 MB: first page ≤ 2 s; API server memory grows ≤ 200 MB |

- [ ] **Step 2: implement, PASS, findings note, commit** `docs(spikes): K-6 findings`.

| Outcome | Change in the spec |
|---|---|
| Pass | Section 7 log row and 5.6: remove [K-6]; state the pod-log right the API server needs |
| Stored logs fail | Egret reads stored logs from the object store; live logs stay on v2 |
| No STS in RustFS | 10.2: name the supported stores; one static key per instance and prefix elsewhere |

**Needs:** Task 5's broker. **Cost:** `core` + 1 GB, about 45 minutes.

---

## Task 9: K-9 — asset names

**Question:** do Trino and StarRocks tables get asset URIs from Cosmos that match Egret's catalogue?

- [ ] **Step 1: write `k9.py`** with a table of expected pairs, from Egret's
  `catalog.schema.table` to the asset. Run `basic_cosmos_dag` (Trino) and `starrocks_jaffle_shop`, each
  with `use_dataset_airflow3_uri_standard` off (the default [D]) and on, and with `LOCAL` and the mode
  chosen in Task 6. Read `/api/v2/assets` and `/assets/events`.
- [ ] **Step 2: pass** when one rule per engine turns every URI into exactly one catalogue table without a
  list of exceptions, and back. Cases to include: upper-case names, a dot in a quoted name, a custom
  schema, a snapshot, a seed, two instances writing the same table name in different catalogues, and
  the engine's host name changing (the URI must not then name a different table).
- [ ] **Step 3: findings note, commit** `docs(spikes): K-9 findings`.

| Outcome | Change in the spec |
|---|---|
| A rule exists | Section 7, assets row: the rule |
| It does not, or StarRocks emits nothing | Egret maps names from the dbt manifest: unique id → relation |

**Needs:** Task 6. **Cost:** 20 minutes in each profile; join it to Tasks 5 and 6.

---

## Task 10: K-1 — cost of one and several instances

**Question:** idle and loaded memory, CPU and database connections. Upstream recommends at least 4 GB per
installation [D].

**Setup:** profile `multi`, no engine. Instances are namespaces with their own database, role and keys on
one Postgres. Load: 100 tasks of 5 seconds, 12 pods at most, and the 300-model DAG parsed.

- [ ] **Step 1: write `k1.sh`.** For 1, 2 and 3 instances: wait 10 minutes, sample for 15 minutes every
  10 s, then the load. Record per component: working set (median, p95), CPU, database connections;
  scheduling delay (task ready → pod created).
- [ ] **Step 2: smaller layouts.** Repeat one instance with DAG processor and triggerer limited to
  512 MiB and with one parsing process. Record the smallest limits at which nothing restarts for 30
  minutes with the 300-model DAG.
- [ ] **Step 3: judge.**

| Measure | Pass |
|---|---|
| Idle memory of one instance, without Postgres | ≤ 2.5 GB |
| Idle CPU | ≤ 0.3 core |
| Loaded, without task pods | ≤ 4 GB |
| Second and third instance | Each ≤ 110% of the first |
| Database connections | ≤ 30 idle, ≤ 60 loaded, per instance |
| Scheduling delay under load | p95 ≤ 10 s |

  If three instances do not fit in 18 GB, that is the result. Do not raise the cap.
- [ ] **Step 4: findings note, commit** `docs(spikes): K-1 findings`.

| Outcome | Change in the spec |
|---|---|
| Pass | 10.3: numbers, Helm requests and limits, a sizing row per workspace |
| 2.5 to 4 GB idle | Section 4: the production/non-production split must be switched on by an administrator |
| More than 4 GB, or connections over the limit | Section 4: revisit the instance count; compare with option C; PgBouncer in 10.2 |

**Needs:** Task 1. **Cost:** 18 GB for about 3 hours, mostly waiting. Run it at night.

---

## Task 11: K-8 — scheduled builds and WAP

**Question:** what should a scheduled build write to in a WAP environment? A decision based on code, not a
measurement. No stack.

- [ ] **Step 1: read** the WAP phases in `crates/egret-dbt` (write, audit, publish), what a scheduled dbt
  job does in a WAP environment today, and the deploy gate. List file and line for: where the branch or
  staging schema is chosen, who publishes, what happens to two writers.
- [ ] **Step 2: compare three answers** in one table (effect on readers, on a running deployment, on
  reruns, code needed): (a) refuse such DAGs; (b) write directly to production tables; (c) write to a run
  branch, audit, publish as the last task of the DAG.
- [ ] **Step 3: test the claim that matters** with existing tests only: does a direct write to a table
  under WAP bypass the audit today? Name the test, or say that none covers it.
- [ ] **Step 4: findings note, commit** `docs(spikes): K-8 findings`.

**Pass:** one recommendation, each statement with a code reference. Unless (c) needs no new engine
feature, keep the spec's default: refuse, and say why. **Spec change:** 8.4.

---

## Task 12: Update the spec and close

- [ ] **Step 1:** apply the "what changes" text of each note to the spec. Remove every [K-n] mark that is
  answered. `grep -n "K-[1-9]"` on the spec must return only section 12 and links to findings.
- [ ] **Step 2:** section 12 gets a result column with a link to each note.
- [ ] **Step 3:** update section 11 (risks) and the plans of A3 to A5, if they exist.
- [ ] **Step 4:** list decisions that belong to the owner: a changed form default, a changed instance
  count, StarRocks later. Everything else is settled in the notes.
- [ ] **Step 5:** run the cleanup below. Commit `docs(specs): Airflow programme updated with A0 results`.

**Exit bar (spec section 13):** each question has a measured answer, and the spec is updated.

---

## Machine cost

Estimates, not measurements: clock time of the stacks, without writing or fixing the spike code. [A]

| Task | Memory cap | Stack time |
|---|---|---|
| 1 Safe stack | 14 GB | 0.7 h |
| 2 Goldens | 14 GB | 1.0 h |
| 3 K-2 | 18 GB | 0.75 h |
| 4 K-3 | 18 GB | 1.25 h |
| 5 K-4 | 18, then 20 GB | 2.25 h |
| 6 K-7 and 10.3 | 18 GB | 4.0 h |
| 7 K-5 | 18 GB | 0.75 h |
| 8 K-6 | 19 GB | 0.75 h |
| 9 K-9 | 18, then 20 GB | 0.7 h |
| 10 K-1 | 18 GB | 3.0 h |
| 11, 12 | none | 0 |
| **Total** | **never above 20 GB** | **about 15 h, up to 45 GB of disk** |

## Who does what

Tasks 1, 3, 4, 5 and 6 go to Egret Backend, because they touch identity, isolation or the machine.
Tasks 2, 7, 8, 9 and 10 can go to a DS bot with this plan; each adds at least two mutations of its own to
the check script (for example: accept any audience, skip the checksum) and shows that a check turns red.
QA reviews after each task, at most two rounds of fixes. **One bot at a time holds the stack.**

## Kế hoạch dọn dẹp

| What | Created by | Who removes it | When |
|---|---|---|---|
| Worktree `wt/plan-airflow-a0a1`, branch `docs/plan-airflow-a0-a1` | this plan | Lead: `git worktree remove`, `git worktree prune` | Right after merge |
| Worktree `wt/airflow-a0`, branch `spike/airflow-a0` | Tasks 1 to 12 | Lead | Right after merge |
| Cluster `egret-airflow-a0`, its kubeconfig | 1, 3 to 10 | The bot running the spike: `stack down` | End of every spike and every working day |
| Trino, StarRocks, RustFS containers and volumes with label `egret.io/spike=airflow-a0` | 5 to 9 | The same bot | End of the spike |
| Compose project and volumes of the recorder | 2 | The recorder; the bot checks with `docker ps -a` | End of each recording |
| Image `egret-spike-airflow:*`, `kindest/node`, Calico images | 1 | The bot running Task 12 | End of A0, by name. Trino and StarRocks images stay if the demo or conformance uses them |
| Image `egret-conformance-airflow:…cosmos1.16.0…` | before | The bot running Task 2 | Once 1.16.1 goldens are merged |
| Generated dbt projects, archives, raw samples | 6, 7, 10 | The bot; the summary table stays in the note | End of the spike |
| `tests/spikes/airflow/` | 1 | The builder of A4 | When A4 has real tests for K-2 to K-4 |

No task creates a private Rust `target` or `node_modules`. Before each assignment: `df -h /` shows at
least 200 GB free. At the end of A0, Lead also runs the usual batch cleanup: merged worktrees, private
`target` folders outside `/home/viethq/.cache/egret-target`, and old images in dind1
(`docker exec egret-runners-dind1-1 docker image prune -af --filter until=72h` and
`builder prune -af`).

## Open questions

| # | Question | Default |
|---|---|---|
| 1 | Raise `fs.inotify.max_user_instances` from 128 to 1024? It needs sudo | No. Keep 12 task pods; ask only if Task 1 shows the error |
| 2 | Use `demo_dwh` as the large project? It needs a private clone credential | No. Use the generated project |
| 3 | May K-1 and K-7 take the machine at night? | Yes, when CI is idle, with the watchdog on |
| 4 | Thresholds of Task 6 (3× CPU, 2× time) and Task 10 (2.5 GB idle) are ours, not the owner's | Use them; show the raw numbers with the result |
