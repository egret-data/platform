# Slice A3: Managed Airflow

- **Status:** approved by the owner on 2027-01-02, with the defaults of section 15. Plans: `docs/en/plans/2027-01-02-airflow-a3-wave-1-plan.md`.
- **Programme:** `2026-12-25-airflow-cosmos-programme-design.md`, slice A3. Its rules hold here; this document
  settles what it left to A3.
- **Facts from:** the survey `docs/en/reports/2027-01-01-airflow-a3-survey.md`, the image report
  `docs/en/reports/2027-01-01-airflow-image.md`, and the spikes in `docs/en/spikes/2026-airflow-a0/`.
- **Marks:** [S] survey, [I] image report, [K-n] spike, [?] not measured or not tried.

## 1. Goal

An administrator creates an Airflow instance for a workspace from Egret, sees whether it is healthy, stops, starts
and removes it, and sees why one does not start, without touching Kubernetes. Two instances cannot reach each other.
A workspace has at most two (production and non-production), each created only when needed.

**Not yet:** deploying a DAG, the identity broker and release bundle (A4), runs, grid and logs (A5), connections (A8),
backup and metrics (A11), a customer's existing Airflow, dedicated instances. Until A4 and A5 the pages say so, and dbt
jobs and pipelines keep running on the present engine.

**Done when:** two workspaces have an instance each on a cluster that enforces network and admission policies, and
hostile DAGs in one cannot reach the other's API, database, secrets or logs.

### Not in version 1

- A Compose profile: instances need Kubernetes.
- Rotating the keys of an instance. Egret's own key can be rotated.
- **Update** to a newer Airflow. Each instance records and keeps its image. Update has to be built before an Egret
  release moves to another Airflow version.
- A database backup before an upgrade.
- Choosing or editing the size, editing the task pod cap or log retention: one size; logs stay until deleted.
- A tab or route with component logs.
- Pod options set by a DAG for one task (section 6).

## 2. Alternatives

**Chosen: a desired state in Egret's database and a reconciler in the backend.** It uses our Kubernetes client,
survives restarts and needs rights in listed namespaces only. Rejected: the engine provisioner (applies once from the
request; a server that dies leaves a row nobody finishes [S 1.2]); Airflow's Helm chart run by Egret (Helm, wide
rights, and the chart names another Airflow version); an operator with its own resource type (cluster-wide rights and
a second program).

## 3. Who creates what

| Created by | What |
|---|---|
| **Operator** (Helm values) | The list of namespaces an instance may use, addresses, limits, database mode |
| **Chart**, per listed namespace | Role for Egret, service accounts, role of the scheduler, network policies, quota, limit range |
| **Chart**, once | The admission policy for task pods and its binding; a probe namespace |
| **Egret** | Deployments, services, config maps, secrets, migration and probe jobs, database and role if allowed to |
| **Airflow's scheduler** | Task pods |

Egret gets no right to write roles, bindings, service accounts, policies or namespaces, and no `exec`. It therefore
cannot widen its own access [S 5.2]. It may read its listed namespaces and list their network policies, service
accounts and role bindings.

The scheduler's role is `pods` get, list, watch, create, patch and delete, and `pods/log` get, nothing else: no exec,
attach, port-forward or ephemeral containers, and nothing on config maps or Secrets. Only Egret and the operator write
the config map that names the allowed image.

The price: a new instance needs a free listed namespace. When none is free, the create
dialog says so and names the Helm value.

## 4. Data

Schema `airflow`. Migration number: the next free one when task 1 starts.

**`instances`**

| Column | Meaning |
|---|---|
| `id`, `name` | uuid; name `[a-z0-9-]`, at most 40 |
| `workspace_id`, `tier` | `production` or `non_production`; `ON DELETE RESTRICT` |
| `namespace` | one of the listed ones |
| `desired`, `delete_data` | `running`, `stopped`, `deleted`; the flag only with `deleted` |
| `max_task_pods` | at most `airflow.maxTaskPods` |
| `generation`, `observed_generation` | +1 on every change; the one last applied completely |
| `phase`, `reason`, `detail`, `phase_since` | section 5; `reason` is a code, `detail` a fixed sentence |
| `running_image`, `running_version` | the image this instance runs; Egret renders and repairs with it |
| `lease_token`, `lease_until`, `next_at`, `tries` | the reconciler's claim |

