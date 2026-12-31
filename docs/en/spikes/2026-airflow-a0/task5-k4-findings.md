# A0 Task 5 (K-4): pod identity, broker, secrets backend, engines

**Status: run 1 ran three times on the cluster (31 Dec 2026, `core`, two instances, no engine).**
Identity, boundaries and renewal hold. Run 2 on Trino has been tried **on one machine without a
cluster only**; its cluster run and StarRocks are still to do, so K-4 is not closed.
Code: `tests/spikes/airflow/` (`k4.sh`, `k4_trino.sh`, `broker/`, `image/egret_spike/`,
`manifests/k4/`, `manifests/trino/`, `releases/k4_trino*`, `lib/k4_*.py`). Unit tests and one mutation per refusal: `tests/run_unit_tests.sh`.

## Results

| Run | Commit | Exit | PASS | FAIL | MEASURE | Time |
|---|---|---|---|---|---|---|
| 1 | `9e7458e24` | 1 | 60 | 2 | 8 | 17 min |
| 2 | `00378a0f7` | 1 | 61 | 3 | 10 | 17 min |
| 3 | `ca544cb08` | 1 | 77 | 1 | 10 | 16 min |

Passed in every run:

- From both instances a task gets its own engine token, connection and release (200), and is
  refused the other environment's (403). It reaches its own API server, not the other one,
  neither database, and not the Kubernetes API.
- The Dag processor, which has no egress rule, does not reach the other instance's database or
  API server.
- Real projected tokens pass with the cluster's JWKS. Wrong audience, other service account and
  an expired token are refused, each beside a working control.
- Parse code and the triggerer read releases and get no engine token.
- The connection's password is masked in rendered fields; the fake Egret logs no token.
- A task held 720 s saw its pod token renewed and asked again with success.

Measured:

- Airflow named the pod's run and release at every worker download: 13 of 13 (first try, retry,
  mapped) and 16 of 16 with a task cleared after the pointer had moved. No mismatch. It stays a
  measurement: it is not a boundary against a Dag author.
Added in run 3, all passed:

- The exact engine token the pod received (read from the pod, never printed) and its signature
  are absent from the pod log and from the task log the REST API serves while the pod runs.
- A random password that is not a JWT shows as `***` in both logs, and its exact value is absent
  from both and from the fake Egret's log. So the secrets masker works for it.
- With the Fernet key and API secret empty in the processor (checked in the pod) and the old pod
  gone, a new release was parsed: its tag and bundle version reached the database, with no import
  error. A deferred task also succeeded with the API secret removed from the triggerer.

Failures, all in the script, none a leak:

- Runs 1 and 2, `password_is_masked_in_the_log` and `no_token_in_the_task_log`: the log held
  `password=eyJ***`. Airflow's `redact_jwt` log filter rewrites anything shaped like a JWT to
  that literal. Fixed; passed in run 3.
- Run 2, `ui_log_shows_the_masked_password`: the UI log was read after the pod was gone, and the
  spike stores no task logs. Fixed; passed in run 3.
- Run 3, `no_token_in_the_ui_log`: the check covered the whole REST answer, whose
  `continuation_token` is a paging cursor signed with the API secret and starts `eyJ`. The log
  lines held no token. The check now reads the log lines only; **this last change has not run on
  a cluster** (tried on sample answers).

## The rule

| Caller (projected token, audience `egret-broker`, 600 s) | Engine token, connections | Releases |
|---|---|---|
| `airflow-worker` | its namespace's environment | any release of that environment |
| `airflow-dag-processor`, `airflow-triggerer` | refused | any release of that environment |
| anything else | refused | refused |

The environment comes from the namespace in the signed token. Nothing narrower holds against a
Dag author: `pod_override` is applied after the executor's values and can replace labels,
annotations and the service account, and parse code holds the database URL, so it can change what
Airflow answers. This matches spec 5.4: deploying a Dag gives power over the whole instance.

Whether Airflow names a pod's run while the pod fetches (`hostname` plus
`dag_version.bundle_version`) is **recorded as a measurement only**. It refuses nothing.

The token signature is checked against the cluster's published keys: no `TokenReview`, so no
cluster-wide right. A deleted pod is not noticed until its token expires.

## Secrets backend

`egret_spike.secrets.EgretSecretsBackend`, set as `[workers] secrets_backend` in the worker pod
only (the triggerer would use the same setting). A connection is asked for by name with the pod's
token; the password is a 120 s engine token. 401 and 403 are final; an unknown name falls through
to Airflow's other backends, which also means such a name can be served from somewhere else.
Airflow masks the password when it fetches the connection. An engine token is also caught by the
JWT filter, so run 3 adds a connection with a random password that is not a JWT to show the
secrets masker itself at work. Masking is not a boundary.

## Decision 2: what the Dag processor and triggerer can live without (3.4.1, offline)

Each component ran 60 s against a throwaway Postgres with the example Dags.

| Removed | Dag processor | Triggerer |
|---|---|---|
| database URL | exits 1, parses nothing | exits 1 |
| Fernet key | parses 3 of 3 Dags | starts, but cannot decrypt trigger arguments: **needed** to run deferred tasks |
| API secret key | parses 3 of 3 Dags | starts (no trigger was run) |

So both keep the database URL: user code in either can read and write Airflow's database. Run 1
removes the API secret (and, for the processor, the Fernet key) and runs a parse and a deferred
task. Not tried: Dag callbacks, variables or connections stored in the database, log serving.

