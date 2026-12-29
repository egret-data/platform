-- Airflow A1: scheduled workbook refreshes, one row per workbook (plan D1, D2, D13).
--
-- `sheets.refresh_policies` stays the source of truth. `put_refresh` holds the policy row lock
-- while it calls the port, so the scheduler's own table must be separate from it: writing a row
-- of `refresh_policies` from another connection while that lock is held would deadlock.
-- `egret-sheets` repairs this table from the policies every 10 minutes and at start.

CREATE TABLE automation.sheet_refreshes (
    workbook_id  uuid PRIMARY KEY REFERENCES sheets.workbooks(id) ON DELETE CASCADE,
    workspace_id uuid        NOT NULL REFERENCES workspaces(id)  ON DELETE CASCADE,
    cron         text        NOT NULL,
    timezone     text        NOT NULL,
    enabled      boolean     NOT NULL,
    generation   bigint      NOT NULL DEFAULT 1,  -- +1 on every real change of the schedule
    next_run_at  timestamptz NULL,                -- NULL iff not enabled
    attempt      smallint    NOT NULL DEFAULT 1 CHECK (attempt IN (1, 2)),
    retry_at     timestamptz NULL,
    claim_token  uuid        NULL,
    lease_until  timestamptz NULL,
    reclaims     smallint    NOT NULL DEFAULT 0,
    updated_by   uuid        NOT NULL,
    updated_at   timestamptz NOT NULL DEFAULT now(),
    CHECK (enabled = (next_run_at IS NOT NULL)),
    CHECK (enabled OR retry_at IS NULL),
    CHECK ((claim_token IS NULL) = (lease_until IS NULL))
);

CREATE INDEX sheet_refreshes_due_idx
    ON automation.sheet_refreshes ((COALESCE(retry_at, next_run_at))) WHERE enabled;
