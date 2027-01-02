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
