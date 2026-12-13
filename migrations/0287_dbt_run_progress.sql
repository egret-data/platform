-- Workspace Runs (#1128): what a running run reports, and the index the `model=` filter needs.
--
-- `models_done / models_total` are bumped by the runner from the step's own log while a step
-- runs (dbt prints `3 of 12 OK ...` for every node it finishes). They count the nodes dbt
-- reports (models, seeds, snapshots and tests), cumulative over the run's steps. `models_total`
-- is NULL until a step has said how many there are.
ALTER TABLE dbt.job_runs
    ADD COLUMN models_done  integer NOT NULL DEFAULT 0 CHECK (models_done >= 0),
    ADD COLUMN models_total integer CHECK (models_total IS NULL OR models_total >= 0);

-- `GET .../dbt/runs?model=`: the runs that built a model with this name. `dbt.run_models` is
-- filled for every step, failed or not.
CREATE INDEX dbt_run_models_name ON dbt.run_models (name, run_id) WHERE resource_type = 'model';
