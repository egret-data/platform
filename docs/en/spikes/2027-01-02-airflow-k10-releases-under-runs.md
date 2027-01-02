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
