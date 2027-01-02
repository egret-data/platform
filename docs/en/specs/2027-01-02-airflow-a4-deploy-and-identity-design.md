# Slice A4: Deploying DAGs, the try, and the identity of a run

- **Status:** approved by the owner on 2027-01-02, with the three recommendations of section 16. Nothing in it is built.
- **Programme:** `2026-12-25-airflow-cosmos-programme-design.md`, slice A4. **Builds on** A3
  (`2027-01-01-airflow-a3-managed-airflow-design.md`), above all its sections 6 and 11.
- **Screens:** pictures 3a, 3b and 5 and the check "DAGs load" of picture 4, approved by the owner on 2027-01-02.
- **Marks:** [M] measured in a spike (`docs/en/spikes/2026-airflow-a0/`), [R] read in the source of Airflow 3.4.1 for
  this document, not run, [C] read in Egret's code at `ae6b80c9b`, [?] not tried. Without a mark: a decision.

## 1. Goal

A person deploys a release and its DAGs run in the workspace's Airflow, on the warehouse, as the environment's service
account. Before a merge, a person can run one DAG of a branch once on staging, and staging then returns to what it was.

**Done when**

1. A Cosmos DAG of a release runs on Trino and on StarRocks as `svc_dbt_<workspace>_<environment>`.
2. A DAG in the non-production instance cannot get the production identity.
3. A release whose DAGs do not load never stays: the release before is back without a person doing anything.
4. A try ends with the old release back, also when Egret is killed after any of its steps.

**Decided by the owner (2027-01-02)**

1. A try runs on the shared staging, one at a time.
2. Staging returns by itself, also when the run fails or Egret restarts. Tables keep what the try wrote, and the dialog
   says so.
3. A try really sends mail and calls outside systems, and the dialog warns.
4. Staging and production of a release are on one page.

Nobody uses the product yet, so nothing old is converted. Today's dbt jobs and pipelines keep running until A9.

### Not in this version

- Run lists, grid, graph and logs, a button for Clear, results of dbt nodes (A5). The try shows task states only.
- "Check DAG" and the DAG graph in Studio, pictures 2a and 2b (A6). They use the check of section 5.
- Connections other than the warehouse, and a warehouse connection for deferred tasks (A8).
- An environment with write-audit-publish (section 8). Two staging environments of one project on Airflow.
- A try on production, of uncommitted edits, or of several DAGs at once.

## 2. What was measured, what was read

| Fact | Consequence here |
|---|---|
| A release bundle works for parsing, task pods, reruns and rollback; Airflow confirmed a release in 5 to 12 s, a 52 MB archive took 0.14 s in the cluster [M K-3] | Section 4 |
| A file that fails to import makes its DAGs refuse new runs until a good release is back; a parse timeout leaves no import error [M K-3] | Check before pointing, confirm after |
| A pod that cannot fetch its release is noticed after about 300 s and costs a retry [M K-3] | The bundle retries the download itself |
| A pod's own token, checked against the cluster's published keys, separates instances; worker, DAG processor and triggerer can be told apart; dbt runs on Trino with the token it gets [M K-4] | Section 6 |
| A statement that runs when its token expires ends normally; the next one gets 401 [M K-4] | The token covers the whole task |
| The same DAG file runs in Egret and in plain Airflow; `dbt` is found through a folder on `PATH` [M K-7] | No Egret import in a DAG |
| A scheduled build in a write-audit-publish environment would publish without the audit [K-8, read only] | Section 8 |
| **A run on a paused DAG does not advance, and neither does a run of a DAG that left the release** [R `dagrun.py`, `is_paused`, `is_stale`] | A try cannot simply pause everything; removing a DAG strands its runs |
| **A DAG can be *draining*: its runs go on, no scheduled run is created, and it pauses when they are done.** A trigger can ask for it in the same call (`drain_dag`) [R `dag_run.py`, `scheduler_job_runner.py`] | This is how a try stops schedules |
| **When a DAG did not change between releases, Airflow moves the release on its existing version row, and a run on the older release then starts its pods without the version's extra data** [R `serialized_dag.py`, `dag_version.py`] | The checksum is asked from Egret by version, never taken from Airflow. A run's release is `bundle_version` of the run, never of its DAG version |
| A new DAG starts unpaused only if its file says so or the setting allows it [R `collection.py`] | Egret starts new DAGs itself, after the confirmation |

Open: StarRocks from a task pod [K-4]; the four bold rows on a cluster. Both are spikes before the work that needs
them (section 14, tasks 1 and 2).

## 3. Alternatives

**Chosen: a pointer in Egret's database, a bundle class that follows it, one state machine for deployments and tries.**

- *Git branches with Airflow's own git bundle:* puts a git credential where every task can read it, and holds no
  manifest. Rejected by the programme.
