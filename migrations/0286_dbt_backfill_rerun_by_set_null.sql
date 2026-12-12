-- A user who pressed rerun can be deleted: the day then runs as the backfill's creator, which is
-- what a partition with no `rerun_by` already does.
ALTER TABLE dbt.backfill_partitions
    DROP CONSTRAINT IF EXISTS backfill_partitions_rerun_by_fkey,
    ADD CONSTRAINT backfill_partitions_rerun_by_fkey
        FOREIGN KEY (rerun_by) REFERENCES users(id) ON DELETE SET NULL;
