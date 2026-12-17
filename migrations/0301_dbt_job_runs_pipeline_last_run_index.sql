-- Pipelines list (#1233): `pipeline_api::last_runs` asks for the newest run of each pipeline of
-- one project in one environment. The key matches the LATERAL lookup:
-- project_id, environment_id, pipeline_name equality, then `queued_at DESC, id DESC LIMIT 1`.
CREATE INDEX dbt_job_runs_pipeline_last_run
    ON dbt.job_runs (project_id, environment_id, pipeline_name, queued_at DESC, id DESC);
