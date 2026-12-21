# R3 Production-ready — design

- Date: 2026-12-21 · Author: Egret Lead · Status: draft for PO review
- Roadmap row: `docs/en/plans/2026-12-11-product-roadmap.md` §3, "R3 Production-ready". It runs in parallel with R2.
- Plan: `docs/en/plans/2026-12-21-r3-production-ready.md`

## 1. Goal and exit bar

An operator can install Egret on their own Kubernetes cluster for production from the docs alone. The install is highly available where it can be, observable, hardened by default, and can be backed up, restored and upgraded safely.

**Exit bar (from the roadmap):** a documented production install is verified end to end. Concretely, all of these must hold:

1. `helm install` with `deploy/helm/egret/values-production.yaml` and external Postgres/S3 brings up 2 backend replicas, a PDB, a ServiceMonitor and the shared store. All pods pass their probes.
2. Rolling one backend pod (`kubectl delete pod`) keeps `/readyz` answering through the Service.
3. A backup taken per `platform/deploy-operate/backup-restore.md` restores into a clean namespace, and the restore checks on that page pass.
4. An upgrade from the previous chart version to the new one, per `upgrade.md`, keeps data and passes `/readyz`.
5. The chart with production values refuses to render while a dev default is still set (admin password, secret key, metrics token empty while a ServiceMonitor is on).
6. CI on main has no rerun-to-green job for 14 days, counted from the automation's rerun log.

## 2. Current state (verified 2026-12-21 against platform `origin/main` @ `52bb67bb5` and docs `origin/main` @ `6222acd`)

- **Helm** (`deploy/helm/egret/templates/`):
  - There is no PodDisruptionBudget, no ServiceMonitor, and no nodeSelector, tolerations, affinity or topologySpread knobs.
  - `backend.replicas: 1`. With more than 1 replica, the backend refuses to start without `sharedStore`, as designed (`values.yaml:20-28`, `serving::choose_store`).
  - External Postgres/S3 values exist since platform #1264 (KI-150).
- **Metrics:** `/metrics` is guarded by a bearer token (KI-147, `values.yaml` `metrics.token`). When the token is empty, `/metrics` answers 404.
- **Dev defaults in values:**
  - `admin.password: Admin12345!`.
  - The secret key comes from `.env.example`'s public dev default.
  - Nothing refuses these values in a production install.
- **Docs:**
  - `platform/deploy-operate/backup-restore.md` (134 lines) covers the database only.
  - `upgrade.md` (742 lines) is mostly per-release notes. The generic procedure is short and has no pre-flight checklist.
  - `kubernetes.md` documents the values but has no "production" section.
  - `security-hardening.md` exists.
- **Audit:** KI-401 (S3) is open. Changes that still record no audit entry: external engine registration, catalog attach/detach, the other engine settings routes, user update/disable, a failed `smtp:test`, and the `update_trino_engine` lookup error. The `REMATERIALIZE_FAILED` string prefix is a fragile marker.
- **Storage:** downloading raw object bytes is gated on `storage:read`. The task is KI-425: a separate `storage:download` permission, so that browse and download can be granted apart.
- **CI:** flaky DB tests (for example `table_hook_db`) are rerun by the automation, up to 2 times.

## 3. Scope

| # | Area | In scope | Owner class |
|---|---|---|---|
| A | Helm production knobs | PDB (backend, frontend, renderer), ServiceMonitor, `nodeSelector`/`tolerations`/`affinity`/`topologySpreadConstraints` per component, `values-production.yaml` example. Default render unchanged. | DS |
| B | Production guards | Chart `fail` when `production: true` and a dev default is present; the backend already refuses replicas>1 without the shared store | DS |
| C | Audit completeness | KI-401 gaps; typed post-commit failure marker instead of the string prefix | Sonnet (security) |
| D | Storage permission | KI-425 `storage:download` | DS |
| E | Backup/restore + upgrade docs | Extend the **existing** pages: object store, secrets, shared store and engine state in backup; a pre-flight checklist, generic order and rollback in upgrade; a production section in `kubernetes.md` | Sonnet (docs, claims cited to code) |
| F | CI flakes | List every rerun from the automation log and fix each root cause (no retries added) | Sonnet (CI) |
| G | End-to-end verification | QA runs exit-bar checks 1–5 on kind with production values | QA, **only after the user allows a kind stack** |

**Out of scope:**
- Multi-region.
- Postgres HA inside the chart. Production uses an external, managed Postgres, and the docs say so.
- Autoscaling (HPA). Its knobs only, later.
- Backup tooling written by us. We document `pg_dump` and object-store tools; we do not ship a backup controller.

## 4. Design decisions

1. **Default render stays byte-identical.** Every new knob is off or empty by default. A render test compares the default `helm template` output against a golden file, and the diff must be 0. This protects existing installs.
2. **`values-production.yaml` is an overlay, not a fork.** It sets the following, and the docs use it as the reference install:
   - `production: true`;
   - `replicas: 2`;
   - PDB `minAvailable: 1`;
   - `sharedStore.enabled: true`;
   - `deps.enabled: false` with external DB/S3 placeholders;
   - `metrics.serviceMonitor.enabled: true`.
3. **Guards in the chart, not in docs alone.** When `production: true`, the template `fail`s with an actionable message if any of these hold:
   - the admin password equals the shipped default;
   - the secret key is empty or equals the public dev default;
   - the ServiceMonitor is on while `metrics.token` is empty;
   - `deps.enabled` is true.
4. **ServiceMonitor scrape auth** uses a Secret key reference to the existing `egret-secrets` metrics token. The token is never inlined.
5. **Audit marker:** replace the `REMATERIALIZE_FAILED` string prefix with a typed enum or field on the audit outcome. Existing rows stay readable (read path accepts both). No migration if the field lives in the JSON detail.
6. **`storage:download`** is a new permission in `egret-core::rbac` and `egret-perm-ir`:
   - Admin and owner roles get it by default.
   - Roles that had `storage:read` keep download through a one-time grant in the migration, so nothing breaks on upgrade. The upgrade note documents this.
   - OpenAPI 403 text is updated.
7. **No new HTTP API** except the KI-425 permission name in 403 descriptions. The `openapi.json` contract delta is limited to the description strings, and it is locked in plan task 4 before Frontend starts.

## 5. Risks

- **Guards break existing users:** they apply only when `production: true`, which is new, so nobody has it set today.
- **The migration in D** grants a permission. It needs Sonnet review and a QA rollback test.
- **Docs claims drift from the code:** every claim in E cites `file:line` on the commit it was written against; QA checks a sample of them.
- **Kind stack load on the dev machine:** G runs only with the user's go-ahead, with RAM ≥ 12G free and no other stack running.

## 6. Docs impact

`egret-data/docs` Platform section:
- `deploy-operate/kubernetes.md` gets a Production section.
- `backup-restore.md` and `upgrade.md` are extended.
- `security-hardening.md` links the chart guards.
- `control-plane/audit-log.md` lists the newly audited changes.
- The permissions reference gains `storage:download`.
- `known-issues.md` moves KI-401 and KI-425 to resolved.
- Screenshots: Storage Browser (download disabled without the permission).
