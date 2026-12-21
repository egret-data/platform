# R2 area 2 & Install/ops S2 triage — Workflows/pipelines; Install, configuration, security and operations

- Date: 2026-12-20 · Author: Egret Backend DS 2 · Mode: read-only analysis (no code changes, no cargo, no build, no stack)
- KI source: egret-data/docs `docs/r2-batch-1219` @ `9b8e882` (read from `docs/wt/batch-1219`; `platform/known-issues.md`, `platform/known-limitations.md`).
- Code: platform `feat/r2-batch-1219` @ `f769233aa` (read-only worktree `wt/triage-area2`, created at `f769233aa` and removed after use). `origin/feat/r2-batch-1219` is the same SHA.
- Prior inputs: `docs/en/plans/2026-12-16-r2-polish-plan.md`; `docs/en/reviews/2026-12-19-r2-workflows-triage.md` on branch `docs/r2-workflows-triage` @ `8749c31ec`; the 2026-12-20 Area 3&5 triage for format.

## Counts

Open rows in scope: **7** — 3 in Workflows (1 S2, 2 S3) and 4 Install/ops S2.

- **Area 2 Workflows** (`known-issues.md:54-56`): **KI-114** (S2, `checks` still warn-only), **KI-368** (S3, narrowed in platform #1263), **KI-370** (S3, host renderer).
- **Install/ops S2** (`known-issues.md:68,69,72,77`): **KI-137** (quick-start bucket), **KI-138** (quick-start sample Trino), **KI-150** (Helm external Postgres/S3), **KI-360** (StarRocks intra-namespace ports).
- Install/ops S3 rows (KI-139, KI-143, KI-151, KI-155, plus misfiled Explore rows KI-232/KI-258) are out of this brief; the plan's default is to defer S3 rows to R3. Notes in "Notes for the Lead".

| Class | Rows | n |
|---|---|---|
| Still reproducible — needs code | KI-114, KI-150 | 2 |
| Still reproducible — narrowed, remainder needs code | KI-137 | 1 |
| Already fixed on main/batch — docs row stale | KI-138 | 1 |
| Should become a Known limitation (docs only) | KI-368, KI-370, KI-360 | 3 |

Size = remaining work estimate in S/M/L. Risk = implementation/regression risk of the remaining work: L low, M medium, H high.

## Classification

| KI | Sev | Docs @ `docs/r2-batch-1219` | Verdict | Layer | Size | Risk | Batch |
|---|---|---|---|---|---|---|---|
| KI-114 | S2 | open, partly fixed (`known-issues.md:54`) | needs-code (remainder: `checks` evaluator; `quotas` already on known-limitations) | Backend | L | M | B3 |
| KI-368 | S3 | open, narrowed in #1263 (`known-issues.md:55`) | limitation (residual structural; move to known-limitations) | Docs only | XS | L | B0 |
| KI-370 | S3 | open (`known-issues.md:56`) | limitation (raw passthrough is a later package; move to known-limitations) | Docs only | XS | L | B0 |
| KI-137 | S2 | open (`known-issues.md:68`) | narrow (demo stack + Helm create the bucket; dev compose and the generic 500 remain) | Deploy (+ optional Backend error hint) | S | L | B1 |
| KI-138 | S2 | open (`known-issues.md:69`) | resolved-already (docs row stale; demo stack has sample Trino) | Docs move only | XS | L | B0 |
| KI-150 | S2 | open (`known-issues.md:72`) | needs-code | Deploy (Helm) | M | M | B2 |
| KI-360 | S2 | open, accepted residual (`known-issues.md:77`) | limitation (accepted risk; move to known-limitations) | Docs only | XS | L | B0 |

## Still reproducible — evidence

### KI-114 — `checks` evaluator (S2, backend, L, risk M)

- **`checks` is still accepted with a warning only.** `crates/egret-workflow/src/spec/validate.rs:179-192` `NOT_YET_ENFORCED` still lists `checks` ("roadmap package #16 lifts it"); `emit_not_yet_enforced` (`:3030-3051`) emits warning code `not_yet_enforced` when a flow declares it (`:3031`). `quotas` is already on `platform/known-limitations.md` (KI-114 row); `sla` and `concurrency` are enforced per the row. So the remainder is `checks` alone.
- **The model is a data shape only; nothing evaluates it.** `crates/egret-workflow/src/models/flow.rs:315-371` defines `Check` (`when`, `message`, `style`, `behavior: BlockExecution | FailExecution | CreateExecution`) with the comment "Nothing evaluates a `Check`, which is still the whole claim" (`:315-321`). Grepping `crates/egret-workflow/src/{worker,scheduler,executor}/` finds no `checks` evaluation.
- **Pipelines does not use flow `checks`.** `crates/egret-dbt/src/pipeline_spec.rs` has its own spec checks; no flow `checks:` field. Prior triage (2026-12-19) flagged that `checks` may be deferred; choice is Lead/PO's: implement the evaluator or move the residual to known-limitations.
- **If implemented:** evaluate flow-level `checks` at execution start on the shared start path (API/schedule/webhook/flow-trigger/subflow) using the expression renderer; honor `behavior`; remove `checks` from `NOT_YET_ENFORCED`; update `docs/.../platform/workflows/runtime.md:97` (currently says `sla:`, `checks:` and `quotas:` are accepted and not enforced). Tests around start paths and validation. No OpenAPI schema change expected (only the `not_yet_enforced` warning for `checks` disappears); no migration. Owner mark: **needs-Sonnet** (new evaluator semantics across start paths).

### KI-137 — quick-start object-store bucket, remainder (S2, deploy, S, risk L)

- **Already fixed paths (verified on `feat/r2-batch-1219`):** demo stack creates the `warehouse` bucket through one-shot `rustfs-init` (`deploy/docker-compose.demo.yml:33-51`, backend waits at `:110`; added in #704 `33e2cf312`, 2026-10-20, on main and in the batch). Helm chart creates it in `deploy/helm/egret/templates/deps-rustfs-bucket-job.yaml:1-22` (bucket value `deploy/helm/egret/values.yaml:359`). The Quick start page now documents the manual step: "The bucket does not exist yet: nothing creates it" (`platform/get-started/quick-start.md:54-60`), and `local.md` says "(create it yourself)".
- **Remaining on the dev path:** `deploy/docker-compose.dev.yml:45-57` still has RustFS with no bucket-init service, and `just up` is the Quick start's first command. The generic `500 {"error":"internal error"}` for a missing bucket (the row's steps) was not re-run live; the write path is unchanged on this branch. The doc row is still open, so the remaining work is: add a one-shot `rustfs-init` service to `deploy/docker-compose.dev.yml` following the demo service (env `S3_BUCKET=warehouse`, `aws s3api head-bucket || create-bucket`), add nothing to backend deps (backend runs on host), update `quick-start.md` "Create the bucket" and `local.md`; optionally map S3 `NoSuchBucket` to an actionable message in the apps/storage write error path.
- **Layer:** deploy + docs (optional backend hint). OpenAPI no. Migration no. Owner mark: **DS-suitable** (small, copies an existing pattern).

### KI-150 — Helm external Postgres/S3 values (S2, deploy, M, risk M)

- **Hardcoded bundled addresses.** `deploy/helm/egret/templates/configmap-env.yaml:5-11` renders `postgres://…@postgres:5432/…`, `EGRET_STORAGE__ENDPOINT=http://rustfs:9000`, `EGRET_STORAGE__BUCKET={{ .Values.deps.rustfs.bucket }}`, `EGRET_CATALOG__WAREHOUSE=s3://{{ .Values.deps.rustfs.bucket }}` unconditionally. `deploy/helm/egret/values.yaml:336-362` only has `deps.*` and `storage.region/pathStyle`; no external database/S3 values (grep for `external` finds only `opa.extraFrom`).
- **Storage credentials come from the bundled root creds.** `templates/secret.yaml:8-9` sets `storage-access-key`/`storage-secret-key` from `deps.rustfs.rootUser/rootPassword`; consumed at `templates/backend-deployment.yaml:43-44` and `templates/init-job.yaml:33-34`.
- **README still promises the external path.** `deploy/helm/egret/README.md:88-90`: "To use an external Postgres/S3 store instead of the bundled ones, set `deps.enabled=false` and point the `EGRET_*` connection values at your services" — with `deps.enabled=false` the ConfigMap still points at nonexistent `postgres`/`rustfs` services and the bucket job is skipped (`deps-rustfs-bucket-job.yaml:1` is gated on `deps.enabled`).
- **Fix:** add chart values for an external database URL (or host/port/user/db + secret reference) and storage endpoint/bucket/region/access key/secret, wire them through `configmap-env.yaml`, `secret.yaml`, `backend-deployment.yaml`, `init-job.yaml`, guard bundled-only resources and the bucket job, update `values.yaml` comments and `README.md`. Layer deploy/Helm. OpenAPI no. Migration no. Owner mark: **needs-Sonnet** (credential/secret wiring across multiple templates, risk M).

## Already fixed — evidence

### KI-138 — quick-start sample Trino (S2; fixed by #704 `33e2cf312`)

- **The demo stack gives a first-time user a working Trino with sample data.** `deploy/docker-compose.demo.yml:53-59` runs `trino-demo` mounting `deploy/demo/trino/config.properties` (plain HTTP, no authentication, `http-server.process-forwarded=true`, `:1-8`) and `deploy/demo/trino/catalog/` holding `tpch.properties` (`connector.name=tpch`, `tpch.splits-per-node=2`) and `memory.properties`. The tutorial now starts: "The fastest way to follow it is the demo stack: after `just demo-up` … on the bundled Trino connection `trino-demo` with its `tpch` sample catalog" (`platform/get-started/first-dashboard.md:10-12,19,54`).
- **The dev stack Trino is intentionally catalog-less and JWT-over-TLS.** `deploy/trino/catalog/` still holds only `.gitkeep`, `deploy/trino/etc/config.properties` still sets JWT auth + HTTPS, and `platform/deploy-operate/local.md` documents the service as "A development Trino with JWT authentication against Keycloak … It ships no catalogs: mount property files into `deploy/trino/catalog`." That is by design for development, not a first-time-user path.
- **Action:** move KI-138 to Resolved citing #704 (`33e2cf312`), noting the dev-stack Trino stays catalog-less by design.

## Should become a Known limitation — evidence

### KI-368 — plugin KV conditional-put residual (S3, docs only)

- **The batch fix is present (verified).** Commit `5ea0a68c0` merged at `322ba8e2e` (PR #1263): host reports `overwrite=false` in the KV marker (`plugin-host/src/main/java/io/kestra/core/runners/EgretPluginHost.java:465-467`) and checks the snapshot (`EgretKVStore.java:102-113`). Write-back validates the whole batch before anything lands (Pass 1 `crates/egret-workflow/src/worker/handlers/kestra.rs:1153-1227`; Pass 2 refuses if a conditional key is live now `:1227-1231`), then applies conditional puts first (`:1232-1240`); `try_set` re-checks under the key's lock (`crates/egret-workflow/src/storage/kv/store.rs:1149`; unlocked pre-check `conflicting_live` `:936-960`). Tests pin the conditional cases and the residual (`kestra.rs:3338,3366,3385,3510`).
- **The residual matches the docs text exactly.** `kestra.rs:1232-1235`: writes already applied stay when a later conditional put is refused under lock; KV writes go to the object store and cannot join the outcome transaction. `known-issues.md:55` states the same two residual cases (`kestra.rs:3510` test comment "RESIDUAL (KI-368, pinned): the batch is not atomic"). Nothing fixable remains short of a KV transaction redesign.
- **Action:** move KI-368 to `platform/known-limitations.md` with its existing text; no code batch.

### KI-370 — plugin host re-renders already-rendered values (S3, docs only)

- **Code confirms the limitation.** `plugin-host/src/main/java/io/kestra/core/runners/ShimRunContext.java:134,154,186-200` renders through a plain Kestra `VariableRenderer` over the masked snapshot (`EgretVariableRenderer.java:27-92`); there is no raw/rendered marker or passthrough in the host or in the dispatch (`crates/egret-workflow/src/worker/handlers/kestra.rs:16-22,126-127,413-431` pre-renders once with `render_with_secrets`). A value that still has literal `{{`, `{%` or `{#` is therefore rendered a second time; per-row templates placed inside a property are pre-rendered by Egret before dispatch.
- The row states no shipped JDBC plugin produces these and raw passthrough is a later package (`known-issues.md:56`). **Action:** move KI-370 to known-limitations with its existing text; no R2 code. If the Lead wants the later package it is a Sonnet host-renderer change, not required for R2.

### KI-360 — StarRocks intra-namespace engine ports (S2, accepted risk)

- **The measured state matches the row.** `deploy/helm/egret/values.yaml:81-85` documents `engineNetworkPolicy`: egret's own pods reach engines on 8030, 9030, 8080 and 8443 only (not brpc 8060, FE thrift 9020, edit-log 9010), with opt-in `egretExtraPorts`; `deploy/helm/egret/templates/networkpolicy-engines.yaml:13-14,53` implements it. The docs status (`known-issues.md:77`, #1072 update) says the cross-namespace vector is closed, the intra-namespace residual is accepted, and closing it needs a paired StarRocks fork image + Kubernetes probe change.
- The plan says keep S2 security rows as accepted risk unless R3 closes them. **Action:** move KI-360 to `platform/known-limitations.md` as accepted risk with existing text (or leave it open tagged accepted-risk); no R2 code batch.

## Proposed batches — priority order

One PR per batch. B0 is docs-only in a separate repo and can run immediately in parallel. B1 (compose + docs) and B2 (Helm templates) are file-disjoint; B3 touches only `crates/egret-workflow` (+ docs). No two code batches edit the same file.

| # | PR | Rows | Owner mark | Size | Risk | Files touched | Notes |
|---|---|---|---|---|---|---|---|
| B0 | `docs(platform): resolve KI-138, move KI-368/370/360 to known limitations` | KI-138, KI-368, KI-370, KI-360 | **DS-suitable** (docs-only) | XS | L | `egret-data/docs`: `platform/known-issues.md`, `platform/known-limitations.md` (and optional tidy of `known-issues.md:54` to say narrowed to `checks`) | KI-138 → Resolved citing #704 (`33e2cf312`); KI-368/370/360 → `known-limitations.md` with their existing text. No code. After B0, open rows in this scope are KI-114 (S2), KI-137 (S2), KI-150 (S2). |
| B1 | `fix(deploy): create the warehouse bucket in the dev compose stack (KI-137)` | KI-137 (remainder) | **DS-suitable** | S | L | `deploy/docker-compose.dev.yml`, `egret-data/docs/.../platform/get-started/quick-start.md`, `platform/deploy-operate/local.md`; optional `crates/egret-storage`/apps write error hint | Add one-shot `rustfs-init` service copying `deploy/docker-compose.demo.yml:33-51`; update Quick start so the manual `s3 mb` step is no longer needed; optional friendlier error than generic 500. No OpenAPI, no migration. |
| B2 | `feat(helm): values for an external Postgres and S3 store (KI-150)` | KI-150 | **needs-Sonnet** | M | M | `deploy/helm/egret/values.yaml`, `templates/configmap-env.yaml`, `templates/secret.yaml`, `templates/backend-deployment.yaml`, `templates/init-job.yaml`, `templates/deps-rustfs-bucket-job.yaml`, `deploy/helm/egret/README.md` | External database URL and storage endpoint/bucket/credentials values (secret via chart value or existing Secret), make bundled-only addresses/resources conditional, skip bucket job when external, README. No OpenAPI, no migration. |
| B3 | `feat(workflow): evaluate flow checks at start (KI-114)` | KI-114 (remainder) | **needs-Sonnet** | L | M | `crates/egret-workflow/src/spec/validate.rs`, `models/flow.rs`, `worker/claim.rs` (shared start path) + start-path call sites/tests, `docs/.../platform/workflows/runtime.md:97` | New evaluator for `Check` (`when`, `message`, `style`, `behavior`) at execution start on all start paths; drop `checks` from `NOT_YET_ENFORCED`; update docs. Optional/defer if Lead/PO chooses to move residual to known-limitations (Pipelines does not use `checks`). No OpenAPI schema change, no migration. |

Suggested order: **B0 (docs, immediate) → B1 → B2 → B3**. B0/B1/B2/B3 are file-disjoint; B1 and B2 are both S2 and can run in parallel if two bots are free. If B3 is deferred, update B0 to move the `checks` residual to known-limitations or leave KI-114 open narrowed.

## Notes for the Lead

- **Batch gap to check (KI-363/364):** docs `known-issues.md:425,427` mark KI-363 and KI-364 fixed in platform (December 2026), and commit `bbfd5fb28` ("fix(workflow): resolve secret() input defaults on every start path; retry a trigger when on a store outage (KI-363, KI-364)") exists on branch `fix/workflows-b1-b2`, but it is **not** an ancestor of `feat/r2-batch-1219` @ `f769233aa` (nor of `origin/feat/r2-batch-1219`). Only its parent `00ac7133d` (KI-367) is merged into the batch (via `99d2baae7`). Confirm `bbfd5fb28` is included in PR #1263 or cherry-pick it before merge — otherwise the docs close rows the batch does not fix. (Skipped as handled per brief, reported here only because it is a mismatch.)
- **Skipped as already handled per brief:** KI-366, KI-369, KI-371 (Resolved on docs batch; merged on batch: `5ec50ac5d`, `c87a30c85`), KI-181, and KI-368 was checked above (residual only).
- **Install/ops S3 rows (not triaged, default defer to R3 per plan open question 3):** KI-139 (`.env` not read by binary / no `just init`), KI-143 (local sign-in cannot be switched off with SSO), KI-151 (Helm README stale — spot-checked still true: `deploy/helm/egret/README.md:65,255-256` says OIDC off / milestone A while chart has `oidc.enabled` and `just images-build` builds four images; `Chart.yaml:4` description still "local kind deployment"), KI-155 (demo edge `/readyz` HTML). Two rows in the section are misfiled Explore rows: KI-232 (responsive SQL Lab) and KI-258 (funnel PNG; branch `fix/explore-ki-258-funnel-export` exists in `wt/explore-ki-258`).
- Temp worktree `wt/triage-area2` was created for this triage and removed after use; no existing worktree was edited.

## Tools

- **rtk 1.3.0**: `rtk grep` on the batch worktree (`rtk grep NOT_YET_ENFORCED crates/egret-workflow/src/spec/validate.rs`); `rtk gain --project`:
  ```
  Total commands: 2 · Input tokens: 267 · Output tokens: 148
  Tokens saved: 119 (44.6%) · Total exec time: 1ms (avg 0ms)
  Efficiency meter: 44.6%
  ```
- **codegraph**: not queried this pass — the earlier Area 3&5 triage removed its temporary index (`wt/r2-area1-triage`); all line evidence here was read directly with grep/read on `wt/triage-area2` @ `f769233aa` (read-only, no index built).
- `rtk gain` (global at the end of this task):
  ```
  Total commands: 4337 · Input tokens: 3.7M · Output tokens: 860.3K
  Tokens saved: 2.8M (76.7%) · Total exec time: 1323m13s (avg 23.5s)
  Efficiency meter: 76.7% · Excluded: 381 oversized outputs
  ```

## Not verified here

- Read-only static analysis on platform `feat/r2-batch-1219` @ `f769233aa` and docs `docs/r2-batch-1219` @ `9b8e882`; no cargo, no build, no stack, no browser, no `helm template`, no live Kubernetes cluster.
- KI-137: not re-run live; the 500 response path was not exercised. Demo/Helm bucket creation read from compose/templates; dev compose has no bucket-init service by grep.
- KI-138: demo Trino config/catalogs and tutorial read only; the demo stack was not started.
- KI-150: `helm template --set deps.enabled=false` was not run; conclusion from reading the ConfigMap/Secret/values templates.
- KI-360: NetworkPolicy read in templates only; not applied on a cluster.
- KI-368/370: plugin host not built or run (no plugin host); verdicts rest on code and the existing unit tests/comments.
- KI-114: `checks` not exercised; the evaluator design/size is an estimate (would need its own spec).
- KI-151 spot check only; other Install/ops S3 rows were not re-verified.
