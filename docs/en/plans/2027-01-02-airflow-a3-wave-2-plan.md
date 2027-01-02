# Airflow A3, wave 2: store and read API, Egret's package, admission policy

> Design: `docs/en/specs/2027-01-01-airflow-a3-managed-airflow-design.md`, tasks 3, 4 and 8. Names, labels and accounts:
> the table in `2027-01-02-airflow-a3-wave-1-plan.md`. Tests first: red, then green, commit. Nothing is visible to
> users: `airflow.enabled` stays `false`.

**Order.** The three tasks touch different folders and run side by side. Each starts on the branch of its wave 1 task.

## Task 4: contract additions, store, read API (Egret Backend, branch `feat/airflow-a3-store` from `feat/airflow-a3-contract`)

- [ ] **First commit: the additions of section 8** ("Added after the screens were built") in types, `openapi.json` and the
  generated client, with the contract test. Egret Frontend builds on that commit; say in the thread when it exists.
- [ ] **Store** (`crates/egret-airflow/src/store.rs`): list, one instance with checks, events, keys and environments, the
  workspace view. Parameters only, no string SQL. Events: at most 200 per instance are kept; the write that adds one
  removes the oldest.
- [ ] **Read routes** answer from the store. `options`: free namespaces are the listed ones minus those of instances that
  are not `deleted`; `missing` names each Helm value; the values reach the backend as configuration keys.
- [ ] **Audit helper** for the writes of task 17: person or `system`, action, instance id and name. No write route yet.
- [ ] **Migration:** checks need a place to live (state, time). Extend `0333` in its own file: it is not released.

**Edge cases to test:** deleted rows are not listed and their id answers 404; a deleted workspace shows the kept name; an
instance in `blocked` with each reason; an unknown phase never leaves the database as raw text; a workspace member
without project rights sees no environment of that project, in the list and in the counts; a foreign workspace answers
404 with the same text as an unknown one; two instances, one namespace list, both free and used.
**No leak test:** walk every response type with a row whose secrets, `secret_id` and server errors hold a marker; the
marker appears in no answer.
**Done:** the crate's tests, contract tests, the guard suites of `egret-bin`, clippy, fmt, `tsc`.

## Task 3: Egret's package in the image (Egret Backend DS 2, branch `feat/airflow-a3-package` from `feat/airflow-a3-image`)

**Files.** `airflow-image/egret_airflow/{auth_manager,policy,guard,executor_config}.py`, their tests, the Dockerfile.

- [ ] **Audit first, before code:** list every pickled or JSON column that scheduler, triggerer and API server load in 3.4.1,
  with file and line, and who can write it. Write it to a file under `/tmp`, not into git, and send the Lead its path:
  both repositories are public.
- [ ] **Auth manager.** Accepts only a token signed by Egret's Airflow key with this instance's id as audience; no login
  page, no local user, no token route. The public key comes from a mounted file, several keys at once for a rotation.
  - Walk over **all** routes of the running API server: without a token, with an expired one, another audience, another
    key, `alg: none`, `HS256` with the public key as secret: each is refused. Exceptions (health, version) are a list in the
    test, and a new route that is open makes it fail.
  - What the token's role may do is a fixed table: read, trigger, clear, pause. Connections, variables and configuration
    are refused to everyone.
- [ ] **Cluster policy with the `run_subprocess` guard** of the spike (K-7), switched on by configuration, off until A5.
- [ ] **`executor_config` block.** The scheduler never loads the column. A crafted value written straight into the
  database does not run (the test writes a marker file if it does); without the block the same test shows that it runs.
  A DAG with an honest `executor_config` is refused when it is parsed, with a sentence that says why.
- [ ] The package fails closed: when it cannot be imported or its configuration is missing, no component starts.

**Edge cases:** clock skew of 30 s; a token without `exp`; a very long token; two keys with one `kid`; mapped tasks.
**Done:** tests against a running instance (Compose, in the test only), the image test, size and test time.

## Task 8: admission policy for task pods (Egret Backend DS, branch `feat/airflow-a3-admission` from `feat/airflow-a3-chart`, after its repairs)

**Files.** `deploy/helm/egret/templates/airflow/admission-policy.yaml`, render tests, a kind script, the chart README.

- [ ] A `ValidatingAdmissionPolicy` with its binding, `failurePolicy: Fail`, parameters from the config map
  `egret-airflow-admission`; without the config map it refuses. It matches by the scheduler's account, in listed namespaces.
- [ ] It covers **create, update and delete of every pod that account touches**, not only task pods: the account may
  delete and patch only pods with `egret/component=task`, and a patch changes neither image, labels nor account.
- [ ] A created pod carries `egret/component=task` and this instance's id, and everything section 6, I7, lists.
- [ ] `pods/log` of component pods: decide with a test whether the policy can refuse it. If not, say so; the
  role then loses `pods/log`, if the task log of a running task still works through the API server without it.
- [ ] **On kind, as the scheduler's account:** one forbidden pod per rule, each refused **by this policy** (check the
  message, not only the refusal), and the template pod accepted. Each rule removed once: its case must go red.
- [ ] The chart refuses Kubernetes below 1.30 when Airflow is enabled.

**Edge cases:** an init container with another image; a projected volume that holds a second Secret; `envFrom`; a
Secret through a CSI or `subPath` volume; a label added by a later patch; an empty or doubled key in the config map;
`generateName`; the finalizer on update.
**Done:** both Helm versions, the kind matrix with its mutations, the time it takes.

## Review and clean-up

Egret QA reviews each branch, all three with a security review; two rounds of repair at most. Each bot removes its
target folder, containers, volumes, kind cluster and temporary images; the Lead removes worktrees and remote branches
after the merge. Security findings go to files under `/tmp`, never into git.
