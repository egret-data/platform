# G2: External assets and AND/OR asset conditions (design)

Status: draft for PO review (2026-12-16). Milestone: R1.5.

## Problem

Pipelines can wait on, or be started by, an asset only when another Egret pipeline step published it
(`params.publish` → `dbt.asset_partitions`, migration 0278). Teams moving from Airflow use Datasets
that are produced outside dbt (a file landing in S3, an ingest job, another team's system) and
combine them (`schedule=[ds_a, ds_b]` = AND; `DatasetAny`/`|` = OR in Airflow 2.9+). Egret can do
neither.

## User stories

1. As a pipeline author, I declare an **external asset** (e.g. `ext.sales_raw`) that no Egret step
   produces, so my pipeline can wait for it.
2. As an outside system (ingest job, webhook caller), I **publish** a partition of an external asset
   through an API with a scoped token, so pipelines waiting on it continue or start.
3. As a pipeline author, I write a `wait_asset` step or an `asset` trigger with **AND / OR**
   conditions over several assets (dbt or external), nested one level or more.
4. As an operator, I see in the run page which assets of the condition are satisfied and which are
   still missing, and the history of publications of an external asset.

## Scope

- External asset declaration per project (name, description, owner) in a new table.
- Publish API for external assets: `POST /api/v1/dbt/projects/{project}/environments/{env}/assets/{asset}/publish`
  with body `{ "partition_key": "2026-12-16" }`; idempotent per (env, asset, partition).
- New permission `dbt.asset.publish` (workspace scoped), grantable to a service account.
- Condition syntax shared by `wait_asset` (`params.condition`) and `asset` triggers
  (`triggers[i].condition`); the existing single `asset:` form stays valid (sugar for one leaf).
- Both runtimes (legacy runner and `engine_runtime`).
- UI: condition status on the run step drawer; external asset list + publish history under the
  project's Assets tab; editor validation messages.
- Docs: pipelines.md (conditions, external assets), REST reference, permissions table.

## Out of scope

- Polling outside storage (S3 key sensor etc.): that is `wait.object` (G-other), not G2.
- Cross-workspace or cross-environment assets (staging never feeds production, as today).
- Asset lineage graph UI (R2).
- Time-window conditions ("A within 2 h of B"); NOT conditions.

## YAML

```yaml
# wait step
- name: wait_inputs
  type: wait_asset
  params:
    timeout_s: 7200
    condition:
      all:
        - asset: marts.orders          # dbt-published asset
        - any:
            - asset: ext.sales_raw     # external asset
            - asset: ext.sales_backfill
# trigger
triggers:
  - type: asset
    condition:
      any: [{ asset: ext.sales_raw }, { asset: ext.sales_backfill }]
```

Rules:
- A node is exactly one of `asset: <name>`, `all: [nodes]`, `any: [nodes]`.
- `all`/`any` must have ≥1 node; max depth 4; max 32 leaves (validate error codes
  `asset_condition_empty`, `asset_condition_too_deep`, `asset_condition_too_large`).
- An asset trigger with neither `asset` nor `condition` is `asset_trigger_empty`.
- `params.asset` and `params.condition` are mutually exclusive (`asset_condition_ambiguous`).
- Names starting `ext.` refer to external assets and must be declared in the project
  (`asset_unknown` otherwise). Other names are dbt-published assets, as today.
- A leaf is satisfied when the environment has that asset for the **run's partition key**
  (non-partitioned: `''`), same rule as today's single `wait_asset`.

## Semantics

- `wait_asset` with a condition: polls (same interval as today) and succeeds when the condition
  evaluates true; `timed_out` at `timeout_s`; `soft_fail` and `on_failure: continue` keep G3 semantics.
  Cancel ends it `cancelled` (never softened).
- Asset trigger, with or without a condition (the single `asset:` form is a one-leaf condition):
  on every publication of any leaf asset, evaluate the condition for that partition; start the
  pipeline once per (pipeline, partition) when it first becomes true (dedupe key stored with the
  run; a second publication of the same asset/partition does not start a second run).
  `triggered_asset` records the leaf whose publication completed the condition; new column
  `triggered_condition jsonb` stores the snapshot of satisfied leaves.
- Re-publishing an existing partition updates `published_at` and `run_id = NULL` for external
  publishes; it does not re-trigger, for either trigger form. To run the pipeline again, rerun or
  backfill the downstream partition.

## Data model (migration 0299)

```sql
CREATE TABLE dbt.external_assets (
  project_id uuid NOT NULL REFERENCES dbt.projects(id) ON DELETE CASCADE,
  name text NOT NULL CHECK (name ~ '^ext\.[a-z0-9_][a-z0-9_.]{0,126}$'),
  description text NOT NULL DEFAULT '',
  created_by uuid, created_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (project_id, name));
ALTER TABLE dbt.asset_partitions ADD COLUMN published_by uuid;  -- user/service account for external
ALTER TABLE dbt.job_runs ADD COLUMN triggered_condition jsonb;
CREATE UNIQUE INDEX ... ON dbt.job_runs (pipeline_id, partition_key) WHERE triggered_kind = 'asset';
```

(Exact names fixed by the migration task; the unique index is the trigger dedupe.)

## API contract (openapi, fixed before BE/FE start)

- `GET/POST /dbt/projects/{p}/external-assets`, `DELETE /dbt/projects/{p}/external-assets/{name}`
  (`dbt.project.manage`). DTO `ExternalAssetDto { name, description, created_at, last_published_at? }`.
- `POST /dbt/projects/{p}/environments/{e}/assets/{name}/publish` body
  `{ partition_key?: string }` → `202 { asset, partition_key, published_at, started_runs: [uuid] }`.
  Errors: 404 `asset_unknown`, 403 `forbidden`, 422 `partition_key_invalid`, 409 for a dbt (non-`ext.`)
  asset name: `asset_not_external`.
- `GET /dbt/projects/{p}/environments/{e}/assets/{name}/partitions?limit=` publish history.
- Run step DTO gains `condition_status?: { satisfied: [string], missing: [string] }` for
  `wait_asset` steps.

## Permissions

New `dbt.asset.publish` (ws_admin and ws_editor by default; grantable to a service account).
Docs permissions table +1 (ws_admin total 54).

## Acceptance criteria

1. Existing `asset:` YAML and asset triggers keep parsing and evaluating as before; like
   `condition:` triggers they start at most one run per (pipeline, partition).
2. AND of 2 assets: step waits until both published for the partition; OR: continues on the first.
3. Nested `all`/`any` evaluates correctly (truth-table test over 3 leaves).
4. External publish via API with a token holding `dbt.asset.publish` succeeds; without it → 403;
   for another workspace's project → 404 (no existence leak).
5. Two near-simultaneous publications completing an AND trigger start exactly one run.
6. Run page shows satisfied/missing leaves; history lists publications with publisher.
7. Docs updated (pipelines.md, REST reference, permissions); screenshots refreshed.
8. Conformance: one project uses an Airflow Dataset AND condition and matches golden.

## Open product decisions (defaults proposed)

1. External asset name prefix `ext.` mandatory? **Default: yes** (no collision with dbt assets).
2. Who may publish by default? **Default: ws_admin + ws_editor; service accounts by grant.**
3. Do external assets need to be declared first, or auto-created on first publish?
   **Default: declared first** (typos fail loudly).
4. Trigger dedupe: once per partition forever, or once per "condition becomes true" cycle?
   **Default: once per partition** (re-runs via Backfill/Rerun).
5. Visible in R1.5 UI as editor + status only, management page later? **Default: list + publish
   history in Assets tab; no create/edit UI form (API + YAML only) in R1.5.**