- *A second Airflow or a second folder per branch for tries:* real separation, but it costs 1.2 to 1.4 GB per instance
  [M K-1], and the tables would still be shared. The owner chose the shared staging.
- *For a try, let Egret's cluster policy remove the schedules when the files are parsed:* needs no list of states, but
  Airflow would store DAGs that are not the person's. Draining is Airflow's own feature.

## 4. From a release to the instance

### 4.1 The archive

One file per release or tried commit: the project folder at that commit, its installed dbt packages and
`target/manifest.json`. No `.git`, no logs, no other content of `target/`, no profile, no credential.

- **Built** in a dbt job pod, as the manifest of a release is today [C `ci.rs`, `compile_release`]: check out,
  `dbt deps`, `dbt parse`, pack. The pack step is a new mode of the pod's program; the file leaves through the same exec
  stream as today's artifacts. For a mapped project it starts when the release is
  created, so a deployment normally finds it ready; mapping starts it for the release the environment runs.
- **Refused** when it holds a link, a device, an absolute path or `..`, when it is over 100 MB packed or 256 MB
  unpacked, or over 20,000 files. The unpacked limit follows the 1 GB `/tmp` of a task pod, where Cosmos copies the
  project once more.
- **Stored** in Egret's object store under `airflow/archives/<project>/<version>.tar.gz`, with its SHA-256 in the
  database. Written once, never changed or rebuilt: `dbt deps` could give something else a day later.
- **Version** is the release id (A3, section 11). A commit without a release, checked for a pull request or a try, gets an id
  of its own, which later checks and tries of that commit reuse. Pages show `r8` or the commit, never the id.
- **Kept** as long as the project is mapped and the release was deployed once, because a run on it may be cleared.
  Releases never deployed lose theirs after 30 days, commits without a release after 7 days.

The manifest gives Cosmos the graph. The SQL is compiled in the task, for the environment the task runs in. So a model
that is switched on or off by an environment variable is drawn as it was at parse time; the docs say so.

**Project settings:** the DAG folder (default `dags`) next to the dbt folder that exists today [C `projects.subdirectory`].

### 4.2 The bundle and the pointer

Each mapped project is one Airflow bundle, named by the project's id. Egret's class `EgretReleaseBundle`, in the
`egret-airflow` image, does three things:

| When | It asks Egret's internal listener | Then |
|---|---|---|
| The DAG processor refreshes, every 10 s as measured | `GET /airflow/v1/projects/{project}/current` | Downloads the version if it is not on disk, and parses it. No version: an empty folder |
| A task pod or the triggerer starts for a run | `GET …/versions/{version}` for the checksum, `GET …/versions/{version}/archive` | Checks the SHA-256 and every entry, unpacks beside the target, renames |
| A download fails | the same again for at most 4 minutes | Writes the reason to the task log and gives up; Airflow then uses up a retry |

- **The pointer is Egret's row, not a file in Airflow.** `current` answers it. It also records when the DAG processor
  last asked and which version it got, which Egret uses to tell "Airflow does not ask" from "the DAGs do not load".
- **Egret streams the archive from the store.** The programme had the pod read the store directly so that it works
  without Egret. That gains nothing now: a task needs Egret for its identity anyway. A direct link would also be a
  credential in a log. At most 8 downloads per instance run at once, the others wait.
- **The DAG processor's disk** is limited to 2 GB. The class keeps the current and the previous version of each
  project and deletes the rest.
- **Mapping or unmapping a project** changes the list of bundles, which Airflow reads at start. Egret's loop then
  restarts DAG processor, triggerer, scheduler and API server one after another. Running tasks go on [?].

**Who may read the files.** Every pod of the instance, for every project mapped to it, and nobody else. That is the
trust zone of A3: a narrower rule would not hold against a DAG author. In Egret, the source is readable by those who can
read the project.

### 4.3 What a deployment does

An environment mapped to an instance gets these steps between "approved" and "active". Picture 5 shows them.

| Step | What happens | Shown as |
|---|---|---|
| `checking` | Takes hold of the pointer. Archive ready? Checked with the instance's image (section 5)? Else do it now | DAG files load |
| `pointing` | One transaction: still the holder, every `dag_id` is free in the instance, pointer moves | Airflow pointed at r8 |
| `confirming` | Wait until Airflow reports the release | Airflow loaded 4 of 4 DAGs |
| `starting` | One transaction: pin the release on the environment, deployment `active`. Then start the new DAGs and let go of the pointer | (within the last line) |
| `returning` | Only when `pointing` or `confirming` failed: pointer back, wait for the old release, deployment `failed` | Put r7 back |

The environment's release, which today's dbt jobs run, changes only in `starting`. Until then they run r7.

