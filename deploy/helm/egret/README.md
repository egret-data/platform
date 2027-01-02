# egret Helm chart (local kind)

Deploys the full egret stack into a local **kind** cluster for development.

> **Evaluation defaults.** By default this chart bundles Postgres and RustFS,
> ships an insecure local-admin login, and targets NodePorts on `localhost`; that
> default is meant for a local kind cluster. For a real deployment, turn the
> bundled dependencies off and point egret at your own Postgres and S3 (see
> [External Postgres and S3](#external-postgres-and-s3)).

## Prerequisites

- **Docker** running.
- A **kind cluster named `egret`** with the target namespace and engine
  operators. Create it with `just k8s-up` (see [`deploy/k8s/README.md`](../../k8s/README.md)),
  which also maps the NodePorts used below in [`deploy/k8s/kind.yaml`](../../k8s/kind.yaml).
- The **kube-starrocks operator** installed (see [`deploy/starrocks-operator/`](../../starrocks-operator/)),
  so the backend can provision StarRocks engines.

## Deploy

```bash
just deploy-kind
```

This runs `just images-build` (builds `egret-backend:dev`, `egret-frontend:dev`,
`egret-apps:dev` and `egret-renderer:dev`), then:

```bash
kind load docker-image egret-backend:dev egret-frontend:dev egret-renderer:dev egret-apps:dev --name egret
helm upgrade --install egret deploy/helm/egret -f deploy/k8s/values-local-images.yaml \
  -n egret-system --create-namespace --wait --timeout 10m
```

## Images

Without overrides the chart pulls egret's images from GHCR, at the chart's `appVersion`:
`ghcr.io/egret-data/egret-backend`, `egret-frontend`, `egret-renderer`, and, when the features
that use them are on, `egret-apps` and `egret-task-helper`. The chart in this
tree has `appVersion: edge` (the last build of `main`); a released chart
(`oci://ghcr.io/egret-data/charts/egret`) has the release's version, so it deploys the images of
that release. An empty `backend.image.tag` (and `frontend`, `renderer`) or an empty
`apps.pod.image`, `workflow.tasks.helperImage` means "the GHCR image
at `appVersion`"; set them to pin another tag or registry.

The `just` kind recipes add [`deploy/k8s/values-local-images.yaml`](../../k8s/values-local-images.yaml),
which points every image at the local `:dev` builds that `kind load` put on the node. Pass it
yourself to any `helm upgrade --install` that should run images built on this machine.

To install a released chart:

```bash
helm install egret oci://ghcr.io/egret-data/charts/egret --version 1.2.0 \
  -n egret-system --create-namespace
```

How releases are cut and what they publish: [`docs/en/guides/releasing.md`](../../../docs/en/guides/releasing.md).

> The backend image is a **full Rust release build** — the first build is slow.
> Subsequent builds reuse the Docker layer cache and are much faster.

## Access

- **SPA:** <http://localhost:30080> — the frontend is exposed on NodePort
  `30080`, mapped to the host in [`deploy/k8s/kind.yaml`](../../k8s/kind.yaml).
- **Login:** local-admin `admin@egret.local` / `Admin12345!`.
  OIDC is **off** by default (`oidc.enabled=false`), so the local-admin account is the
  only way in until you turn on SSO below.
- **SSO (development only):** `oidc.enabled=true` bundles a Keycloak whose only
  realm is the development realm (`files/egret-realm.json`: no TLS requirement, a
  `*` redirect URI, the password grant, published user passwords, client secret
  `egret-secret`). The chart refuses to render it unless you also set
  `oidc.devRealm=true`; `just deploy-kind-oidc` and `just deploy-kind-governance`
  do. Never set it on a cluster other people can reach.

## What runs

- **egret backend** (in-cluster) — provisions engines into the `egret-engines`
  namespace.
- **nginx frontend** — serves the built SPA.
- **Bundled Postgres** — the control-plane metastore.
- **Bundled RustFS** — S3-compatible object storage (Service `rustfs`), pre-created
  bucket `warehouse`.

## Configuration

Everything is driven by `EGRET_*` environment variables, sourced from the
ConfigMap `egret-env` and the Secret `egret-secrets`. Edit the values in
[`values.yaml`](./values.yaml).

### External Postgres and S3

The bundled Postgres and RustFS are for evaluation. For a real deployment turn them off and point
egret at your own services. Credentials come from a Secret you create in the release namespace
(`existingSecret`); they are never written into the ConfigMap or the chart's `egret-secrets`.

```bash
kubectl -n egret create secret generic egret-pg --from-literal=password='<db password>'
kubectl -n egret create secret generic egret-s3 \
  --from-literal=access-key='<key id>' --from-literal=secret-key='<secret>'

helm upgrade --install egret deploy/helm/egret -n egret \
  --set postgresql.enabled=false \
  --set externalDatabase.host=db.internal.example.com \
  --set externalDatabase.existingSecret=egret-pg \
  --set rustfs.enabled=false \
  --set externalS3.endpoint=https://s3.eu-west-1.amazonaws.com \
  --set externalS3.region=eu-west-1 \
  --set externalS3.bucket=my-warehouse \
  --set externalS3.existingSecret=egret-s3
```

- Either one can be external on its own. With a bundled one off, no Deployment, Service, PVC or
  bucket Job is rendered for it, and the render **fails** if a required `external*` value is missing.
- The database password goes into the connection URL, so use URL-safe characters, or put the whole
  `postgres://` URL in the Secret and set `externalDatabase.existingSecretUrlKey`.
- The chart does not create the external bucket. The catalog vends credentials through STS
  `AssumeRole`; check your S3 provider supports it.
- Script-task pods are denied the bundled Postgres by a NetworkPolicy. List your external database's
  addresses in `externalDatabase.networkPolicy.cidrs` so task pods cannot reach it either. The backend
  itself has no egress policy, so it needs no extra rule to reach an external DB or S3.
- An empty `externalDatabase.networkPolicy.cidrs` leaves script-task pods able to reach the external
  database: the deny rule only covers the CIDRs you list. Use IPv4 CIDRs only (IPv6 is not supported).
- A DNS-named database (RDS, Cloud SQL) can change IP on failover or maintenance; the CIDR list is
  static, so re-check it after one, or use a range that covers the whole subnet.
- A database that runs in-cluster in another namespace is not covered by the bundled-Postgres deny
  rule; use `workflow.tasks.networkPolicy.deniedNamespaces` for it instead of CIDRs.
- `user` and `database` are URL-escaped when the URL is built; the password is not part of the
  URL text (the pod expands `$(EGRET_DB_PASSWORD)`), so use URL-safe characters or the URL-in-Secret mode.

### Managed Airflow (not released)

`airflow.enabled` is `false` and the render refuses `true`. With it off, nothing of Airflow is rendered.
The chart part that exists prepares the walls around instances and starts the internal listener; egret
cannot create an instance yet.
With Airflow enabled the chart needs Kubernetes 1.30 or newer.

Per namespace in `airflow.namespaces`: a Role for egret's account (deployments, services, config maps,
Secrets, jobs; pods to list and remove; no write on roles, bindings, accounts, policies or namespaces,
no `exec`), the accounts `airflow-scheduler`, `airflow-worker`, `airflow-component` and `airflow-probe`,
the scheduler's Role (pods only, no logs), default-deny network policies with one egress set for all
pods, a pod quota and a limit range. Once: the probe namespace and the priority class
`egret-airflow-component` and the admission policy `egret-airflow-task-pods` with its binding (one of
each per cluster, so one release per cluster can enable Airflow).

Required when enabled: `airflow.namespaces`, `airflow.image`, `airflow.database.egress`,
`airflow.logs.egress`, and the Kubernetes API's address (looked up, or `airflow.kubernetesApi`).

**Backend.** With Airflow enabled the chart passes these settings to egret as `EGRET_AIRFLOW__*`. The
database administrator URL comes from a Secret: `airflow.database.adminUrl` (stored in `egret-secrets`;
restart the backend after changing it) or `airflow.database.existingSecret`, a Secret of yours with the
key `admin-url`. Set one, not both; with neither, databases are supplied by you.

**Internal listener.** egret also listens on port 8084 (`GET /healthz` only), with none of the public
API's routes or sessions. It holds at most 256 connections at
once, gives each 10 seconds to send its request headers and closes it after one answer. `egret-ingress` admits the
instance namespaces to it and no one else, so Airflow needs `engineNetworkPolicy.enabled` (the
default): the render refuses `false`. `opa.port` cannot be 8084.

**Bundled stores.** A `database.egress` or `logs.egress` entry `{namespace: <release namespace>,
podSelector: {app: postgres}, port: 5432}` or `{..., podSelector: {app: rustfs}, port: 9000}` also opens
that store's ingress policy to the instance namespaces, on that port only (never the object store's
console). Another port for these selectors is refused.

