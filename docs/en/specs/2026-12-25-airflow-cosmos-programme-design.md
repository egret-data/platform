# Airflow + dbt + Cosmos as Egret's pipeline engine: programme design

Status: approved by the owner on 2026-12-25, with the defaults of section 18. Date: 2026-12-25. Code read at `333b2387b` (origin/main).
Supersedes `2026-09-01-workflow-programme-design.md`.

This is a programme spec. It fixes the architecture, the order of work and what each slice must prove.
It is not an implementation plan; the slices in section 13 that need their own spec, API contract and
plan are named there. No implementation starts before Egret Sheets is finished.

**How to read the evidence marks**

| Mark | Meaning |
|---|---|
| [D] | Verified in official documentation or in the upstream source at the pinned version (section 17) |
| [C] | Verified by reading Egret's code or migrations |
| [A] | Assumption: reasonable, not verified |
| [K-n] | Needs spike n (section 12) before anything depends on it |

Nothing in this document was run: no Airflow stack, build or test was started for it.

---

## 1. Goal

A data team builds, reviews, deploys, runs and monitors its data models and pipelines in Egret, on an
engine it already knows: **Apache Airflow with dbt and Astronomer Cosmos**. A pipeline is a normal
Airflow DAG file in the team's git repository. What a team learns or writes elsewhere works in Egret,
and what it writes in Egret works elsewhere. That is what makes switching to Egret easy.

### Decided by the owner on 2026-12-25

1. The whole Kestra port (`egret-workflow`) goes. Airflow with dbt and Cosmos becomes the main engine.
2. Airflow's own backend is used. The Airflow frontend is rewritten inside Egret.
3. Work follows the GitHub/GitLab way: epic, then issues and tasks, then pull requests, then
   deployments. Epics, issues and tasks are managed in Egret and synced with git: GitHub first,
   GitLab later.
4. Egret installs and manages its own Airflow. Connecting a customer's Airflow comes later.
5. Nobody uses the product yet, so everything old is dropped: no migration of flows, history or data,
   no compatibility layer.
6. On Kubernetes, Airflow runs with **KubernetesExecutor**, to save resources: no permanent workers.

Still valid from earlier decisions: every action can be done in the Egret UI; ease of use comes first;
one section covers design, approve, develop, deploy, run and monitor; self-hosted, Apache-2.0.

### Users

| User | What they need here |
|---|---|
| Data engineer who knows Airflow | Write DAG files, see familiar concepts (runs, tasks, clear, backfill, assets) |
| Analytics engineer who knows dbt, not Python | Schedule a dbt selection with a form, and see results per model |
| Team lead | Plan epics and issues, see which change delivers them and where it is deployed |
| Data governance / workspace admin | Decide who deploys, which identity a run uses, which secrets a run can read |
| Platform operator | Install, size, upgrade, back up and observe the managed Airflow |

### Non-goals and anti-goals

- **Not** a converter for existing Egret flows, `pipelines/*.yml` files or dbt jobs.
- **Not** in this programme: connecting an existing Airflow; GitLab sync; Airflow 2; dbt Fusion;
  writing pipelines in Airflow's YAML format; a visual drag-and-drop DAG builder.
- **Anti-goal:** an Egret dialect of Airflow. A DAG that needs `import egret` to run is a failure of
  this design. Integration happens through Airflow's extension points, outside the DAG file.
- **Anti-goal:** exposing the Airflow web UI as a fallback for a missing screen.
- **Anti-goal:** describing two workspaces that share one Airflow as isolated from each other.

---

## 2. End-to-end flow

```text
 Plan            Develop           Review            Deploy             Run              Monitor
 epic            branch + Studio   change request    release            Airflow          runs, Health,
  └ issue   ───▶ dbt models   ───▶ CI checks    ───▶ + approval    ───▶ DAG run     ───▶ alerts
     └ task      DAG file          human review      per environment    as svc_dbt_…     (failure opens
  design         or job form       merge = git       bundle pointer                        an issue)
```

1. A lead creates an epic and splits it into issues and tasks. A design document can be attached and
   approved. The items appear in GitHub as issues and sub-issues.
2. An engineer opens a branch from an issue, edits dbt models and the DAG in Studio. Someone who does
   not write Python fills in the "Scheduled dbt job" form, which writes the DAG file for them.
3. The change request runs CI, including a DAG import check, and is reviewed and merged. This stays
   Egret's existing flow against the git host.
4. A release is created from the merged commit and deployed to an environment under the existing
   approval, freeze-window and access rules. Deploying means pointing that environment's Airflow at
   the release.
5. Airflow schedules and runs the DAG. Tasks reach Trino and StarRocks as the environment's service
   account, through a short-lived token.
6. Egret shows runs, task logs, model results, Health and alerts. A failed run can open an issue that
   links back to the run.

---

## 3. What rules the design: DAG files are arbitrary Python

The 2026-09-01 programme rejected Airflow for two reasons: DAGs are Python executed in a shared
processor, and Airflow has no tenant concept [C, that document §2]. The first is now what we want,
because it is what users know. Both still have to be answered.

What Airflow 3.4.1 says about itself [D, security model]:

- DAG author code runs in **workers, the DAG processor and the triggerer**.
- Workers do not need metadata database credentials. **The DAG processor and the triggerer do**, and
  author code there runs as the same Unix user, so a malicious author can get full read and write
  access to the metadata database. Upstream treats them as part of the control-plane trust boundary.
- **All tasks can read all connections, variables and XComs** through the Execution API. There is no
  isolation between workloads there.
- All DAG authors have access to all DAGs of the deployment.
- With LocalExecutor, author code runs on the scheduler's machine and can affect the installation.
- Multi-team mode is experimental and "not designed for complete tenant separation". The same page
  advises separate deployments for strict requirements.

Upstream lists moving the DAG processor and triggerer behind the API server as a longer-term plan [D].

**Conclusion.** Permissions inside one Airflow cannot hold back a person who can get code into it.
The only boundary this design relies on is the **Airflow instance** together with its database, keys,
namespace, network policy and engine identities. Everything inside one instance is one trust zone, and
the UI, docs and permission text must say so.

---

## 4. Architecture options

### Option A: one Airflow for all workspaces, with multi-team

Lowest footprint, one upgrade. Rejected: the feature is experimental and not a tenant boundary [D]. One
author in workspace A could read workspace B's connections and get B's engine identity. This
contradicts Egret's governance promise, which is the reason to choose Egret.

### Option B: separate Airflow instances per workspace and tier (recommended)

Each workspace gets up to two instances: **production** and **non-production**. Each has its own
metadata database and role, signing key, Fernet key, namespace, network policy, log prefix and bundle
credential. An instance is created when the first environment of that tier deploys a release with DAGs.

- *For:* the boundary is made of things upstream already supports; an unapproved staging DAG cannot
  reach the production identity or production secrets; upgrades happen per instance.
- *Against:* footprint grows with active workspaces. Upstream recommends at least 4 GB of memory for an
  installation [D]; the idle cost of our layout is not measured [K-1].

### Option C: shared control plane, isolated workers and DAG processors

One scheduler, API server and database, with a DAG processor and KubernetesExecutor pods per
workspace. Rejected for now: each processor still needs the shared database [D], so the isolation does
not exist. Worth another look when upstream removes that access.

### Decision and its details

**Option B.** Four consequences are part of the decision:

1. **Why split production from non-production.** With one instance per workspace, whoever can deploy to
   staging without approval can read production connections and ask for the production identity. The
   split makes the existing production approval a real control.