**How Egret knows that Airflow loaded exactly this release.** It asks `GET /api/v2/dags?bundle_name=…&bundle_version=…`
with the version it pointed at. Confirmed means: every DAG the check found is in the answer, none is stale or has an
import error. A DAG that is missing is named on the page. A release without DAGs is confirmed when the DAG processor
has fetched it. The list of bundles alone proves nothing [M K-3].

**The limit is 60 seconds** from the move of the pointer. A project whose files took longer than 30 s to load in the
check gets that time on top, at most 5 minutes; the page shows the limit that applies. After it Egret returns: the
pointer goes to the version before, and Egret waits as long again for that one. What the page says:

- an import error: file, line and message;
- no import error, the DAG processor fetched the version: "Airflow did not load `daily_sales` in time";
- the DAG processor never asked: "The DAG processor of this instance does not answer", with a link to the instance.

If the old release is not confirmed either, the pointer stays on it, the deployment is failed, and the environment shows
"Airflow has not confirmed r7" until it does; the loop keeps looking, and the workspace's administrators get a notice.

**New DAGs.** The cluster policy makes every DAG start paused, whatever the file says, so nothing runs before the
confirmation. In `starting`, Egret switches on the DAGs that the release before did not have, unless the file asks to
stay paused (`is_paused_upon_creation=True`). A DAG a person paused stays paused over releases.

**The same `dag_id` in two projects of an instance** is refused in `checking` and, for two deployments at once, by a
unique key in `pointing`. The message names the other project only to someone who may read it.

**Who may deploy** does not change: `dbt:deploy`, the environment's access list, approvals, freeze windows. When a
release changes files of the DAG folder, the approval page adds: "This release changes DAG code. DAG code can use
everything the Airflow of this workspace can reach in production."

### 4.4 Runs while a release changes

| Case | What happens |
|---|---|
| A run is active, its DAG is in both releases | It goes on with r7 to its end, retries included [M K-3]. The next run uses r8. Both can be active at once; `max_active_runs=1` in the DAG prevents that |
| A run is active, r8 no longer has its DAG | Airflow would leave it "running" for ever [R]. The gate says "`old_sales` has a run in progress. Deploying r8 stops it", and `pointing` marks it failed first |
| The new release does not load | Runs on r7 that are active stand still until r7 is back, then go on [R]. No new run starts |
| **Clear** on an old run | Uses the release of the run, always. Egret sends `run_on_latest_version=false` itself, because a DAG or a setting could say otherwise [R]. To run the new code, start a new run |
| Clear on a run whose DAG is gone | Refused: "`old_sales` is not in the current release" |
| The DAG switches versions off (`disable_bundle_versioning`) or asks reruns to use the latest code | The check refuses the file and says which line to remove |

## 5. The check "DAGs load"

It runs Python that strangers wrote, so it gets nothing but the files.

| | |
|---|---|
| **Where** | A pod of its own in the namespace of the dbt job pods, never in an instance's namespace. Image: the one the instance runs, or for a pull request the one new instances get |
| **Files** | Egret writes the archive into the pod through exec. The pod downloads nothing |
| **Network** | None in either direction, not even DNS. Its own label and its own policy |
| **Rights** | No token, no Secret, no connection, no variable of Egret or of the environment; user without rights, read-only root, `restricted` |
| **Limits** | 1 CPU, 2 GB, no retry; 30 s per file as in Airflow, 5 minutes for all; 2 checks per workspace at once. The pod is deleted afterwards; if Egret died, by the next loop that finds the check's lease run out |
| **Result** | JSON of at most 5 MB, 500 DAGs and 5,000 tasks. Treated as untrusted: fixed fields, length limits, shown as plain text |

It loads each file in a process of its own with Egret's cluster policy, then serialises each DAG as Airflow does. It reports:

- **Errors, which fail the check:** import or serialisation error (file, line, message up to 2 KB); over 30 s; a
  `dag_id` twice; an unreadable schedule; the two options of section 4.4; `executor_config`, which A3 refuses.
- **Warnings:** no owner; the file needs a connection or variable while it loads.
- **For every DAG:** id, file, schedule in words, owner, tasks with operator, group, and whether dbt builds something.

**The check is a help, not a wall.** The code it runs can write its own result. What protects an instance is that a
deployment is allowed for the person, and that Airflow itself confirms the release.

**When it runs**

1. On a pull request that has files in the DAG folder: one more built-in check, `dags-load`, in the list of picture 4. It is
   required like `parse`. Without Airflow on this installation it is skipped and says so.
2. When a release is created, and again at a deployment if the instance runs another image. Staging and production
   show the same result when nothing changed.
3. Before a try (section 7).

One result per archive and image is stored and reused.

## 6. The identity of a run

**Whose rights.** A run has the rights of the environment's service account, `svc_dbt_<workspace>_<environment>`, on
Trino and StarRocks, as dbt jobs have today. Never those of the person who deployed, merged or pressed Run. Masks, row
filters and grants apply to that account in the engine; Airflow adds no way around them.