`airflow.clusterCidrs` (the cluster's pod, service and node ranges) must hold at least one IPv4 range
when `airflow.egress.extraRanges` is set or when `database.egress` or `logs.egress` has a `{cidr, port}`
entry; those entries are checked against it. Set it also on a cluster whose pod or node addresses are
public: the public 443 rule leaves out private and reserved ranges by itself, and beyond those only
what is listed here.

- A destination is `{cidr, port}` or, for a service in the cluster, `{namespace, podSelector, port}`.
  Use the second form in the cluster, with the **pod's** port.
- Refused: ranges that overlap `airflow.clusterCidrs`, a metadata address, `0.0.0.0/0`, and IPv6 (every
  rule is IPv4, so IPv6 egress stays denied and IPv6-only clusters are not supported).
- DNS is allowed to `kube-system` pods labelled `k8s-app: kube-dns`. A cluster whose DNS is elsewhere
  (OpenShift, NodeLocal DNSCache) is not supported yet.
- The policies need a CNI that enforces NetworkPolicy.
- The looked-up API addresses are rewritten only by `helm upgrade`.
- Namespaces the chart creates carry `helm.sh/resource-policy: keep`; remove them by hand.

**Task pods.** RBAC lets the scheduler's account create, patch and delete pods in its namespace. The
admission policy `egret-airflow-task-pods` narrows that:

- A new pod has the shape of [`airflow-task-pod.yaml`](../airflow-task-pod.yaml): the instance's image
  and id, the account `airflow-worker` without a mounted token, one container (init containers run one
  after another), its three volumes, no Secret but `airflow-log-credential`, no priority class (but see below), node
  name, node selector, affinity, runtime class, other scheduler, finalizer, owner, added toleration, host
  access, privilege, probe or hook, no labels or annotations beyond Airflow's own, and at most 2 cpu
  and 4Gi per container. The policy itself asks what Pod Security `restricted` asks, so a namespace
  without that label is no weaker: a non-root user, all capabilities dropped, the runtime's default
  seccomp profile, no AppArmor or SELinux setting.
- A change or a delete only of pods labelled `egret/component=task`, and a change only of the labels
  and the annotation Airflow's executor writes.
- Egret writes the image and the instance id to the config map `egret-airflow-admission` of the
  namespace. Without it, or with a value that is not one image or one id, every such request of the
  scheduler is refused.

Anything in the cluster that adds to every pod (a mutating webhook that injects a sidecar, a label or
a volume, a namespace default node selector) gets task pods refused.
A default `PriorityClass` (`globalDefault: true`) does too: the symptom is every task failing with
`I7/priority: no priority class but the cluster's default one`. Set `airflow.defaultPriorityClass` to
that class's name (`kubectl get priorityclass`); the policy then accepts exactly that name.
Reading a log cannot be refused by an admission policy, so the scheduler's Role has no `pods/log`.
`test-airflow-admission-kind.sh` shows each rule on a kind cluster.

**Removing an instance namespace.** In this order:

1. Delete the instance in Egret.
2. Take the name out of `airflow.namespaces` and run `helm upgrade`. The engines stop admitting the
   namespace, and the scheduler's Role and the four accounts are removed.
3. Remove what Helm keeps there: the three network policies, the quota, the limit range, and the Role
   and RoleBinding of Egret's account.

   ```bash
   kubectl -n <namespace> delete networkpolicy/airflow-default-deny networkpolicy/airflow-egress \
     networkpolicy/airflow-api-ingress resourcequota/airflow limitrange/airflow \
     role/egret-airflow rolebinding/egret-airflow
   ```

**Switching Airflow off or uninstalling.** Delete every instance in Egret first. Then set
`airflow.enabled=false` or run `helm uninstall`, and afterwards run the command of step 3 in every
instance namespace. The same objects are kept there, and no upgrade updates the kept policies any more.

Until the kept objects are removed, putting the name back (same release name and release namespace)
makes Helm adopt them again.

## Upgrade notes

### Fewer pods may connect to the bundled object store and shared store

`egret-rustfs-ingress` admits the backend, the init and bucket Jobs, every pod of `engineNamespace`
and, with `workflow.containerRunner=kubernetes`, the task namespace. `egret-valkey-ingress` admits the
backend. `helm upgrade` applies them without restarting either store. An engine, notebook or tool of
yours outside these that reads the object store needs an entry in `deps.rustfs.networkPolicy.extraFrom`
(`sharedStore.networkPolicy.extraFrom` for the shared store), or switch the policy off with
`...networkPolicy.enabled=false`.

### The bundled database password

`deps.postgres.password` is now empty by default. The password is kept in the Secret `egret-secrets`
(`postgres-password`) and handed to Postgres and egret from there, not through the ConfigMap.
It may hold any characters: the chart keeps a percent-encoded copy (`postgres-password-url`) for
egret's connection URL.

- **Fresh install:** a random password is generated and kept over upgrades.
- **`helm upgrade` of a running release:** the password in use is kept (`egret` for a release made
  with the defaults), whether or not you set it. Postgres and the backend restart once.
- **`helm template`, client dry runs, Argo CD:** the cluster cannot be read, so the render stops
  until you set `deps.postgres.password`. For a release installed with the defaults, set `egret`.
- **`egret-secrets` is gone but the data volume is not:** the upgrade keeps the password of a release
  that still gets it in the Deployment `postgres` (`egret` for an old default release). Otherwise it
  stops until you set `deps.postgres.password` to the password the database was created with.

Postgres reads the password only when it creates the database. To change it later:

```bash
kubectl -n egret-system exec deploy/postgres -- psql -U egret -c "ALTER USER egret PASSWORD 'NEW'"
helm upgrade egret deploy/helm/egret -n egret-system --reset-then-reuse-values --set deps.postgres.password=NEW
kubectl -n egret-system rollout restart deploy/egret deploy/postgres
```

### Stop the backend before an upgrade

`backend.stopBeforeUpgrade=true` makes the backend Deployment `Recreate`: every old pod stops before
a new one starts, and the API is down in between. Use it for an upgrade whose notes say to stop the
old server first, instead of scaling by hand. With Helm 4 add `--server-side=false` to the upgrade:
server-side apply is refused by the API with `rollingUpdate ... Forbidden`.

```bash
helm upgrade egret deploy/helm/egret -n egret-system --reset-then-reuse-values --set backend.stopBeforeUpgrade=true
```

The value stays set when the next upgrade reuses the values, and the API is then down during that one
too: set it back to `false` with the next upgrade.

### Only egret connects to the bundled Postgres

The chart adds the NetworkPolicy `egret-postgres-ingress`: the backend and the init Job may connect
to the bundled database on 5432, other pods may not (on a CNI that enforces NetworkPolicy).
`helm upgrade` applies it to a running release without restarting the database. If something else of
yours reads this database (a report tool, a catalog that uses it as a source), list it in
`deps.postgres.networkPolicy.extraFrom` before you upgrade, or set
`deps.postgres.networkPolicy.enabled=false`. `kubectl exec` and `kubectl port-forward` are not affected.

### `deps.enabled=false` alone now fails at render

Before, `--set deps.enabled=false` rendered a config that pointed at services that no longer existed.
It now fails with a message naming the missing value. To run without the bundled dependencies, set
`postgresql.enabled=false` with `externalDatabase.host` and `externalDatabase.existingSecret`, and
`rustfs.enabled=false` with `externalS3.endpoint`, `externalS3.bucket` and `externalS3.existingSecret`
(see "External Postgres and S3" above). Either dependency can be switched on its own.

### The Ranger surface moved to `/ranger` and requires a credential

With `ranger.enabled=true`, engine plugins poll egret at `<egret>/ranger` (the root `/service`
prefix is gone, with no alias), and `ranger.authMode` (rendered as `EGRET_RANGER__AUTH_MODE`)
defaults to `required`: every plugin must present its engine's own HTTP Basic credential, or it
gets 401. Provisioned engines get their credential on their next apply, which rolls their pods;
apply each bound engine once (save its settings, or call
`POST /api/control-plane/engines/{id}/rotate-ranger-credential`). `just deploy-kind-governance` no longer
sets `ranger.authMode=anonymous`. Set `--set ranger.authMode=anonymous` only for a throwaway
cluster: anyone who can reach the URL can then download every profile's policies. With
`ingress.enabled=true` the ingress routes `/ranger` to the backend, so an engine outside the
cluster can use `https://<ingress host>/ranger`. Trino engines from before this release printed
their Ranger password in their pod logs; rotate each bound Trino engine's credential once (the
rotation also renders the fixed `log.properties`). Details,
external engines and troubleshooting: [`docs/en/guides/ranger-surface.md`](../../../docs/en/guides/ranger-surface.md).

