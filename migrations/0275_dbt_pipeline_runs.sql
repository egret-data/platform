-- P4.4 (PR b1): a pipeline run is a `dbt.job_runs` row without a job.
--
-- It keeps everything a job run has (pod, heartbeat, logs, artifacts, cancel). `job_id` is NULL
-- and `pipeline_name` set, never one without the other. Its steps are `dbt.job_run_steps` rows
-- whose `command` is the dbt command the runner executes; `step_id`/`step_type`/`label` say which
-- step of the file each is.
ALTER TABLE dbt.job_runs ALTER COLUMN job_id DROP NOT NULL;
ALTER TABLE dbt.job_runs
    ADD COLUMN pipeline_name text,
    ADD COLUMN partition_key text,
    -- Backfill that started the run; the table comes with the backfill PR.
    ADD COLUMN backfill_id   uuid,
    ADD COLUMN retry_of      uuid REFERENCES dbt.job_runs(id) ON DELETE SET NULL,
    -- Values of the pipeline's `inputs`; never audited.
    ADD COLUMN vars          jsonb,
    ADD COLUMN full_refresh  boolean NOT NULL DEFAULT false,
    ADD CONSTRAINT dbt_job_runs_job_xor_pipeline CHECK ((job_id IS NULL) = (pipeline_name IS NOT NULL));

ALTER TABLE dbt.job_runs DROP CONSTRAINT job_runs_triggered_kind_check;
ALTER TABLE dbt.job_runs ADD CONSTRAINT job_runs_triggered_kind_check
    CHECK (triggered_kind IN ('user','schedule','api','asset','backfill','webhook'));

CREATE INDEX dbt_job_runs_pipeline ON dbt.job_runs (project_id, pipeline_name, partition_key, queued_at DESC)
    WHERE pipeline_name IS NOT NULL;
-- One active run per partition of a pipeline in an environment (two Run now on the same day race
-- here, and the second is `partition_running`).
CREATE UNIQUE INDEX dbt_job_runs_one_active_partition
    ON dbt.job_runs (environment_id, pipeline_name, partition_key)
    WHERE pipeline_name IS NOT NULL AND partition_key IS NOT NULL AND status IN ('queued','running');

ALTER TABLE dbt.job_run_steps
    ADD COLUMN step_id   text,
    ADD COLUMN step_type text,
    ADD COLUMN label     text;
