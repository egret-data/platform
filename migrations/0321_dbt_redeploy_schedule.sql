-- dbt Studio: the scheduled rerun of a write-audit-publish environment's current release.
--
-- One row per environment (only environments with WAP on may have one). The form is daily,
-- weekly or hourly in a time zone; `cron` is its five-field expression used by next_fire.
-- Approvals are recorded on the row: who approved, for which release and which form, and the
-- policy's required count when approved. Release, form and count are stored from the first
-- approval on, so a partial approval never carries over. A release change, a stricter policy or
-- an edit lapses them (the row is cleared and `approval_lapsed` records that it happened);
-- `approved_at` is set only once enough people approved.
-- Claims use one lease like automation.sheet_refreshes; `FOR UPDATE SKIP LOCKED` makes two
-- replicas start a due run once.

CREATE TABLE dbt.redeploy_schedules (
    environment_id        uuid PRIMARY KEY REFERENCES dbt.environments(id) ON DELETE CASCADE,
    enabled               boolean NOT NULL,
    cadence               text NOT NULL CHECK (cadence IN ('daily','weekly','hourly')),
    hour                  smallint NULL CHECK (hour BETWEEN 0 AND 23),
    minute                smallint NOT NULL CHECK (minute BETWEEN 0 AND 59),
    weekday               smallint NULL CHECK (weekday BETWEEN 0 AND 6),
    timezone              text NOT NULL,
    cron                  text NOT NULL,
    next_run_at           timestamptz NULL,
    owner_id              uuid NULL REFERENCES users(id) ON DELETE SET NULL,
    paused_reason         text NULL,
    approvals             jsonb NOT NULL DEFAULT '[]'::jsonb,
    approved_release_id   uuid NULL,
    approved_form         jsonb NULL,
    approved_required     smallint NULL,
    approved_at           timestamptz NULL,
    approval_lapsed       boolean NOT NULL DEFAULT false,
    last_deployment_id    uuid NULL REFERENCES dbt.deployments(id) ON DELETE SET NULL,
    last_run_at           timestamptz NULL,
    last_status           text NULL CHECK (last_status IN ('running','ok','failed','refused','skipped')),
    last_message          text NULL,
    consecutive_failures  integer NOT NULL DEFAULT 0,
    failure_notified      boolean NOT NULL DEFAULT false,
    claim_token           uuid NULL,
    lease_until           timestamptz NULL,
    created_at            timestamptz NOT NULL DEFAULT now(),
    updated_at            timestamptz NOT NULL DEFAULT now(),
    CHECK ((claim_token IS NULL) = (lease_until IS NULL)),
    CHECK (
        (cadence = 'daily'   AND hour IS NOT NULL AND weekday IS NULL) OR
        (cadence = 'weekly'  AND hour IS NOT NULL AND weekday IS NOT NULL) OR
        (cadence = 'hourly'  AND hour IS NULL     AND weekday IS NULL)
    )
);

CREATE INDEX dbt_redeploy_schedules_due_idx
    ON dbt.redeploy_schedules (next_run_at) WHERE enabled;