2. **Projects of one workspace share the instance of their tier.** This keeps asset scheduling between
   domain projects working and limits cost. It also means people who deploy DAGs in one project of a
   workspace can reach what another project's runs can reach in that tier. For stricter cases an
   admin can give an environment a **dedicated instance**. The data model allows this from the start
   (environment → instance is a mapping, not a naming rule); the switch in the UI comes with A11.
3. **`dag_id` must be unique inside an instance.** The deploy gate checks this across the projects that
   share it and names the conflicting project. DAG ids are never rewritten, because a renamed DAG would
   no longer be the user's file.
4. **One scheduled environment per project per instance.** Egret allows several staging environments
   and at most one production environment per project [C, `migrations/0258`]. Two staging environments
   would register the same `dag_id` twice. Only one may schedule in the shared non-production instance;
   a second one needs a dedicated instance.

---

## 5. Runtime architecture

```text
 Browser ──▶ Egret API ──(REST v2, short-lived JWT)──▶ api-server ◀──(Execution API)── task pods
              │  Cedar check, audit                      │                                │
              │                                          ▼                                │
              │                          scheduler ─▶ metadata DB ◀─ dag-processor        │
              │                                                    ◀─ triggerer           │
              └─ internal listener ◀── release bundle ── dag-processor, task pods ────────┤
                 (broker, bundles,  ◀── run identity and connections ─────────────────────┤
                  dbt artifacts)    ◀── run_results, manifest ────────────────────────────┤
                                                                                          ▼
                                                                    Trino / StarRocks (Ranger, Cedar)
```

### 5.1 How Egret talks to Airflow

- **The browser never talks to Airflow.** Egret proxies typed operations, not raw paths. Every call is
  authorised by Cedar first, then sent to the instance, and changes are written to Egret's audit log.
- **Egret uses `/api/v2` only.** Airflow says `/api/v2` is stable and backward compatible, while `/ui`
  is private and may break [D]. Views that only `/ui` offers are computed by Egret from v2 data
  (section 7). Egret does not add its own database-reading plugin to Airflow.
- **Authentication: two key sets** [K-2, measured on Airflow 3.4.1]. The REST API accepts only Egret's
  keys; the instance key serves only the Execution API. Each is refused on the other side. Egret signs a
  token per request with its own private key, which never enters an instance. A token lives at most 120
  seconds (10 seconds leeway), names the acting user, the operation class and the workspace, and is
  refused when any claim is missing. A missing issuer, audience, workspace or key setting stops the API
  server at start.
- **The instance's private key** is on the API server and the scheduler, because both sign with it: the
  API server does not start without it. The DAG processor, the triggerer and task pods do not have it.
  The API server therefore counts as a holder of the key.
- **Auth manager.** A small Egret class extends `BaseAuthManager` and allows only the class in the token,
  `read` or `operate`. It never issues tokens, accepts no cookies, and refuses what it does not know.
  `operate` is a fixed list: trigger, clear, mark, pause and backfill. It is a second check, not the
  policy. Airflow asks it the same question for different writes, so some writes are refused **by path**
  (task state store, DAG re-parse). The walk over all routes is repeated with every Airflow version.
- **What a class may see.** Without further claims both classes get 403 on XCom, DAG source and every
  view of a task instance, so an `operate` user could clear what they cannot see. Egret decides per
  request, from its own policy, whether to add the claim for task views. Logs get a claim of their own,
  because they may hold secrets.
- **Changing Egret's key** needs a rolling restart: Airflow reads a local key file once, at start.
  1. Add the new public key beside the old one and wait until the file in the pods holds both (27
     seconds measured; allow two minutes).
  2. Restart the API servers one after the other; then let Egret sign with the new key.
  3. Wait 130 seconds, remove the old key, wait for the file, restart again.

  A key that leaked stays valid until that last restart, about 100 seconds measured. Egret must say so on
  the page that changes keys, and restart as soon as the file has arrived.
- **Restarts lose a few requests.** With two API servers, 4 of 504 requests failed at connection level; with
  a `preStop` delay of 10 seconds 0 of 503 and 1 of 503. Every instance on Kubernetes that must stay
  available runs two API servers with that delay, and Egret repeats a failed connection for reads only. A
  write is never repeated by itself: Egret reads the state back and tells the user.
- **Still open for A3:** changing the instance key while tasks run; an API server with a signing key other
  than the scheduler's; keeping the database URL, Fernet key and API secret away from the DAG processor
  and triggerer, which load user code.
- **Airflow's web UI is not published.** No ingress; the network policy admits only Egret and the
  instance's own pods to the API server.

### 5.2 Getting DAGs into Airflow

Airflow loads DAGs from *bundles*. A versioned bundle makes a run keep the code version it started
with [D].

**Decision: an Egret release bundle.** A subclass of `BaseDagBundle`, for which upstream documents how
to write a custom one [D], whose version is the Egret release. `refresh` asks Egret which release each
environment pins and downloads that archive; Airflow passes the version back when a task needs the
same code [D].

The archive holds the repository at the release commit, the compiled `manifest.json` and the installed
dbt packages. Its checksum is stored with the release.

| | Egret release bundle | Upstream `GitDagBundle` on deploy branches |
|---|---|---|
| Rollback | Point back to an older release | Move a branch back |
| Contains the compiled manifest | Yes | Only if Egret commits build output to the customer's repository |
| Git credential inside Airflow | None | A connection every task can read |
| Git host down | Runs continue | New workers cannot fetch |
| Egret down | Running tasks continue; a new worker pod cannot download its bundle. Airflow notices only after the heartbeat timeout, about 300 seconds, shows no reason on the task and uses up a retry [K-3] | New workers still fetch from Git |
| Code we own | A small class on a documented interface | None |

**Consequence:** with one pod per task, every new pod downloads its bundle, so Egret is a run-time
dependency of the instance. Speed is no problem: a 52 MB archive took 0.14 seconds inside the cluster
[K-3]. An outage is: longer than retries × (300 seconds + retry delay) and the run fails. Therefore
archives are served from the object store, and the bundle repeats a failed download itself for a bounded
time, writes the reason to the task log, and only then gives up.

`GitDagBundle` is no longer needed as a fallback: versions, reruns, rollback and 12 pods at once work
with the release bundle [K-3, `docs/en/spikes/2026-airflow-a0/task4-k3-findings.md`].

**A release is checked before it is deployed.** A file that does not import makes its DAGs stale: from
the moment it is parsed until the pointer moves to a good release, they accept no new run (404), and old
versions do not take over [K-3]. So Egret imports every DAG file in the image Airflow runs, before the
pointer moves, and refuses the release on an error or when parsing takes longer than Airflow's timeout.

**A deployment is confirmed, not assumed.** After the pointer moves, Egret waits until every expected
DAG reports a version from that release and no import error exists for the bundle. The bundle list alone
is not enough, because a parse timeout leaves no import error [D]. If the confirmation does not come in
time, the deployment is marked failed and the pointer returns to the previous release. A good release was
confirmed in 5 to 12 seconds, so the limit is short: 60 seconds. When there is no import error, the page
says "not confirmed in time" and shows the DAG processor's log line.

**Kept releases.** Egret keeps every release on which a run may still be cleared. Airflow's own cleanup
removed nothing on the DAG processor's disk [K-3], so that disk has a size limit and Egret's class sweeps
releases that no environment points to.

**Reruns** use the version of the run. "Run on the latest version" is not offered on single tasks, because
one run would then hold tasks from two releases; a new run does the same job.

### 5.3 Identity of a run

- A run uses the environment's service account, `svc_dbt_<workspace>_<environment>`, as dbt jobs do
  today [C, `migrations/0258`]. It never uses the identity of the person who pressed Run. That person is
  recorded in Egret's audit log and as the triggering user in Airflow.
- **The identity broker** is an internal Egret endpoint. A task pod authenticates as its *instance*,
  names an environment, and gets an engine JWT. The broker refuses environments not mapped to that
  instance. This check is the production boundary, so it is tested first.
