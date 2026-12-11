-- dbt Studio P4.5: what every run did to every node, so a model's history, the Health page and
-- the Catalog read one table instead of parsing `run_results.json` over and over.
--
-- Workspace scoping is by project, as for runs: every statement the API runs joins `dbt.projects`
-- on `workspace_id`, so an id from another workspace is "not found".

-- One row per node per run (`run_results.json` joined to `manifest.json` of the same run). There
-- is deliberately no foreign key to `dbt.job_runs`: runs are trimmed to the newest few per job,
-- the history is kept `dbt.history_retention_days` (180) and is pruned by its own clock.
-- `pipeline` and `partition_key` stay NULL until the run is a pipeline run (P4.4).
CREATE TABLE dbt.run_models (
    run_id          uuid NOT NULL,
    unique_id       text NOT NULL,
    project_id      uuid NOT NULL REFERENCES dbt.projects(id) ON DELETE CASCADE,
    environment_id  uuid NOT NULL,
    release_id      uuid,
    name            text NOT NULL,
    resource_type   text NOT NULL CHECK (resource_type IN ('model','test','seed','snapshot','source')),
    status          text NOT NULL CHECK (status IN ('success','error','skipped','warn','pass','fail')),
    started_at      timestamptz,
    finished_at     timestamptz NOT NULL,
    duration_s      double precision CHECK (duration_s IS NULL OR duration_s >= 0),
    rows            bigint,
    -- One line, no paths.
    error_short     text,
    -- A test: the model or source it checks, its column, how it is called and how many rows failed.
    attached_node   text,
    column_name     text,
    test_type       text,
    severity        text CHECK (severity IS NULL OR severity IN ('error','warn')),
    failures        bigint,
    pipeline        text,
    partition_key   text,
    PRIMARY KEY (run_id, unique_id),
    FOREIGN KEY (environment_id, project_id) REFERENCES dbt.environments (id, project_id)
        ON DELETE CASCADE
);
-- A node's history in an environment, newest first (Catalog, Health "slowest").
CREATE INDEX dbt_run_models_node
    ON dbt.run_models (project_id, environment_id, unique_id, finished_at DESC);
-- The tests of a model.
CREATE INDEX dbt_run_models_attached
    ON dbt.run_models (project_id, environment_id, attached_node, finished_at DESC)
    WHERE attached_node IS NOT NULL;
-- The day's failures, and the retention sweep.
CREATE INDEX dbt_run_models_day
    ON dbt.run_models (project_id, environment_id, finished_at DESC);
CREATE INDEX dbt_run_models_finished ON dbt.run_models (finished_at);
-- Health reads a day or a window across the environments of a workspace (`environment_id = ANY`),
-- so those queries lead with the environment, not the project.
CREATE INDEX dbt_run_models_env_day ON dbt.run_models (environment_id, finished_at DESC);

-- Where each node stands now in each environment: the newest result, the last success and, when
-- it is failing, the run it began failing in. Updated in the same transaction as `run_models`,
-- so Catalog and Health never scan the history.
CREATE TABLE dbt.node_state (
    environment_id          uuid NOT NULL,
    project_id              uuid NOT NULL REFERENCES dbt.projects(id) ON DELETE CASCADE,
    unique_id               text NOT NULL,
    resource_type           text NOT NULL CHECK (resource_type IN ('model','test','seed','snapshot','source')),
    attached_node           text,
    last_run_id             uuid NOT NULL,
    last_status             text NOT NULL CHECK (last_status IN ('success','error','skipped','warn','pass','fail')),
    last_release_id         uuid,
    last_finished_at        timestamptz NOT NULL,
    last_success_at         timestamptz,
    failing_since_run_id    uuid,
    failing_since_at        timestamptz,
    failing_since_release_id uuid,
    PRIMARY KEY (environment_id, unique_id),
    FOREIGN KEY (environment_id, project_id) REFERENCES dbt.environments (id, project_id)
        ON DELETE CASCADE
);
CREATE INDEX dbt_node_state_project ON dbt.node_state (project_id, environment_id);
CREATE INDEX dbt_node_state_attached ON dbt.node_state (environment_id, attached_node)
    WHERE attached_node IS NOT NULL;
