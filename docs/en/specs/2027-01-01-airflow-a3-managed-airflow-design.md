# Slice A3: Managed Airflow

- **Status:** draft for the owner's approval. No code before that.
- **Programme:** `2026-12-25-airflow-cosmos-programme-design.md`, slice A3. Its rules hold here; this document
  settles what it left to A3.
- **Facts from:** the survey `docs/en/reports/2027-01-01-airflow-a3-survey.md`, the image report
  `docs/en/reports/2027-01-01-airflow-image.md`, and the spikes in `docs/en/spikes/2026-airflow-a0/`.
- **Marks:** [S] survey, [I] image report, [K-n] spike, [?] not measured yet.

## 1. Goal

An administrator creates an Airflow instance for a workspace from Egret, sees whether it is healthy, stops it,
upgrades it and removes it, and never touches Kubernetes for that. Two instances cannot reach each other.

**After A3 a person can:** create, watch, stop, start, update and delete an instance; see why one does not start.
**Not yet:** deploy a DAG (A4), see runs (A5). Until then the pages say so, and dbt jobs and pipelines keep
running on the present engine.

**Out of scope:** the identity broker and release bundle (A4), grid, graph and logs (A5), connections (A8), backup
and metrics export (A11), an existing Airflow of the customer, dedicated instances.

**Done when:** two workspaces have an instance each on a cluster that enforces network policies, and hostile DAGs
in one cannot reach the other's API, database, secrets or logs.

## 2. Alternatives

| | Option | Verdict |
|---|---|---|
| 1 | Extend the engine provisioner | No. It applies once from the request; a server that dies in between leaves a row nobody finishes [S 1.2]. Its interface is about engines |
| 2 | Run Airflow's Helm chart from Egret | No. Egret would need Helm and wide rights, and that chart's defaults name another Airflow version |
| 3 | A Kubernetes operator with its own resource type | No for now. It needs cluster-wide rights and a second program to run. The reconciler below can move there later |
| **4** | **A desired state in Egret's database and a reconciler in the backend** | **Yes.** Uses the Kubernetes client we have, survives restarts, needs rights in listed namespaces only |

## 3. Who creates what

| Created by | What |
|---|---|
| **Operator** (Helm values) | The list of namespaces an instance may use, extra address ranges, limits, database mode |
| **Chart**, per listed namespace | Role for Egret, service accounts, role of the scheduler, network policies, quota, limit range |
| **Egret** | Deployments, services, config maps, secrets, the migration job, database and role if allowed to |
| **Airflow's scheduler** | Task pods |

Egret gets no right on roles, bindings, service accounts, policies or namespaces, and no `exec`. It therefore
cannot widen its own access [S 5.2]. The price: a new instance needs a free listed namespace. When none is free,
the create dialog says so and names the Helm value.

## 4. Data

Schema `airflow`. Migration number: the next free one when task 3 starts.

**`instances`**

| Column | Meaning |
|---|---|
| `id`, `name` | uuid; name unique, `[a-z0-9-]`, at most 40 |
| `workspace_id`, `tier` | `production` or `non_production`; unique together while `desired <> 'deleted'` |
| `namespace` | unique while not deleted; one of the listed ones |
| `kind` | `kubernetes` or `compose` |
| `desired` | `running`, `stopped`, `deleted` |
| `delete_data` | only with `desired = 'deleted'` |
| `spec` | size, task pod cap, log retention (validated, versioned JSON) |
| `generation`, `observed_generation` | +1 on every change; the one last applied completely |
| `phase`, `reason`, `detail`, `phase_since` | section 5; `reason` is a code, `detail` one sentence without a secret |
| `running_version` | Airflow and image version that runs |
| `lease_token`, `lease_until`, `next_at`, `tries` | the reconciler's claim |

**`environment_instances`**: `environment_id` (key), `instance_id`. The tier must match the environment's type
[C, migration 0258]; a trigger refuses another workspace's environment. A mapping, not a naming rule, so that
dedicated instances fit later.

