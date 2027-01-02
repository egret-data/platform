# A5 spike 3: clear by exact execution ids

Spike for the A5 design (section 7). Airflow 3.4.1 from the local `egret-airflow:3.4.1` image, PostgreSQL,
LocalExecutor, one container each; K-10's bundle and `lib.py`. The image's Egret policy and auth manager were off.
Added to K-10's stack: a triggerer, and a second API server that only the tasks talk to, so that pausing it holds a
task in `queued` while the public API goes on answering.

Repeat: `tests/spikes/airflow/a5-clear/run_all.sh` (empty stack, every row, `stack.sh down` at the end; about 30
minutes). A script cannot be run twice on the same stack: release names and run ids are fixed.

"The clear" below is what section 7.1 sends: `task_instance_ids`, `only_failed`, `only_running`, both directions and
`include_later_loop_iterations` false, `run_on_latest_version` false, `prevent_running_task` true.

**Times are rough.** The machine was shared; the load average went from about 12 to 178 during the runs.

The DAG of row 1 is the one of the frontend's fake: `wait_for_orders`, groups `stg_orders` and `fct_sales` (`run`,
`test`), `send_report`, **assumed to be one chain**; `fct_sales.run` failed.

| Row | Measured | Holds | Consequence |
|---|---|---|---|
| 1 Previews | `fct_sales.run` alone, or with `only_failed`, or with upstream and `only_failed`: that task. Upstream: it and the three before it. Downstream (with or without `only_failed`): it, `fct_sales.test`, `send_report`. Both: all six; with `only_failed` the last three. Whole run: all six; `only_failed`: the last three (`upstream_failed` counts as failed) | Lists measured. **Not compared with picture 10b**: the picture was not at hand | Whoever has the picture compares these lists |
| 2 Clear by the ids of each preview | All 10: exactly the previewed tasks got a new id. With downstream, or the whole run: run `success` (6 of 10). Without downstream (4 of 10): the tasks after `fct_sales.run` stayed `upstream_failed` and the run `failed` again | Ids: yes. "Run ends with success": only when the selection holds what did not run | Not the failure the plan's fallback is for (`task_ids` would select the same). The dialog should tick downstream by default, or say that the later tasks stay not run |
| 3 Same request again; ten at once | Again: `404` "not current", before and after the run ended. Ten at once, six rounds over two full runs: one `200` each; the nine others `409` "changed before clearing", in one round 4 × `409` and 5 × `404`. Tries went up by one. 0.01–3 s for one, 0.08–0.34 s in the bursts | Yes: one clears | Egret must treat `404` and `409` alike: "The tasks have changed" |
| 4 One of five stale / running / queued | Stale: `404`, nothing changed (dry run too). Running: `409` "Cannot clear running task instances", nothing changed; the **dry run answers `200`**. Queued: `200`, all five cleared; the queued execution never started (its worker's start got `410`), is kept as a failed try that did not start, and the task ran as the next try | Yes | A preview does not warn of a running task: Egret reads states itself. A queued task is cleared without a word; its try number goes up by two |
| 5 Setup, failed work, teardown | Ids of `work` and `after`: the setup did **not** run again. With the setup's id: it ran before `work`. With the teardown's id too: setup, work, teardown. A preview by `task_ids=[work]` already lists setup and teardown; the preview of a whole run with `only_failed` lists neither | Ids alone: **no**. Adding the setup's id: yes | The preview adds the setup (and its teardown) itself and lists them, as the plan says. Needed at least for "the failed tasks of a run" |
| 6 Mapped task | One copy's id clears that copy; all three clear all. An id in `whole_expansion_ids` clears every copy. After the list shrank from 3 to 2, the third copy stays listed as `removed`: its old id is `404` (also beside a live id, nothing cleared), its present id is accepted (`200`) and it stays `removed` | Yes | Leave `removed` copies out of the preview. Never send `whole_expansion_ids` unless the person chose all copies |
| 7 1,000 and 1,001 ids | Both `200`, three times each per full run; Airflow has no limit there. Request 40 kB, answer 1.0 MB. Dry run 0.8–1.8 s (one first call of an earlier run 6.8 s), clear 4–12 s. Listing 1,001 task instances in pages of 100: 0.3–0.9 s | Yes | The limit of 1,000 is Egret's own. The send needs a timeout well above 12 s, and a slow answer ends as `unsure` |
| 8 Clear on a paused DAG, and `draining` | Clear then `draining`: run finished, no scheduled run in the 35 s after (interval 30 s), DAG `paused`; a run that stood still finished too. `draining` then clear: the same **while it was still draining**. With nothing running `draining` turned into `paused` after 2.1–5.2 s, and a clear sent after that left the run `queued` (watched 45 s); `draining` sent again finished it | Yes, in the order of the design | Clear first, then `draining`. Never the other way round |
| 9 `draining` 60 s late, and twice | Nothing ran during the 60 s. Then the same end; the second `PATCH` answered `200` | Yes | The loop may set it late and more than once |
| 10 `POST dagRuns`, ten at once | Three rounds: one `200`, nine `409` "Unique constraint violation", one run, DAG drained once and `paused`. The same id after the end: `409`, DAG stays `paused`. A `bundle_version` that is no longer current: `404` if the DAG did not change since (its one version row moved on), `200` if it changed and had run in the old one | Yes | `409` on the run id means "already started". Send the current release only; a `404` for the version means it moved, not that the DAG is gone |
| 11 Refusals | Version not loaded (files there or not): `404` "does not have a version for bundle_version", no run. A DAG whose file no longer loads, or never did: `404` "Dag … not found", no run. Parameter without default: `400` "No value passed", no run, DAG not drained; with the value `200` | Measured | "File does not load" and "not in the release" are both `404`: Egret tells them apart from its own copy |
| 12 `PATCH` run to `failed` | Running, deferred, rescheduling → `failed`; queued and not started → `skipped`; done stays. The teardown **ran**, and until it ended the answer and the run said `running`; `failed` 5–8 s later (teardown of 3 s). Without a teardown the answer said `failed` at once. No process of the running task was left 30 s later | Measured | Stop dialog: "Tasks that run are stopped, tasks that wait do not start. Clean-up tasks still run." The loop must not take `running` in the answer as a failed stop |
| 13 On again after 3 missed schedules (20 s, 65 s paused) | `catchup=True`: the three missed ones and then the regular ones, 5 runs after 26 s (3 of them within 6 s in one run, 1 under load). `catchup=False`: one at once (the latest missed), 2 after 26 s | Yes, as K-10 | The switch asks first for `catchup=True`, as 7.3 says |

## Also seen

- K-10's `stack.sh` does not work from an empty stack as committed: it is not executable, and the DAG processor exits
  when `releases/current` does not exist yet. `a5-clear/stack.sh` calls it with `bash` and writes a pointer to an empty
  release first.
- A release name that the DAG processor has seen is not parsed again, even if the files under it changed.

## Not run

- Pods and KubernetesExecutor; Egret's auth manager (it refuses the `PATCH` of row 12 until A4's task 11).
- The real queued task was made by holding the task API, not by a busy executor.
- DAGs with loops; `include_past` and `include_future`.
- A preview by `task_ids` with `only_failed` on the setup DAG of row 5.
