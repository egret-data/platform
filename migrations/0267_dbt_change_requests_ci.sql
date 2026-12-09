-- dbt Studio P4.2 (PR-A, contract stage): git host connection, change requests, CI runs and the
-- permissions of their routes. Nothing writes these tables yet; the handlers answer 501 until
-- the logic lands (see `egret-dbt::change_api`).
--
-- Workspace scoping is by project, as for environments, jobs, runs and releases. Secrets are
-- never stored here: only the ids of workspace secrets.

-- One git host connection per project.
CREATE TABLE dbt.git_hosts (
    project_id             uuid PRIMARY KEY REFERENCES dbt.projects(id) ON DELETE CASCADE,
    kind                   text NOT NULL CHECK (kind IN ('github')),
    -- NULL for github.com; GitHub Enterprise passes the egress policy.
    api_base_url           text,
    token_secret_id        uuid NOT NULL REFERENCES workspace_secrets(id) ON DELETE RESTRICT,
    webhook_secret_id      uuid REFERENCES workspace_secrets(id) ON DELETE RESTRICT,
    -- The secret before the last rotation, valid until `prev_expires_at`.
    webhook_secret_prev_id uuid REFERENCES workspace_secrets(id) ON DELETE RESTRICT,
    prev_expires_at        timestamptz,
    last_delivery_at       timestamptz,
    last_delivery_status   text CHECK (last_delivery_status IN ('accepted','duplicate','ignored','rejected')),
    status_publish         text NOT NULL DEFAULT 'unknown' CHECK (status_publish IN ('ok','failing','unknown')),
    token_ok               boolean,
    token_scopes           text[] NOT NULL DEFAULT '{}',
    token_checked_at       timestamptz,
    created_by             uuid REFERENCES users(id) ON DELETE SET NULL,
    created_at             timestamptz NOT NULL DEFAULT now(),
    updated_at             timestamptz NOT NULL DEFAULT now()
);

-- The egret view of one pull request; `number` is the host's PR number.
CREATE TABLE dbt.change_requests (
    id             uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    project_id     uuid NOT NULL REFERENCES dbt.projects(id) ON DELETE CASCADE,
    number         integer NOT NULL CHECK (number > 0),
    title          text NOT NULL,
    description    text,
    status         text NOT NULL DEFAULT 'open' CHECK (status IN ('open','merged','closed')),
    draft          boolean NOT NULL DEFAULT false,
    head_branch    text NOT NULL,
    base_branch    text NOT NULL,
    head_sha       text NOT NULL CHECK (head_sha ~ '^[0-9a-f]{40}$'),
    base_sha       text CHECK (base_sha ~ '^[0-9a-f]{40}$'),
    host_url       text NOT NULL,
    mergeable      boolean,
    author_login   text NOT NULL,
    author_user_id uuid REFERENCES users(id) ON DELETE SET NULL,
    merged_sha     text CHECK (merged_sha ~ '^[0-9a-f]{40}$'),
    merged_at      timestamptz,
    closed_at      timestamptz,
    closed_by      uuid REFERENCES users(id) ON DELETE SET NULL,
    -- `ci_<project8>_<number>`; set by the first CI run.
    schema_name    text,
    schema_state   text NOT NULL DEFAULT 'none' CHECK (schema_state IN ('none','active','dropped','drop_failed')),
    sync_state     text NOT NULL DEFAULT 'ok' CHECK (sync_state IN ('ok','stale','disconnected')),
    -- The CI schema was dropped because the change request idled past `stale_days`.
    ci_stale       boolean NOT NULL DEFAULT false,
    -- Dropping the CI schema failed this many times; the next try is not before `drop_next_at`.
    drop_attempts  integer NOT NULL DEFAULT 0,
    drop_next_at   timestamptz,
    last_synced_at timestamptz,
    created_by     uuid REFERENCES users(id) ON DELETE SET NULL,
    created_at     timestamptz NOT NULL DEFAULT now(),
    updated_at     timestamptz NOT NULL DEFAULT now(),
    UNIQUE (project_id, number),
    UNIQUE (id, project_id)
);
CREATE INDEX dbt_change_requests_project_updated
    ON dbt.change_requests (project_id, status, updated_at DESC, id DESC);