### The bundled object store is RustFS (was MinIO)

MinIO withdrew its public images, so the bundled S3 server is now RustFS. Everything that named
MinIO was renamed with it:

| Before | Now |
|---|---|
| Service / Deployment `minio` (`http://minio:9000`) | `rustfs` (`http://rustfs:9000`) |
| values `deps.minio.*` | `deps.rustfs.*` |
| `deps.minio.mcImage` | `deps.rustfs.clientImage` (a shell plus the `aws` CLI; creates the bucket once) |
| PersistentVolumeClaim `minio-data` | `rustfs-data` |

**Upgrading an existing dev release starts with an empty bucket.** RustFS cannot read MinIO's
on-disk format, so it gets a new volume. Whatever the old MinIO held (Iceberg data files, query
results, workflow files, Data Apps sources) is not carried over, and the catalog rows in Postgres
that point at those objects are left dangling. Reinstall, or reseed, rather than upgrade in place.

**Engines provisioned before the upgrade keep `http://minio…:9000` in their rendered catalog
properties and storage connections**, and that name no longer resolves. Re-create the storage
connection with the new endpoint and re-apply the catalogs, or re-provision the engines.

Helm leaves the old `minio-data` claim in place (it does not delete PVCs it no longer renders);
delete it by hand when you no longer need it.

