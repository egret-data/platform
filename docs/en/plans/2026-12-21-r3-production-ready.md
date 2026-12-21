# R3 Production-ready — implementation plan

> **For agentic workers:** execute task by task, following superpowers `subagent-driven-development`: each task goes to one bot, then QA reviews it before the next task on the same branch.
>
> Every task:
> - follows `test-driven-development`: write a failing test, watch it fail, then implement;
> - runs at least 2 of the bot's own mutations;
> - follows `verification-before-completion`: paste the real command output.
>
> Bots do not push or open PRs; the Lead does.

- Spec: `docs/en/specs/2026-12-21-r3-production-ready-design.md`
- Goal: the spec's exit bar, §1 items 1–6.
- Architecture: the Helm chart gets additive knobs plus production guards. Audit and permission fixes stay inside the existing crates. Docs extend the existing deploy-operate pages.
- Tech: Helm 3 templates plus a bash render test, Rust (`egret-controlplane`, `egret-core`, `egret-perm-ir`, `egret-audit`), React/TS (Storage Browser), Docusaurus docs.
- Resource rules for every task:
  - cargo only under `flock /tmp/egret-rust-build.lock systemd-run --user --scope -p MemoryMax=10G …`;
  - vitest/tsc under `MemoryMax=8G`;
  - no docker stacks; wait while available RAM is under 12G.

## Task map

| Task | Branch (platform / docs) | Owner | Depends on | Status 2026-12-21 |
|---|---|---|---|---|
| 1 Helm production knobs | `feat/r3-helm-prod` / `docs/r3-helm-prod` | Egret Backend DS 2 | — | in progress |
| 2 Production guards + `values-production.yaml` | `feat/r3-helm-prod` (same branch, after 1) | Egret Backend DS 2 | 1 | todo |
| 3 KI-401 audit gaps + typed marker | `feat/audit-ki-401-gaps` / `docs/audit-ki-401-gaps` | Egret Backend (Sonnet) | — | in progress |
| 4 KI-425 `storage:download` | `feat/r3-ki-425-storage-download` | Egret Backend DS | contract locked (4.1) | in progress |
| 5 Backup/restore + upgrade docs | docs `docs/r3-backup-upgrade` | Egret Frontend (Sonnet) | — (cites 1–2 when they land) | in progress |
| 6 CI flake inventory + fixes | `fix/r3-ci-flakes` | Sonnet backend (free one) | — | todo |
| 7 End-to-end production verification | — (report in `docs/en/reviews/`) | Egret QA | 1, 2, 4, 5; **user's go-ahead for kind** | blocked |

---

### Task 1: Helm production knobs (PDB, ServiceMonitor, scheduling)

**Files**
- Create:
  - `deploy/helm/egret/templates/pdb.yaml`
  - `deploy/helm/egret/templates/servicemonitor.yaml`
  - `deploy/helm/test-prod-knobs-render.sh`
  - `deploy/helm/egret/tests/golden-default.yaml`, the default render
- Modify:
  - `deploy/helm/egret/values.yaml`
  - the `backend-`, `frontend-` and `renderer-deployment.yaml` templates
  - `_helpers.tpl`
  - `.github/workflows/images.yml`, the chart lint job
- Docs: `platform/deploy-operate/kubernetes.md` §Values

**Steps**
- [ ] 1.1 Generate the golden default render (`helm template egret deploy/helm/egret > tests/golden-default.yaml`). Write `test-prod-knobs-render.sh`: assert 1 = the default render equals the golden, with diff 0. Run it; it passes, because this is the baseline.
- [ ] 1.2 Add failing assertions to the script:
  - with `--set backend.pdb.enabled=true`, a `PodDisruptionBudget` named `egret-backend` with `minAvailable: 1` renders;
  - with `metrics.serviceMonitor.enabled=true`, a `ServiceMonitor` renders, and its `authorization.credentials` references secret `egret-secrets` key `metrics-token`, with no literal token;
  - with `backend.nodeSelector`, `tolerations`, `affinity` or `topologySpreadConstraints` set, each appears in the backend pod spec;
  - the same for frontend and renderer.

  Run the script; it must fail. Paste the output.
- [ ] 1.3 Implement the values (all default empty or false) and templates so that 1.2 passes and assert 1 still passes.
- [ ] 1.4 Negative tests:
  - the PDB is not rendered when `replicas: 1` and `pdb.enabled` is unset;
  - the ServiceMonitor is not rendered when the CRD API `monitoring.coreos.com/v1` is absent, unless `metrics.serviceMonitor.force=true`;
  - `helm lint` is clean.
- [ ] 1.5 Mutations, at least 2: remove the secret reference, then flip a default to `true`. The script must catch each. Paste the output.
- [ ] 1.6 Wire the script into `images.yml` next to `helm lint`.
- [ ] 1.7 Docs: add the new values to `kubernetes.md` with a short example. Commit with message `feat(helm): PDB, ServiceMonitor and scheduling knobs for production`.

