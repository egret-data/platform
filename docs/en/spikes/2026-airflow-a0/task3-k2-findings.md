# A0 Task 3 (K-2): Egret's auth manager for Airflow 3.4.1

Run on 2026-12-30 from branch `test/airflow-a0-spikes`: `tests/spikes/airflow/k2.sh` on the `core`
kind cluster (14 GB node, KubernetesExecutor). Final run: **102 `PASS`, 0 `FAIL`**; 38 unit tests
pass (`tests/run_unit_tests.sh`). Code under test is the spike's `egret_spike/auth.py`, not product code.

## Question

Can Airflow 3.4.1 run behind an auth manager that accepts only Egret's short-lived tokens on REST,
keeps the instance key to the Execution API, fails closed, and allows key rotation?

## Answer

**Yes, with four conditions for the product:** key changes need a rolling restart of the API servers;
the API server holds the instance private key; some writes must be refused by path, because Airflow
asks the auth manager for the same permission as for allowed ones; and "zero failed requests" during
a restart is **not** shown (0 in one run, 1 of 503 in the next).

## What holds

| Decision | Result |
|---|---|
| Two key sets | REST refuses the instance key and another instance's key (403). The Execution API refuses Egret's key and another instance's key with the task audience (403), and answers the instance key (not 401/403). |
| Private key placement | API server and scheduler only. DAG processor, triggerer and task pods have none. Tasks run. |
| No token issuing | `/ui/auth/token`, `/auth/token`, `/auth/token/cli` give no token to `read`, `operate` or no token. |
| Lifetime and claims | 121 s refused; `iat` in the future or too old refused; each of `sub email op workspace jti iat nbf exp iss aud` missing is refused. Leeway is 10 s. |
| Fail closed at start | The API app refuses to start without the issuer, the audience, the workspace or the REST JWKS setting. |
| Unknown refused | No `kid`, unknown `kid`, `alg=none`, HS256 with the public key, unknown Dag entities: refused. |
| `operate` allowlist | No pools, connections, variables, configuration, deletes, XCom or asset writes. |
| No cookies | A cookie alone is refused on `/api/v2` and `/ui`. |

## Which component needs the instance private key

| Component | Private key | Evidence |
|---|---|---|
| Scheduler | yes | mounted; it signs task tokens |
| API server | yes | with the volume removed it fails at start: `get_signing_args` → `FileNotFoundError: .../instance-1.pem` |
| DAG processor, triggerer | no | not mounted; tasks run |
| Task pods | no | probe: no key directory, no JWKS, Postgres unreachable, their token gets 403 on REST |

Open: whether the API server could run with a signing key other than the scheduler's was not tested.

## Rotation of Egret's keys

A local JWKS file is read **once**, at process start. Measured with a live port-forward and by reading
the file inside the API server pod (two runs):

| Step | File in pod updated after | 15 s later, before restart | After rolling restart | Restart took |
|---|---|---|---|---|
| Add `egret-2` | 27 s, 27 s | `egret-2` still 403 | 200 | 18 s, 19 s |
| Remove `egret-1` | 84 s, 79 s | `egret-1` **still 200** | 403 | 18 s, 16 s |

Procedure:

1. Add the new public key to the JWKS next to the old one.
2. Wait until the file in the pod holds both, then do a rolling restart of the API servers.
3. Switch Egret's signer to the new `kid`.
4. Wait at least 130 s (120 s lifetime plus 10 s leeway).
5. Remove the old key, wait for the file, restart again.

For a **compromised** key, removing it does nothing until the restart: it stayed valid for the whole
file delay, about 100 s including the restart.

### Failed requests during a rolling restart

Two API server replicas, about 500 requests over 105 s from inside the cluster:

| Setting | Run 1 | Run 2 | Restart took |
|---|---|---|---|
| Default | 4 of 504 failed | 4 of 504 failed | 23–24 s |
| `preStop: sleep 10` | 0 of 503 | **1 of 503** | 24 s |

All failures were `URLError` (connection level). `preStop` reduces them; it did not remove them in
every run. **Open.** The load was not run during the key change itself.

Not measured: rotation of the **instance** key. It involves the API server and the scheduler, and
tokens already given to running tasks.

## Route classification

- Without a token: 185 requests over `/api/v2`, `/ui`, `/auth`, static, plugin and Execution API paths;
  only health and version answer. Exceptions: `/execution/health` and `/execution/health/ping`
  (public upstream).
- With tokens: 170 `/api/v2` and `/ui` routes. Every write is 403 for `read`, except the read-only
  `.../list` and `favorite`/`unfavorite` posts (422/404 on the probe's dummy input).
- `operate` gets past authorization only on: pause/unpause a Dag, trigger, clear (runs, task instances,
  partitions), mark runs/task instances/task groups, backfill (create, dry run, pause, unpause, cancel),
  plus `favorite` and `.../list`.
- Two writes passed for `operate` before the last fix and are outside the allowlist:
  `PUT .../taskInstances/{task_id}/state-store/{key}` (204, asks for `TASK_INSTANCE` `PUT`, the same as
  marking) and `PUT /api/v2/parseDagFile/{file_token}` (201). Both are now refused by path.
  `DELETE` on the state store was already refused.

Without the extra claims, **both** classes get 403 on XCom, Dag source and every task instance view,
including `/ui/dags` and the grid and Gantt routes. An `operate` user can then clear or mark what they
cannot see.

## Speed

200 sequential `GET /api/v2/dags` through a port-forward: fresh token p50 5.36 ms, p95 7.15 ms;
reused token p50 5.16 ms, p95 6.22 ms. p95 difference 0.93 ms (limit 50 ms).

## What the product design must do differently

1. Plan key rotation as a rolling restart, not a file update. Keep old and new keys together for at
   least 130 s. State the time a removed key stays valid.
2. Run at least two API servers with a `preStop` delay, and let clients retry connection errors on
   idempotent requests.
3. Treat the API server as a holder of the instance private key.
4. Do not rely on Airflow's (method, entity) pair alone. Keep an explicit path rule for writes that
   share a permission, and re-run the route walk on every Airflow upgrade.
5. Grant `rendered` to any role that uses task views in the embedded Airflow UI. It opens rendered
   fields and task instance data, so decide that deliberately.
6. A `read` token sees task logs. If logs may hold secrets, give logs their own claim.
7. DAG processor and triggerer load user code paths and still get `airflow-secrets` (database URL,
   Fernet key, API secret key). Narrow this before user Dags run there.
8. Strip the `_token` cookie at the proxy as well.

## Checks that were wrong in the harness

No security check was loosened.

- Execution API list URLs: `/execution/connections` and `/variables` redirect (307); only `/{id}` exists.
- Trigger, clear and task instance checks: the body lacked the required, nullable `logical_date`.
- Backfill: `a0_smoke` has no schedule; a scheduled Dag (`k2_scheduled`) is used.
- XCom check: the list answer has no values; the detail route is read.
- Rotation and speed: the port-forward died with the restarted pod.
- `TASK_AUD` was overwritten by a token, so the task-audience refusals on the Execution API were vacuous.
- Write-route walk: Airflow validates bodies and looks ids up before authorizing, so empty probes gave
  422/404 instead of 403.
- Speed: it signed with `egret-1`, which the rotation step had removed.