### StarRocks FE metadata is persistent for engines created from this release on

Before this release egret rendered no `storageVolumes` entry for the StarRocks FE's metadata
directory, so the kube-starrocks operator applied its own default — `fe-meta: {emptyDir: {}}`.
Metadata therefore lived and died with the pod. This release renders a PersistentVolumeClaim at
`/opt/starrocks/fe/meta` for every StarRocks engine **created after the upgrade**.

**New engines get it automatically and need nothing from you** (measured:
`docs/en/plans/2026-09-26-fe-meta-live-result.md` §4-§6 — a bound PVC, and a catalog, a user, its
grant and the root password all surviving `kubectl delete pod` on the FE).

**Existing engines are left exactly as they are: upgrading changes nothing for them.** They keep the
operator's `emptyDir`, so their FE metadata is no safer than before — and their clusters keep
reconciling, which is the point. egret decides this from a marker (`starrocksConfig.feMetaPersistent`)
stamped into the stored spec at create time, so it is only ever set on engines created after this
release; a later `PUT /engines/{id}` preserves whatever is stored and never adds it.

**Why it is not applied to existing engines** (measured, §7 of the same document; this is a
constraint, not caution). A `storageSize` entry becomes a StatefulSet `spec.volumeClaimTemplates`
entry, and `volumeClaimTemplates` is **immutable** on a StatefulSet that already exists. When egret
rendered it unconditionally, the `StarRocksCluster` updated correctly and then every operator
reconcile was rejected by the API server —

