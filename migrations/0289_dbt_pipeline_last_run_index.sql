-- Health: "the latest finished run of each pipeline in an environment" (DISTINCT ON over
-- environment_id, pipeline_name, finished_at DESC). Without this the query reads every run of
-- the environment; with it, one index range per pipeline.
CREATE INDEX dbt_job_runs_pipeline_finished
    ON dbt.job_runs (environment_id, pipeline_name, finished_at DESC, id DESC)
    WHERE pipeline_name IS NOT NULL AND status IN ('success','error','timed_out');
