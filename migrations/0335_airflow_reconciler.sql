-- What the reconciler has to remember between two passes (design 2027-01-01 §5).
ALTER TABLE airflow.instances
    -- Waits for a person: nothing is tried again until a check or a start is asked.
    ADD COLUMN held boolean NOT NULL DEFAULT false,
    -- Its schedulers were stopped by a failed check or migration, and it has not run since.
    ADD COLUMN halted boolean NOT NULL DEFAULT false,
    -- A person asked to try a failed migration once more.
    ADD COLUMN rerun_migration boolean NOT NULL DEFAULT false,
    ADD COLUMN not_checked_since timestamptz,
    -- When a running instance goes through all steps again, because a check could not run.
    ADD COLUMN recheck_at timestamptz,
    -- The administrators were told about what is in the way now.
    ADD COLUMN alerted boolean NOT NULL DEFAULT false,
    ADD COLUMN unready_since timestamptz;