### 6.1 The broker

A task asks `POST /airflow/v1/projects/{project}/connection` on the internal listener with its pod's own token: a
service account token for the audience `egret-airflow`, 10 minutes, renewed by the kubelet. Egret checks in this order, and
any doubt is a refusal:

1. Signature with the cluster's published keys, issuer, audience, times. No cluster-wide right is needed [M K-4].
2. The account is `airflow-worker`. DAG processor and triggerer may read versions, never a connection.
3. The pod named in the token still exists with the same uid, is not being deleted, and belongs to the instance. Egret may already read
   pods of these namespaces [C `rbac.yaml`]. This closes the 10 minutes in which a deleted pod's token still verifies.
4. The namespace names an instance that is running or degraded and wanted running.
5. The project is mapped to this instance, and the environment's type fits the instance's tier. **This is the
   production boundary**: the namespace decides, and nothing the pod says can widen it.
6. The connection is named `warehouse`. Any other name is "not known here".

The answer is the address, catalog and schema of the environment, its CA certificate, the account name and a fresh engine
token from the minting Egret has today, which refuses names outside `svc_dbt_` [C `engine.rs`, `mint_service`].

**How long a token lasts:** the task's `execution_timeout` plus 5 minutes, at most the configured maximum (4 hours at
most). Egret's cluster policy gives dbt tasks without a timeout the maximum minus 5 minutes, because dbt cannot renew a
token while it runs [M K-4]. Any other task without a timeout gets 1 hour. The secrets backend
reads the timeout from the running task [?]; if that does not work, every token gets the maximum.

### 6.2 How it reaches dbt

- **The DAG file** names the connection `warehouse` and nothing else. Outside Egret, the same file works with a
  connection of that name. Catalog and schema come from the connection, so one file serves staging and production.
- **Trino:** Cosmos's JWT profile reads the token from the connection [M K-4]; the secrets backend writes the CA to a
  file and names it. Other operators of the Trino provider use the same connection [?].
- **StarRocks:** dbt reads the token from a file that the secrets backend writes, mode 0600 [K-4 open, task 1].
- **dbt version and variables** are settings of the environment, not of the archive. Before a task loads its file, the
  bundle class asks `GET …/projects/{project}/settings` and puts the right `dbt` first on `PATH`, and the environment's
  variables and secret variables into the process, as job pods have them today. A changed setting applies to the next
  task. The DAG processor does not get them: **a DAG file must not read them while it loads.**
- **Deferred tasks** wait in the triggerer, which gets no connection. A sensor on the warehouse needs
  `mode="reschedule"`; the check warns about `deferrable=True` together with `warehouse`.

### 6.3 What a DAG author can still do

The instance stays one trust zone (A3, section 6). A DAG of project A can ask for the connection and the secret
variables of project B *in the same tier and workspace*, can print them, and can use a token until it ends. Today's job pods
keep two projects apart; this does not. The access page of the environment and the docs
say so. Out of reach: the other tier, other workspaces, every key of Egret.

### 6.4 Audit

- Each connection handed out is an audit event: instance, environment, account, end of the token, pod name and uid, and
  the DAG, run, task and try **as the pod says it** (marked as such, because a DAG author can forge it). Never the token.
- Refusals are audited with their reason, at most one per pod, reason and minute.
- Who deployed, approved, tried, stopped or started is audited with the person; what the loop does, with `system` and the
  deployment or try it belongs to.
- The engine's own query log shows the account, not the task. Leading a query back to its task, and cancelling the query of
  a lost pod, is A5's.

### 6.5 Changes to A3's walls

- The task pod gets a fourth volume, the projected token. The admission policy accepts exactly that: this name, one
  source, this audience, 600 s. `automountServiceAccountToken` stays false.
- DAG processor and triggerer get the same volume in Egret's own manifests. API server and scheduler do not.
- The auth manager allows one more write: marking a *run* failed (`PATCH …/dagRuns/{run}` with that state only). Single
  tasks, other states and the bulk route stay refused.
- The internal listener serves `/airflow/v1/…` beside health. Everything else stays 404. Bodies are limited to 16 KB.

## 7. The try

"Try on staging…" in Studio, for a DAG file of a branch: Egret puts the commit on staging, runs one DAG once, and puts the
release before back.

### 7.1 Who, and when not

A try puts code nobody reviewed into the non-production instance. So it needs what a deployment to staging needs:
`dbt:deploy` and the right to request on the environment's access list. It is refused

- on production, always; in an environment with write-audit-publish or without a running instance;
- where staging asks for an approval, or in its freeze window: a try must not be a way around either;
- while another try or an open deployment holds the environment. The dialog then says whose it is and since when;
- while the DAG has an active run on staging, which the try's run could wait for or collide with;
- for a commit that is not pushed. Studio first offers "Commit and sync".

