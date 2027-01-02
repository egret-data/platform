# Airflow A3, wave 1: contract, image, chart walls

> Design: `docs/en/specs/2027-01-01-airflow-a3-managed-airflow-design.md` (approved by the owner on 2027-01-02, with
> the four defaults of section 15). This plan covers its tasks 1, 2 and 7. Each task is one branch from `main`, tests
> first: write the test, see it red, write the code, see it green, commit. Nothing here is visible to a user:
> `airflow.enabled` stays `false`, and the chart refuses `true` until task 20 has passed.

**Order.** The three tasks touch different folders and run side by side. They meet only in the names below.

**Shared names, fixed here**

| Name | Value |
|---|---|
| Crate | `crates/egret-airflow` |
| Schema, migration | `airflow`, `0333_airflow_instances.sql` |
| Service accounts, per namespace | `airflow-scheduler`, `airflow-worker`, `airflow-component` (all others), `airflow-probe` |
| Labels | `egret/instance=<uuid>`, `egret/component=api-server\|scheduler\|dag-processor\|triggerer\|task\|migration\|probe` |
| Config map with the allowed image and instance id | `egret-airflow-admission`, keys `image`, `instance` |
| Image folder, name | `airflow-image/`, `egret-airflow` |

## Task 1: tables, permissions, contract (Egret Backend, branch `feat/airflow-a3-contract`)

**Files**
- Create `migrations/0333_airflow_instances.sql`; `crates/egret-airflow/{Cargo.toml,src/{lib,types,routes_control,routes_ws}.rs}`;
  tests `crates/egret-airflow/tests/{migration,contract}.rs`.
- Change `crates/egret-core/src/rbac.rs` (`airflow:read`, `airflow:manage`, `airflow:delete`: group `Airflow`,
  `Scope::Platform`, grantable), `crates/egret-audit/src/platform.rs` (actions and the resource `airflow_instance`),
  `crates/egret-server` (routers and OpenAPI document), `openapi.json` and the generated client.