### Task 2: Production guards and `values-production.yaml`

**Files**
- Create:
  - `deploy/helm/egret/values-production.yaml`
  - `deploy/helm/egret/templates/_guards.tpl`
- Modify:
  - `templates/configmap-env.yaml` or `secret.yaml`, to include the guard
  - `test-prod-knobs-render.sh`
- Docs:
  - `kubernetes.md`, a new "Production install" section
  - `security-hardening.md`, linked from it

**Steps**
- [ ] 2.1 Failing assertions: `helm template -f values-production.yaml` without overrides must exit non-zero, and the message names each unmet item:
  - `admin.password` is still the default;
  - the secret key is empty or equals the dev default;
  - `deps.enabled=true`;
  - the ServiceMonitor is on while `metrics.token` is empty.

  With placeholders filled through `--set`, the render succeeds and contains 2 backend replicas, a PDB, a ServiceMonitor, the Valkey/shared store env and the external DB URL. Run it; it must fail.
- [ ] 2.2 Implement `_guards.tpl` (`fail` only when `.Values.production` is true) and write `values-production.yaml`. The default render must still be byte-identical (assert 1).
- [ ] 2.3 Negative tests:
  - `production: false` with dev defaults still renders, because dev is unchanged;
  - each guard individually trips with its own message (one case per guard).
- [ ] 2.4 Mutations, at least 2: drop one guard, and invert the `production` check.
- [ ] 2.5 Docs:
  - a "Production install" section in `kubernetes.md`: prerequisites (external Postgres, S3, Redis/Valkey or the in-chart one, Prometheus Operator optional), `helm install -f values-production.yaml --set …`, and what each guard means;
  - link it from `security-hardening.md`.

  Commit with message `feat(helm): production values and guards that refuse dev defaults`.

### Task 3: KI-401 audit gaps and a typed post-commit marker

**Files**
- Modify (find exact paths with codegraph):
  - the handlers for external engine registration, catalog attach/detach and engine settings routes, in `crates/egret-controlplane/src/` (the engines and catalogs modules);
  - user update/disable and `smtp:test`;
  - `update_trino_engine`;
  - the `REMATERIALIZE_FAILED` producer and reader.
- Tests: `crates/egret-controlplane/tests/` audit tests, following the KI-134 pattern.
- Docs:
  - `platform/control-plane/audit-log.md#audited-changes`;
  - `known-issues.md`, moving KI-401 to resolved.

**Steps**
- [ ] 3.1 For each gap, write one failing DB test: perform the change through the HTTP router, then assert one mutation row exists with action, actor, target and outcome. A failed `smtp:test` records outcome `failure`. Run them; all must fail. Paste the output.
- [ ] 3.2 Implement audit writes in the same transaction as the change, or after commit where the change is external, following the KI-134 helper.
- [ ] 3.3 `update_trino_engine`: when the engine lookup errors, the request records a failure row instead of returning early with `?` and recording nothing. Write the test first.
- [ ] 3.4 Typed marker:
  - Replace the `REMATERIALIZE_FAILED` prefix with a typed field in the audit detail. The read path accepts the old prefix for existing rows.
  - Test: an old-format row and a new-format row both read back as the failure.
  - No SQL migration unless it is unavoidable; if one is needed, stop and report to the Lead first.
- [ ] 3.5 Negative tests: a denied request (403) records no mutation row, or records a denial if KI-134 does that, kept consistent with it.
- [ ] 3.6 Mutations, at least 2: remove one audit call, and swap the outcome.
- [ ] 3.7 Docs as listed under Files. Commit with message `fix(audit): record the remaining control-plane changes (KI-401)`.

### Task 4: KI-425 `storage:download`

**Contract (4.1, locked before the frontend part):** `openapi.json` changes only the 403 description of the object download route, from "Missing storage:read permission…" to "Missing storage:download permission…". No new route and no schema change.

**Files**
- `crates/egret-core/src/rbac.rs`
- `crates/egret-perm-ir/src/egret_object.rs`
- `crates/egret-controlplane/src/storage.rs` and `storage_scope.rs`
- migration `0303` (backfill)
- tests `storage_browse_scope.rs` and `storage_table_data.rs`
- `frontend/src/routes/control-plane/StorageBrowser.tsx` and its test
- `openapi.json` and `generated.digest.json`
- Docs:
  - the permissions reference;
  - Storage Browser page with a screenshot;
  - `upgrade.md` version note: existing roles with `storage:read` are backfilled.

**Steps**
- [ ] 4.1 Lock the contract above. Regenerate `openapi.json`; the diff must touch only the description string.
- [ ] 4.2 Failing tests:
  - a role with `storage:read` and no `storage:download` can list objects (200) but gets 403 on download;
  - with both, download returns 200;
  - after migration 0303, an existing custom role with `storage:read` holds `storage:download`;
  - `data_steward` holds it;
  - `platform_admin` bypasses.
