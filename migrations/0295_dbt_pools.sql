-- R1.5 dbt concurrency pools (#1132) and the reason a run waits (#1139).
--
-- * `dbt.pools`: a workspace pool, with its slots by environment type (`production`, `staging`).
--   A pipeline names a pool in its file (`pool:`); the run takes a slot when it starts.
-- * `dbt.job_runs.pool_id`: the pool whose slot the run holds. A run holds it while it is
--   `running` with this set, so any way a run ends (success, error, cancel, timeout, reap)
--   frees the slot with no extra write. Cleared (SET NULL) when the pool is deleted.
-- * `dbt.run_waits`: one row for a `queued` (or engine-driven `running`) run that has a stated
--   reason it is not going on: a full pool (`kind = 'pool'`) or an upstream asset. `since` and
--   the queue order are read from it; the position is computed when read (`row_number()`).
CREATE TABLE dbt.pools (
    id               uuid        PRIMARY KEY DEFAULT gen_random_uuid(),
    workspace_id     uuid        NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    name             text        NOT NULL CHECK (name ~ '^[a-z][a-z0-9_]{0,40}$'),
    description      text,
    slots_production integer     NOT NULL CHECK (slots_production BETWEEN 1 AND 256),
    slots_staging    integer     NOT NULL CHECK (slots_staging BETWEEN 1 AND 256),
    created_by       uuid,
    created_at       timestamptz NOT NULL DEFAULT now(),
    updated_at       timestamptz NOT NULL DEFAULT now(),
    UNIQUE (workspace_id, name)
);

ALTER TABLE dbt.job_runs
    ADD COLUMN pool_id uuid REFERENCES dbt.pools(id) ON DELETE SET NULL;
CREATE INDEX dbt_job_runs_pool_running ON dbt.job_runs (pool_id) WHERE status = 'running';

CREATE TABLE dbt.run_waits (
    run_id          uuid        PRIMARY KEY REFERENCES dbt.job_runs(id) ON DELETE CASCADE,
    kind            text        NOT NULL CHECK (kind IN ('pool', 'asset')),
    pool_id         uuid        REFERENCES dbt.pools(id) ON DELETE CASCADE,
    deployment_type text        CHECK (deployment_type IN ('staging', 'production')),
    asset_key       text,
    asset_partition text,
    since           timestamptz NOT NULL DEFAULT now(),
    CHECK ((kind = 'pool') = (pool_id IS NOT NULL)),
    CHECK ((kind = 'pool') = (deployment_type IS NOT NULL)),
    CHECK ((kind = 'asset') = (asset_key IS NOT NULL))
);
CREATE INDEX dbt_run_waits_queue ON dbt.run_waits (pool_id, deployment_type, since, run_id);
