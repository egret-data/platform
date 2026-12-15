-- G3 (R1.5 PR 10): a step of a pipeline run can end `skipped` (a `wait.*` step with `soft_fail`
-- that timed out, and the steps that depend on it). The run itself stays `success`, so only the
-- CHECK of `dbt.job_run_steps.status` changes; `dbt.job_runs.status` keeps its list.
ALTER TABLE dbt.job_run_steps DROP CONSTRAINT IF EXISTS job_run_steps_status_check;
ALTER TABLE dbt.job_run_steps
    ADD CONSTRAINT job_run_steps_status_check
    CHECK (status IN ('queued','running','success','error','cancelled','timed_out','skipped'));