### 7.2 The dialog (picture 3a)

Opening it starts the check of section 5 for the commit ("Checking your DAG files…"); a failed check ends here, and
staging was not touched. A file with several DAGs asks which one. Changes to the picture:

- **New line in the warning box:** "Staging tables keep what this run writes. Putting r7 back does not undo it."
- "Every task really runs" names up to five tasks that are neither dbt nor a sensor ("send_report will send its email"
  for the known mail operators, else name and operator), then "and 3 more".
- When staging has scheduled dbt jobs of today: "Its scheduled dbt jobs keep running and may write the same tables."
- "Staging now: no release" when there is none; the button later says "Stop and clear staging".

### 7.3 The steps

One row in `airflow.tries`, moved on by the same loop as deployments. The transaction that creates it also takes hold of the
pointer, so from then on no deployment and no second try can start. The environment's release stays r7 throughout: today's dbt
jobs run r7, and nothing is promoted onward. Every step can be repeated, and its effect is
looked up before it is done again.

| State | What the loop does | Egret is killed in it: the next loop |
|---|---|---|
| `draining` | Writes down the scheduling state of every DAG of the project, **then** sets the active ones to draining: active runs go on, no scheduled run starts | Has the list and sets the rest. The list is written once |
| `pointing` | Moves the pointer, as in 4.3 | The move is one transaction: done or not |
| `confirming` | As in 4.3, 60 seconds. Not confirmed: → `returning` | Goes on waiting; the limit counts from the move |
| `running` | Starts the DAG: run id `egret-try-<id>`, `bundle_version` = the try's, `drain_dag`. Follows the run to its end, at most 2 hours | The run id is fixed, so a second start answers "exists" and is taken as started |
| `stopping` | After **Stop**, the time limit, or for other runs the try caused (`TriggerDagRunOperator`): marks every unfinished run on this version that began with the try failed, waits 2 minutes for its pods, then deletes them | Lists them again by version |
| `returning` | Pointer back to the version before, or to none; waits for the confirmation | As `pointing` and `confirming` |
| `restoring` | Gives every DAG the state of the list; DAGs only the branch had stay paused and disappear with the release | Repeats all; each call sets a state, so twice is harmless |
| `done` | Frees the pointer and wakes a waiting deployment | |

- **The outcome is kept apart from the state**: `passed`, `run_failed`, `not_loaded`, `stopped`, `time_limit` or `error`.
  It is set when known; the way back is the same for all.
- **`returning` is reached from every state after `pointing`.** It has no number of tries after which it gives up. While
  the instance is stopped or blocked, the pointer goes back in Egret at once and the rest waits for the instance; the
  environment shows "Staging is not back yet: its Airflow is stopped".
- **The way back does not depend on the person**: not on their session, their rights or their account.
- **Runs that were active before the try** go on with r7 during it. If the branch no longer has their DAG, they stand still and
  go on when r7 is back [R]; the dialog names them.
- **Missed schedules:** a DAG whose time passed during the try starts its latest missed run after `restoring`, or all of them
  with `catchup=True`, as after any pause in Airflow [?].
- **DAGs of other projects** go on. One that waits for a table this run builds can start, on its own release, as it would
  after any staging run.
- **Warehouse queries:** stopping a run stops dbt, which cancels its Trino query [M K-7, dbt side]. On StarRocks the query
  ends with the connection. After a deleted pod a query can run to its end until A5 cancels it.

**Stop** is for the person who started the try and for everyone who may deploy to staging.

**A deployment that arrives during a try waits.** It is recorded as `approved` with "Waits for Linh Tran's try" and starts when
the try is done; this holds for automatic promotions too, which today are skipped when something is in the way
[C `release_store.rs`, `auto_request`]. The page offers **Stop the try** to those who may. A rollback waits the same way, a few seconds
after a stop.

**Picture 3b** shows the states as four lines: DAG files load, Airflow loaded the branch, Run the DAG once, Put release r7
back. Draining and restoring are part of the second and the last. Task states come from Airflow through Egret every 5 s and
are kept with the try when it ends, because the DAG may be gone then. Closing Studio does not stop a try; the environment and
the pull request with this commit show it as well.

## 8. Write-audit-publish

K-8 answered: a scheduled build there writes to the published names and skips the audit; doing it right needs features the
engine does not have. Egret cannot tell reliably whether a DAG builds models, since any script may call dbt. So in
this version **an environment is either write-audit-publish or mapped to Airflow**: mapping answers
`409 airflow_safe_publish`, switching write-audit-publish on for a mapped environment answers `409 airflow_environment_mapped`, and a
database guard holds both against each other. Such an environment keeps its deployments and its own redeploy schedule.

## 9. Data

Next free migrations. `airflow.*` unless named otherwise.

