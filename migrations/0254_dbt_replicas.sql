-- dbt Studio: which egret replica owns a session / a running command (issue #966).
--
-- Startup reconciliation and the orphan sweep used to act on EVERY live row, so a second replica
-- starting (a rollout) failed the first one's sessions and commands. Each process now registers a
-- row here and refreshes `heartbeat_at`; a session or invocation is only reclaimed when its
-- owner has no row, or no heartbeat within the lease (30 s, see `replica.rs`). Rows from before
-- this migration have no owner and count as dead, which is what the old startup behaviour did.
CREATE TABLE dbt.replicas (
    id           uuid PRIMARY KEY,
    heartbeat_at timestamptz NOT NULL DEFAULT now()
);

ALTER TABLE dbt.sessions    ADD COLUMN owner uuid;
ALTER TABLE dbt.invocations ADD COLUMN owner uuid;
