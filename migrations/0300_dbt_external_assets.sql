-- G2: external assets (assets that no Egret step produces, published through the API by an outside
-- system) and the data the AND/OR asset conditions need.
--
-- Everything here is additive: existing `asset_partitions` rows keep `published_by` NULL (a pipeline
-- run published them), existing runs keep `triggered_condition` NULL, and nothing an existing row
-- holds can violate the new constraints.

-- An external asset is declared per project, before anything publishes it, so a typo fails loudly.
-- The `ext.` prefix keeps the names apart from the assets a pipeline step publishes.
CREATE TABLE dbt.external_assets (
    project_id  uuid NOT NULL REFERENCES dbt.projects(id) ON DELETE CASCADE,
    name        text NOT NULL CONSTRAINT external_assets_name_check
                CHECK (name ~ '^ext\.[a-z0-9_][a-z0-9_.]{0,126}$'),
    description text NOT NULL DEFAULT '',
    created_by  uuid,
    created_at  timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (project_id, name)
);

-- Who published the partition: the user or service account behind an external publish. NULL for a
-- partition a pipeline run published (`run_id` says which).
ALTER TABLE dbt.asset_partitions ADD COLUMN published_by uuid;

-- The leaves that were satisfied when an asset trigger started the run, for the `condition:` form
-- and the single `asset:` sugar form alike.
ALTER TABLE dbt.job_runs ADD COLUMN triggered_condition jsonb;

-- A trigger with a condition, or the single `asset:` sugar form (a one-leaf condition), starts one
-- run per (environment, pipeline, partition), however many publications complete it (two
-- publishers racing, a republish). Only runs that carry a `triggered_condition` are covered:
-- rows from before this migration cannot clash.
CREATE UNIQUE INDEX dbt_job_runs_one_asset_trigger_per_partition
    ON dbt.job_runs (environment_id, pipeline_name, partition_key)
    WHERE triggered_kind = 'asset' AND triggered_condition IS NOT NULL
      AND pipeline_name IS NOT NULL AND partition_key IS NOT NULL;

-- `dbt:asset:publish` (declared in `egret-core::rbac`): ws_admin and ws_editor by default. A service
-- account or a custom role gets it only by an explicit grant.
INSERT INTO role_permissions (role_id, permission)
SELECT id, 'dbt:asset:publish'
FROM roles
WHERE roles.scope = 'workspace' AND roles.name IN ('ws_admin', 'ws_editor')
ON CONFLICT DO NOTHING;
