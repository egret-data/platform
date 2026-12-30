# A0 Task 4 (K-3): the Egret release bundle for Airflow 3.4.1

Run on 2026-12-31 from branch `test/airflow-a0-spikes`: `tests/spikes/airflow/k3.sh` on the `core`
kind cluster (14 GB node, KubernetesExecutor). Final run: **39 `PASS`, 2 `FAIL`**, both the same
behaviour (a broken release, below). 17 K-3 unit tests passed before the cluster runs. Code under
test is the spike's `egret_spike/bundle.py` against a fake Egret, not product code.

## Question

Does a release bundle work across DAG processor, KubernetesExecutor, reruns, rollback and cleanup?

## Answer

**Yes, with three limits**, so the `GitDagBundle` fallback is not needed for versioning, reruns,
rollback or cleanup:

1. A release with a file that does not import stops **new runs** of the Dags in that file.
2. A task pod that cannot download its release is noticed only after the task heartbeat timeout
   (300 s), with no reason on the task.
3. The DAG processor keeps every release it has downloaded.

## Six risky assumptions

| # | Assumption | Answer | Evidence |
|---|---|---|---|
| 1 | A bundle download that fails at task start ends in `up_for_retry`, not a hard failure | **Yes, with this limit:** only after about 300 s | `up_for_retry` after 311 s; the pod had ended `Succeeded` within seconds. See below. |
| 2 | The DAG processor picks up a changed bundle path under the same file names within 60 s | **Yes** | 16 confirmations over two runs took 5–12 s; tasks report the new file and helper markers. |
| 3 | A broken release leaves new runs on the old version | **No** | Trigger returns HTTP 404 `Dag with dag_id: 'k3_release' not found`; the Dag is `is_stale: true`. Still so 90 s later. |
| 4 | `version_data` reaches the task pod | **Yes** | The pod's arguments carry `version_data.sha256`; after the fake Egret restarted it served 28 archive requests and 0 `{release}.json` requests (the fallback when the checksum is missing). |
| 5 | `latest_dag_version.bundle_version` follows a rollback | **Yes** | Pointer back to `r-0001` confirmed in 9 s and 5 s; the next run used `r-0001`. |
| 6 | The processor's timeout log line matches the pattern | **Yes** | `Processor for DagFileInfo(rel_path=PosixPath('k3_other.py'), ...) ... has been running for 20.15 seconds, exceeding the timeout of 20.00 seconds. Killing it!` |

## What holds

| Check | Result |
|---|---|
| Download token | Without it 401; with it 200. |
| Run spanning a release | Both tasks ran `r-0001` although `r-0002` was confirmed between them; the next run used `r-0002`. |
| Rerun | A cleared task ran `r-0001` again. With `run_on_latest_version=true` it ran `r-0002` while the untouched task stayed on `r-0001`. |
| Releases during a long run | Two more releases confirmed; the long run finished on `r-0001`; an old run cleared afterwards succeeded. |
| Broken import | Not confirmed; `importErrors` names the file. The other file's Dag moved to the new release. |
| Parse timeout | Not confirmed; `importErrors` is **empty**; only the processor log says why. |
| Bad checksum, path escape, link in archive | Refused with a reason; nothing unpacked or written outside; the next good release was picked up. |
| Fake Egret stopped | The running task finished. The next task ended `up_for_retry` and succeeded after Egret returned, on the same release. |
| 12 runs triggered together | 12 of 12 succeeded on `r-0012`. |
| 1,000 models and packages, 52,470,105-byte archive | Confirmed in 9 s. Fetch and unpack in a task pod: 0.14 s, 0.14 s (run 1: 0.18 s, 0.14 s), inside the cluster. |

The measured values are in `$A0_OUT` (default `/tmp/egret-a0-results`): `k3-run1.log`, `k3-run2.log`,
`k3-notes.txt`, `k3-outage-second.log`. These files are not in git.

## Why a failed download takes 300 s to show