- [ ] **Migration test, red.** Against a migrated database: each rule of section 4 of the design, one test each.
  - `name`, `namespace` and (`workspace_id`, `tier`) are unique among rows whose phase is not `deleted`, and free again
    when it is `deleted`. Two `deleted` rows with the same name are allowed.
  - `delete_data` only with `desired = 'deleted'`; `max_task_pods` at least 1; `name` matches `^[a-z0-9]([a-z0-9-]{0,38}[a-z0-9])?$`.
  - `workspace_id` may be null only in phase `deleted`; deleting a workspace with a living instance is refused, with only
    deleted ones it works and keeps their rows and `workspace_name`.
  - `environment_instances`: one row per environment; unique (`instance_id`, `project_id`); the environment belongs to the
    project (composite key to `dbt.environments (id, project_id)`); deleting a mapped environment is refused.
  - `instance_keys`: `instance_id` null only for purpose `airflow_api` (Egret's own); at most one `active` key per
    instance and purpose, also for the null one.
- [ ] **Migration, green.** Tables `instances`, `environment_instances`, `instance_keys`, `instance_events`. Phases:
  `waiting, checking, installing, migrating, starting, running, degraded, stopping, stopped, blocked, deleting, deleted`.
  `reason` is checked against the list in section 8.
- [ ] **Permission test, red, then green.** A platform administrator holds the three permissions; a role without them
  gets 403 on every route; someone who is not signed in gets 401; `airflow:read` alone cannot write.
- [ ] **Contract test, red, then green.** Every route of section 8 exists in `openapi.json` with its statuses and its
  error codes. Until task 4 the instance list is empty, `options` answers `configured: false` with a list of what is
  missing, and every write answers `422 airflow_not_configured` (after the permission check, before any lookup that could
  tell whether a name exists). No route answers 501.
- [ ] Types: `detail` and events are an enum of fixed texts per reason, so a raw error cannot be put into them.
- [ ] Docs: the three permissions in `reference/permissions.md`. Nothing else: the feature is off.

**Edge cases to test:** a name of 1, 40 and 41 characters, upper case, a leading and a trailing hyphen; an archived
workspace; an unknown workspace in the workspace route (404, same text as a foreign one).
**Done:** `cargo nextest run -p egret-airflow -p egret-core -p egret-audit`, the two contract tests of `egret-server`,
the guard suites of `egret-bin`, `tsc`, clippy, fmt.

## Task 2: image (Egret Backend DS 2, branch `feat/airflow-a3-image`)

**Files.** Create `airflow-image/{Dockerfile,README.md,requirements-airflow.txt,requirements-dbt-1.10.txt,requirements-dbt-1.11.txt,requirements-dbt-1.12.txt,tests/test_image.py,licences.py}`.
Change `.github/workflows/ci.yml` (job `airflow-image`, only when `airflow-image/**` changes). **Not** `images.yml`: the
image is not published.

- [ ] **Test, red.** `tests/test_image.py IMAGE` runs the finished image and checks:
  - user is not root; starts with a read-only root file system, all capabilities dropped, `RuntimeDefault` seccomp;
  - no `msodbcsql18`, `mysql`/`mariadb` client, FreeTDS, Docker CLI or `uv` (packages **and** files), in any layer
    (`docker history` and `docker save`, because a later removal does not take a file out);
  - `airflow version` is 3.4.1; Cosmos 1.16.1 imports; the providers of the report at their versions; `pip check` clean
    in all four environments;
  - Airflow's Python cannot import `dbt` (`find_spec` is `None`); each dbt environment runs `dbt --version` with the
    adapters of `dbt-image/requirements-*.txt`, at the same versions;
  - no secret, no `pip` cache, no world-writable file outside `/tmp` and `/opt/airflow/{logs,dags}`.
- [ ] **Dockerfile, green.** The base is built from Airflow's own Dockerfile of 3.4.1, fetched by commit and checked by
  hash, with the switches that leave out the database clients. Every base image by digest. Constraints file by hash.
- [ ] `licences.py` writes the list of packages and licences of the finished image; CI fails when a package is new and
  not in the accepted list. `mysql-connector-python` is in that list, marked "not for publication, owner's question 1".
- [ ] README: how an operator builds it, and that it is not published and why.

**Edge cases:** a build without network to PyPI fails clearly; arm64 is built only if the base allows it, otherwise say so.
**Done:** the test green on the built image, its size, build time, and what differs from the report.

## Task 7: chart, namespaces and walls (Egret Backend DS, branch `feat/airflow-a3-chart`)

**Files.** Create `deploy/helm/egret/templates/airflow/{_helpers.tpl,namespaces,rbac,serviceaccounts,quota,limitrange,networkpolicies,probe-namespace}.yaml`,
`deploy/helm/test-airflow-render.sh`. Change `values.yaml`, the chart README, `ci.yml` (beside the other render tests).

- [ ] **Render test, red, then green, one rule at a time:**
  - `airflow.enabled=false` renders not one object of Airflow; `true` is refused with a sentence, except with
    `airflow.iKnowThisIsNotReleased=true`, which only the tests use;
  - the values of section 10; missing required ones stop the render and are named;
  - refused namespaces: the release, engine, task, app and dbt namespace, `default`, `kube-*`, the probe namespace, a
    duplicate; refused ranges: overlap with `clusterCidrs`, the metadata address, `0.0.0.0/0`, IPv6 forms of them;
  - Egret's role per namespace: exactly the verbs of section 3, no write on roles, bindings, accounts, policies or
    namespaces, no `exec`; the scheduler's role exactly as in section 3; no cluster role except what reading needs;
  - default deny in both directions; one egress set for all pods, chosen by `podSelector: {}`; receivers admit by
    namespace; the Kubernetes API by address **and port**; DNS only to the cluster's DNS;
  - Pod Security label `restricted` on namespaces the chart creates; quota as in section 7; priority classes: component
    and probe above task.
- [ ] **On kind (own cluster, small pods, no Airflow):** with a positive control for each, and repeated tries: two
  namespaces cannot reach each other; a pod that wears another component's labels gets nothing more; Egret's account and
  the scheduler's account are refused what the lists do not name (`kubectl auth can-i --list` and real calls).
- [ ] The existing render tests stay green on Helm 3.18.6 and 4.

**Out of scope:** the admission policy (task 8), the probe job (task 13), the listener (task 14).

## Review

Egret QA reviews each branch; tasks 2 and 7 with a security review. Two rounds of repair at most, then the Lead decides.

## Clean-up

Each bot removes its target folder, containers, volumes, kind cluster, built images except `egret-airflow` itself, and
copied `node_modules` when its task is done. The Lead removes worktrees and remote branches after the merge.
