-- dbt Studio P4.5-C: freshness of sources, kept from `sources.json` of any run, and the
-- `freshness_late` alerts the Home inbox shows.

CREATE TABLE dbt.freshness_state (
    environment_id  uuid NOT NULL,
    project_id      uuid NOT NULL REFERENCES dbt.projects(id) ON DELETE CASCADE,
    unique_id       text NOT NULL,
    name            text NOT NULL,
    resource_type   text NOT NULL CHECK (resource_type IN ('source','model')),
    status          text NOT NULL CHECK (status IN ('fresh','warn','error','unknown')),
    last_loaded_at  timestamptz,
    lag_s           bigint,
    -- When dbt measured it (the `generated_at` of `sources.json`), not when Egret read the file.
    checked_at      timestamptz NOT NULL,
    check_run_id    uuid,
    -- One line, no paths: why `status` is `unknown`.
    error           text,
    PRIMARY KEY (environment_id, unique_id),
    FOREIGN KEY (environment_id, project_id) REFERENCES dbt.environments (id, project_id)
        ON DELETE CASCADE
);
CREATE INDEX dbt_freshness_state_project ON dbt.freshness_state (project_id, environment_id);

CREATE TABLE dbt.freshness_points (
    environment_id  uuid NOT NULL,
    unique_id       text NOT NULL,
    at              timestamptz NOT NULL,
    lag_s           bigint,
    PRIMARY KEY (environment_id, unique_id, at),
    FOREIGN KEY (environment_id, unique_id) REFERENCES dbt.freshness_state (environment_id, unique_id)
        ON DELETE CASCADE
);
CREATE INDEX dbt_freshness_points_at ON dbt.freshness_points (at);

-- One row per stretch of lateness: opened when a node goes warn/error, closed when it is fresh
-- again. At most one stretch is open per node, so a run that finds it still late says nothing
-- new, and late -> fresh -> late opens a second one (a new inbox item).
CREATE TABLE dbt.freshness_alerts (
    id              uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    environment_id  uuid NOT NULL,
    project_id      uuid NOT NULL REFERENCES dbt.projects(id) ON DELETE CASCADE,
    unique_id       text NOT NULL,
    name            text NOT NULL,
    status          text NOT NULL CHECK (status IN ('warn','error')),
    opened_at       timestamptz NOT NULL,
    updated_at      timestamptz NOT NULL,
    resolved_at     timestamptz,
    FOREIGN KEY (environment_id, project_id) REFERENCES dbt.environments (id, project_id)
        ON DELETE CASCADE
);
CREATE UNIQUE INDEX dbt_freshness_alerts_open
    ON dbt.freshness_alerts (environment_id, unique_id) WHERE resolved_at IS NULL;
CREATE INDEX dbt_freshness_alerts_project ON dbt.freshness_alerts (project_id)
    WHERE resolved_at IS NULL;
