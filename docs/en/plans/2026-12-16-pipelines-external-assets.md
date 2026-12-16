# G2 external assets and AND/OR conditions: implementation plan

Spec: `docs/en/specs/2026-12-16-pipelines-external-assets-design.md`. Base: main after #1224 merges.
Routing per `docs/en/guides/bot-task-routing.md`. QA reviews after every task; DS bots add ≥2 own
mutations; 2 rework rounds max, then Sonnet.

## Task 1 (Sonnet: migration + permission) — data model, permission, openapi contract

- Migration 0299 (`external_assets`, `asset_partitions.published_by`, `job_runs.triggered_condition`,
  trigger dedupe unique index). Down-compatible with existing rows.
- Permission `dbt.asset.publish` in the catalog + defaults; docs permission count.
- openapi.json: all endpoints and DTOs from the spec (handlers may return 501 until Task 3);
  `npm run gen:api` committed so FE can start.
- Edge cases: name regex (`ext.` prefix, uppercase, 128 chars, `ext.` alone); project delete
  cascades; existing `asset_partitions` rows keep `published_by NULL`.
- Mutations: drop the CHECK; drop the unique index; permission missing from ws_editor default.

## Task 2 (DS) — condition parser and validate

- `AssetCondition` enum (`Asset|All|Any`) in `pipeline_spec.rs`, serde from YAML, `asset:` sugar.
- Validate codes from the spec at `steps[i].params.condition` and `triggers[i].condition`
  (exact locations; do not confuse with `params.asset`).
- Pure `evaluate(&cond, &satisfied_set) -> bool` and `leaves()`.
- Edge cases: empty `all`; node with both `asset` and `all`; depth 4 ok / 5 refused; 32 leaves ok /
  33 refused; duplicate leaf; `ext.` name not declared (validate needs the declared set);
  round-trip from hand-written YAML keeps the sugar form; `params.asset` + `params.condition` refused.
- Mutations: `any` evaluated as `all`; depth check off by one; sugar not accepted.

## Task 3 (Sonnet: auth + publish path) — external publish API

- Handlers for list/create/delete external assets and publish + history; workspace scoping (404 for
  another workspace), 409 `asset_not_external`, idempotent re-publish.
- Publish writes `asset_partitions` with `published_by`, then calls the trigger evaluator (Task 4).
- Edge cases: token without permission → 403; other workspace → 404; partition key on a
  non-partitioned pipeline; very long / unicode partition key; two concurrent publishes of the same
  partition (one row, both 202).
- Mutations: skip permission check; skip workspace filter; non-idempotent insert.

## Task 4 (DS, after Tasks 1–3) — wait_asset and trigger evaluation, both runtimes

- `wait_asset` evaluates the condition per poll; `condition_status` on the step DTO.
- Asset trigger: on any leaf publication evaluate for that partition; insert run guarded by the
  dedupe index (ON CONFLICT DO NOTHING); store `triggered_condition`.
- Edge cases: AND with one leaf never published → `timed_out`; OR with both published at the same
  moment → one success / one run; same asset published twice → no second run; asset from another
  environment ignored; cancel while waiting → `cancelled`; soft_fail + condition; nested any-in-all;
  legacy and engine runtime both.
- Mutations: remove ON CONFLICT (double run); evaluate on environment-less key; ignore partition key.

## Task 5 (DS) — UI

- Step drawer: satisfied/missing chips from `condition_status`.
- Assets tab: external assets list + publish history (read-only; no create form in R1.5).
- Editor surfaces validate codes at the right YAML path.
- Edge cases: missing `condition_status` (old server) → hide, no crash; 32 leaves layout; long names.
- Mutations: chips inverted; history not scoped to environment.

## Task 6 (DS) — docs + conformance

- egret-data/docs: pipelines.md (conditions, external assets, publish API example with curl),
  REST reference, permissions table (+1), screenshots.
- Conformance: add an Airflow Dataset AND scenario to one project, record golden.

## Order

Task 1 → (Task 2 ∥ Task 3) → Task 4 → (Task 5 ∥ Task 6). One Rust build at a time locally.
