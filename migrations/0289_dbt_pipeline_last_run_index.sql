-- Health: "the latest finished run of each pipeline in an environment, within the last 7 days"
-- (`PipelineStateRepo::last_run_failed`). The planner uses this index for the range
-- `environment_id = ANY(..) AND finished_at >= since` and sorts the few recent runs it returns.
-- The key is deliberately `(environment_id, finished_at DESC)` without `pipeline_name`: the query
-- filters by environment and time window, so a wider key adds size without helping that range.
-- The partial predicate keeps cancelled and unfinished runs out of the index.
CREATE INDEX dbt_job_runs_pipeline_finished
    ON dbt.job_runs (environment_id, finished_at DESC)
    WHERE pipeline_name IS NOT NULL AND status IN ('success','error','timed_out');
