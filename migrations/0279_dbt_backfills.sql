-- P4.4 (PR b3): a backfill runs a pipeline over a range of partitions in one environment.
--
-- `dbt.backfills` is the request and its lifecycle. Its status is only what a person or the
-- approval decided (`awaiting_approval`, `active`, `cancelled`, `rejected`); whether an active
-- one is queued, running or finished is read from its partitions' runs.
--
-- `dbt.backfill_partitions` holds what the plan decided for each day: `queued` (gets a run when
-- a slot is free), `skipped` or `blocked` (never get one; `reason` and the asset they wait for
-- say why) or `cancelled`. `run_id` is the run once one was made: its own row is the truth about
-- how it went.
CREATE TABLE dbt.backfills (
    id              uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    project_id      uuid NOT NULL,
    environment_id  uuid NOT NULL,
    pipeline        text NOT NULL,
    release_id      uuid NOT NULL,
    status          text NOT NULL CHECK (status IN ('awaiting_approval','active','cancelled','rejected')),
    from_day        date NOT NULL,
    to_day          date NOT NULL CHECK (to_day >= from_day),
    mode            text NOT NULL CHECK (mode IN ('all','missing')),
    select_override text,
    full_refresh    boolean NOT NULL DEFAULT false,
    max_parallel    integer NOT NULL CHECK (max_parallel BETWEEN 1 AND 8),
    approvals_needed integer NOT NULL DEFAULT 0,
    created_by      uuid NOT NULL REFERENCES users(id),
    created_at      timestamptz NOT NULL DEFAULT now(),
    started_at      timestamptz,
    finished_at     timestamptz,
    rejected_by     uuid REFERENCES users(id),
    rejected_reason text,
    FOREIGN KEY (environment_id, project_id) REFERENCES dbt.environments (id, project_id) ON DELETE CASCADE
);

CREATE INDEX dbt_backfills_project ON dbt.backfills (project_id, created_at DESC);
CREATE INDEX dbt_backfills_open ON dbt.backfills (environment_id, pipeline)
    WHERE status IN ('awaiting_approval','active');

CREATE TABLE dbt.backfill_partitions (
    backfill_id       uuid NOT NULL REFERENCES dbt.backfills(id) ON DELETE CASCADE,
    partition_key     text NOT NULL,
    status            text NOT NULL CHECK (status IN ('queued','skipped','blocked','cancelled')),
    reason            text CHECK (reason IN ('already_built','asset_not_ready')),
    blocked_asset     text,
    blocked_partition text,
    run_id            uuid REFERENCES dbt.job_runs(id) ON DELETE SET NULL,
    PRIMARY KEY (backfill_id, partition_key)
);

CREATE TABLE dbt.backfill_approvals (
    backfill_id uuid NOT NULL REFERENCES dbt.backfills(id) ON DELETE CASCADE,
    user_id     uuid NOT NULL REFERENCES users(id),
    created_at  timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (backfill_id, user_id)
);
