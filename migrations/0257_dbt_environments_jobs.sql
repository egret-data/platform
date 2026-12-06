-- dbt Studio P3 (BE#1): deployment environments and jobs (definitions only; the runner, run
-- history and state land in later steps).
--
-- Workspace scoping is by project: every statement the API runs joins `dbt.projects` on
-- `workspace_id`, so an id from another workspace is "not found". A job and the environments it
-- runs in or defers to must belong to the same project (composite foreign keys).
CREATE TABLE dbt.environments (
    id               uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    project_id       uuid NOT NULL REFERENCES dbt.projects(id) ON DELETE CASCADE,
    name             text NOT NULL,
    deployment_type  text NOT NULL CHECK (deployment_type IN ('staging','production')),
    -- NULL: the project's default branch.
    git_ref          text,
    target_catalog   text NOT NULL,
    target_schema    text NOT NULL,
    dbt_version      text NOT NULL,
    -- Non-secret variables only (names are checked by the API); name -> value.
    env_vars         jsonb NOT NULL DEFAULT '{}'::jsonb,
    -- The engine principal the environment's jobs run as: egret-managed, `svc_dbt_<ws>_<env>`.
    run_as_principal text NOT NULL,
    created_by       uuid REFERENCES users(id) ON DELETE SET NULL,
    created_at       timestamptz NOT NULL DEFAULT now(),
    updated_at       timestamptz NOT NULL DEFAULT now(),
    UNIQUE (project_id, name),
    UNIQUE (id, project_id)
);
-- At most one production environment per project.
CREATE UNIQUE INDEX dbt_environments_one_production
    ON dbt.environments (project_id) WHERE deployment_type = 'production';

CREATE TABLE dbt.jobs (
    id                   uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    project_id           uuid NOT NULL REFERENCES dbt.projects(id) ON DELETE CASCADE,
    environment_id       uuid NOT NULL,
    name                 text NOT NULL,
    enabled              boolean NOT NULL DEFAULT true,
    -- Each entry is one `dbt ...` command line without the leading `dbt`; run in order.
    steps                text[] NOT NULL,
    generate_docs        boolean NOT NULL DEFAULT false,
    defer_environment_id uuid,
    defer_job_id         uuid,
    timeout_s            integer NOT NULL DEFAULT 3600 CHECK (timeout_s BETWEEN 60 AND 86400),
    -- Standard 5-field crontab + IANA zone; both or neither.
    schedule_cron        text,
    schedule_timezone    text,
    -- Whether the run-by-API trigger is on (a manual run needs only `dbt:job:run`).
    api_trigger          boolean NOT NULL DEFAULT false,
    on_overlap           text NOT NULL DEFAULT 'skip' CHECK (on_overlap IN ('skip','queue')),
    notifications        jsonb NOT NULL DEFAULT '{}'::jsonb,
    created_by           uuid REFERENCES users(id) ON DELETE SET NULL,
    created_at           timestamptz NOT NULL DEFAULT now(),
    updated_at           timestamptz NOT NULL DEFAULT now(),
    UNIQUE (project_id, name),
    UNIQUE (id, project_id),
    CHECK ((schedule_cron IS NULL) = (schedule_timezone IS NULL)),
    CHECK (defer_environment_id IS NULL OR defer_job_id IS NULL),
    CHECK (defer_job_id IS NULL OR defer_job_id <> id),
    CHECK (cardinality(steps) BETWEEN 1 AND 20),
    FOREIGN KEY (environment_id, project_id)
        REFERENCES dbt.environments (id, project_id) ON DELETE RESTRICT,
    FOREIGN KEY (defer_environment_id, project_id)
        REFERENCES dbt.environments (id, project_id) ON DELETE RESTRICT,
    FOREIGN KEY (defer_job_id, project_id)
        REFERENCES dbt.jobs (id, project_id) ON DELETE RESTRICT
);
CREATE INDEX dbt_jobs_environment ON dbt.jobs (environment_id);

-- Permissions (declared in `egret-core::rbac`): `ws_admin` only, like `dbt:manage` (0249).
-- Every one also needs `dbt:read`; the handlers check both.
INSERT INTO role_permissions (role_id, permission)
SELECT id, p.permission
FROM roles,
     (VALUES ('dbt:environment:read'), ('dbt:environment:manage'), ('dbt:environment:set_run_as'),
             ('dbt:job:read'), ('dbt:job:manage'), ('dbt:job:run'), ('dbt:run:read')) AS p(permission)
WHERE roles.scope = 'workspace' AND roles.name = 'ws_admin'
ON CONFLICT DO NOTHING;