```text
ERROR StarRocksClusterReconciler.feController deploy statefulset failed
  error: failed to apply merge patch: StatefulSet.apps "<engine>-fe" is invalid:
    spec: Forbidden: updates to statefulset spec for fields other than 'replicas', 'ordinals',
    'template', 'updateStrategy', 'revisionHistoryLimit', 'persistentVolumeClaimRetentionPolicy'
    and 'minReadySeconds' are forbidden
```

— forever. The FE kept its `emptyDir` (so it gained nothing), and the `StarRocksCluster` sat at
`phase=failed`, which means **no other change to that engine reconciled either** — not an image
bump, not a rescale, not a Ranger rebind. That outcome is strictly worse than leaving the engine
alone, which is why the marker exists.

**Migrating an existing engine is a deliberate operator action, never a side effect of upgrading.**
Nothing below happens on its own, and none of it is required. Recreating the FE StatefulSet is what
lets the operator build it with a claim template; it replaces the FE pod, and that is the moment the
old `emptyDir` — and with it that FE's metadata — is destroyed. Read the loss list below first.
There is also no egret-side way to set the marker on an existing engine today, so an engine migrated
this way renders no claim template until it is recreated through egret; if the metadata matters, the
supported route is to create a NEW engine and repoint at it.

```bash
kubectl -n egret-engines delete statefulset <engine>-fe --cascade=orphan   # keeps the FE pod alive
kubectl -n egret-engines delete pod <engine>-fe-0                          # FE metadata is destroyed here
```