| Table | Columns | Rules |
|---|---|---|
| `archives` | `version` (key), `project_id`, `release_id` or null, `commit`, `sha256`, `bytes`, `state` (`building`, `ready`, `failed`), `reason`, claim and lease, `created_at` | One per release; one per project and commit without a release |
| `dag_checks` | `id`, `project_id`, `commit`, `version`, `image`, `state` (`queued`, `running`, `passed`, `failed`, `errored`), `reason`, `seconds`, `result` (jsonb, 5 MB), claim and lease, times | Unique (`version`, `image`) |
| `pointers` | `instance_id`, `project_id`, `environment_id`, `version` or null, `moved_at`, `confirmed_at`, `holder_kind` (`deployment`, `try`), `holder_id`, `fetched_version`, `fetched_at` | Key (`instance_id`, `project_id`); created with the mapping and removed with it |
| `instance_dags` | `instance_id`, `dag_id`, `project_id` | Key (`instance_id`, `dag_id`): this is the lock on names. Holds old and new names until the move is confirmed |
| `tries` | `id`, `project_id`, `environment_id`, `instance_id`, `version`, `version_before`, `branch`, `commit`, `dag_id`, `dag_check_id`, `state`, `outcome`, `reason`, `scheduling_before`, `run_id`, `tasks`, `requested_by`, `stopped_by`, `confirm_until`, `run_until`, claim and lease, times | One per environment whose state is not `done` |
| `steps` | `deployment_id` or `try_id`, `step`, `state`, `started_at`, `finished_at`, `code`, `done`, `total` | What the two pages draw |
| `dbt.deployments` | phase also `checking`, `pointing`, `confirming`, `starting`, `returning`; `waits_for_try` | |
| `dbt.projects` | `dags_folder` | |
| `dbt.ci_checks` | name also `dags-load` | |

- **The loop** is a second one beside A3's reconciler: claim with a 60 s lease, renewed; token checked before every write
  to Airflow, the cluster or the database. It handles one deployment or try per project at a time.
- **Lock order:** project, instance, pointer, deployment or try. Same order as today's deployment code for the project.
- A mapped environment cannot be unmapped while its pointer has a holder. Unmapping stops active runs of the project
  first and says so. The project cannot be deleted while mapped (A3).
- Mapping an environment that runs r7 deploys nothing. The page says "Deploy a release to start its DAGs", and deploying r7 again
  is then allowed.

## 10. API

Under Egret's conventions; project routes are `/api/ws/{workspace}/dbt/projects/{id}/…`.

| Method and path | Permission | Notes |
|---|---|---|
| `GET …/releases/{release}/rollout` | `dbt:release:read` | One page: per environment its deployment, steps, limit; the DAGs with change from the release before and state per environment |
| `GET …/releases/{release}/deploy-gate` | as today | New requirements: `airflow_ready`, `dags_load`, `dag_ids_free`, `removed_dag_running` (a warning) |
| `POST …/environments/{env}/deployments` | as today | Mapped: answers with the deployment in `deploying`, or `approved` with `waits_for_try` |
| `GET …/deployments/{dep}` | as today | Adds `steps`, `confirm_until`, `waits_for_try` |
| `POST …/dag-checks` | `dbt:develop` | `commit`; `202` with the check, the stored one when there is one |
| `GET …/dag-checks/{check}` | `dbt:read` | State, errors, warnings, DAGs, tasks |
| `GET …/environments/{env}/try-options` | `dbt:read` | May I, and if not why: `reason`, holder, release now, today's jobs |
| `POST …/environments/{env}/tries` | `dbt:deploy` + request right | `dag_check_id`, `dag_id`, `branch`; `202` |
| `GET …/tries/{try}`, `GET …/environments/{env}/tries` | `dbt:release:read` | Steps, tasks, outcome; the last 50 |
| `POST …/tries/{try}/stop` | the starter, or `dbt:deploy` + request right | `202`; twice is fine |
| `PATCH …/projects/{id}` | as today | `dags_folder` |

Errors: `409 airflow_try_running` (who, since when), `airflow_deploy_open`, `airflow_dag_busy`, `airflow_needs_approval`,
`airflow_safe_publish`, `airflow_environment_mapped`, `airflow_pointer_held`; `423 freeze_window` as today; `422 airflow_not_ready`
(instance missing, stopped or blocked), `airflow_check_not_passed`, `airflow_dag_unknown`, `airflow_production_try`; `404` for
anything of another workspace.
Failure codes of a deployment: `dags_do_not_load`, `dag_id_taken`, `archive_failed`, `archive_too_large`, `not_confirmed`,
`airflow_unreachable`. Each has one fixed sentence; text from a DAG file appears only in the result of its check.

Internal listener, `/airflow/v1/projects/{project}/…`:

