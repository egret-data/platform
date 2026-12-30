# A0 Task 5 (K-4): pod identity, broker, secrets backend, engines

**Status: run 1 is written and tested offline. No cluster was started, so nothing here answers
K-4 yet.** Code: `tests/spikes/airflow/` (`k4.sh`, `broker/`, `image/egret_spike/`,
`manifests/k4/`, `lib/k4_*.py`). Unit tests and one mutation per refusal:
`tests/run_unit_tests.sh` (stand-in cluster keys and Airflow answers).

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
cluster-wide right. A deleted pod is not noticed until its token expires (run 1 measures this).

## Secrets backend

`egret_spike.secrets.EgretSecretsBackend`, set as `[workers] secrets_backend` in the worker pod
only (the triggerer would use the same setting). A connection is asked for by name with the pod's
token; the password is a 120 s engine token. 401 and 403 are final; an unknown name falls through
to Airflow's other backends, which also means such a name can be served from somewhere else.
Airflow masks the password when it fetches the connection. Masking is not a boundary.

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

## Run 1 (`k4.sh`, `core` profile, two instances `af-a` and `af-b`)

Order: bring up `a`, then `b` (rendered from `a`'s manifests), then the fake Egret with the
cluster's JWKS; **measure hostname and pin first** (first try, retry, mapped, cleared task);
boundaries between the instances; real pod tokens; parse code and triggerer; connection
password in log and rendered fields; renewal in a 720 s task; expiry and deleted pod; reduced
secrets. Estimate 40 to 60 minutes (not measured), hard limit 90.

Assumed until run 1:

- kind's projected tokens and `/openid/v1/jwks` look like the unit tests' stand-ins.
- Calico enforces the ingress and worker egress rules as written.
- The task's `print` reaches the worker pod's log, and parse output reaches the processor's
  log files.
- A worker egress rule selects by pod label, which a Dag author can change. Separation of the
  instances rests on the namespace ingress rules; run 1 checks them from the Dag processor too.
- Manifests were read by the Kubernetes client models, not by an API server; the merge patches
  were not checked at all.

## Run 2 (engines) needs

- Trino (+4 GB beside `core`) and StarRocks (its own profile, 20 GB node).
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