**What that loses** — observed on PR #597's live gate when a pod replacement wiped an `emptyDir`
(`first start fe with meta not exist` in `fe.log`):

- **every catalog on that engine** — `SHOW CATALOGS` came back with `default_catalog` alone,
  including the `egret-warehouse` Iceberg catalog egret wires up at create time;
- **every StarRocks-side user, role and grant** — the `analyst` user was simply gone;
- **anything created directly on the FE** — databases, views, materialized views. Table DATA in the
  object store is untouched; what is lost is the FE's record of it.

**The `root` password is a special case, and the honest answer is "sometimes".** The claim that it is
simply lost is wrong: an engine update through egret (`PUT /engines/{id}`) deletes and re-applies the
`initpwd` Job whenever a root password is on record, and on 2026-09-26 that Job re-ran within
seconds and restored the password (§7.4 of the live-result document). It did **not** reproduce on
2026-09-27: a PUT on the same engine templated no `initpwd` Job at all and `root` came back with no
password (§10). So treat a restored root password as likely on the egret path and not guaranteed, and
check `SHOW ALL AUTHENTICATION` after any FE roll. A bare `kubectl delete pod` never restores it —
that path does not go through egret at all.

**What recovers the rest, and what does not:**

| lost | recovered by |
|---|---|
| catalogs | `POST /api/control-plane/catalogs/{id}/reapply` per registry catalog (needs `catalog_registry:update`), which re-applies the stored configuration to every attached engine |
| StarRocks users, roles, grants | **nothing automatic — recreate them by hand.** egret does not keep a copy of StarRocks-side principals to replay |
| databases / views created directly on the FE | **nothing — recreate them.** Only the object-store data survives |

