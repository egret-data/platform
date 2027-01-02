# Airflow A3, wave 4: guards, manifests

> Design: `docs/en/specs/2027-01-01-airflow-a3-managed-airflow-design.md`, task 10 and the guards of task 17. Names:
> the table in `2027-01-02-airflow-a3-wave-1-plan.md`. Tests first: red, then green, commit. `airflow.enabled` stays
> `false`.

## Guards (Egret Backend, branch `feat/airflow-a3-guards` from `feat/airflow-a3-keys`)

Brought forward from task 17, because `0333` is not released and may still change.

- [ ] **Mapping, held by the database:** environment and instance belong to one workspace, the environment's type fits the
  tier, the instance is not deleting or deleted. While mapped, type and project of the environment cannot change. Both
  sides lock the row they depend on.
- [ ] **Workspace:** archive and delete are refused while an instance is not removed; creating an instance locks the
  workspace and needs it active. `409 airflow_instance_exists`.
- [ ] **Environment and project:** delete, move and change of type of a mapped environment, and delete of its project, answer
  `409 airflow_environment_mapped`, never 500.
- [ ] `reason` only in `blocked`; (`instance_id`, `kid`) unique. Tests for the two filters of the workspace view: an
  instance of another workspace, and a deleted one, give `instance_id: null`.
- [ ] A setting of the wrong shape names its key and not its value, in every section that can hold a secret.

**Concurrency tests, both orders each:** map and change of type; map and delete of the instance; create and archive; two
creates with one name, one namespace, one tier. Write routes stay as they are (`422`).

## Task 10: manifests and migration job (Egret Backend DS, branch `feat/airflow-a3-manifests`)

Base: `feat/airflow-a3-wiring`, with `feat/airflow-a3-keys` and `feat/airflow-a3-package` merged in.

- [ ] `crates/egret-airflow/src/manifests.rs`: pure functions from instance, settings and secret names to objects:
  the admission config map, config and secrets, migration job, four deployments, the API server's service. Applied and
  removed through the existing Kubernetes client; tested on its fake.
- [ ] **Mounts per component exactly as the table in section 7.** The test reads the rendered objects and compares them with the
  table, so a new mount fails it. No secret in an argument, annotation, label or plain environment value.
- [ ] Every pod: the image of the instance; the three variables of Egret's package; non-root, all capabilities dropped,
  `RuntimeDefault`, `readOnlyRootFilesystem` with named writable volumes; the right account, and a token only for the
  scheduler; requests and limits; priority class; `egret/instance` and `egret/component`.
- [ ] `KubernetesExecutor` only, with `deploy/helm/airflow-task-pod.yaml` as the template, from one source: the test that the
  admission policy accepts the template uses the file the backend mounts.
- [ ] Production: two API servers with `preStop` 10 s and a disruption budget. Names hold the instance id.
- [ ] Migration job: one try, its result read from the pod's status, not from logs.
- [ ] **On kind, opt-in, one small cluster:** applied by hand with the chart's policies, a database and the real image:
  all components ready, health answers through Egret's client, one task of a DAG in the test ends with success. It also settles
  whether the scheduler needs `pods/log`, and measures memory per component (the size of section 12).

**Edge cases:** the longest name; a setting with quotes, `%` or a line break; applying twice changes nothing; an object of
the same name that Egret did not make is not overwritten.

## Review and clean-up

Egret QA reviews both with a security review. Each bot removes its containers, cluster, target folder and images.