## Not proven

- Anything about an engine on the cluster, and anything about StarRocks. `dbt-starrocks` takes
  `openid_token_file`, so whether it picks up a renewed token needs its own test.
- Stored task logs (remote logging), and a browser showing them.
- A processor without the Fernet key and API secret with Dag callbacks, or with connections and
  variables stored in the database.
- Separation inside one instance: the worker egress rule selects by a pod label that a Dag author
  can change. Separation of instances rests on the namespace ingress rules.
- Other network plugins than Calico, and other clusters than kind.

## Run 2 on Trino, so far without a cluster (31 Dec 2026)

**Question:** does dbt in a worker pod work on Trino with the engine token from the broker, and
what happens to a run that outlives the token?

**Answer so far:** dbt works on Trino 483 with that token (dbt-trino 1.10.6, Cosmos 1.16.1
`TrinoJWTProfileMapping`). Expiry is met when dbt submits the next statement: a statement already
running finishes, every later one gets 401. The token lifetime therefore has to cover the whole
task, not the longest query. **The worker pod part is not answered: no cluster run yet.**

### Commands

| What | Command (in `tests/spikes/airflow/`) | Result |
|---|---|---|
| Trino's rules and authentication | `tests/trino_engine_test.py` | 34 of 34 checks |
| One mutation per refusal | `tests/trino_engine_test.py --mutations` | 10 of 10 caught |
| Unit tests and mutations | `tests/run_unit_tests.sh` | exit 0, 19 of 19 mutations caught |
| The Dags, outside a cluster | `tests/trino_dag_local.sh <lifetime> <dag>` | table below |

The Dag runs use `airflow dags test` in the spike image against a Trino container on the same
machine. The connection comes from an environment variable with a token made by the broker's
code: no pod identity, no broker call, no egress policy.

### Long runs (seconds are counted from the token's issue)

| Case | Token | Result | Where it failed |
|---|---|---|---|
| (a) one model of 361 s | 120 s | **succeeded**, dbt ended at 379 s | did not fail |
| (b) 12 models of 40 s, one thread | 120 s | **failed**, 3 of 12 built (55.5, 95.6, 135.8 s) | `step_04` at 135.9 s; `step_04` to `step_12` all error |
| (c) case b | 1200 s | succeeded, 12 of 12, ended at 516 s | did not fail |

Message of (b): `error 401: b'JWT expired 15820 milliseconds ago at ... Allowed clock skew: 0
milliseconds.'`. dbt did not ask for a new token. The later models do not depend on the failed
one, so dbt tried each and each failed the same way.

The plan expected (a) to fail. It succeeds because Trino checks the token when a statement is
submitted, not while the client waits for that statement's result.

### Checked on the local Trino

| Check | Value |
|---|---|
| Good token | accepted (control) |
| No token, another key, expired, wrong issuer, wrong audience | refused |
| Token over plain HTTP | refused |
| `current_user` | the token's subject |
| Each service account on its own schema | reads and writes |
| Each on the other schema, or making a schema | refused |
| Acting as the other user (impersonation) | refused |
| A user the rules do not name | runs nothing, reads nothing |
| Query history table; other users' queries | closed |
| Token text in dbt's log and target files (11 to 33 files per run) | absent |

### Surprises

- One Python UDF call that slept about 360 s failed after about 81 s ("Encountered too many
  errors talking to a worker node"). The models sleep 5 s per row instead. Calls of 20 s and 60 s
  were fine.
- Trino used about 1.1 GiB and 6 % CPU while sleeping.

### Spec changes, proposed, to confirm on the cluster

- [K-4], token lifetime (5.3): keep "lifetime follows the task timeout with a cap": task timeout
  plus 5 minutes, at most 14,400 s. A dbt task needs a hard timeout no longer than the cap.
- Do not rely on token expiry to stop a running query. Stopping a run has to cancel its queries.

### Not proven on Trino

- Everything on the cluster: the worker pod, the broker call with a pod token, TLS through the
  Service name, worker egress, a second instance's token used from the first.
- The exact token absent from the task log, the UI log, rendered fields and XCom.
- Whether 1 GiB is enough memory for the dbt worker pod.
- A token that expires while Cosmos or dbt opens its connection; more than one thread.
- Ranger or Cedar in front of Trino: the spike uses Trino's file rules.

What was left running: nothing.

## Run 2 (engines) needs

- Trino: the cluster run, `./k4_trino.sh` (`core`, Trino 4 GB beside the node). StarRocks (its
  own profile, 20 GB node).
- Engines that accept the fake Egret's RS256 token: public key or JWKS endpoint, TLS for Trino,
  users `svc_dbt_shop_prod` and `svc_dbt_shop_staging` with grants on separate schemas.
- Real connection hosts in place of `trino.invalid`, and worker egress to the engines.
- Airflow providers or Cosmos profiles that take the token as credential; a query that outlives
  the 120 s token, to see what renews it.
- Positive and refused query for each environment on each engine.

## Differences from the plan

- One audience for broker and bundles; the service account decides what it is good for.
- The Dag processor and triggerer use their own projected tokens, not a static bundle secret.
- No per-run release refusal (product rule: any release of the environment).
- Environment names are `shop-prod`, `shop-staging` (they are a URL path segment).
