-- A backfill can be paused: it keeps what it has and starts no further partition until resumed.
ALTER TABLE dbt.backfills DROP CONSTRAINT backfills_status_check;
ALTER TABLE dbt.backfills ADD CONSTRAINT backfills_status_check
    CHECK (status IN ('awaiting_approval','active','paused','cancelled','rejected'));

DROP INDEX dbt.dbt_backfills_open;
CREATE INDEX dbt_backfills_open ON dbt.backfills (environment_id, pipeline)
    WHERE status IN ('awaiting_approval','active','paused');

-- Who asked for a partition to run again: its new run is theirs, not the backfill creator's.
ALTER TABLE dbt.backfill_partitions ADD COLUMN rerun_by uuid REFERENCES users(id);

-- A plan token starts one backfill: the id of the token a backfill was created with is unique,
-- so a replay is refused even after the first backfill has finished.
ALTER TABLE dbt.backfills ADD COLUMN plan_token_id uuid UNIQUE;
