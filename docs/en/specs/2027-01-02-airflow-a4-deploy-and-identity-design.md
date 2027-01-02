# Slice A4: Deploying DAGs, the try, and the identity of a run

- **Status:** draft for the owner, 2027-01-02. Nothing in it is built.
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
  stream as today's artifacts. It starts when the release is created, so a deployment normally finds it ready.
- **Refused** when it holds a link, a device, an absolute path or `..`, when it is over 100 MB packed or 256 MB
  unpacked, or over 20,000 files. The unpacked limit follows the 1 GB `/tmp` of a task pod, where Cosmos copies the
  project once more.
- **Stored** in Egret's object store under `airflow/archives/<project>/<version>.tar.gz`, with its SHA-256 in the
  database. Written once, never changed or rebuilt: `dbt deps` could give something else a day later.
- **Version** is the release id, or the id of the try. The id says nothing to a person; pages show `r8` or the commit.
- **Kept** as long as the project is mapped and the release was deployed once, because a run on it may be cleared.
  Archives never deployed go after 30 days, those of tries after 7 days.

The manifest gives Cosmos the graph. The SQL is compiled in the task, for the environment the task runs in. So a model
that is switched on or off by an environment variable is drawn as it was at parse time; the docs say so.

**Project settings:** the DAG folder (default `dags`) next to the dbt folder that exists today [C `projects.subdirectory`].

### 4.2 The bundle and the pointer

Each mapped project is one Airflow bundle, named by the project's id. Egret's class `EgretReleaseBundle`, in the
`egret-airflow` image, does three things:

| When | It asks Egret's internal listener | Then |
|---|---|---|
| The DAG processor refreshes, every 5 s | `GET /airflow/v1/projects/{project}/current` | Downloads the version if it is not on disk, and parses it. No version: an empty folder |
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
| `checking` | Archive ready? Checked with the instance's image (section 5)? Else do it now | DAG files load |
| `pointing` | One transaction: nobody holds the pointer, every `dag_id` is free in the instance, pointer moves | Airflow pointed at r8 |
| `confirming` | Wait until Airflow reports the release | Airflow loaded 4 of 4 DAGs |
| `starting` | One transaction: pin the release on the environment, deployment `active`. Then start the new DAGs | (within the last line) |
| `returning` | Only after a failure: pointer back, wait for the old release, deployment `failed` | Put r7 back |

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
| **Limits** | 1 CPU, 2 GB, no retry; 30 s per file as in Airflow, 5 minutes for all; 2 checks per workspace at once. The pod is deleted afterwards, also when Egret died (the sweep of today's job pods) |
| **Result** | JSON of at most 5 MB, 500 DAGs and 5,000 tasks. Treated as untrusted: fixed fields, length limits, shown as plain text |

It loads each file in a process of its own with Egret's cluster policy, then serialises each DAG as Airflow does. It reports:

- **Errors, which fail the check:** import or serialisation error (file, line, message up to 2 KB); over 30 s; a
  `dag_id` twice; an unreadable schedule; the two options of section 4.4; `executor_config`, which A3 refuses.
- **Warnings:** no owner; the file needs a connection or variable while it loads.
- **For every DAG:** id, file, schedule in words, owner, tasks with operator, group, and whether dbt builds something.

**The check is a help, not a wall.** The code it runs can write its own result. What protects an instance is that a
deployment is allowed for the person, and that Airflow itself confirms the release.

**When it runs**

1. On a pull request that has files in the DAG folder: a sixth check, `dags-load`, in the list of picture 4. It is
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
3. The pod still exists with the same uid, is not being deleted, and belongs to the instance. Egret may already read
   pods of these namespaces [C `rbac.yaml`]. This closes the 10 minutes in which a deleted pod's token still verifies.
4. The namespace names an instance that is running or degraded and wanted running.
5. The project is mapped to this instance, and the environment's type fits the instance's tier. **This is the
   production boundary**: the namespace decides, and nothing the pod says can widen it.
6. The connection is named `warehouse`. Any other name is "not known here".

The answer is the address, catalog and schema of the environment, its CA certificate, the account name and a fresh engine
token from the minting Egret has today, which refuses names outside `svc_dbt_` [C `engine.rs`, `mint_service`].

**How long a token lasts:** the task's `execution_timeout` plus 5 minutes, at most the configured maximum (4 hours at
most). Egret's cluster policy gives dbt tasks without a timeout the maximum minus 5 minutes, because dbt cannot renew a
token while it runs [M K-4]. A task that asks without a timeout gets 1 hour.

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

The instance stays one trust zone (A3, section 6). A DAG of project A can ask for the connection of project B *in the same
tier and workspace*, can print its token, and can use it until it ends. The access page of the environment and the docs
say so. Out of reach: the other tier, other workspaces, every key of Egret.

### 6.4 Audit

- Each connection handed out is an audit event: instance, environment, account, token id and end, pod name and uid, and
  the DAG, run, task and try **as the pod says it** (marked as such, because a DAG author can forge it). Never the token.
- Refusals are audited with their reason, at most one per pod, reason and minute.
- Who deployed, approved, tried, stopped or started is audited with the person; what the loop does, with `system` and the
  deployment or try it belongs to.
- In the engine's own query log the account and the token id are visible, so a query can be led back to a pod.

### 6.5 Changes to A3's walls

- The task pod gets a fourth volume, the projected token. The admission policy accepts exactly that: this name, one
  source, this audience, 600 s. `automountServiceAccountToken` stays false.
- DAG processor and triggerer get the same volume in Egret's own manifests. API server and scheduler do not.
- The auth manager allows one more write: marking a *run* failed (`PATCH …/dagRuns/{run}` with that state only). Single
  tasks, other states and the bulk route stay refused.
- The internal listener serves `/airflow/v1/…` beside health. Everything else stays 404. Bodies are limited to 16 KB.