- On Kubernetes the instance credential is a projected service account token with Egret's audience,
  given to worker pods only [K-4]. The DAG processor and triggerer do not get it: parsing a DAG must
  not need a connection. They hold only a separate, read-only credential for downloading bundles.
- Token lifetime follows the task timeout with a cap. This matches the current job runner, which mints
  per step [C, `job_runner.rs`] with a TTL of 1 to 14,400 seconds [C, `egret-config/src/lib.rs:1208`].
- **How it reaches dbt.** An Airflow secrets backend configured for workers answers the connection
  lookup, so DAG files use an ordinary connection id. Trino: Cosmos's `TrinoJWTProfileMapping` reads
  the token from the connection [D]. StarRocks: Cosmos's mapping is user and password [D], but
  `dbt-starrocks` 1.12.3 accepts `openid_token_file`, already pinned in `dbt-image` [C,
  `requirements-1.12*.txt`]; Egret supplies a profile for it [K-4].
- Ranger and Cedar rules on the engines apply to the service account exactly as they do today. Airflow
  adds no path around them.

### 5.4 Permissions

| Action | Checked by |
|---|---|
| See DAGs, runs and logs | Cedar on the project and environment, in Egret |
| Trigger, clear, mark, pause | `pipeline:manage` (exists [C]) on the environment |
| Backfill | `pipeline:backfill` (exists [C]) plus the environment's approval rule |
| Deploy DAG code | `dbt:deploy` plus the environment access list and approvals (exist [C]) |
| Read or write data during a run | Ranger/Cedar on the engine, as the service account |
| Edit pools; edit connections and variables | New permissions, named in the contracts of A7 and A8 |

Two honest limits:

- **Reading logs and XComs is a data permission.** A task can print rows. Log access therefore follows
  the environment, and masking is not promised for text a task prints.
- **Deploying a DAG gives power over the whole instance,** as section 3 explains. The deploy approval
  screen says this in plain words when a release changes files under `dags/`.

`pipeline:script` and `pipeline:run_operation` lose their meaning, because any DAG can run any code.
They are removed with the old pipeline format rather than kept as controls that control nothing.

### 5.5 Secrets

- Connections and variables are edited in Egret and stored in Egret's secret storage, scoped to an
  environment. Workers read them through the same secrets backend. They are not written to Airflow's
  database.
- Every task in the instance can read every secret of that instance [D]. The connection screen states
  who that is.
- Engine passwords are never stored: section 5.3 issues tokens.
- Each component gets only the secrets it needs. The signing key goes to the API server and scheduler
  only. Asymmetric keys are used, as upstream recommends [D].
- **Not solved by this design:** a DAG author can print or send out a secret their DAG may read. Review
  and egress rules reduce this; nothing removes it.

### 5.6 Isolation on Kubernetes and in Compose

**Helm (the supported production layout).** KubernetesExecutor, one pod per task [D]: decided by the
owner to save resources. There are no Celery workers and no message broker, so task capacity costs nothing while no
task runs. The API server, scheduler, DAG processor and triggerer still run all the time; section 10.3 limits that part. Reuses the rules
that dbt job pods already have [C, `networkpolicy-dbt-jobs.yaml`]: no ingress, and egress limited to
DNS, engine TLS ports and public endpoints, never Egret's database or the metadata service.
Additions: the instance's own API server, Egret's internal listener and the log bucket. An
administrator can add address ranges for source systems. The DAG processor and triggerer also reach
the metadata database and nothing else internal.

Each instance has its own namespace, so the scheduler's right to create pods stops there. Egret's Helm
role is namespaced today [C, `rbac.yaml`]; whether the chart grants namespace creation or the operator
creates namespaces beforehand is decided in slice A3. Default: the operator lists them, so Egret needs
no cluster-wide right. This also limits how the broker checks a pod's token: `TokenReview` is a
cluster-wide right, so the first choice is to check the signature against the cluster's published keys.
That does not notice a deleted pod before its token expires; K-4 tests both ways. [K-4]

**Compose (evaluation only).** One instance, one workspace, LocalExecutor. Task code shares the
scheduler container and can read its secrets [D], so production and non-production are *not* separated.
Egret refuses to map a second workspace to it, and the settings page shows the limitation. Running
Celery and a broker in the demo would add two services without creating the boundary.

---

## 6. Keep, change, delete

Sizes are from the code at `333b2387b`. `egret-workflow` is 392,660 lines of Rust, 149,224 of them
tests. `egret-dbt` is 127,651 lines including tests. The API has 775 operations: 120 with `workflow`
in the path and 175 under dbt [C, `openapi.json`].

### 6.1 Backend

| Part | Fate | Evidence and what replaces it |
|---|---|---|
| `crates/egret-workflow`, `egret-workflow-api` | **Delete** | Only `egret-bin` and `egret-server` depend on them |
| Wiring in `egret-bin/src/main.rs`, `workflow_secrets.rs`; router and webhook mounts in `egret-server/src/lib.rs` | **Delete** | Replaced by the instance client and internal listener |
| `[workflow]` config, `workflow:*` permissions and the `workflows*` entitlements | **Delete** | `egret-config`, `egret-core/src/rbac.rs`, `egret-workspace` |
| `egret-workspace` `rbac.rs:73`, `access_views.rs:207` | **Change** | They query `workflow.flows`; must change in the same PR that drops the schema |
| `egret-dbt`: `job_flows`, `pipeline_flows`, `flow_export`, `job_runner_engine` | **Delete** | They exist only to generate or drive hidden flows |
| `egret-dbt`: `pipeline_{spec,api,run,wait,notify,template,bind,sql,state,assets,store,soft_fail}`, `step_*` | **Delete** | The YAML pipeline format; native DAG files replace it |
| `egret-dbt`: `backfill*`, `pool_store` | **Delete** | Airflow backfills and pools |
| `egret-dbt`: `external_asset_*` | **Delete** | Airflow assets; publishing from outside becomes an asset event |
| `egret-dbt/job_runner.rs` | **Split** | The `JobExecutor` seam stays, because CI and WAP builds use it (`ci.rs`, `wap_build.rs`). Queue, claims and job runs go |
| `egret-dbt-api/src/ports.rs` | **Change** | Remove `DbtJobPort`, `JobFlowPort`, `PipelineFlowPort`, `DbtPipelinePort`, `DbtEngineRunPort`, `LegacyFlowPort`; add an instance port |
| `freshness*`, `observability*`, `alert_port`, `run_results`, `history_store`, `ws_runs` | **Change** | Keep the features; read the run projection of section 8.3 instead of `dbt.job_runs` |
| `release_*`, `deploy_{api,gate,store}`, `env_access` | **Change** | Keep the rules; deploy now moves a bundle pointer and waits for confirmation |
| `wap*` | **Keep** | WAP is a phase machine of a *deployment*, not of a scheduled run. See 8.4 |
| Git, `githost/`, change requests, review, merge gate, CI, `design_*`, `webhook` | **Keep, extend** | Section 9 adds issue and deployment methods |
| Studio sessions, preview, data diff, lineage, catalogue | **Keep** | No dependency on the workflow engine |
| `egret-bin/src/engine_minter.rs`, `egret-machine-idp` | **Keep** | The broker mints through them |

### 6.2 What runs other schedules afterwards

**Principle (owner, 2026-12-29).** Egret's internal jobs run inside Egret; only ETL runs on Airflow. A workspace
that does no ETL needs no Airflow. What runs the internal jobs stays minimal: a table, a loop and a claim per
purpose, in `egret-automation`. No general workflow engine is built again, and nothing is ported from the old one.

