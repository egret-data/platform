-- dbt Studio P1a-2: projects, per-user sessions, invocations.
--
-- Spec: docs/en/specs/2026-12-04-dbt-studio-design.md section 5. Every row is workspace-scoped
-- (projects carry `workspace_id`; sessions and invocations reach it through their project), and
-- every repo statement filters on it: a foreign id answers "not found", never another
-- workspace's row.
CREATE SCHEMA IF NOT EXISTS dbt;

CREATE TABLE dbt.projects (
    id                 uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    workspace_id       uuid NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    name               text NOT NULL,
    repo_url           text NOT NULL,
    default_branch     text NOT NULL DEFAULT 'main',
    -- Project root inside the repo; '' is the repository root.
    subdirectory       text NOT NULL DEFAULT '',
    -- A secret in this workspace (basic-auth PAT or ssh-auth deploy key); NULL for a public repo.
    git_secret_id      uuid REFERENCES workspace_secrets(id) ON DELETE SET NULL,
    engine_database_id uuid NOT NULL REFERENCES query.databases(id) ON DELETE RESTRICT,
    dev_catalog        text NOT NULL,
    dbt_version        text NOT NULL DEFAULT '1.10',
    created_by         uuid REFERENCES users(id) ON DELETE SET NULL,
    created_at         timestamptz NOT NULL DEFAULT now(),
    updated_at         timestamptz NOT NULL DEFAULT now(),
    UNIQUE (workspace_id, name)
);

CREATE TABLE dbt.sessions (
    id               uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    project_id       uuid NOT NULL REFERENCES dbt.projects(id) ON DELETE CASCADE,
    user_id          uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    state            text NOT NULL DEFAULT 'starting'
                     CHECK (state IN ('starting','provisioning','ready','stopping','stopped','failed')),
    pod_ref          text,
    volume_ref       text,
    branch           text,
    personal_schema  text,
    error            text,
    last_activity_at timestamptz NOT NULL DEFAULT now(),
    started_at       timestamptz NOT NULL DEFAULT now()
);
-- One live session per (user, project); a stopped or failed one may be replaced.
CREATE UNIQUE INDEX dbt_sessions_one_live
    ON dbt.sessions (project_id, user_id)
    WHERE state IN ('starting','provisioning','ready','stopping');

CREATE TABLE dbt.invocations (
    id           uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    session_id   uuid NOT NULL REFERENCES dbt.sessions(id) ON DELETE CASCADE,
    kind         text NOT NULL CHECK (kind IN ('preview','compile','command')),
    argv         text[] NOT NULL DEFAULT '{}',
    git_sha      text,
    status       text NOT NULL DEFAULT 'queued'
                 CHECK (status IN ('queued','running','success','error','cancelled')),
    started_at   timestamptz NOT NULL DEFAULT now(),
    finished_at  timestamptz,
    log_key      text,
    results_key  text,
    summary      jsonb
);
CREATE INDEX dbt_invocations_session ON dbt.invocations (session_id, started_at DESC);
