-- dbt Studio P3 (defer): a session may defer its commands to an environment's state (the
-- manifest of the environment's newest successful run). The session remembers which
-- environment and which run's manifest it staged last; an invocation remembers the environment
-- it deferred to (history, so no key: the environment may be deleted later).
ALTER TABLE dbt.sessions
    ADD COLUMN defer_environment_id uuid REFERENCES dbt.environments(id) ON DELETE SET NULL,
    ADD COLUMN defer_run_id         uuid,
    ADD COLUMN defer_at             timestamptz;

ALTER TABLE dbt.invocations ADD COLUMN deferred_to uuid;