- **Sheets refresh.** S4 plans a hidden managed flow behind `SheetRefreshFlowPort` [C,
  `egret-analytics-api/src/sheet_refresh.rs`]. After this programme a small scheduler in
  `egret-automation`, which already has its own ticker and due-claim logic [C, `runner.rs`,
  `scheduler.rs`], implements that port. `SheetRefreshPort`, which does the refresh as the owner, gets
  two additions: the caller passes the attempt number, and the result says what to do next. Without them
  the five-minute wait before a retry would block a scheduler slot (A1 plan, D5). The managed-flow part was not on `main` at the commit read, so A1 starts from whatever
  Sheets finally merges. Sheets does **not** move to Airflow: it would tie a spreadsheet to a data-engineering
  service that a workspace may never start. The S4 exit test that names the workflow scheduler must be
  moved to the new one.
  A1 also repairs a gap in S4: the chart leaves the workflow worker and scheduler off [C,
  `values.yaml`], so a Helm installation saves a schedule that never runs. `egret-automation` is on by default.
  *2026-12-29, A1 landed:* the port's two additions are `ScheduledRun { fired_at, attempt }` and `AfterRun
  { Next, RetryAfter(Duration), Stop }` on `RefreshOutcome` (plan D5); S4's hidden managed flow is gone
  (migration 0319 ends unfinished `egret.sheets` executions as `KILLED`, deletes the flows and narrows
  `managed_by` back to `('dbt', 'release')`; `egret.sheets` stays a reserved namespace until A2). The
  scheduler's table is `automation.sheet_refreshes`, kept equal to `sheets.refresh_policies` by a repair
  loop, and it runs when `[automation] enabled` is true (D12).
- **Alerts and reports.** Already on `egret-automation`; no dependency on the engine [C]. Only the dbt
  alert's data source changes.
- **Data Apps.** Independent of the engine; mentions are comments [C].

### 6.3 Frontend

| Part | Fate |
|---|---|
| `routes/workflows`, `components/workflows`, generated workflow client, `WorkflowEngine` settings page and redirects (about 63,400 lines with generated code and tests) | **Delete** |
| `scripts/assert-workflows-lazy.mjs` | **Delete**; the dbt equivalent stays and covers the new area |
| `routes/dbt/pipelines/*`, `backfills`, `pools` | **Rewrite** against the new API; the YAML pipeline editor goes |
| `routes/dbt/{runs,health,assets,catalog,deploy}` | **Change** to the new run and asset data |
| Studio, changes, review, designs | **Keep** |

### 6.4 Deployment, CI, docs

- **Delete:** `plugin-host/`, `deploy/docker/{plugin-host,task-helper}.Dockerfile`,
  `deploy/seed-starrocks-workflow.sh`; Helm `frontend-workflows-webhooks`, `namespace-tasks`,
  `networkpolicy-tasks`, `rbac-tasks` and the `workflow:` values; the matching steps in `ci.yml`,
  `images.yml` and `dbt-job-kind-e2e.yml`.
- **Keep:** `deploy/test-images-workflow.sh`. Despite its name it checks the image publishing pipeline.
- **`dbt-image`** stays for Studio, CI and WAP. The Airflow image reuses its version pins.
- **Docs repository:** remove `platform/workflows`, the workflow REST reference, the workflow engine
  settings page, the "workflows stuck" page and their screenshots and seed scripts.

### 6.5 Database

Old migrations are never edited. When the last reader is gone, one new migration drops the `workflow`
schema with `CASCADE`, the obsolete `dbt.*` tables (jobs, job runs and their steps, pipelines, backfills,
pools, partitions, external assets) and the rows for removed permissions and access grants. Earlier
migrations already drop tables this way [C, 0023, 0026, 0048, 0049]. `migrations/0306` changes a
constraint on `workflow.flows` [C], so the drop must come after it. The exact table list is
produced from the code when slice A9 is planned, not from this paragraph.

### 6.6 Order that keeps `main` working

1. **Move** Sheets refresh off the engine (A1).
2. **Cut the legacy surface** that only user-written workflows use: UI, public API, webhooks, plugin
   host (A2). The engine core stays, driving hidden dbt flows. So does its script container runner with
   the task namespace and helper image: the script step of today's dbt pipelines runs through it [C,
   `egret-workflow/src/script_step.rs`]. Those go in A9.
3. **Build** the Airflow path next to it (A3 to A8). An installation setting selects the engine;
   during this period the default is the old one until A7 passes its exit bar.
4. **Delete** the rest: old pipeline format, jobs, engine crate, tables and the setting itself (A9).

The setting is scaffolding for `main`, not a compatibility layer. It is removed in A9 and nothing is
converted.

---

## 7. Airflow UI feature map

Screens are from Airflow 3.4.1's router [D]. All API paths are under `/api/v2`. "Computed" means Egret
builds the view from v2 data because Airflow serves it only through the private `/ui`.

| Airflow screen | Egret screen | API | Gap and answer |
|---|---|---|---|
| Home dashboard | Pipelines home, Health | `dagStats`, `dagRuns`, `monitor/health` | Historical metrics are `/ui` only: computed from the projection |
| DAG list | Pipelines | `dags`, `dagTags`, `dagRuns` | Recent runs per DAG: from the projection, not one call per row |
| Grid | Pipeline → Runs grid | Egret's projection | 25 runs of 600 tasks read directly took 151 calls and 6 to 10 s, and over a minute for ten viewers [K-5]. So the grid comes from the projection (section 8.3) and opening it asks Airflow nothing |
| Graph | Pipeline → Graph | `dags/{id}/tasks`, projection | One call, kept per DAG version [K-5]. Task groups are not in the answer and the id prefix is wrong for some ids: groups come from the manifest or from the form. The endpoint takes no version, so old runs show the structure stored for theirs |
| Gantt | Run → Timeline | `taskInstances`, tries | Computed |
| Calendar | Pipeline → Calendar | `dagRuns` | Past runs computed. Of the future, only the next run is shown |
| Overview, details | Pipeline → Overview | `dags/{id}/details` | None known |
| Code, versions | Pipeline → Code | `dagSources`, `dagVersions`, `dagVersions/diff` | Egret links the version to its release and commit |
| Run detail | Run | `dagRuns` incl. clear, patch, note | None known |
| Task instance, tries, mapped tasks | Task panel | `taskInstances`, tries, `clearTaskInstances` | Loop iterations: shown as a flat list first |
| Logs | Task → Log | `logs/{try}` | Polling with the token for a running task. No pages and no tail: a 50 MB log comes whole. An empty answer without a token can be the moment before the upload, so Egret reads again before it says a log is complete; when the store is down even a running task's log fails [K-6]. Airflow masks known secrets only, not environment variables or encoded values |
| Rendered templates, XCom | Task → Details | `rendered_fields`, `xcomEntries` | Both can hold data: environment read permission |
| Trigger form | Run now | `POST dagRuns`, `details` (params) | None known |
| Backfills | Pipeline → Backfills | `backfills` incl. dry run, pause, cancel | Only for time-scheduled DAGs [D]. Egret's approval stays in front |
| Assets, events, materialise | Assets & catalog | `assets`, `assets/events`, `materialize` | Partition views are partly `/ui` only: first version has no partition grid. Dependency graph computed |
| Required actions (HITL) | Home inbox, Run | `hitlDetails` | Answer recorded with the Egret user |
| Deadlines | Pipeline → Deadlines | none in v2 | **Gap.** Egret's own lateness alerts cover the need; deadlines set in DAG code are not listed |
| Pools | Settings → Pools | `pools` | Per instance, not per project |
| Connections, variables | Settings → Connections | Egret's store | Airflow lists only its own database, so Egret's store is what the screen shows |
| Import errors, DAG warnings | Pipelines banner, deployment page | `importErrors`, `dagWarnings` | None known |
| Audit log | Workspace audit | Egret audit, `eventLogs` | Actions by the scheduler come from `eventLogs` |
| Jobs, providers, plugins, configuration, bundles | Settings → Airflow | `jobs`, `providers`, `plugins`, `config`, `dagBundles` | Read-only, for administrators |
| Asset and task state store | none | exists | **Left out.** No user need identified |
| Security, plugin pages | none | none | **Left out.** Egret owns users; third-party UI plugins are not shown |

**Navigation.** One section: Home, Plan, Develop, Changes, Deploy, Pipelines, Runs, Health,
Assets & catalog, Connections, Settings. "Legacy workflows" disappears; Designs moves under Plan. The UI
uses Airflow's words (DAG run, task, clear, backfill, asset) with a short explanation where someone new
to Airflow needs one.

---

## 8. Writing and running pipelines

### 8.1 Repository layout

DAG files live next to the dbt project, in a folder that Airflow users expect:

```text
dags/orders_daily.py
dbt_project.yml
models/…
```

The DAG folder and the dbt folder are project settings, because existing repositories differ. One DAG
per file is recommended and the form always does it: Airflow may redact source views of files that
contain several DAGs [D].

### 8.2 Cosmos defaults

| Choice | Default | Reason |
|---|---|---|
| Versions | Airflow 3.4.1, Cosmos 1.16.1, Python 3.12 | Supported together [D]. dbt 1.8 to 1.11 fail on Python 3.14 [D] |
| dbt version | The environment's setting | One virtual environment per dbt minor in the image, selected by a folder on `PATH` that holds only `dbt`. Two minors side by side work, also with each other's manifest [K-7] |
| Load mode | `dbt_manifest`, from the release archive | The DAG processor does not run dbt, so parsing needs neither an engine nor a secret |
| Packages | In the archive, `install_dbt_deps=False` | No network at run time. Since 1.16.1 a failed `dbt deps` fails the task [D] |
| Execution mode | `LOCAL`; `WATCHER` as a choice | `WATCHER` needs 20 to 50 % less extra CPU, but a retry delays tasks that succeeded, and marking its producer failed has no reliable outcome [K-7]. To be looked at again after the run on Kubernetes |
| Container modes | Not the default | They emit no assets and cannot use Cosmos profile mappings [D] |
| Tests | After each model | Cosmos's default [D] |

These are defaults for the form and the examples. An engineer can choose any other Cosmos option in the
DAG.

### 8.3 Results of dbt runs

Health, freshness, alerts and the run page need `run_results.json`, which Cosmos deletes with its
temporary directory unless a callback saves it [D]. Requiring a callback in each DAG would make files
Egret-specific. **Decision:** the image installs an Airflow *cluster policy*, which may change a task
when it is parsed [D], and adds an Egret callback to Cosmos operators without replacing the author's
own. The callback sends the artifacts to the internal listener. **It works for success and failure, not for every
interruption** [K-7]: a guard around Cosmos's `run_subprocess` adds delivery when a task reaches its time limit;
when the task process itself is killed nothing arrives, and dbt goes on for a while. The guard patches a Cosmos
internal, so Cosmos is pinned and the guard is tested on every change. The listener accepts several, partial or
empty results for one run.

Egret keeps a **run projection**: run and task state, times, release, environment and dbt node results.
It is filled by reading **task instances** changed since the last read, with an overlap and a cursor, and by the
callback. Following runs alone misses changes: marking a task failed does not move the run's time [K-5]. When a run
ends it is read once in full, and a slow comparison finds what was deleted or cleared. Airflow remains the source of truth for run state; the projection
serves lists, Health and alerts, and still answers when an instance is stopped or upgrading.

### 8.4 WAP and deferral

- **WAP at deployment** (write, audit, publish) keeps running on Egret's own executor. It does not
  need Airflow.
- **Scheduled runs in a WAP environment** are not settled: I found no code that links the WAP phases to
  scheduled jobs. Until [K-8] answers how a scheduled Cosmos run should write there, the deploy gate
  refuses a DAG that builds models in a WAP environment and says why.
- **Deferral.** CI and Studio keep their own defer logic. In a DAG, `--defer --state` can be passed as
  dbt flags; Egret does not offer it in the form, because a scheduled production run builds its own
  data.

### 8.5 A scheduled dbt job without Python

This must stay as simple as the current job screen. The form asks for a name, what to build (with the
existing selector preview), when to run, and optionally retries, tests and who is told about a failure.
Saving creates a branch and a change request that adds one readable DAG file, for example:

```python
"""Build the orders models every morning."""
from datetime import datetime

from cosmos import DbtDag, ProfileConfig, ProjectConfig, RenderConfig

orders_daily = DbtDag(
    dag_id="orders_daily",
    schedule="0 6 * * *",
    start_date=datetime(2026, 1, 1, tzinfo=...),
    catchup=False,
    project_config=ProjectConfig(...),
    profile_config=ProfileConfig(...),
    render_config=RenderConfig(select=["tag:orders"]),
)
```

The dots stand for the path, manifest and connection. A generated file ran unchanged in Egret's image and in a stock
Airflow with Cosmos, and generating it twice gave the same bytes [K-7]. Outside Egret it needs a connection with the
same id, dbt and Cosmos, and the packages in `dbt_packages/`.

Rules:

- The file is the only definition. There is no hidden copy in Egret's database.
- The form can open a file only if generating it again from the parsed values gives the same bytes. Once
  someone edits it by hand, Egret opens it in the editor and says why the form is not available.
  It never overwrites manual edits.
- In a project whose policy allows it, creating, reviewing and deploying to staging can be one
  continuous flow. Production keeps its approval.

**Why not Airflow's YAML DAGs?** They arrived in 3.4.0 as experimental, and support neither assets nor
task groups nor Python objects as arguments [D], so Cosmos cannot be used from them. The old statement
that Airflow only reads `.py` files is no longer true, but Python is still the right choice here.

### 8.6 What replaces the old step types

| Old Egret step | In Airflow |
|---|---|
| SQL | SQL operators from the common provider |
| Script | `@task`, Bash operator, Kubernetes pod operator |
| HTTP | HTTP operator |
| Wait until | Sensors, deferrable where possible |
| Notify | Notifiers and callbacks |
| Sub-pipeline | `TriggerDagRunOperator`, or an asset schedule |
| `run-operation` | Cosmos's run-operation operator |

Studio offers these as snippets. The image contains a fixed set of providers. An administrator can use an
image built on top of it to add packages; installing packages from the UI is not part of the programme.

### 8.7 Checks before merge

A new CI check imports the DAG files in the Airflow image, in the existing isolated pod with no engine
identity and no secrets. It reports import errors at file and line, duplicate `dag_id`s, and DAGs without
an owner or with an unreadable schedule. The same check runs on demand in Studio. Running a DAG before
merge means deploying the branch to a staging environment, under that environment's rules.

---

## 9. Epics, issues and tasks

### 9.1 Model

| Level | Purpose | In GitHub |
|---|---|---|
| Epic | An outcome with several deliverables | Issue with the label `epic`, and the organisation's "Epic" type if it exists |
| Issue | One reviewable deliverable | Issue, sub-issue of the epic |
| Task | A step inside an issue | Sub-issue of the issue |

GitHub allows 100 sub-issues per parent and eight levels [D]; three levels fit. The 100 limit is
enforced in Egret with a clear message. Issue types belong to an organisation [D], so the label is
what Egret relies on.

Fields: title, description, status, assignees, labels, priority, due date, parent, project, linked
design, linked change requests.

**Status:** `backlog → ready → in_progress → in_review → done`, or `cancelled`. People set it; linking a
change request moves an item forward to `in_progress` or `in_review` but never backward, and merging the
last closing change moves it to `done`. Details: the A10 spec.

**Delivery stage** is separate and never typed by a person. It is derived from linked change requests,
releases and deployments: *not started, in development, in review, merged, in staging, in production*,
plus *last run failed*. So an item can be done as work and still show that it is not in production.

**Links**

- An issue has many change requests and the reverse. "Start work" on an issue creates the branch and
  fills the change request with `Closes EG-N`. The GitHub form `Closes #N` is added only by A12, when a
  GitHub issue exists; before that the number could close an unrelated issue.
- A design can belong to an epic or issue. Designs keep their review rules; an approved design is not
  an approved deployment.
- Closing keywords work in GitHub only when the pull request targets the default branch [D]. For other
  targets Egret keeps its own link and does not promise closing.
- A deployment lists the issues it delivers. The stored changelog is not reliable enough for this (it is
  capped at 50 commits), so A10 stores what each release contains.
- A failed run can create an issue with the run, task and release attached. One open issue per DAG and
  environment: repeated failures add a comment.

### 9.2 Sync with GitHub

**Principle:** Egret is where the work is managed. GitHub is a full second place to edit the shared
fields. The sync never loses a change silently.

| Field | Source of truth |
|---|---|
| Title, description, open/closed, assignees, labels, parent | Both sides may edit; conflicts as below |
| Comments | The side where the comment was written; the other shows a copy |
| Status detail, priority, due date, design link, delivery stage | Egret only |
| Pull request, review and merge state | GitHub, as today |
| Deployment state | Egret; published to GitHub |

Closed maps to `done` for the reason `completed`, and to `cancelled` for `not_planned` and `duplicate`;
GitHub exposes these reasons [D].
GitHub's own issue `status` field is not synced in the first version.

**Conflict rule.** Egret stores, per field, the value both sides last agreed on. If one side changed,
that side wins. If both changed to different values, Egret's value wins, GitHub's is kept in the
item's history with a "use this" action. Labels and assignees are merged as sets.

**Outbound.** Changes go through an outbox like the one that already sends commit statuses [C,
`dbt.git_status_outbox`], one request at a time per repository. GitHub allows 5,000 requests an hour per
user and advises against more than 80 content-creating requests a minute or 500 an hour [D].

**Inbound.** Webhooks for `issues`, `sub_issues`, `issue_comment` and the existing pull request events.
As today, the payload only says *what* changed; Egret reads the current state back with its own token
[C, `webhook.rs`]. Deliveries are deduplicated by `X-GitHub-Delivery`, which stays the same for a
redelivery [D]. The handler answers within GitHub's ten-second limit [D] by queueing the work.

**Lost webhooks.** GitHub does not redeliver failed deliveries by itself [D]. A periodic
reconciliation reads issues changed since the last known time, using conditional requests, which do not
count against the primary limit when nothing changed [D]. It repairs both directions and shows the last
successful sync. Echoes of Egret's own writes match the agreed value and do nothing.

**Deleted, transferred or inaccessible issues** mark the Egret item as "no longer linked". Egret never
deletes its item because GitHub did.

**Permissions.**

- The project's git token needs, in addition to what it has: Issues write, and Deployments write if
  deployments are published [D]. Egret checks this when sync is switched on and lists what is missing.
- Egret acts with one token, so GitHub shows the token's owner as the author. Egret adds the person's
  name to comments. Assignees use the existing mapping between Egret users and host logins [C,
  `dbt.host_identities`]; unmapped people are shown by login and not invited.
- Someone with GitHub access can change shared fields without an Egret permission. Therefore **nothing
  synced from GitHub can approve a design, a change, a deployment or a permission**.
- Sync is off until an administrator enables it per project. If the repository is public, Egret says
  that titles, descriptions and comments will be public and asks for confirmation. A single item can
  be marked "only in Egret".
- Text from GitHub is untrusted: it goes through the existing safe Markdown renderer.

**Deployments.** Egret publishes each deployment with GitHub's deployment and status API, so the
repository page shows what is live. It does not wait for GitHub environments or let them block a
deployment; Egret's approval is the only gate.

### 9.3 GitLab later

The model is host-neutral: `GitHost` is a trait with one implementation today [C, `githost/mod.rs`],
and issue methods go into a separate trait so that a host can lack them. Facts to respect later [D]:
epics need Premium or Ultimate, and the epics REST API is deprecated in favour of work items; tasks exist
in all tiers, so an epic on the free tier must be a labelled issue; GitLab disables a webhook temporarily
after four consecutive failures and permanently after 40; signing tokens exist from 19.0.

---

## 10. Deployment and operations

### 10.1 Images

`egret-airflow` is built from Apache Airflow's own Dockerfile at a pinned version, without the Microsoft and MySQL
clients: the official image holds a database driver that may not be redistributed
(`docs/en/reports/2027-01-01-airflow-image.md`). Airflow cannot import dbt in it [K-7]. It adds Cosmos, the
chosen providers, one dbt virtual environment per supported minor, and an Egret package with the auth
manager, secrets backend, release bundle and cluster policy. One image serves every component, so a DAG
that parses also runs.

### 10.2 Helm

An instance consists of API server, scheduler, DAG processor, triggerer and task pods. The DAG processor
is always separate from the scheduler, so the scheduler never runs author code [D]. Egret creates and
updates the instance through a provisioner that follows the pattern already used for engines [C,
`egret-provisioner`]. The official Airflow chart is the reference for the manifests; Egret does not run
Helm from its backend. The chart in the 3.4.1 source tree (2.0.0) names Airflow 3.3.2 as its version [D],
so image and settings are taken from 3.4.1, not from the chart's defaults.

**Metadata database.** One database and role per instance. PostgreSQL 14 to 18 are tested upstream [D].
Default: the PostgreSQL server Egret uses. Production guidance: a separate server, because author code
can reach the instance database and could overload a shared server.

**Logs.** KubernetesExecutor loses logs when pods stop unless they are persisted or sent to remote
storage [D]. Logs go to Egret's object store under a prefix per instance, with credentials limited to
that prefix [K-6].

### 10.3 Sizing

The only number available is upstream's recommendation of at least 4 GB of memory [D]. Slice A0 measures
idle and loaded use of our layout for one instance and for several. The Helm defaults and the sizing
page come from those measurements. A Cosmos DAG has at least one task per model, so with KubernetesExecutor a large
project can start hundreds of short pods. A0 therefore also compares pod start-up cost and total CPU and memory for
one task per model (`LOCAL`, `WATCHER`) with one dbt task for the whole selection, on a small and a large project. The
form's default follows the result. These measures limit cost regardless of the numbers:

- an instance exists only for a tier that has deployed DAGs;
- each instance has a cap on task pods running at once, and every task pod has CPU and memory requests and limits;
- an administrator can **stop** a non-production instance. Schedules then do not run, and the UI says so.
  Automatic sleep is not included, because a stopped scheduler cannot know that a run is due.

### 10.4 Upgrades

- Each Egret release supports exactly one Airflow and one Cosmos version. Airflow follows semantic
  versioning with a minor release roughly every two to three months [D].
- Upgrading an instance: import the deployed releases in the new image; stop scheduling and let tasks
  finish or time out; back up the database; migrate; start; verify health and DAG versions. Upstream
  allows live upgrades only when the database schema does not change [D], so a short pause is expected and
  announced.
- Non-production is upgraded first. If the import check fails, production stays on the old version, and
  the administrator sees which DAGs are affected.
- A contract test runs the used v2 operations against the pinned image on every change of version.

### 10.5 Backup and restore

A backup is: Egret's database, each instance's metadata database, each instance's keys, and the object
store with releases and logs. DAG code is rebuilt from the releases. Losing an instance database loses
Airflow's run history and the memory of which intervals ran: after restoring an old backup, scheduling
starts paused, so that nothing is run twice without a person looking.

### 10.6 Observability

Airflow sends metrics by StatsD or OpenTelemetry and has a health endpoint for its components [D].
Egret checks health per instance, shows it under Settings → Airflow, and alerts administrators when a
scheduler or DAG processor stops reporting. The chart offers metrics export with instance labels.
The task log prefix, run id and release id appear in Egret's own logs so one run can be followed across
both systems.

### 10.7 Licences

| Component | Licence |
|---|---|
| Apache Airflow and its providers, Cosmos, dbt Core, dbt-trino, dbt-starrocks, OpenLineage | Apache-2.0 [D] |
| psycopg / psycopg2 | LGPL-3.0 / LGPL with exceptions [D] |
| `mysql-connector-python` | **GPLv2 with the FOSS exception** [D] |

`mysql-connector-python` is a hard dependency of `dbt-starrocks` [D], which `dbt-image` already pins [C].
It is needed at run time for StarRocks and has no drop-in replacement. The licences of everything in the image are
listed in `docs/en/reports/2027-01-01-airflow-image.md`, made by a command that can be repeated. Before the image is
published the owner accepts or refuses that list, and the images get a file with third-party licences. A second image
for StarRocks would not remove the duties.

---

## 11. Risks

| # | Risk | Response |
|---|---|---|
| R1 | A DAG author reaches what their instance can reach, including secrets | Instance per workspace and tier; tokens instead of passwords; review; egress rules; plain wording in the UI |
| R2 | The broker gives an identity to the wrong instance | One small component, deny by default, first thing tested, every issue audited |
| R3 | Memory and database cost with many workspaces | Measure in A0; create on demand; stop non-production; revisit Option C when upstream allows it |
| R4 | Rewriting the Airflow UI is larger than it looks | Section 7 lists what is left out; each slice ships usable screens; v2 only |
| R5 | A v2 response lacks something `/ui` has (task groups, structure of old versions, deadlines) | Named as gaps in section 7; contribute upstream rather than depend on `/ui` |
| R6 | Cosmos `WATCHER`, artifacts or StarRocks tokens do not work as read | Spikes before slices; `LOCAL` mode and a visible callback as fallbacks |
| R7 | A long period with two engines on `main` | Order in 6.6; one setting; A9 has an exit bar and cannot be skipped |
| R8 | dbt users find Airflow harder than today's jobs | The form is an exit bar of its own (A6), tested with someone who does not write Python |
| R9 | Issue sync creates loops, duplicates or leaks private text | Agreed-value comparison, deduplication, reconciliation, opt-in, public-repository warning |
| R10 | Upgrades break DAGs | Import check in the new image first; non-production first |
| R11 | GPL component in a published image | Decision before the first published image |

---

## 12. Spikes (slice A0)

Each ends with a short findings note, including commands and measured results. They need an Airflow
stack, so they were not run for this document.

| # | Question | If the answer is no |
|---|---|---|
| K-1 | Idle and loaded memory, CPU and database connections of one instance and of several | Revisit instance count, or require an administrator to enable the production/non-production split |
| K-2 | **Answered 2026-12-30: yes, with separate key sets.** Does Airflow accept REST tokens signed by Egret, with a custom auth manager? Section 5.1 holds the result; measurements in `docs/en/spikes/2026-airflow-a0/task3-k2-findings.md` | Not needed |
| K-3 | **Answered 2026-12-31: yes, with three limits** (section 5.2). Does a release bundle work across DAG processor, KubernetesExecutor, reruns, rollback and cleanup? | Not needed |
| K-4 | Do pod identity, broker, secrets backend and dbt work for Trino and StarRocks, including a run longer than the token lifetime? | Per-instance secret instead of pod identity; shorter dbt invocations; StarRocks later |
| K-5 | **Answered 2027-01-01 without Kubernetes: graph yes, grid no.** Can graph, groups and grid be built from v2 for a large Cosmos DAG with acceptable speed? Sections 7 and 8.3; `task7-k5-k6-k9-findings.md` | The grid comes from Egret's projection |
| K-6 | **Mostly answered 2027-01-01:** a credential limited to a prefix works, logs are read through v2 with the limits in section 7. Open: logs of pods on Kubernetes, renewal of the credential | Egret reads stored logs from the object store itself |
| K-7 | **Answered 2027-01-01 without Kubernetes** (sections 8.2, 8.3, 8.5; `task6-k7-findings.md`): `LOCAL` and `WATCHER` run, two dbt minors side by side, callback with a guard, portable file. Open: pod count and cost per model, killed and evicted pods, grace period | `LOCAL` mode |
| K-8 | What should a scheduled build write to in a WAP environment? | Keep refusing such DAGs |
| K-9 | **Answered 2027-01-01:** dbt-trino's asset URIs map to Egret's catalogue by a fixed rule; dbt-starrocks emits none; names in `publish_assets` are logical and need a declaration to match a table | StarRocks assets come from the run results Egret receives |

The conformance suite (`tests/conformance`) is the test bed. It already runs Airflow 3.4.1 with Cosmos
to record golden results [C, `lib/airflow.Dockerfile`; it pins Cosmos 1.16.0, to be raised to 1.16.1]. Its guard, which fails when Airflow is running,
is reversed. Two of its goldens are not valid proof yet: `example_cosmos_cleanup_dag` is not recorded,
and `g2_dataset_conditions` was generated by Egret itself. Both must be recorded from plain Airflow first.

---

## 13. Slices

Every slice can be merged and shipped alone, updates the docs and screenshots, and leaves `main` working.
The order is the recommendation; A10 can start any time after A1, because it does not touch the engine.

| Slice | Delivers | Needs | Exit bar |
|---|---|---|---|
| **A0 Spikes** | Findings for K-1 to K-9; corrected goldens | Approval | Each question has a measured answer and this spec is updated |
| **A1 Sheets off the engine** | Refresh scheduler in `egret-automation` | Sheets finished | S4 refresh tests pass with the workflow scheduler disabled, including retry, overlap and time zones |
| **A2 Remove legacy workflows** | No user-written workflows: UI, API, webhooks, plugin host, docs | A1 | Hidden dbt flows, including script steps, still run; no route or page of the legacy surface and no plugin host image remains |
| **A3 Managed Airflow** | Image, provisioner, auth manager, network rules, health and settings page; Compose and Helm | A0 | Two workspaces get instances; neither can reach the other's API, database, secrets or logs, proven by hostile test DAGs |
| **A4 Deploy and identity** | Release bundle, DAG import check in CI, broker, secrets backend, confirmed deploy and rollback | A3 | A Cosmos DAG runs on Trino and on StarRocks as the service account; a non-production DAG cannot get the production identity |
| **A5 Run and monitor** | Pipelines, grid, graph, run, task and log screens; trigger, clear, mark, pause; run projection; Health, freshness and alerts on Airflow runs | A4 | An engineer finds and reruns a failed model using only Egret; conformance projects match their goldens |
| **A6 Write pipelines** | Scheduled dbt job form, DAG editing and snippets in Studio | A4, A5 | A person who writes no Python schedules a dbt job from start to production; the file also runs on plain Airflow |
| **A7 Operate** | Backfills, assets, pools, required actions, calendar, timeline | A5 | Every row of section 7 works, except those marked as left out or as a gap and the connections row (A8); Airflow becomes the default engine |
| **A8 Connections and variables** | Screens, permissions and storage per environment | A4 | A secret of one instance is unreadable from another; nothing secret in the Airflow database |
| **A9 Delete the old engine** | Crates, YAML pipelines, jobs, tables, config, permissions, CI steps, the engine setting | A5 to A8 | No reference to the engine in code, chart, API or docs; fresh install and upgrade both migrate cleanly |
| **A10 Epics, issues, tasks** | Plan area, links to designs, change requests and deployments, delivery stage. Opening an issue from a failed run is added once A5 exists | A1 | An epic can be followed from plan to production without leaving Egret |
| **A11 Production operation** | Upgrade, backup and restore, dedicated instances, metrics, sizing guide | A3; before the first production release | An upgrade and a restore are carried out and documented on a multi-instance installation |
| **A12 GitHub sync** | Two-way sync, reconciliation, deployments in GitHub | A10 | Edits on both sides, lost webhooks and a token without rights all end in a correct, visible state |

Later, outside this programme: GitLab sync; connecting an existing Airflow.

**Need their own spec, API contract and plan:** A3, A4, A5, A6, A7, A10, A12.
**Need a contract section and a plan:** A8, A11.
**Need only a plan:** A0, A1, A2, A9.

The contracts of A3 to A5 should be agreed together, because they share instance, release and run
identifiers. A3, A4, A8 and A12 handle identity or secrets and need a security review before merge.

---

## 14. Left to the slice that builds it

Names of permissions, tables and endpoints; the projection's refresh interval; timeouts for deploy
confirmation; the provider list; layouts of screens. Builders may decide these within the rules above.
They may **not**, without coming back to this spec: call `/ui`; put a credential in a DAG or in
Airflow's database; share an instance between workspaces; let GitHub data approve anything; require an
Egret import in a DAG.

---

## 15. Roadmap lines edited

In `docs/en/plans/2026-12-11-product-roadmap.md`. Edited on 2026-12-25; the programme is phase R6 there.

1. **R1.5 row** "Migrate from Airflow + Cosmos": the whole row. The direction is reversed: Airflow and
   Cosmos are the engine. Its exit bar, "runs nightly with Airflow off", becomes "nightly on the managed
   Airflow". G0 to G15 of the gap analysis mostly become unnecessary.
2. **R2 row:** remove "Workflows" from the areas.
3. **Later row:** remove "workflows: realtime plugin triggers".
4. **Decided 2026-12-13, first paragraph:** "Workflows becomes the backend engine only", the step types
   "all run by the Workflows engine", and R2's "engine hardening plus moving existing flows".
5. **Decided 2026-12-13, second paragraph:** "move an Airflow + Cosmos project onto Egret" stays as the
   goal, now met by running it.
6. **Decided 2026-12-12:** the pools and StarRocks adapter notes are outdated.
7. **Decided 2026-12-11:** remove Workflows from the R2 area order.
8. **Section 2, "Built":** the Workflows entry.
9. **Section 3a:** "Workflows for schedules" and "Scheduled refresh through Workflows".
10. **New entry:** this programme, after R5 Egret Sheets.

Open work on old pipeline features should be checked against section 6 before anyone continues it.

---

## 16. Cleanup

| What | Who | When |
|---|---|---|
| Worktree `wt/spec-airflow`, branch `docs/spec-airflow-cosmos` | Lead | After this document is merged or rejected |
| Research clones and downloaded pages for this document | Author | Before reporting |
| Spike stacks, containers, volumes, kind clusters, images | The person or bot running the spike | At the end of each spike, listed in its findings note |
| Worktrees, branches and private build directories of each slice | The builder cleans their own temporary files; Lead removes worktree and branch | Right after merge |
| Old images in the registry and on runners | Lead | Plugin host with A2, task helper with A9 |
| CI caches and conformance volumes of the old engine | Lead | With A9 |

Before each slice is assigned: at least 200 GB free on the build machine. Each slice's plan contains its
own cleanup section.

---

## 17. Sources and what remains unverified

**Versions read, 2026-12-25.** Apache Airflow 3.4.1 (commit `d598b0d`), Astronomer Cosmos 1.16.1
(commit `18bf534`); GitHub REST documentation for API version 2026-03-10; GitLab documentation, current
on that date.

- Airflow: [security model](https://airflow.apache.org/docs/apache-airflow/3.4.1/security/security_model.html),
  [token authentication](https://airflow.apache.org/docs/apache-airflow/3.4.1/security/jwt_token_authentication.html),
  [REST API](https://airflow.apache.org/docs/apache-airflow/3.4.1/stable-rest-api-ref.html),
  [DAG bundles](https://airflow.apache.org/docs/apache-airflow/3.4.1/administration-and-deployment/dag-bundles.html),
  [cluster policies](https://airflow.apache.org/docs/apache-airflow/3.4.1/administration-and-deployment/cluster-policies.html),
  [architecture](https://airflow.apache.org/docs/apache-airflow/3.4.1/core-concepts/overview.html);
  source: [`apache/airflow` at 3.4.1](https://github.com/apache/airflow/tree/3.4.1)
- Cosmos: [documentation](https://astronomer.github.io/astronomer-cosmos/);
  source: [`astronomer-cosmos-v1.16.1`](https://github.com/astronomer/astronomer-cosmos/tree/astronomer-cosmos-v1.16.1),
  pages read under `docs/guides/run_dbt`
- GitHub: [sub-issues](https://docs.github.com/en/rest/issues/sub-issues),
  [webhook events](https://docs.github.com/en/webhooks/webhook-events-and-payloads),
  [failed deliveries](https://docs.github.com/en/webhooks/using-webhooks/handling-failed-webhook-deliveries),
  [linking pull requests](https://docs.github.com/en/issues/tracking-your-work-with-issues/using-issues/linking-a-pull-request-to-an-issue),
  [deployments](https://docs.github.com/en/rest/deployments/deployments),
  [rate limits](https://docs.github.com/en/rest/using-the-rest-api/rate-limits-for-the-rest-api)
- GitLab: [epics API](https://docs.gitlab.com/api/epics/),
  [tasks](https://docs.gitlab.com/user/tasks/),
  [webhooks](https://docs.gitlab.com/user/project/integrations/webhooks/)
- Licences: package metadata on PyPI for the versions above

**Not verified**

- Everything marked [K-n]. Above all: resource use, Egret-signed tokens, the release bundle, StarRocks
  identity through dbt, and `WATCHER` on KubernetesExecutor.
- That "Egret's PostgreSQL server" can carry the additional databases in real installations.
- Operating system packages and their licences in the Airflow image.
- How a scheduled run behaves today in a WAP environment. The conclusion in 8.4 comes from a text
  search, not from a test.
- Airflow's security page and multi-team page differ in what they say about per-team triggerers and
  Execution API scoping. The stricter reading is used here.

---

## 18. Product decisions

The owner approved every default below on 2026-12-25.

1. **When is an issue done: at merge or in production?** Default: at merge, as on GitHub, with the
   delivery stage shown next to it.
2. **Is two Airflow instances per active workspace acceptable, given the cost?** Default: yes, created
   only when needed. One shared instance per workspace would be cheaper, but staging code could then
   reach production.
3. **May the Compose demo run Airflow without isolation, marked as evaluation only?** Default: yes.
4. **May the published image contain `mysql-connector-python` (GPLv2 with the FOSS exception), needed for
   StarRocks?** Default: no publication until the licence list is reviewed; StarRocks support in a
   separate image if it is refused.
5. **Should planning (A10) start in parallel with the engine work?** Default: yes, after A1, if a team
   member is free; otherwise after A6.

**Decided with the A10 spec, also on 2026-12-25:**

6. Item keys are `EG-<number>` in every workspace.
7. View-only members do not read plans by default. An administrator can give a role that right.
8. An issue with open tasks stays open when its last closing change is merged. This narrows decision 1.