- [ ] 4.3 Implement.
- [ ] 4.4 Frontend: the Download button is disabled, with a tooltip, without `storage:download`. Write the vitest test first.
- [ ] 4.5 Negative tests: a non-admin downloading a protected prefix still gets 403 even with `storage:download`, because the scope rule is unchanged.
- [ ] 4.6 Mutations, at least 2: check `storage:read` instead of `storage:download`, and drop the backfill.
- [ ] 4.7 Docs and screenshot. Commit with message `feat(storage): split storage:download from storage:read (KI-425)`.

### Task 5: Backup/restore and upgrade docs

The two pages **already exist**. Extend them; do not create new ones.

**Files (docs repo)**
- `platform/deploy-operate/backup-restore.md`
- `platform/deploy-operate/upgrade.md`
- `kubernetes.md`, links only

**Steps**
- [ ] 5.1 Inventory, written into the PR description: every stateful component in the chart and compose, and where each holds state:
  - Postgres;
  - the object-store bucket;
  - the `egret-secrets` keys (secret key, dbt CA, metrics token);
  - Valkey, which is a cache: confirm it needs no backup;
  - engine namespaces and their PVCs (StarRocks FE metadata);
  - Keycloak, when bundled.

  Cite `file:line` on platform `origin/main` for each.
- [ ] 5.2 `backup-restore.md`:
  - add "Back up the object store" (bucket sync with `aws s3 sync` or `rclone`, in consistency order with the DB dump);
  - add "Back up secrets" (the secret key is required to decrypt stored credentials; cite the code);
  - add engine metadata;
  - extend the disaster-recovery checklist and "Checking a restore" accordingly.

  Every claim is cited.
- [ ] 5.3 `upgrade.md`:
  - a generic "Before you upgrade" pre-flight checklist: back up per 5.2, read the version notes, check the chart diff with `helm diff`, check that migrations are forward-only (cite the migration runner);
  - the generic Helm order: init job and migrations, then the rolling backend;
  - extend "Rolling back" with what can and cannot be rolled back after a migration.

  Keep the per-release notes untouched.
- [ ] 5.4 Verification: `npm run build` in docs passes, with no broken links. List each claim with its cited line, and re-open 5 of them to confirm.
- [ ] 5.5 Commit with message `docs(platform): back up the object store and secrets; upgrade pre-flight and rollback`.

### Task 6: CI flake inventory and root-cause fixes

**Steps**
- [ ] 6.1 Inventory: from the last 30 days of runs on main and PRs, list every job that went green only after a rerun:
  ```
  gh run list --json conclusion,attempt,...
  gh run view --attempt
  ```
  Write it to `docs/en/reviews/2026-12-2x-ci-flakes.md`: test name, failure message, count.
- [ ] 6.2 For each flake, first reproduce it locally in a loop (`cargo nextest run -E 'test(name)' --retries 0` × N, under the resource rules), and record the fail rate before the fix.
- [ ] 6.3 Fix the root cause (shared state, ordering, timing, port). Never add retries or sleeps. After the fix, run the same loop ≥ 50 times with 0 failures and paste the output.
- [ ] 6.4 One commit per flake: `fix(test): <name> no longer depends on <cause>`.

### Task 7: End-to-end production verification (QA)

**Blocked:** this task needs a kind cluster. The user stopped the demo stack, so the Lead asks the user before starting.

**Steps**
- [ ] 7.1 On kind, with external Postgres/S3 simulated by separately installed charts, run `helm install -f values-production.yaml` and check spec exit-bar items 1–5 one by one. Record commands and output in `docs/en/reviews/2026-12-xx-r3-e2e.md`.
- [ ] 7.2 Each failure becomes a known-issue row or a fix task in this plan.
- [ ] 7.3 Tear down the cluster and confirm the freed RAM and disk.

---

## Kế hoạch dọn dẹp

- **After each task merges:**
  - remove its worktree with `git worktree remove wt/<name>`;
  - delete the local branch; the remote branch is deleted by `--delete-branch`;
  - run `cargo clean -p <crate>` only if the target dir exceeds the disk floor.
  - Bots report `df -h /` in their "Đã dọn" line.
- **Task 1/2 artefacts:** the golden file stays in git, since it is the test. No rendered output goes outside `tests/`.
- **Task 6:** delete local loop logs from the scratchpad, never from git.
- **Task 7:** `kind delete cluster`, prune its images (`docker image prune` for kind node images only), and check `free -g` and `df -h /`.
- **Stale worktrees under `wt/`** from merged R2 batches: the Lead removes each one whose branch is merged into `origin/main` (`git branch --merged origin/main`), at the end of each R3 task review.