**Before migrating an engine by hand:** write down its StarRocks-side users, roles and grants
(`SHOW GRANTS`), expect to re-run `reapply` for its catalogs afterwards, and if its FE state matters
and cannot be rebuilt, snapshot `/opt/starrocks/fe/meta` out of the running pod first
(`kubectl cp`). None of this is needed to upgrade egret.

Per-engine knobs, both optional, **CREATE-ONLY**, and only meaningful for an engine created after
this release:

| field | default | meaning |
|---|---|---|
| `feMetaStorageClass` | absent ⇒ the cluster's **default** StorageClass (`standard` on kind) | StorageClass backing the claim |
| `feMetaStorageSize` | `20Gi` | claim size; FE metadata is small, so this is generous |

`PUT /engines/{id}` **refuses** both fields — it does not accept and ignore them. They render inside
the FE StatefulSet's `spec.volumeClaimTemplates`, which Kubernetes makes immutable once the
StatefulSet exists, so on exactly the engines they are meaningful for they are also **destructive**:
changing either would not resize anything, it would park that engine's `StarRocksCluster` at
`phase=failed` with nothing reconciling again. Pick the class and size when you create the engine.
There is no bypass flag; resizing a running engine means recreating its FE StatefulSet by hand, which
destroys that FE's metadata (see above), or creating a new engine.

Two values are refused at CREATE time as well, because the operator reads them as "render no claim"
and would silently leave you on ephemeral storage: `feMetaStorageClass: emptyDir` or `hostPath` (they
are special to the operator, not StorageClass names) and any zero `feMetaStorageSize`. A
`feMetaStorageSize` that is not a positive binary quantity (`20Gi`, `1.5Ti`, `512Mi` — `Mi/Gi/Ti/Ei/Pi`
only) is a 400 at create rather than a CR rejection minutes later.

### Logs still do not survive a pod replacement

Only the FE metadata volume was made persistent. `fe-log` (`/opt/starrocks/fe/log`) and `cn-log`
(`/opt/starrocks/cn/log`) stay on `emptyDir` **by design**, and the CN's shared-data block cache has
no volume at all (it is rebuilt from the object store). The consequence is deliberate and worth
knowing: **a replaced pod starts with empty logs, and the previous pod's `fe.log` / `fe.audit.log`
are gone.** Read them with `kubectl logs` while the pod lives, or ship them off the pod, if you need
them after a restart. Governed-access audit does not depend on this: that is Ranger's, written by
the plugin.

## Teardown

```bash
just kind-undeploy   # uninstall the egret release only (keeps cluster + operators)
just k8s-down        # delete the whole kind cluster
```

## Single sign-on

OIDC / Keycloak login is available now as an opt-in feature, off by default: set
`oidc.enabled=true` (and `oidc.devRealm=true` for the bundled development realm; see
[Access](#access)). With `oidc.enabled=false` the chart ships local-admin auth only.

## Troubleshooting

- **`http://localhost:30080` refused / SPA unreachable.** kind `extraPortMappings`
  (the `30080` host map in `deploy/k8s/kind.yaml`) only take effect when the
  cluster is **created**. On a cluster that predates that mapping, either recreate
  it (`just k8s-down && just k8s-up`) or port-forward the frontend instead:
  `kubectl port-forward -n egret-system svc/egret-frontend 8090:80` → browse
  `http://localhost:8090`.
- **"Invalid email or password" on a fresh install.** The `egret-init` post-install
  hook Job bootstraps the admin; if it hasn't finished, wait for it
  (`kubectl get job -n egret-system egret-init -w`) or run it manually:
  `kubectl exec -n egret-system deploy/egret -- egret init`.
- **Backend restarts once on first boot.** Expected — it races Postgres becoming
  ready, times out once, then reconnects (`restartPolicy: Always`).