-- One open change request per head branch (a second open PR from it is `change_request_exists`).
CREATE UNIQUE INDEX dbt_change_requests_one_open_per_head
    ON dbt.change_requests (project_id, head_branch, base_branch) WHERE status = 'open';

CREATE TABLE dbt.change_request_events (
    id         uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    project_id uuid NOT NULL,
    cr_id      uuid NOT NULL,
    kind       text NOT NULL,
    -- NULL for the host, the webhook or the system.
    actor      uuid REFERENCES users(id) ON DELETE SET NULL,
    data       jsonb NOT NULL DEFAULT '{}'::jsonb,
    at         timestamptz NOT NULL DEFAULT now(),
    FOREIGN KEY (cr_id, project_id) REFERENCES dbt.change_requests (id, project_id) ON DELETE CASCADE
);
CREATE INDEX dbt_change_request_events_cr ON dbt.change_request_events (cr_id, at DESC, id DESC);

CREATE TABLE dbt.ci_runs (
    id                  uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    project_id          uuid NOT NULL,
    cr_id               uuid NOT NULL,
    head_sha            text NOT NULL CHECK (head_sha ~ '^[0-9a-f]{40}$'),
    base_sha            text CHECK (base_sha ~ '^[0-9a-f]{40}$'),
    trigger             text NOT NULL CHECK (trigger IN ('webhook','push','manual','rerun','reconcile')),
    status              text NOT NULL DEFAULT 'queued'
                        CHECK (status IN ('queued','running','passed','failed','errored','cancelled','superseded')),
    environment_id      uuid,
    schema_name         text NOT NULL,
    -- The release deferred to; NULL when there was none.
    baseline_release_id uuid,
    status_publish      text NOT NULL DEFAULT 'pending' CHECK (status_publish IN ('ok','failed','pending')),
    error               text,
    -- Cancel asked for; the runner that drives the run stops it at its next step.
    cancel_requested    boolean NOT NULL DEFAULT false,
    -- The replica driving the run and its last heartbeat (a dead driver is reaped).
    claimed_by          text,
    heartbeat_at        timestamptz,
    pod_ref             text,
    queued_at           timestamptz NOT NULL DEFAULT now(),
    started_at          timestamptz,
    finished_at         timestamptz,
    FOREIGN KEY (cr_id, project_id) REFERENCES dbt.change_requests (id, project_id) ON DELETE CASCADE,
    FOREIGN KEY (baseline_release_id, project_id) REFERENCES dbt.releases (id, project_id) ON DELETE SET NULL (baseline_release_id),
    UNIQUE (id, project_id)
);
CREATE INDEX dbt_ci_runs_cr_newest ON dbt.ci_runs (cr_id, queued_at DESC, id DESC);
-- One active run per commit of a change request (a second one is `ci_in_progress`).
CREATE UNIQUE INDEX dbt_ci_runs_one_active_per_head ON dbt.ci_runs (cr_id, head_sha)
    WHERE status IN ('queued','running');

CREATE TABLE dbt.ci_checks (
    run_id      uuid NOT NULL REFERENCES dbt.ci_runs(id) ON DELETE CASCADE,
    name        text NOT NULL CHECK (name IN ('parse','lint','impact','slim-build','tests')),
    status      text NOT NULL DEFAULT 'queued'
                CHECK (status IN ('queued','running','passed','failed','skipped','errored','cancelled')),
    summary     text,
    counts      jsonb,
    -- The stored log (a `dbt.job_run_artifacts`-style blob); NULL when the check has none.
    log_artifact_id uuid,
    -- The check's log, redacted and capped.
    log         text,
    started_at  timestamptz,
    finished_at timestamptz,
    PRIMARY KEY (run_id, name)
);

-- What a CI run kept: `manifest.json`, `run_results.json`, `plan.json`.
CREATE TABLE dbt.ci_artifacts (
    run_id  uuid NOT NULL REFERENCES dbt.ci_runs(id) ON DELETE CASCADE,
    name    text NOT NULL CHECK (name IN ('manifest.json','run_results.json','plan.json')),
    content bytea NOT NULL,
    PRIMARY KEY (run_id, name)
);

