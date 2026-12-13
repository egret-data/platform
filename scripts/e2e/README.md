# dbt Studio on kind (manual e2e)

`dbt-kind.sh` checks the Kubernetes launcher for real: kind with **Calico** (kindnet does not
enforce NetworkPolicy), the Helm chart with `dbt.launcher=kubernetes` and **2 egret replicas**,
and a fake Trino (HTTPS on 8443) in the engine namespace.

```sh
scripts/e2e/dbt-kind.sh all      # up + verify + delete the cluster (KEEP=1 keeps it)
scripts/e2e/dbt-kind.sh up       # cluster, Calico, images, chart, fake Trino
scripts/e2e/dbt-kind.sh verify   # the checks; prints PASS/FAIL per item, exit 1 on any FAIL
scripts/e2e/dbt-kind.sh down
```

Needs docker, kind, helm, kubectl, curl, jq, openssl, and the internet (Calico manifest, a public
dbt repo, image pulls). Env: `CLUSTER` (default `egret-dbt-e2e`), `SKIP_BUILD=1` to reuse
`egret-backend:dev` / `egret-dbt:dev`, `DBT_REPO_URL` (a public dbt **1.x** project;
default `dbt-labs/jaffle_shop`), `CALICO_VERSION`.
The backend image build is 20-40 min cold (cached afterwards). Not part of CI per PR; the
`dbt-kind-e2e` workflow is `workflow_dispatch` only.

What `verify` covers: pod labels / securityContext / limits against the chart; proxy (files,
compile, preview) through **both** replicas, so one of them adopts the pod lazily; NetworkPolicy
(session pod cannot reach Postgres, Valkey, RustFS, egret's API or the kube API; other pods cannot
reach the session pod; engine on 8443 and the internet on 443 stay open); deleting the session pod
(409 `session_not_ready`, then start again); killing the replica that owns a running command (the
session survives, the command is reclaimed); mTLS (`dbt.pod.tls.mode=required` is the chart default,
so every check above runs over mTLS): the chart's CA Secret exists in the release namespace only,
readiness is the exec probe, the TLS volume projects only `tls.crt`/`tls.key`/`ca.crt` at mode 0440
with fsGroup 1000 and a read-only mount in both containers, the session Secret has no CA key, plain
http to the pod is refused, and after `rollout restart` of egret the pod is adopted (same pod, files
answer over mTLS); stop deletes the pod; the idle reaper (TTL 1 min).

Limits: there is no Ranger here. The rows an engine setup would leave (service, engine, catalog,
database) are inserted by SQL and a loop in `seed` stands in for the Ranger plugin heartbeat
(`policy.ranger_plugin_downloads`) that the personal-schema provisioner waits for. The fake Trino
answers every statement with fixed rows (`DELAY` env makes statements slow). No secrets are
committed: the TLS key of the fake Trino is generated per run and the admin password is the
chart's public dev default.

## Working copies (PVC) — `dbt-kind.sh volumes`

Section 9 of `verify` (also runnable alone, on a freshly `up`ed cluster, because the seed is not
re-runnable): project delete removes the PVC and audits `volumes_removed >= 1`; the orphan reaper
(every 10 minutes, so the run takes about 13 minutes) removes only a claim labelled with this
install's `egret.io/dbt-instance` and leaves a foreign-instance and an unlabelled claim; the egret
service account may list/delete PVCs in the dbt namespace and nowhere else (`egret-engines` has its
own older Role). Hand-made claims need the `egret.io/volume` label too, or the launcher ignores them.

## Job pods — `JOBS=1 dbt-kind.sh up` then `dbt-kind.sh jobs`

`JOBS=1` installs the chart with `dbt.jobExecutor=kubernetes`; `jobs` creates an environment and a
job (`build --exclude resource_type:test`), runs it, and asserts: the run ends in `success`, has a
commit sha, its step log has lines and no "SSL certificate validation is disabled" warning, and the
job pod is gone afterwards. It covers what the unit tests cannot: the gate/dbt uid split on a real
`fsGroup` volume, git `safe.directory`, exec into the pod, NetworkPolicy and the proxy to the fake
Trino. The data tests are excluded because the fake Trino answers every statement with the same
rows. The repository is the public `DBT_REPO_URL`: the gate clones over https only, so a throwaway
local git server would need a trusted certificate. Unlike the manual session e2e above, the
`dbt-job-kind-e2e` workflow runs on pull requests that touch `dbt-image/**`, `crates/egret-dbt/**`,
the job executor, the chart or these scripts (Docker layers cached in the Actions cache).