| Path | Worker | DAG processor, triggerer |
|---|---|---|
| `GET current` | no | yes |
| `GET versions/{version}`, `GET versions/{version}/archive` | yes | yes |
| `GET settings`, `POST connection` | yes | no |

`401` for a token that does not hold, `403` for everything it may not have, without saying whether it exists. The reason is in
Egret's audit log only.

**No new permission.** Deploying DAG code is deploying. `try` and deploy differ in their refusals, not in their power.

## 11. Screens

- **Release page (picture 5):** staging and production side by side, the steps with times, "6 of 60 s", the DAG table. In place
  of today's page of a single deployment, whose address leads here. Approve, reject, cancel and roll back stay where they
  are, in the card of their environment. An environment without Airflow shows today's steps; more than two stand below each other.
- **Studio:** "Try on staging…" when a file of the DAG folder is open; dialog 3a with the changes of 7.2; tab "Try run" (3b).
- **Pull request:** the check `dags-load` with one block per DAG (picture 4); a line for the last try of this commit.
- **Environment:** "Staging runs a41c9e2 for Linh Tran's try" while it does.

Light, dark, 390 px, keyboard, state also as text. The pictures are approved, so no new mock.

## 12. When something fails

| Failure | Effect | Who repairs it |
|---|---|---|
| Egret is down | Active tasks go on. A new task waits up to 4 minutes for its files, then costs a retry; without a connection its dbt fails. Schedules go on | By itself. Longer outages fail runs, which A5 shows |
| Egret is killed during a deployment | The next loop continues at the step in the row; the 60 seconds count from the move, so a long outage ends in `returning` | By itself |
| The object store is down | No check, no deployment; new tasks as with Egret down | Operator; the page names the store |
| Airflow's API does not answer | `confirming` runs out, then `returning`. The pointer is Egret's, so it moves anyway | By itself when it answers |
| The instance is stopped or blocked in the middle | The pointer goes back; confirmation and DAG states wait | Platform administrator, as in A3 |
| A deployment is asked for while the instance is not running | `422 airflow_not_ready`; an automatic promotion is recorded as failed with that reason, not dropped | Person deploys again |
| `dbt deps` or `dbt parse` fails | The archive is `failed` with the last lines of the log; the gate says so | Author |
| The archive was damaged in the store | The pod refuses it by its checksum; the task log says so | Operator restores it; a new release otherwise |
| The cluster's published keys cannot be read | The last known keys are used for an hour, then every request is refused | Operator; alert. The same when the Kubernetes API cannot say whether a pod exists: refused, and the task asks again for a minute |
| The person who started a try loses access or is deleted | The try ends and returns as usual | Nobody |
| A DAG was paused or unpaused by someone during a try | `restoring` puts back the state from before the try | The person repeats it; the page lists what was restored |

## 13. Tests

Red first. Everything about states runs against a fake Airflow and the fake Kubernetes client; what depends on Airflow
itself runs on kind with the real image.

- **Killed after every step:** the loop is stopped before and after each write of every state, for a deployment and a
  try. Each time the end state is the same, and the fake Airflow shows one run, not two.
- **Two at once:** two tries, two deployments, a try and a deployment, two projects with one `dag_id`, two loops with one
  lease. One wins, the other gets its error or waits.
- **Broker:** one test for each of the six checks, each with the mutation that removes the check. Among them: a token of
  the other tier, another audience, the DAG processor's account, a deleted pod, a stopped instance, an unmapped project.
- **Hostile DAGs on kind**, added to A3's: **E1** ask for the production environment's connection from non-production, for a
  project of another workspace, with a copied token; **E2** read another project's archive of another instance; **E3** a file that
  writes a false check result, forks, fills the disk, opens the network, never ends; **E4** archives with links, `..`, a
  million entries, a packed bomb; **E5** change the pod's labels and ask as another task (gets the same, and the audit says
  "as the pod says it").
- **The engine:** the exact token is absent from task log, rendered fields, XCom, Egret's log and the audit; the account reads its
  schema and is refused the other tier's, on Trino and on StarRocks.
- **Airflow's behaviour we rely on** is a test of its own, run on every new version: draining, a stranded run, the release of
  an unchanged DAG, `bundle_version` in the trigger, new DAGs paused.
- **Portability:** the sample DAG runs in Egret and in plain Airflow with a connection `warehouse`.
- **Screens:** every state of 7.3 and 4.3, 390 px, dark, keyboard.

## 14. Tasks

One pull request each, tests first, docs with it. **R**: security review by Egret QA before the merge. DS = Egret Backend DS,
DS2 = Egret Backend DS 2, FE = Egret Frontend DS. If a bot fails a task twice, Sonnet takes it.

