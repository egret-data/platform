-- Health: "the latest finished run of each pipeline in an environment, within the last 7 days"
-- (`PipelineStateRepo::last_run_failed`). The planner uses this index for the range
-- `environment_id = ANY(..) AND finished_at >= since` and sorts the few recent runs it returns.
-- An index that also led with `pipeline_name` was not chosen on QA's 1.2M-run table (a Seq Scan,
-- about 60 ms against about 15 ms with this one). The partial predicate keeps cancelled and
-- unfinished runs out of it.
CREATE INDEX dbt_job_runs_pipeline_finished
    ON dbt.job_runs (environment_id, finished_at DESC)
    WHERE pipeline_name IS NOT NULL AND status IN ('success','error','timed_out');
