# A0 Task 1: safe, disposable stack

Task 1 steps 5–8 of `docs/en/plans/2026-12-25-airflow-a0-spikes-plan.md`, core profile. Run on
2026-12-30 from branch `test/airflow-a0-spikes` (base `c735e4425`). Lead's decision of the same day
corrected the `hog_dies_inside_node` pass criterion to the node's own cgroup counters; the plan table
on `docs/plan-airflow-a0-a1` is updated in `d6f2ecfe9`.

## Question

Does one kind node capped at 14 GB (no swap) hold every pod of a 20 GB leaking pod inside the node;
does overcommit stay Pending; is a NetworkPolicy enforced; do 40 pods start; and does Airflow 3.4.1
install and run a trivial DAG as a KubernetesExecutor pod in `af-a`?

## Answer

**Yes, with one limit: inotify.** The leaking pod is killed inside the node at the cap; overcommit
stays Pending; the deny policy is enforced; all 40 pods start, but containerd cannot create its
inotify OOM watches (`fs.inotify.max_user_instances=128`, `fs.inotify.max_user_watches=65536`; 142
`too many open files` lines), so `forty_pods_start` fails on that count. Keep 12 task pods and the
sysctl unchanged (open question 1 stays No) and only record the value.

Airflow works: API server, scheduler, DAG processor and triggerer roll out; the API server health
endpoint answers 200; two `a0_smoke` runs succeed as KubernetesExecutor pods in `af-a` and their pods
are deleted afterwards.

## Commands to repeat

```sh
cd tests/spikes/airflow
python3 -I tests/hog_test.py        # pure decision on recorded values
bash tests/machine_test.sh          # 12 passed
lib/machine.sh preflight core
stack up core --no-airflow          # 90 s: watchdog, kind, cap before Calico, Calico
stack verify                        # cap, overcommit, policy, forty, hog last
stack airflow                       # 160 s: images, Postgres, migrate, four components
stack smoke                         # components + health + DAG pod in af-a + pod deleted
stack down
```

Raw output of the run: `/tmp/egret-a0-results/` (`hog.txt`, `hog.log`, `overcommit.txt`,
`forty.txt`, `watchdog.log`).

## Checks and measurements

### Containment (`stack verify`, in this order)

| Check | Measured | Verdict |
|---|---|---|
| `cap_is_set` | docker `Memory`=`MemorySwap`=15032385536; node cgroup `memory.max`=15032385536, `memory.swap.max`=0 | PASS |
| `overcommit_stays_pending` | room for 24 pods of 512 MiB; 24 Running, 16 Pending for memory | PASS |
| `policy_is_enforced` | reached before=1, refused under deny=1, reached after=1 | PASS |
| `forty_pods_start` | all 40 Ready=1; **142 lines `too many open files`** (containerd `failed to watch oom events`) | FAIL (inotify only; all pods started) |
| `hog_dies_inside_node` | exit 137; node `oom_kill` 0 → 2; `memory.peak` 15032385536 = cap; `swap.current` 0; host `MemAvailable` 50861692 → lowest 40165328 kB (drop 10445 MiB); node Ready; allocated 12288 MiB | PASS |

`hog_dies_inside_node` is a pure decision in `lib/hog.py` (`tests/hog_test.py` runs the recorded core
values and the negative cases). Mutants of the decision: oom_kill-rise check removed → 2 tests fail;
drop limit doubled (accepts 16 GB) → `test_drop_of_16_gb_fails` fails; Ready check removed →
`test_node_ready_fails` fails.

### Airflow

| Item | Measured |
|---|---|
| components | api-server, scheduler, dag-processor, triggerer rollouts done; `smoke_components` PASS: three deployments available, API server `/api/v2/monitor/health` returns 200 |
| DAG run 1 | `manual__2026-12-30T08:50:53Z` → success 08:54:23Z; KubernetesExecutor pod `a0-smoke-hello-u7bueg66` in `af-a`; pod deleted 09:00:21Z |
| DAG run 2 | 09:03:08Z; pod `a0-smoke-hello-22yv14ua` in `af-a`; success; `smoke_worker_pod_deleted` PASS |
| pod template | request and limit 512 MiB, limit 1 CPU; `DELETE_WORKER_PODS=True`; pod gone after success |

The first run's pod start took 3 m 11 s (first unpack of the 3.5 GB image), and its status update and
deletion took ~6 min because containerd's task cleanup timed out after the 40-pod test. The second
run was clean and fast.

### Numbers

| Item | Value |
|---|---|
| stack up without Airflow | 90 s (kind 26 s, cap, Calico) |
| Airflow on top | 160 s (load images 98 s, Postgres 26 s, migrate 24 s, rollouts 12 s) |
| total up | 250 s |
| node memory idle (4 components + Postgres) | cgroup `memory.current` 6,695,063,552 B (6.24 GiB): anon 2.18 GiB, file 3.72 GiB; `docker stats` 2.705 GiB (19.3% of cap) |
| node memory at 12 pods (12 × 512 MiB request+limit) | `memory.current` 6,840,045,568 B (6.37 GiB): anon 2.21 GiB; `docker stats` 2.808 GiB (20.1%); pods' own `memory.current` sum 60 MiB |
| disk, host images | egret-spike-airflow 3.47 GB, kindest/node v1.37.0 1.34 GB, postgres:16 668 MB, python:3.12-slim 179 MB, busybox 6.8 MB = 5.86 GB |
| disk, node store | `/var/lib/containerd` 5.9 GB (image copy including Calico ~280 MB); total about 12 GB |

## What surprised us

- The kubelet reports the hog container as `Error` with exit code 137, not `OOMKilled`: a pod without
  a limit is killed by the node's cgroup, so the node's own `oom_kill` counter is the proof.
- The first worker pod takes ~3 min to start (first unpack of the 3.5 GB image); later ones start in
  seconds.
- After 40 pods, with `fs.inotify.max_user_instances=128`, containerd logs `failed to watch oom
  events … failed to create inotify fd: too many open files` 142 times. Task cleanup then timed out:
  kube-controller-manager restarted once and the first smoke pod's completion/deletion took minutes.
  It cleared by itself; the second smoke run was clean.
- Node `memory.events` `max` rose to 2205 during image load and Airflow start (page cache reaching the
  14 GB cap and being reclaimed); no OOM kill besides the hog's 2.
- The CI right of way fired once: a CI job started between preflight and cluster creation; `stack up`
  took the stack down and exited 75, as designed.

## What changes in the spec

Nothing required from Task 1. For the sizing page (10.3): this layout idles at about 2.2 GiB anon
(2.7 GiB without page cache) per instance, and 12 × 512 MiB task pods add only about 0.1 GiB of node
memory. Keep `AIRFLOW__CORE__PARALLELISM=12` and the default sysctl (`fs.inotify.max_user_instances=128`,
`max_user_watches=65536`); open question 1 remains No.

## Not verified

- The watchdog never fired in anger (`MemAvailable` stayed ≥ 38 GB); its kill path is covered by
  `tests/machine_test.sh` stubs only.
- One sample per measurement; core profile only (`starrocks` and `multi` profiles not run here).
- The cause of containerd's task-delete timeouts after the 40-pod run was not traced.

## Left running

Nothing. `stack down`: no `egret.io/spike=airflow-a0` containers or volumes, no
`io.x-k8s.kind.cluster=egret-airflow-a0` container, `kind get clusters` has only the unrelated `egret`
cluster, the state directory is removed and the watchdog unit is inactive; `~/.kube/config` is
untouched. Local spike images remain for the following tasks (Task 12 removes them).
