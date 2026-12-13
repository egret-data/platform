-- R1.5 PR 5a: dbt pipeline runs on the Workflows engine, behind a per-environment switch.
--
-- * `dbt.environments.engine_runtime`: when true, the hidden flow of a scheduled pipeline of this
--   environment is compiled to StartRun -> RunStep... -> FinishRun (engine-driven runs). False
--   (the default) keeps today's single `RunPipeline` task and the JobRunner.
-- * `dbt.job_runs.executor`: who drives a run. `jobrunner` (every run today) or `engine`: the
--   JobRunner never claims, heartbeats or reaps an `engine` run; the workflow execution owns it.
-- * `dbt.job_runs.workflow_execution_id`: the execution that drives an `engine` run.
-- * `dbt.job_run_steps.{attempt,outputs,error}`: what a RunStep task reports (attempt of the
--   engine's task retry, its output map, the one-line failure) and `continue_on_failure`.
ALTER TABLE dbt.environments
    ADD COLUMN engine_runtime boolean NOT NULL DEFAULT false;

ALTER TABLE dbt.job_runs
    ADD COLUMN executor text NOT NULL DEFAULT 'jobrunner' CHECK (executor IN ('jobrunner', 'engine')),
    ADD COLUMN workflow_execution_id uuid;

-- One run per execution; also how the sweep finds the runs whose execution has ended.
CREATE UNIQUE INDEX dbt_job_runs_workflow_execution
    ON dbt.job_runs (workflow_execution_id) WHERE workflow_execution_id IS NOT NULL;
CREATE INDEX dbt_job_runs_engine_active
    ON dbt.job_runs (id) WHERE executor = 'engine' AND status IN ('queued', 'running');

ALTER TABLE dbt.job_run_steps
    ADD COLUMN attempt integer NOT NULL DEFAULT 1 CHECK (attempt >= 1),
    ADD COLUMN outputs jsonb,
    ADD COLUMN error text,
    -- the step's `on_failure: continue`: its failure does not name the run's failure.
    ADD COLUMN continue_on_failure boolean NOT NULL DEFAULT false;
