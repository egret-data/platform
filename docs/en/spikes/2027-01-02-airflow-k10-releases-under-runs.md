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
