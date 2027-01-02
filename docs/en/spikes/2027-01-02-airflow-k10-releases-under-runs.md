# K-10: releases under runs

Spike for the A4 design (sections 2, 4.4, 7.3). Airflow 3.4.1 from the local `egret-airflow:3.4.1` image with
PostgreSQL and LocalExecutor; API server, scheduler and DAG processor in one container each; a versioned bundle over a
folder (`tests/spikes/airflow/k10/spike_bundle.py`). The image's Egret policy and auth manager were switched off.

Repeat: `cd tests/spikes/airflow/k10 && ./stack.sh up && python3 m1_stranded.py` (one script per point);
`./stack.sh down`.

| Claim of the design | Measured | Holds | Consequence |
|---|---|---|---|
| 1. A run on a paused DAG does not advance | The running task ended; the next one was not started for 45 s; run stayed `running`. A run triggered while paused stayed `queued`. Unpaused: success after 5 s | Yes | A try cannot pause DAGs whose runs must go on |
| 1. A run of a DAG that left the release does not advance | Same: running task ended, next not started, run `running`, DAG `is_stale` | Yes | As 4.4 says: fail it before pointing |
| 1. Such a run can be resumed (7.3) | DAG back in a later release: the same run finished with success 4 s after the confirmation, without any action | Yes | 7.3 "go on when r7 is back" holds |
| 2. `drain_dag` lets this run and the active ones finish, creates no scheduled run, pauses afterwards | DAG went `draining`, no scheduled run was created, paused 28 s later when the last run ended | Yes | 7.3 `draining`/`running` holds |
| 2. The same when runs fail | Runs `failed`, DAG paused after 29 s | Yes | A failed try run still ends the drain |
| 2. Draining survives a scheduler restart | State stayed `draining`. With LocalExecutor the restart killed the running tasks, and the run was still `running` after 90 s, so the DAG was not paused yet (see point 4) | State yes | A drain can last as long as the slowest stuck task |
| 2. Ending a drain early | `scheduling_state=active`: ends the drain, one scheduled run appeared within 25 s. `paused`: ends the drain, the unfinished runs (the triggered one too) stop advancing | Measured | `stopping` must mark runs failed, not only pause |
| 3. A DAG unchanged between releases keeps one version row, moved to the new release | `dag_version` has one row; after the second release it names the new one, while the old run keeps `bundle_version` = old. The run's `dag_versions` shows the new release | Yes | As claimed: read the release from the run's `bundle_version`, never from its DAG version |
| 3. A task of the old run uses the old release | The task started after the new release ran the old files | Yes | |
| 3. Such a task starts without the version's extra data | Bundle got `version_data={'release': old}` for the task before the switch and `None` for the task after it | Yes | Ask Egret for the checksum by version, as designed |
| 3. Clear uses the release of the run | `run_on_latest_version` false or omitted (defaults): old release. `true`: new release, and the run's `bundle_version` changes | Yes | Sending `false` is right |
| 2. Clear after the drain has ended | The DAG is `paused`; the cleared run stayed `queued` for 30 s | New | A Clear on a run of a paused (drained or tried) DAG does nothing until it is switched on; the page should say so |

Point 3 was measured with LocalExecutor, where the bundle is built from the same task payload as in a pod; that pods
get the same is **open** for a cluster.
| 4. Running tasks go on over a restart of the DAG processor | `docker restart` 0.7 s; run ended in success | Yes | |
| 4. The same for the API server | Restart 4.1 s, API answered 7 s later; the 25 s task ended in success | Yes, for an outage of about 11 s | A longer outage was not measured |
| 4. The same for the scheduler | Restart 10.4 s. With LocalExecutor the task dies with the scheduler; task and run were still `running` more than 3 minutes later | **No for LocalExecutor** | 4.2 "Running tasks go on" needs the executor named. KubernetesExecutor (tasks are separate pods): **open**, needs a cluster |
| 6. A release of 50 DAG files is confirmed well within 60 s | Three releases: 4.1 s, 10.7 s, 11.8 s (refresh interval 10 s, small files) | Yes | Files that are slow to import were not measured |
| 6. An import error shows | 7.7 s after the pointer moved; the 50 good DAGs of that release were not all confirmed at that moment | Yes | Do not take the first import error as proof that the rest has loaded |
| 4. What happens to the task the scheduler restart killed (LocalExecutor) | Marked `failed` about 5 minutes after the restart (by its end time; the default heartbeat timeout is 300 s); no retries were set. The run was still `running` about a minute later: its final state, and a retry, were **not observed** | New | Restarting on map/unmap costs an attempt and about 5 minutes on LocalExecutor |
| 5. After a pause, `catchup=True` runs every missed interval | 10 s schedule, paused about 65 s: 7 runs right after unpausing | Yes | A short schedule stands for hours here; a pause of real hours was not run |
| 5. After a pause, `catchup=False` runs the latest missed one | 2 runs in the 8 s after unpausing: the latest missed interval and the next regular one | Yes | As 7.3 says |

Not run: a scheduler restart while a run of a removed DAG is stranded; draining with KubernetesExecutor; anything on a
cluster (**open**: rows 3 and 4 with KubernetesExecutor, and the four bold rows of section 2 in pods). The scripts of
points 5 and 6 reuse the stack of `stack.sh`; `K10_STUCK=<seconds>` makes `m4_restart.py` wait for a stuck run.