**`instance_keys`**: `instance_id`, `purpose` (`exec_signing`, `fernet`, `api_secret`, `db_password`, `log_store`),
`kid`, `secret_id` (Egret's secret store), `state` (`next`, `active`, `retired`), times. Egret's own key for the
Airflow API has `instance_id` null, is separate from the key engines trust, and has the same states.

**`instance_events`**: what the reconciler did and why it stopped; the last 200 per instance.

## 5. Life of an instance

```text
create ─▶ waiting ─▶ checking ─▶ installing ─▶ migrating ─▶ starting ─▶ running ◀─▶ degraded
                         │ refused                                         │
                         ▼                                          stop ──┴─▶ stopping ─▶ stopped ─▶ (start: checking)
                      blocked                                     change ───▶ updating ─▶ running
                                                                  delete ───▶ deleting ─▶ row gone
```

| Phase | Meaning on the page |
|---|---|
| `waiting`, `checking`, `installing`, `migrating`, `starting` | Being created, with the step and its time |
| `blocked` | A check failed. Nothing of the instance runs. Says which check and what to do; tried again every 5 minutes and on **Try again** |
| `running` | All components ready, API answers, isolation checks passed in the last 24 hours |
| `degraded` | Was running; a component is not ready for 2 minutes. Names it |
| `stopped` | No pods. Schedules do not run; the page says so |
| `deleting` | Objects are being removed |

**The reconciler** is one loop in the backend, started from `background::start`, tested by behaviour.

1. Claims an instance whose `next_at` has passed or whose generation is not observed, with a lease of 60 s it
   renews; several backend replicas are safe.
2. Compares and acts in fixed steps: checks → keys → database → config and secrets → migration job → components →
   health. **Each step can be repeated** and looks at the cluster first, never at what it remembers.
3. Writes phase, reason and the observed generation. On an error: again after 10 s, 30 s, 2 min, then every 5 min.
   It never gives up and never deletes data on its own.
4. Every 60 s for a running instance: readiness, `/api/v2/monitor/health`, drift of its own objects.

Requests only write the desired state and answer `202`. A change while another is applied raises the generation;
the loop finishes its step and goes on with the newest.

**Stop:** schedules off (all DAGs are left as they are; the scheduler goes first), running task pods get 10
minutes, then components go to zero. Database, keys and logs stay.

**Delete:** as stop, then objects by label `egret/instance=<id>` and by a fixed list, then wait until no pod is
left. Database, role and logs are removed only when the person ticked **Also delete run history and logs** and
typed the name. Otherwise they stay and the event log names them.

**Upgrade:** an Egret release brings exactly one Airflow version. After Egret's upgrade the page offers **Update**;
production only after the workspace's non-production instance runs the new version, if there is one. Steps: stop
scheduling, wait for tasks (limit 30 min, shown), a dump of the instance database if `airflow.upgradeBackup` is
set, migrate, start, check. Importing deployed DAGs in the new image first comes with A4. If the migration fails the
instance is `blocked` with the old image still named; it is not started on a half-migrated database.

**Keys.** Egret's API key: the three steps of programme section 5.1, driven by the loop over all instances, with the
slowest one shown. The instance key: new key, both public keys in the file, restart API servers and scheduler
together; running tasks may fail and retry [?]. So the button says it, and A3 measures it before it is offered for
production.

## 6. Isolation

Every wall is checked before author code may run, and again daily. **A failed check blocks the instance; there is no
"continue anyway".**

| # | Wall | How it is built | How it is checked |
|---|---|---|---|
| I1 | Namespace | One per instance, Pod Security `restricted`, quota | Labels, no foreign workloads |
| I2 | Network | Default deny both ways, then the table below; engines and Egret admit by **namespace**, because a DAG author can change pod labels [K-4] | A probe job, see below |
| I3 | Database | Own database and role; `CONNECT` revoked from `PUBLIC` on it; the role may not connect elsewhere | Login with the instance's role to Egret's and every other instance's database is refused |
| I4 | Keys | Per instance; Egret's private key never enters an instance; signing key only on API server and scheduler | Mount list of the rendered manifests; a token of instance A gets 401 from B |
| I5 | Logs | Object store prefix per instance, a credential for this prefix only | Read, list and write under a foreign prefix are refused |
| I6 | Airflow's API | No ingress; only Egret and the instance itself | Probe job from another namespace |

**The probe job** runs in the namespace with the worker's service account and labels. It tries every forbidden
target until 5 tries in a row fail, for at most 60 s, because a policy needs a moment to take effect [S 4.3], and
every allowed target until it answers. Each pod that runs author code (DAG processor, triggerer, tasks) also has a
small init step that waits for the same state for its own address. *Limit:* an author may override the pod and drop
that step; then the first moment of that pod is not covered. The receiving sides (engines, Egret, databases) do not
depend on it.

**Connections of an instance**

| From | To | Why |
|---|---|---|
| all | cluster DNS, by pod selector | names |
| Egret | API server 8080 | proxy, health |
| scheduler, tasks | own API server 8080 | Execution API |
| API server, scheduler, DAG processor, triggerer | own database 5432 | metadata |
| scheduler | Kubernetes API by endpoint address | task pods |
| tasks, DAG processor, triggerer | Egret's internal listener | releases; identity for tasks only (A4) |
| tasks | engines: Trino 8443, StarRocks 9030 | dbt |
| API server, tasks | object store | logs |
| tasks | public addresses 443, listed ranges; never metadata or private ranges | sources |

**What remains possible,** and is said on the page and in the docs: a DAG author reaches everything their instance
can reach; the DAG processor and triggerer load author code and hold the database URL, so an author can read and
damage *their own* instance's database, and overload a shared server. Production guidance is a server of its own.

**The database has two modes.** `managed`: the operator gives an administrator URL, Egret creates role and database.
`supplied`: a secret per namespace, Egret creates nothing. In both modes Egret refuses to start an instance on a
server where the instance's role could connect to Egret's database, and shows the one command that closes it. It
does not change that right silently, because other roles may rely on it [S 3].

## 7. Components

| Component | Replicas | Gets | Does not get |
|---|---|---|---|
| API server | production 2 with `preStop` 10 s, else 1 | database URL, signing key, API secret, log credential | Fernet key unless proven needed |
| Scheduler | 1 | database URL, signing key, Kubernetes token | author code |
| DAG processor | 1 | database URL, bundle credential | signing key, log credential |
| Triggerer | 1 | database URL, Fernet key, bundle credential | signing key |
| Task pod | by KubernetesExecutor, capped | projected token for the broker (A4), log credential | database URL, any key |

Sizes: three presets, small, medium, large. Their numbers come from K-1 [?]; until then the page does not promise
one. Log credentials are short-lived and renewed by the loop before half their life; a store without that ability
uses a fixed credential the operator supplies for the prefix.

**Image `egret-airflow`.** One image for all components. The base is built from Airflow's own Dockerfile without the
Microsoft and MySQL clients, because the official image holds a driver that may not be redistributed [I]. One
environment per dbt minor; Airflow itself cannot import dbt, which keeps Cosmos on the path our guard covers [K-7].
Egret's package: auth manager (A3), cluster policy with the `run_subprocess` guard (A3, used from A5), secrets
backend and bundle (A4). Cosmos is pinned, and the guard's tests run on every change. The image is **not published**
until question 1 is answered; the chart takes any image name, so an operator can build it.

**Compose.** A fixed profile in the demo file, one instance, one workspace, `kind = 'compose'`: registered, not
created by Egret. No isolation; the page and the docs say "for evaluation only", and a second workspace is refused.

## 8. API

All under Egret's API conventions. Writes answer `202` with the instance.

| Method and path | Permission | Notes |
|---|---|---|
| `GET /api/control-plane/airflow/instances` | `airflow:read` | with phase, reason, version |
| `GET /api/control-plane/airflow/options` | `airflow:read` | free namespaces, database mode, versions, what is missing |
| `POST /api/control-plane/airflow/instances` | `airflow:manage` | `name`, `workspace_id`, `tier`, `namespace`, `size`, `max_task_pods` |
| `GET …/instances/{id}` | `airflow:read` | components, checks, events, keys without material |
| `PATCH …/instances/{id}` | `airflow:manage` | size, cap, retention; `If-Match` on generation |
| `POST …/{id}/stop`, `/start`, `/update`, `/check` | `airflow:manage` | `check` runs the isolation checks now |
| `POST …/{id}/keys/rotate` | `airflow:manage` | `purpose`; `POST /api/control-plane/airflow/keys/rotate` for Egret's key |
| `DELETE …/instances/{id}` | `airflow:delete` | `confirm_name`, `delete_data` |
| `GET …/{id}/components/{component}/log` | `airflow:manage` | last 1,000 lines; may hold text of authors |
| `GET /api/ws/{workspace}/airflow` | `dbt:environment:read` | the workspace's instances, mapping, health |
| `PUT /api/ws/{workspace}/airflow/environments/{env}` | `dbt:environment:manage` | map or unmap |

Errors: `409 airflow_tier_exists`, `409 airflow_namespace_in_use`, `409 airflow_environment_mapped`,
`409 airflow_busy` (delete or update runs), `412` stale generation, `422 airflow_not_configured`,
`422 airflow_namespace_not_listed`, `422 airflow_tier_mismatch`. Reasons of `blocked` are a fixed list: `namespace`,
`network_policy`, `database_access`, `database_unreachable`, `log_store`, `image`, `migration`, `quota`.

`airflow:read`, `airflow:manage`, `airflow:delete` are platform permissions, given to the platform administrator.
Every write, every refused check and every key change is audited with the person or `system`.

## 9. Screens

**Control plane → Infrastructure → Airflow.** List like Engines: name, workspace, tier, state, version, age.
Empty: one sentence what an instance is for, and that workspaces without pipelines need none. Not configured: what
the operator has to set, with a link to the docs, and no create button.

**Create:** workspace, tier, size; the namespace is chosen for the person and can be changed. The summary says what
is created and that it runs all the time.

**Instance page.** Head: name, workspace, tier, state, **Stop** / **Start** / **Update**, menu with delete. While it
is created: the steps with a tick, the present one with its time. `blocked`: one box with the failed check, why it
matters, the exact command or value, **Try again**. Tabs: *Overview* (components, checks with their last time,
environments), *Events*, *Logs* (component), *Settings* (size, cap, keys). No terminal: a shell there could read
keys.

**Workspace settings → Airflow.** The workspace's instances, which environment uses which, health, the Compose
warning. Without one: "No Airflow instance yet. Ask an administrator", with a link for those who may create one.

A clickable mock is shown to the owner before the screens are coded. Light, dark, 390 px; keyboard; the state is
text, not colour alone.

## 10. Configuration

| Helm value | Default | Meaning |
|---|---|---|
| `airflow.enabled` | `false` | renders nothing when false |
| `airflow.namespaces` | `[]` | namespaces for instances |
| `airflow.createNamespaces` | `false` | the chart creates them, with Pod Security labels |
| `airflow.image` | empty | required when enabled |
| `airflow.database.adminUrl` / `existingSecret` | empty | `managed` mode; else `supplied` |
| `airflow.egress.extraCidrs` | `[]` | sources in private networks |
| `airflow.maxTaskPods` | `20` | upper limit for an instance |
| `airflow.logs.bucket`, `.prefix` | Egret's store, `airflow/` | task logs |
| `airflow.upgradeBackup` | `false` | dump before a migration |

The internal listener gets its port and ingress rule in A3, with health only; A4 adds the routes.

## 11. Contracts A3 fixes for A4 and A5

- **Instance id** is the uuid of `airflow.instances`. It is the audience of the API token and the value of the label
  `egret/instance`.
- **Bundle name** is the dbt project's id, **bundle version** the release id; the environment follows from the
  instance and the project (one scheduled environment per project and instance).
- **Run id** is Airflow's own; Egret's key is (instance, `dag_id`, `run_id`), and with `task_id`, `map_index`,
  `try_number` for a task.
- **Projection (A5)** is filled per task instance from `~/~/taskInstances?updated_at_gte=` with an overlap and a
  cursor, and checked again when a run ends; a direct read of the grid takes 6 to 10 s and is not used [K-5].
- **Logs (A5)** have no pages and no tail; an answer without a token is not proof of a complete log [K-6].
- **Namespace → instance → environments** is the broker's only source for what a pod may ask for.

## 12. Still to be measured on Kubernetes

One prepared run covers these (`test/airflow-cluster-run`). Work starts without them; each can change one thing.

| Question | If the answer is bad |
|---|---|
| K-1: memory and CPU of an idle instance, one and several | One instance per workspace by default, the second on request; the create dialog shows the cost |
| Image under Pod Security `restricted` | Change the image, not the rule |
| Instance key changed while tasks run | Offered only for a stopped instance |
| Fernet key and database URL kept from more components | Table in section 7 |
| PostgreSQL 14 and 15 in `managed` mode | `managed` from 16 on, `supplied` for all |
| Log of a pod that vanished before the upload | A5 shows "log incomplete" |

## 13. Tasks

Each is one pull request's worth, with tests first, docs and, where marked, a security review (**R**) by Egret QA.

| # | Task | Bot | Needs |
|---|---|---|---|
| 1 | Contract: tables, permissions, types, routes answering 501, `openapi.json`, client | Egret Backend | approval |
| 2 | Image: own base, dbt environments, auth manager with the walk over all routes, policy with guard, licence list, CI build without publishing **R** | Egret Backend DS | approval |
| 3 | Store, read API, audit, `options` | Egret Backend DS 2 | 1 |
| 4 | Keys: per instance and Egret's own, `/api/v2` client with health **R** | Egret Backend | 1 |
| 5 | Database: both modes, checks I3 **R** | Egret Backend | 1 |
| 6 | Chart: namespaces, roles, accounts, quota, policies, internal port **R** | Egret Backend DS 2 | 1 |
| 7 | Mock of the screens for the owner | Lead | approval |
| 8 | Manifests and migration job on the fake Kubernetes client | Egret Backend | 2, 4, 5, 6 |
| 9 | Reconciler: create, resume, stop, start, delete **R** | Egret Backend | 8 |
| 10 | Hostile DAGs, first part: network, database, keys; runs with every later task **R** | Egret QA | 6, 8 |
| 11 | Probe job, daily check, init step | Egret Backend DS | 8, 10 |
| 12 | Logs: prefix, credential, renewal, check I5 **R** | Egret Backend DS | 8 |
| 13 | Screens: list, create, instance, workspace settings | Egret Frontend | 1, 7; real check after 9 |
| 14 | Update and key rotation | Egret Backend | 9 |
| 15 | Compose profile | Egret Backend DS 2 | 2, 4 |
| 16 | Exit: two workspaces on a policy-enforcing cluster, all hostile DAGs, docs, pictures | Egret QA, Egret Frontend | all |

Side by side: 2 with 1; then 3, 4, 6 and 7; then 5; 8; 9 with 10; the rest. Nothing is visible to users before 13,
because `airflow.enabled` is false.

## 14. Risks

1. **A wall that is open without anyone noticing.** Answer: checks that block, hostile DAGs from task 10 on, a daily
   repeat, and a mutation for every check.
2. **Cost of an idle instance** is unknown [K-1]. Answer: created on request only; measured before the screens.
3. **Author code beside the database URL** cannot be avoided in Airflow 3.4. Answer: own role and database, guidance
   for a separate server, plain words on the page.
4. **Load on our one test machine.** Answer: one cluster run at a time, only when CI is quiet.

## 15. Questions for the owner

| # | Question | Default |
|---|---|---|
| 1 | The image holds `mysql-connector-python` (GPLv2 with an exception), needed for StarRocks. May we publish it? The public `egret-dbt` images hold it already | Do not publish the Airflow image yet; leave the dbt images as they are until you decide for both |
| 2 | Who may create an instance? It runs all the time and costs memory | Platform administrators only |
| 3 | What happens to run history and logs when an instance is deleted? | They stay unless the person ticks the box and types the name |
| 4 | May Egret create databases on a PostgreSQL server itself? | Yes, if the operator gives it an administrator account for that; otherwise the operator supplies the database |

## 16. Not verified

Nothing in this document was built. The own-base image, Egret's listener, the probe job and the reconciler exist only
here. Numbers marked [?] are missing. StarRocks from a task pod was not run [K-4].
