-- P4.4 (PR b2b-2): assets a pipeline publishes, what waits for them, and the run they start.
--
-- `asset_partitions` says which partition of an asset an environment has. A run that succeeds
-- writes the assets its steps publish (`job_run_steps.params.publish`); a `wait_asset` step reads
-- them; an `asset` trigger starts the pipelines that listen. Scoped to the environment, so
-- staging never feeds production.
CREATE TABLE dbt.asset_partitions (
    environment_id uuid NOT NULL,
    project_id     uuid NOT NULL,
    asset          text NOT NULL,
    -- '' for a pipeline that is not partitioned.
    partition_key  text NOT NULL DEFAULT '',
    run_id         uuid REFERENCES dbt.job_runs(id) ON DELETE SET NULL,
    published_at   timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (environment_id, asset, partition_key),
    FOREIGN KEY (environment_id, project_id) REFERENCES dbt.environments (id, project_id) ON DELETE CASCADE
);

-- Parameters of a step that are not its command: what to publish, what to wait for.
ALTER TABLE dbt.job_run_steps ADD COLUMN params jsonb;
-- The asset whose publication started the run (`triggered_kind = 'asset'`).
ALTER TABLE dbt.job_runs ADD COLUMN triggered_asset text;