| # | Task | Size, bot | Needs | Proves |
|---|---|---|---|---|
| 1 | **Spike K-4, StarRocks:** token from a task pod, dbt build, other tier refused, a run longer than the token | M, DS | nothing | Whether section 6.2 holds for StarRocks |
| 2 | **Spike K-10, releases under runs:** the four bold rows of section 2, a run stranded and resumed, restart of the components with running tasks, missed schedules after a pause | M, DS2 | nothing | Sections 4.4 and 7.3 |
| 3 | Contract: migrations, guards of section 8, types, routes answering `422`, `openapi.json`, client | M, DS | approval | Uniqueness, lock order, `404` for other workspaces |
| 4 | Archive: pack mode, limits, store, keep and delete **R** | M, DS2 | 3 | E4; same bytes read back |
| 5 | Check: runner in the image, pod without network, limits, result **R** | M, DS | 3, 4 | E3; each error of section 5 |
| 6 | `dags-load` in pull request checks and at release creation | S, DS2 | 5 | Skipped without Airflow; result reused |
| 7 | Listener: pod identity, keys of the cluster, account rules, audit of refusals **R** | M, DS2 | 3 | The broker tests but the connection |
| 8 | Bundle class, versions and archive routes, pointer read, disk limit, retry **R** | M, DS | 4, 7 | E2; K-3's checks again on the product code |
| 9 | Connection and settings routes, secrets backend, `PATH` and variables; Trino **R** | M, DS2 | 7; 8 for the cluster run | E1, E5; done-when 1 (Trino) and 2 |
| 10 | StarRocks profile and token file **R** | S, DS | 1, 9 | Done-when 1 (StarRocks) |
| 11 | Pod volume, admission policy, bundle list in the manifests, restart on mapping, auth manager, policy for paused DAGs **R** | M, DS | 7, A3's reconciler | A3's hostile DAGs still red without each wall |
| 12 | Deployment loop: check, point, confirm, start, return; gate requirements; names **R** | M, DS2, two pull requests | 2, 5, 8, 11 | Killed after every step; done-when 3 |
| 13 | Try: states, draining, stop, restore, waiting deployments **R** | M, DS, two pull requests | 2, 12 | Killed after every step; done-when 4 |
| 14 | Release page with rollout | M, FE | 3; real check after 12 | States of 4.3 |
| 15 | Studio: try dialog and tab; pull request: `dags-load` | M, FE | 3; real check after 13 | States of 7.3 |
| 16 | Exit: done-when 1 to 4 on an enforcing cluster, docs, pictures | M, QA and FE | all | all |

**Order:** 1 and 2 at once, without waiting for the approval, because they decide parts of this design. After the approval 3; then
4, 7 and the screens 14 and 15 beside each other; 5, 8; 6, 9, 11; 10, 12; 13; 16. The plans are written in waves, as for A3.
Everything stays behind `airflow.enabled`, which the released chart refuses until A3's exit has passed.

**Clean-up:** each bot removes its worktree, build folder, kind cluster and images at the end of its task; the Lead removes
branches after the merge. Spikes leave only their findings and scripts.

## 15. Risks

1. **A person's DAG code shares the instance with other projects' staging.** That is the owner's choice of a shared staging and A3's
   trust zone; the dialog, the approval page and the docs say it.
2. **The way back is the most important part of a try.** It is one path for every outcome, tested at every step.
3. **Draining is young in Airflow** and was only read. If task 2 finds it wanting, Egret pauses the other DAGs instead; then the
   active runs on staging stand still during a try, and the dialog says so.
4. **60 seconds may be short for large projects on a busy DAG processor.** The limit grows with the check's measured time; task 2
   measures 50 files.
5. **Cosmos and the secrets backend** touch parts that change with versions: both are pinned in the image, and the tests of
   section 13 run on every change of it.

## 16. Questions for the owner (answered 2027-01-02: as recommended)

| # | Question | Default |
|---|---|---|
| 1 | An environment with write-audit-publish cannot use Airflow in this version. Is that acceptable? Otherwise scheduled runs would publish without the audit, or we first build runs that publish through it (estimated as a slice of its own) | Yes: one or the other, and the page says why |
| 2 | Do new DAGs start their schedule by themselves once a release is confirmed? | Yes, unless the file says it wants to start paused |
| 3 | Who may try on staging? | Whoever may deploy to staging; no try where staging asks for an approval |

## 17. Not verified

- Nothing here was built. StarRocks from a task pod was never run [K-4].
- The behaviour of Airflow marked [R] was read in the source of 3.4.1 on 2027-01-02 and not run; task 2 runs it.
- K-3 measured a fake Egret with a static token. The real listener, archives from the object store, and the check pod
  exist only here.
- That a restart of scheduler and DAG processor leaves running tasks alone, and how long it takes.
- That Cosmos's copy of a project of 256 MB fits a task pod, and the cost of that copy per task.
- Engines that only other operators than dbt use through the connection `warehouse`.
