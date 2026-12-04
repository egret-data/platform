-- dbt Studio P1a-4: runtime state for command invocations.
--
-- Only commands (build/run/test/...) are stored; preview and compile are synchronous and are
-- audited but not kept in history. Logs are appended by the watcher task and tailed by the SSE
-- endpoint by `seq`, so a reconnecting client resumes with `?after=`.
ALTER TABLE dbt.invocations
    ADD COLUMN command text,
    ADD COLUMN error   text,
    ADD COLUMN results jsonb;

CREATE TABLE dbt.invocation_logs (
    invocation_id uuid NOT NULL REFERENCES dbt.invocations(id) ON DELETE CASCADE,
    seq           bigint NOT NULL,
    ts            timestamptz NOT NULL DEFAULT now(),
    level         text NOT NULL DEFAULT 'info',
    message       text NOT NULL,
    PRIMARY KEY (invocation_id, seq)
);