The bundle is initialised before the task reports anything. The task process exits 1 (the pod log has
`Top level error` with `BundleError: cannot reach Egret for release r-0012 ... Connection refused`).
The supervisor infers `final_state: up_for_retry` from the exit code, and
`update_task_state_if_needed` sends an inferred state only if it is **not** in
`STATES_SENT_DIRECTLY`, which contains `UP_FOR_RETRY`. So nothing is sent. The supervisor exits 0,
the pod ends `Succeeded` and is deleted, and the task stays `running` until the scheduler fails it for
a missing heartbeat.

The log lines and the run are measured; the cause is read from the 3.4.1 source. By the same source,
a task with no retries left would be reported `failed` at once (not run). Any startup error before the
first report should behave the same way, not only ours (not run).

## Cleanup

Stale bundle cleanup was configured with 60 s, 1 and 30 s thresholds. The DAG processor removed nothing: after
run 2 it held 10 releases (`r-0001`–`r-0008`, `r-0012`, `r-0013`, 55 MB), including the broken and the
timed-out one. In 3.4.1, cleanup works from tracking files that task runs and callbacks write (read
from source), and the processor's parsing writes none. Every task pod has its own disk, so "cleanup
spares a running release" and "two pods on one disk" pass trivially here and say nothing about shared
disks or other executors.

## Commands

```bash
bash tests/spikes/airflow/k3.sh                    # builds, runs, takes the cluster down
K3_KEEP_STACK=1 bash tests/spikes/airflow/k3.sh    # leaves it up; then: tests/spikes/airflow/stack down
bash tests/spikes/airflow/tests/run_unit_tests.sh
```

## What the product design must do differently (spec 5.2)

1. **Check a release before pointing at it.** Import every Dag file in the image Airflow runs, and
   refuse the deployment on error or on a parse slower than the timeout. The pointer rollback alone
   leaves a window with no new runs.
2. **Keep the pointer rollback, and say what it covers.** Replace "A broken release leaves runs on the
   old version" wherever assumed: from the parse until the pointer is back, the affected Dags accept no
   trigger. Confirmation must time out quickly (5–12 s is normal here).
3. **Do not rely on `importErrors` for the reason.** A parse timeout leaves none; show "not confirmed in
   time" and point at the processor log.
4. **"Egret down" row:** replace "relies on Airflow's retry" with: each attempt takes about 300 s to
   fail, shows no reason on the task, and uses up a retry. An outage longer than
   retries × (300 s + retry delay) fails the run. To shorten it: serve archives from the object store,
   retry the download inside the bundle for a bounded time, or lower the heartbeat timeout; report the
   supervisor gap upstream.
5. **Task logs:** keep remote task logging. A pod's log is gone seconds after it ends, and here it was
   the only place with the reason.
6. **Retention:** Egret must keep every release a run may be cleared on. The DAG processor needs its
   own disk limit or a sweep; Airflow's cleanup does not free it.
7. **Reruns:** `run_on_latest_version=true` can leave one run with tasks from two releases. Decide
   whether Egret's UI offers it.
8. Add the settings used here (bundle list, processor interval and timeout, archive size limit,
   confirmation time) and remove the `[K-3]` mark.

## Design question for K-4

Worker pods mount the bundle token, and worker pods run project code, so that code can read the token.
In this spike one token fetches any release of any environment. Which releases and environments should
a worker's credential cover, and for how long?

## Not tested

- A rollback to the previous release straight after a broken one (recovery was shown with a new one).
- Scheduled runs, and runs already in progress, while a Dag is stale.
- Downloading from a real Egret or an object store, and more than one DAG processor.

## Checks that were wrong in the harness

No expected result was changed.

- "A new pod cannot start" waited 180 s, less than the heartbeat timeout; it now waits up to 420 s.
- "The failed pod says why" looked for the pod afterwards; it now reads the log while the pod exists.
- While the release is broken, a refused trigger now waits 10 s for a run, not 420 s. The check still fails.

## What was left running

Nothing: cluster `egret-airflow-a0` deleted, watchdog stopped, image `egret-spike-airflow` removed.