-- CI settings of a project; no row means the defaults of the API.
CREATE TABLE dbt.ci_settings (
    project_id           uuid PRIMARY KEY REFERENCES dbt.projects(id) ON DELETE CASCADE,
    environment_id       uuid,
    defer_environment_id uuid,
    no_baseline          text NOT NULL DEFAULT 'skip' CHECK (no_baseline IN ('skip','full')),
    vars                 jsonb NOT NULL DEFAULT '{}'::jsonb,
    max_concurrent       integer NOT NULL DEFAULT 2 CHECK (max_concurrent BETWEEN 1 AND 10),
    stale_days           integer NOT NULL DEFAULT 14 CHECK (stale_days BETWEEN 1 AND 365),
    updated_at           timestamptz NOT NULL DEFAULT now(),
    FOREIGN KEY (environment_id, project_id) REFERENCES dbt.environments (id, project_id) ON DELETE SET NULL (environment_id),
    FOREIGN KEY (defer_environment_id, project_id) REFERENCES dbt.environments (id, project_id) ON DELETE SET NULL (defer_environment_id)
);

-- The manifest compiled at a release's commit (the CI baseline; `releases.manifest_artifact_id`
-- points at `id`). A release without one is compiled lazily by the first CI run that needs it.
CREATE TABLE dbt.release_manifests (
    id         uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    project_id uuid NOT NULL REFERENCES dbt.projects(id) ON DELETE CASCADE,
    release_id uuid NOT NULL,
    content    bytea NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (release_id)
);

-- Webhook deliveries already handled, so a redelivery is `duplicate`. Kept 14 days.
CREATE TABLE dbt.webhook_deliveries (
    project_id  uuid NOT NULL REFERENCES dbt.projects(id) ON DELETE CASCADE,
    delivery_id text NOT NULL,
    event       text NOT NULL,
    outcome     text NOT NULL CHECK (outcome IN ('accepted','duplicate','ignored','rejected')),
    received_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (project_id, delivery_id)
);
CREATE INDEX dbt_webhook_deliveries_received ON dbt.webhook_deliveries (received_at);

-- Commit statuses waiting to reach the host (retried; a failure never fails the CI run).
CREATE TABLE dbt.git_status_outbox (
    id         uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    project_id uuid NOT NULL REFERENCES dbt.projects(id) ON DELETE CASCADE,
    run_id     uuid REFERENCES dbt.ci_runs(id) ON DELETE CASCADE,
    sha        text NOT NULL CHECK (sha ~ '^[0-9a-f]{40}$'),
    context    text NOT NULL,
    state      text NOT NULL CHECK (state IN ('pending','success','failure','error')),
    description text NOT NULL DEFAULT '',
    attempts   integer NOT NULL DEFAULT 0,
    next_at    timestamptz NOT NULL DEFAULT now(),
    sent_at    timestamptz,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE INDEX dbt_git_status_outbox_due ON dbt.git_status_outbox (next_at) WHERE sent_at IS NULL;

-- Permissions (declared in `egret-core::rbac`). Every one also needs `dbt:read`; the handlers
-- check both. `ws_admin` gets all four. An editor can see and open change requests and run CI
-- (a developer opens the pull request for their branch); `dbt:ci:preview` reads data from the CI
-- schema and stays with `ws_admin` until the masking behaviour is measured.
INSERT INTO role_permissions (role_id, permission)
SELECT id, p.permission
FROM roles,
     (VALUES ('dbt:cr:read'), ('dbt:cr:create'), ('dbt:ci:run'), ('dbt:ci:preview')) AS p(permission)
WHERE roles.scope = 'workspace' AND roles.name = 'ws_admin'
ON CONFLICT DO NOTHING;
INSERT INTO role_permissions (role_id, permission)
SELECT id, p.permission
FROM roles,
     (VALUES ('dbt:cr:read'), ('dbt:cr:create'), ('dbt:ci:run')) AS p(permission)
WHERE roles.scope = 'workspace' AND roles.name = 'ws_editor'
ON CONFLICT DO NOTHING;
