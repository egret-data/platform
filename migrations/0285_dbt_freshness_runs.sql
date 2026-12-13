-- P4.5-C2: a source-freshness check ("Check now") is a run of its own kind that belongs to no job.
-- `job_id` is NULL for them (as it is for a pipeline run); the composite FK to dbt.jobs is MATCH
-- SIMPLE, so it is skipped, and deleting the environment removes them through the environment FK.
ALTER TABLE dbt.job_runs ALTER COLUMN job_id DROP NOT NULL;

ALTER TABLE dbt.job_runs DROP CONSTRAINT job_runs_purpose_check;
ALTER TABLE dbt.job_runs ADD CONSTRAINT job_runs_purpose_check
    CHECK (purpose IN ('job','deploy','ci','freshness'));
-- A run belongs to exactly one of: a job, a pipeline, or a freshness check (replaces
-- dbt_job_runs_job_xor_pipeline, which did not know the third kind).
ALTER TABLE dbt.job_runs DROP CONSTRAINT dbt_job_runs_job_xor_pipeline;
ALTER TABLE dbt.job_runs ADD CONSTRAINT dbt_job_runs_one_owner
    CHECK ((job_id IS NOT NULL)::int + (pipeline_name IS NOT NULL)::int + (purpose = 'freshness')::int = 1);

-- One check at a time per environment: a second one while it is queued or running is refused.
CREATE UNIQUE INDEX dbt_job_runs_one_freshness_per_env ON dbt.job_runs (environment_id)
    WHERE purpose = 'freshness' AND status IN ('queued','running');
