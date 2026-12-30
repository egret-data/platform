# A0 Task 5 (K-4): pod identity, broker, secrets backend, engines

**Status: the identity and broker half, offline only.** No cluster was started, so nothing here
answers K-4 yet. Code: `tests/spikes/airflow/broker/identity.py`, `fake_egret.py`,
`manifests/k4/`; unit tests `tests/test_identity.py` (stand-in cluster keys and Airflow answers).

## Rules built

| Caller (projected token, audience `egret-broker`, 600 s) | Engine token | Releases |
|---|---|---|
| `airflow-worker` | its namespace's environment | only the release its running task pins |
| `airflow-dag-processor`, `airflow-triggerer` | refused | any release of its own environment |
| anything else | refused | refused |

- The token signature is checked against the cluster's published keys: no `TokenReview`, so no
  cluster-wide right. A deleted pod is not noticed until its token expires.
- The pinned release is `dag_version.bundle_version` of the one `running` task instance whose
  `hostname` is the pod named in the token, read from the instance's REST API. No match, two
  matches or no version: 403. Airflow unreachable: 503.

## Can the run be known safely?

**Against task code that holds only its own pod: expected yes. Against a Dag author: no.**

- Pod annotations and labels are not proof. In 3.4.1 `PodGenerator.construct_pod` applies the
  Dag's `pod_override` after the executor's values (read from source).
- The Dag processor and triggerer load user code and hold the database URL, so they can change
  what Airflow answers.
- `pod_override` can also choose another service account of the same namespace.

The environment does not depend on any of this: it comes from the namespace in the signed token.
So the narrowest rule that holds against a Dag author is **"releases of this environment"**; the
release narrowing is a second layer. This matches spec 5.4: deploying a Dag gives power over the
whole instance.

## Differences from the plan

- One audience for broker and bundles; the service account decides what it is good for.
- The Dag processor and triggerer use their own projected tokens, not a static bundle secret.
- Environment names are `shop-prod`, `shop-staging` (they are a URL path segment).

## To prove on the cluster

1. Real tokens and the cluster's JWKS pass the gate; wrong audience, expired and other service
   account are refused, each beside a working control.
2. `hostname` and `dag_version.bundle_version` are already set when a task pod fetches its bundle,
   also for a retry, a clear and a mapped task. If not, every task fails closed.
3. A task of A cannot get B's environment, API or database, nor another release of A.
4. Renewal: a task that runs 12 minutes asks again and succeeds.

## Not built yet

Secrets backend (broker client), network policies between two instances, the second namespace,
Trino and StarRocks, engine-token renewal, decision 2 (what the Dag processor and triggerer can
live without), and `k4.sh`.