`name`, `namespace` and (`workspace_id`, `tier`) are unique among rows whose phase is not `deleted`. That phase is
reached only when removal has ended, so a new instance waits for the old one. Everything Egret creates for an
instance (objects, database, role, log prefix) has the instance id in its name. A deleted row stays as a record with
its events; its workspace reference is cleared (`SET NULL` with a check, not `RESTRICT`) and the workspace's name at creation kept. When data is kept, the
database role loses `LOGIN` (in `supplied` mode Egret shows the command) and Egret deletes the database password, the
signing key and the API secret. It keeps the Fernet key, which no API returns. Delete also removes the instance's
environment mappings.

**`environment_instances`**: `environment_id` (key), `instance_id`, `project_id`; unique on (`instance_id`,
`project_id`). The tier must match the environment's type [C, migration 0258]. While mapped, an environment cannot be
deleted, moved or change its type (`409 airflow_environment_mapped`): unmap it first. A workspace with an instance that
is not yet removed cannot be deleted.

**`instance_keys`**: `instance_id`, `purpose` (`exec_signing`, `fernet`, `api_secret`, `db_password`, `log_store`),
`kid`, `secret_id` (Egret's secret store), `state` (`next`, `active`, `retired`), times. Egret's own key for the
Airflow API has `instance_id` null and is separate from the key engines trust.
**`instance_events`**: what the reconciler did and why it stopped; the last 200 per instance.

## 5. Life of an instance

```text
create ─▶ waiting ─▶ checking ─▶ installing ─▶ migrating ─▶ starting ─▶ running ◀─▶ degraded

any step from checking to degraded ── a check or the migration fails ──▶ blocked ── Try again ──▶ checking
any phase before deleting ── stop ──▶ stopping ─▶ stopped ── start ──▶ checking
any phase ── delete ──▶ deleting ─▶ deleted
```

The steps up to `starting` show as "being created", with the time. `blocked` says which check and what to do. `running`
means all components ready, API answering and no check failed; the page says when each last passed; `degraded`, that a component
has not been ready for 2 minutes. `stopped` has no pods, and the page says that schedules do not run.

**A failed check** before the first start leaves nothing running and is tried again every 5 minutes. On a running or
degraded instance it stops the scheduler, DAG processor and triggerer, alerts the platform administrators and deletes
nothing: the API server stays and running tasks end by themselves. Such an instance starts again only when a person
presses **Try again**. Only a wall found open does this. A check that could not run ("not checked": no capacity, cluster or
database unreachable, no control) is retried every 5 minutes and alerts the administrators after 24 hours; it does not
stop a running instance, but no instance starts without it.

**The reconciler** is one loop in the backend, started from `background::start`, tested by behaviour.

1. Claims an instance whose `next_at` has passed, with a lease of 60 s that it renews. A request sets
   `next_at = now()`. Before every cluster write, database step and phase write it checks lease token and generation;
   a replica that lost the lease stops. Database creation and drop run under an advisory lock.
2. Acts in fixed steps, each repeatable and looking at the cluster first: namespace and policy checks → keys →
   database → config and secrets → network, database and log checks → migration job → API server → its checks →
   other components → health.
3. Writes phase, reason and observed generation. On an error: again after 10 s, 30 s, 2 min, then every 5 min. A
   failed migration is not run again by itself: **Try again** deletes the failed job and runs it once.
4. Every 60 s for a running instance: readiness, `/api/v2/monitor/health`, drift of its own objects.

Requests only write the desired state and answer `202`.

**For the reconciler, from task 6:** a database server with many databases takes minutes to check, so the lease is renewed
while a check runs. Another instance's open database is a finding about its owner, which is then checked itself, also when
it is stopped. A login that `pg_hba.conf` rejects counts as "not checked": Egret's address is not the instance's. A
fresh server fails until the shown commands for `postgres` and `template1` are run; the docs say so.

**Stop:** the scheduler goes to zero (DAGs are left as they are) and task pods get 10 minutes. Then the other
components go to zero and every pod and job in the namespace is removed, whatever its labels, until none is left.
Database, keys and logs stay.

**Delete:** as stop, then Egret's objects, and wait until the namespace holds no pod, job, Secret or config map of the
instance. Delete never needs a check to pass. Database, role and logs are removed only when the person ticked
**Also delete run history and logs** and typed the name; otherwise the event log names them. A pod held by a finalizer
is shown with the command that frees it. If the namespace or Egret's role in it is gone, the instance is `blocked`,
and delete asks the person to confirm that the cluster objects are already removed, and records that.

## 6. Isolation

The instance is one trust zone: API server, scheduler, DAG processor, triggerer and task pods. Whatever its accounts,
keys and network rules allow, a DAG author has. **No wall may depend on a component of the instance behaving.**
Every wall is checked before author code may run, daily, on **Check now** and when the backend starts. **A wall
found open blocks; there is no "continue anyway". It blocks only the instance that caused it**, never a neighbour.

| # | Wall | How it is built | How it is checked |
|---|---|---|---|
| I1 | Namespace | One per instance, Pod Security `restricted`, quota | Labels; no pod, job, Secret, config map, policy, account or binding beyond what Kubernetes, the chart, Egret or a Secret named in the values put there, and task pods that I7 accepts |
| I2 | Network | Default deny both ways. One egress rule set for **all pods of the instance**, never chosen by pod label. Receivers admit by namespace | Probe job |
| I3 | Database | The role owns only its own database; no superuser, `CREATEDB`, `CREATEROLE`, `REPLICATION` or `BYPASSRLS`; member of no role; a `CONNECTION LIMIT` | Read the attributes; log in to every database that allows connections: only its own accepts, the others say "permission denied for database". A database that accepts a foreign role fails for the instance that owns it; in `managed` mode Egret first revokes the grant |
| I4 | Keys | Per instance; Egret's private key never enters an instance; signing key only on API server and scheduler | Mounts of the rendered manifests; a token for another instance is refused (401 or 403), the same kind made for this one is accepted |
| I5 | Logs | Prefix `<id>/` per instance, a credential for it only | Read, list, write, delete and multipart under another instance's prefix, a sibling (`<id>x`) and Egret's own prefixes are refused |
| I6 | Airflow's API | No ingress; only Egret and the instance itself | Probe from the probe namespace |
| I7 | Task pods | An admission policy in the cluster (below) | A job under the scheduler's account: server-side dry run of each forbidden pod is refused, of the template pod accepted; a patch of the image, an added ephemeral container and a write to the config map are refused |

**I7.** A `ValidatingAdmissionPolicy` covers pods that the scheduler's account creates or changes in a listed
namespace. It accepts only: the image and instance id that Egret wrote to a config map of the namespace (none: refuse);
the account `airflow-worker`; every container and init container with that image; volumes equal to the template's in name and source; no Secret but the log credential, as volume or environment; no
priority class, node name, runtime class, other scheduler, finalizer or toleration beyond Kubernetes' defaults; no host
network, process, IPC or path; no automounted token; no ephemeral container; requests and limits within the size; no
label that a Service selects. If the cluster cannot enforce it, no instance is created.

**Probes prove both sides.** A refusal counts only if, in the same run, the prober first reached something it may
reach, and the same address and port answered from a place allowed to reach it. Without both, the target is "not checked":
nothing starts on it, and a running instance goes on with an alert (section 5). Another instance is a target only while
its control answers; otherwise it is skipped, and the stand-in carries the wall. The chart's probe namespace has open egress and is admitted nowhere: it probes
ingress walls and holds a listener that stands in for another instance. Only a metadata or node address may be recorded
as absent, when the probe namespace gets no answer from it either.

**Forbidden targets:** other instances' API servers, the stand-in, Egret's API (except its internal listener) and its
database server unless the instance's database is on it (then I3 is the wall), engine HTTP and admin ports, the
metadata and node addresses. The probe tries until 5 tries in a row fail, for at most 60 s, because a policy takes a
moment [S 4.3]. DAG processor, triggerer and task pods have an init step that waits the same way. An author can drop it
for a task pod; receivers that admit by namespace do not depend on it.

**Every pod of the instance may connect to:** cluster DNS (port 53); its own API server 8080 (which also admits Egret);
its database server 5432; the Kubernetes API by endpoint address and port (only the scheduler holds an account for it); Egret's
internal listener; Trino 8443 and StarRocks 9030; the object store; public addresses 443 and the listed ranges and
ports, never metadata or other private ranges.

**What remains possible,** said on the page and in the docs. Whoever can deploy a DAG to this workspace and tier can:

- use every connection above, including opening the Kubernetes API address without an account there;
- through DAG processor or triggerer code, which holds the database URL, read and change every row of *their own*
  instance's database: forge run history and states, and decide what the scheduler starts, within I7;
- not make the scheduler run code through `executor_config`: Egret's image never loads that column [?], so a DAG
  cannot set pod options per task. Other columns are audited in task 3; no wall relies on the result;
- fill the disk of a shared database server (a role's connections are capped, connection attempts are not), and send
  data out through DNS queries;
- stop *their own* instance, for example by changing its role's password; it then waits for **Try again**. In `managed`
  mode Egret can set the password again;
- let a task that already runs go on after a failed check, until it ends or a person stops the instance.

**The database has two modes.** `managed`: the operator gives an administrator URL, Egret creates role and database.
`supplied`: a secret per namespace, Egret creates nothing. In both, I3 holds; where it fails because of rights through
`PUBLIC`, Egret shows the command for each database and changes none itself [S 3]. Production guidance is a database
server of its own.

## 7. Components

| Component | Replicas | Gets | Does not get |
|---|---|---|---|
| API server | production 2 with `preStop` 10 s, else 1 | database URL, signing key, API secret, Fernet key [?], log credential | author code |
| Scheduler | 1 | database URL, signing key, Kubernetes token | author code |
| DAG processor | 1 | database URL, bundle credential | signing key, log credential |
| Triggerer | 1 | database URL, Fernet key [?], bundle credential | signing key |
| Task pod | by KubernetesExecutor, capped | projected token for the broker (A4), log credential | database URL, any key |

The table says what Egret gives; I7 refuses a task pod that asks for more.
The quota allows `airflow.maxTaskPods` plus the components, one surge each, the migration job and the probe. Log
credentials are short-lived and renewed by the loop before half their life; a store without that ability uses a fixed
credential the operator supplies for the prefix. If Egret is down past that life, uploads fail until it is back.
Answers of an instance are untrusted: size limits, plain text on pages, and its health never replaces the cluster's
readiness.

**Image `egret-airflow`.** One image for all components, built from Airflow's own Dockerfile without the Microsoft and
MySQL clients, because the official image holds a driver that may not be redistributed [I]. One environment per dbt
minor; Airflow itself cannot import dbt, which keeps Cosmos on the path our guard covers [K-7]. Egret's package: auth
manager, cluster policy with the `run_subprocess` guard (used from A5), the `executor_config` block, secrets backend
and bundle (A4). Cosmos is pinned, and the guard's tests run on every change. The image is **not published** until
question 1 is answered; the chart takes any image name, so an operator can build it. An image in use stays pullable.

## 8. API

All under Egret's API conventions. Writes answer `202` with the instance.

| Method and path | Permission | Notes |
|---|---|---|
| `GET /api/control-plane/airflow/instances` | `airflow:read` | with phase, reason, version |
| `GET /api/control-plane/airflow/options` | `airflow:read` | free namespaces, database mode, version, what is missing |
| `POST /api/control-plane/airflow/instances` | `airflow:manage` | `name`, `workspace_id`, `tier`, `namespace`, `max_task_pods` |
| `GET …/instances/{id}` | `airflow:read` | components, checks, events, keys without material |
| `POST …/{id}/stop`, `/start`, `/check` | `airflow:manage` | `check` is also **Try again** |
| `POST /api/control-plane/airflow/keys/rotate` | `airflow:manage` | Egret's own key |
| `DELETE …/instances/{id}` | `airflow:delete` | `confirm_name`, `delete_data`, `cluster_already_removed` |
| `GET /api/ws/{workspace}/airflow` | `dbt:environment:read` | name, tier, state, reason code, version, mapping; nothing else |
| `PUT /api/ws/{workspace}/airflow/environments/{env}` | `dbt:environment:manage` | map or unmap |

**Added after the screens were built (2027-01-02):**

- Instance detail: `running_task_pods` (null when not known), `replicas` and `ready_replicas` per component, and
  `namespace_gone`. Only when that is true may a delete carry `cluster_already_removed`; otherwise it is refused.
- Delete: `confirm_name` is required with `delete_data`, optional without, and checked whenever it is sent.
- Workspace view: `enabled` (the operator has switched Airflow on) and `environments` with names, type and instance for
  the projects the person may read. The settings tab shows only when `enabled` is true.
- Invalid input (name, cap) answers like every other validation error of the product, naming the field.
- Rotating Egret's own key has an API and no button in A3: the approved mock has none.

**Mapping** sets a production identity boundary. Instance and environment belong to the path's workspace (else 404),
the permission is checked on the environment's project, and the instance is locked and not deleting or deleted.

Errors: `409 airflow_tier_exists`, `airflow_name_in_use`, `airflow_namespace_in_use`, `airflow_environment_mapped`,
`airflow_instance_exists` (workspace delete), `airflow_busy` (a delete runs); `422 airflow_not_configured`,
`airflow_namespace_not_listed`, `airflow_tier_mismatch`. Reasons of `blocked`: `namespace`, `admission_policy`,
`network_policy`, `database_access`, `database_unreachable`, `keys`, `log_store`, `image`, `migration`, `quota`.
`detail` and events are fixed texts per reason; raw errors go to the server log only.
`airflow:read`, `airflow:manage`, `airflow:delete` are platform permissions of the platform administrator. Every write,
refused check and key change is audited with the person or `system`.

## 9. Screens

- **Control plane → Infrastructure → Airflow:** a list like Engines (name, workspace, tier, state, version, age) and
  the rotation of Egret's key. Empty: what an instance is for, and that workspaces without pipelines need none. Not
  configured: what the operator has to set, a docs link, no create button.
- **Create:** workspace, tier, task pod cap; the namespace is chosen for the person and can be changed. The summary
  says what is created and that it runs all the time.
- **Instance page:** state, **Stop** / **Start**, delete (naming the mapped environments); the creation steps; for
  `blocked` one box with the failed check, why it matters, the exact command or value and **Try again**. Tabs
  *Overview* (components, checks with their time, environments, what remains possible) and *Events*. No terminal.
- **Workspace settings → Airflow:** instances, which environment uses which, health. Without one: "No Airflow instance
  yet. Ask an administrator", with a create link for those who may.

A clickable mock is shown to the owner before the screens are coded. Light, dark, 390 px; keyboard; state as text.

## 10. Configuration

| Helm value | Default | Meaning |
|---|---|---|
| `airflow.enabled` | `false` | renders nothing when false |
| `airflow.namespaces`, `.probeNamespace` | `[]`, `egret-airflow-probe` | namespaces for instances and probes |
| `airflow.createNamespaces` | `false` | the chart creates them, with Pod Security labels |
| `airflow.image` | empty | for new instances; required when enabled |
| `airflow.database.adminUrl` / `existingSecret` | empty | `managed` mode; else `supplied` |
| `airflow.database.egress`, `airflow.logs.egress` | empty | address and port, or namespace and pod selector for a service in the cluster; required |
| `airflow.kubernetesApi` | looked up | override for the API server's addresses |
| `airflow.egress.extraRanges` | `[]` | sources in private networks, each with its ports |
| `airflow.clusterCidrs` | empty | pod, service and node ranges; required with `extraRanges` |
| `airflow.maxTaskPods` | `20` | upper limit for an instance |
| `airflow.logs.bucket`, `.prefix` | Egret's store, `airflow/` | task logs |

The chart refuses a listed namespace that is the release, engine, task, app or dbt namespace, `default` or `kube-*`,
and a range that overlaps the cluster ranges or the metadata address. When an address changes, `helm upgrade` rewrites
the policies and the restarted backend checks every instance. The internal listener gets its port and ingress rule in
A3, with health only; A4 adds the routes. Kubernetes 1.30 or newer is needed for I7.
Probe and component pods get a priority class above task pods. The released chart refuses `airflow.enabled=true` until
task 20 has passed.

## 11. Contracts A3 fixes for A4 and A5

- **Instance id** (uuid of `airflow.instances`): audience of the API token and value of the label `egret/instance`.
- **Bundle name** is the dbt project's id, **version** the release id; the environment follows from instance and
  project (one scheduled environment per project and instance).
- **Run id** is Airflow's; Egret's key is (instance, `dag_id`, `run_id`), plus `task_id`, `map_index`, `try_number`.
- **Projection (A5)** reads `~/~/taskInstances?updated_at_gte=` with an overlap and a cursor, and again when a run ends;
  the grid takes 6 to 10 s to read and is not used [K-5].
- **Logs (A5)** have no pages and no tail; an answer without a token is not proof of a complete log [K-6].
- **Namespace → instance → environments** is the broker's only source for what a pod may ask for. It checks the
  environment's type again at every token.

## 12. Still to be measured on Kubernetes

The run of 2027-01-02 (`docs/en/spikes/2026-airflow-a0/cluster-run-findings.md`) answered the first and the last row.

- **K-1:** an idle instance holds 1.2 to 1.4 GB and 4 database connections, 13 to 15 after load; peak 1.9 GB alone,
  3.2 to 3.7 GB beside another loaded one. Two instances per workspace stay affordable.
- **Lost pod:** its log never reached the store (3 of 3). "Log incomplete" stays for A3; A5 decides whether Egret
  follows running logs.
- **For A4 and A5:** after a lost pod the warehouse query runs on and a retry can run beside it, so Egret cancels the
  queries of a lost try itself. `LOCAL` stays the default form, one task for the selection is offered for large
  projects. Several readers of a 33 MB log restarted the API server, so Egret reads large logs in ranges or from the
  store. Why a deleted pod is noticed only after 6 minutes is not known.

The other rows are open. Work starts on the defaults.

| Open | Decision that depends on it | Default until then | If the answer is bad |
|---|---|---|---|
| K-1: memory and CPU of an idle instance, one and several | The size, connection limit, quota, what the create dialog promises | One provisional size, no number on the page | One instance per workspace by default, the second on request; the dialog shows the cost |
| Image under Pod Security `restricted` | Whether the image of task 2 can be used | `restricted` stays | Change the image, not the rule |
| I7 on a real cluster, with its config map | Whether instances can be created at all | Required | Rework the policy; no instance without it |
| Which components need the Fernet key and database URL | Table in section 7 | Fernet on API server and triggerer, both or neither | Change the table |
| PostgreSQL 14 and 15 in `managed` mode | Supported versions of `managed` | `managed` from 16 on, `supplied` for all | Stays so |
| Log of a pod that vanished before the upload | What A5 shows | "log incomplete" | Stays so |

## 13. Tasks

Each is one pull request, with tests first and docs; tasks 3, 16 and 17 are split when they are planned; **R** adds a security review by Egret QA. Size: S or M. BE =
Egret Backend, DS = Egret Backend DS, DS2 = Egret Backend DS 2.

Hostile DAGs (task 11), each with a mutation (remove the wall, the test fails):
**D1** ask for each Secret, account, priority class, finalizer, node, huge requests, in a DAG (no effect) and with the
scheduler's account (refused). **D2** from task pods, with any component's labels, try every forbidden target.
**D3** the same from DAG processor and triggerer; write a crafted `executor_config`. **D4** take all database
connections, fill the quota and the log store. **D5** keep creating unlabelled pods during stop and delete (written in task 16).
**D6** answer as the API server; use another instance's token. **D7** reach outside the log prefix (written in task 12). **D8** query an
outside name (passes; documents the limit).

| # | Task | Size, bot | Needs | Tests | DAG |
|---|---|---|---|---|---|
| 1 | Tables, permissions, types, routes answering 422 until they are built, `openapi.json`, client | M, BE | approval | migration, uniqueness, permissions | |
| 2 | Image: own base, dbt environments, licence list, CI build without publishing **R** | M, DS | approval | runs non-root; excluded clients absent; Airflow cannot import dbt | |
| 3 | Egret package: auth manager, policy with guard, `executor_config` block, audit of loaded columns **R** | M, DS2 | 2 | walk over all routes; crafted value does not run | D3 |
| 4 | Store, read API, audit, `options` | M, BE | 1 | deleted rows, no secret or raw error in answers | |
| 5 | Keys per instance and Egret's own, `/api/v2` client with health **R** | M, BE | 1, 4 | wrong audience refused; oversized answer cut | D6 |
| 6 | Database: both modes, checks I3 **R** | M, BE | 1, 4 | each forbidden attribute, membership and open database fails | D4 |
| 7 | Chart: namespaces, roles, accounts, quota, network policies, probe namespace, value checks **R** | M, DS2 | 1 | rendered output; refused values | D2 |
| 8 | Chart: admission policy I7 **R** | M, DS | 7 | on kind: each forbidden pod refused, template accepted | D1 |
| 9 | Mock of the screens for the owner | S, Lead | approval | owner's look | |
| 10 | Manifests and migration job on the fake Kubernetes client | M, BE | 3, 5–8 | mounts per component; instance id in names | |
| 11 | Test-only DAG source (a chart value the released chart lacks) and hostile DAGs, on instances installed by applying the manifests by hand **R** | M, QA | 10 | D1–D4, D6, D8 and their mutations | those |
| 12 | Logs: prefix, credential, renewal, check I5 **R** | M, DS | 10, 11 | each forbidden call; expiry | D7 |
| 13 | Probe job, checks I1, I2, I6, I7, init step **R** | M, DS | 8, 11 | open each wall: red; no control: "not checked" | D2, D3 |
| 14 | Internal listener with health, port and rule | S, DS2 | 7 | only health answers | D2 |
| 15 | Reconciler: claim, lease, create, resume **R** | M, BE | 11–14 | killed between steps; lost lease; failed migration not rerun | D4 |
| 16 | Stop, start, delete, drift, daily check, `blocked`, alert **R** | M, BE | 15 | from every phase; nothing deleted on a failed check | D5 |
| 17 | Write and mapping API, environment and workspace guards, rotation of Egret's key **R** | M, DS2 | 4, 5, 16 | each 409 and 404; rotation keeps calls working | D6 |
| 18 | Screens: list, create, instance | M, Egret Frontend | 1, 9; real check after 17 | states, 390 px, keyboard | |
| 19 | Screen: workspace settings | S, Egret Frontend | 18 | reduced view only | |
| 20 | Exit: two workspaces on an enforcing cluster, docs, pictures | M, QA and Egret Frontend | all | D1–D8 | all |

The hostile DAGs and the probe exist before the reconciler can create an instance. Nothing is visible to users while `airflow.enabled` is false.

## 14. Risks

1. **A wall open without anyone noticing:** probes with controls, hostile DAGs before the reconciler, a daily repeat.
2. **The admission policy is new to us** and untried, and **idle cost** is unknown [K-1]: task 8 and K-1 come early.
3. **Author code beside the database URL** cannot be avoided in Airflow 3.4: own role and database, plain words.

## 15. Questions for the owner

| # | Question | Default |
|---|---|---|
| 1 | The image holds `mysql-connector-python` (GPLv2 with an exception), needed for StarRocks. May we publish it? The public `egret-dbt` images hold it already | Do not publish the Airflow image yet; leave the dbt images as they are until you decide for both |
| 2 | Who may create an instance? It runs all the time and costs memory | Platform administrators only |
| 3 | What happens to run history and logs when an instance is deleted? | They stay, without a working login, unless the person ticks the box and types the name |
| 4 | May Egret create databases on a PostgreSQL server itself? | Yes, if the operator gives it an administrator account for that; otherwise the operator supplies the database |

## 16. Not verified

Nothing in this design was built. The own-base image, the admission policy, the `executor_config` block, Egret's
listener, the probes and the reconciler exist only here. Numbers marked [?] are missing. StarRocks from a task pod was
not run [K-4].
