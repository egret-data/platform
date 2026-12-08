-- dbt Studio P4.1: releases, deployments (promote / rollback with approval), the environment's
-- pinned release and promotion policy, and the release a run executed.
--
-- Workspace scoping is by project, as for environments, jobs and runs.

-- A release is immutable: one commit of a project, with the manifest `dbt parse` produced.
CREATE TABLE dbt.releases (
    id                   uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    project_id           uuid NOT NULL REFERENCES dbt.projects(id) ON DELETE CASCADE,
    -- Per-project sequence, shown as `r<number>`; the physical schema name uses it.
    number               integer NOT NULL CHECK (number > 0),
    sha                  text NOT NULL CHECK (sha ~ '^[0-9a-f]{40}$'),
    -- Author of the commit, for the self-approval rule (not part of the API response).
    commit_author        text,
    dbt_version          text NOT NULL,
    image_digest         text,
    -- The stored manifest (a `dbt.job_run_artifacts`-style blob); NULL while it is produced.
    manifest_artifact_id uuid,
    -- Change request numbers read from the commit message (`#N`); empty when none.
    change_requests      integer[] NOT NULL DEFAULT '{}',
    -- Commits since the previous release (or the last few), read once when the release is made.
    changelog            jsonb NOT NULL DEFAULT '[]'::jsonb,
    source               text NOT NULL CHECK (source IN ('ci','manual')),
    created_by           uuid REFERENCES users(id) ON DELETE SET NULL,
    created_at           timestamptz NOT NULL DEFAULT now(),
    UNIQUE (project_id, number),
    UNIQUE (project_id, sha),
    UNIQUE (id, project_id)
);
CREATE INDEX dbt_releases_project_newest ON dbt.releases (project_id, number DESC);

-- The environment's pinned release and its promotion policy. A release cannot be deleted while
-- an environment runs it. Policy shape: see `DbtPromotionPolicy`; validated by the API.
ALTER TABLE dbt.environments
    ADD COLUMN release_id uuid,
    ADD COLUMN promotion_policy jsonb NOT NULL DEFAULT
        '{"mode":"manual","source_env":null,"required_approvals":0,"allow_self_approval":false,"wait_minutes":0,"freeze_windows":[]}'::jsonb,
    ADD CONSTRAINT dbt_environments_release_fk FOREIGN KEY (release_id, project_id)
        REFERENCES dbt.releases (id, project_id) ON DELETE RESTRICT;

-- One change of an environment's release. `superseded` is the former `active` one.
CREATE TABLE dbt.deployments (
    id                 uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    project_id         uuid NOT NULL REFERENCES dbt.projects(id) ON DELETE CASCADE,
    environment_id     uuid NOT NULL,
    release_id         uuid NOT NULL,
    -- The release the environment ran before; NULL for its first deployment.
    from_release_id    uuid,
    kind               text NOT NULL CHECK (kind IN ('promote','rollback')),
    status             text NOT NULL DEFAULT 'pending_approval'
                       CHECK (status IN ('pending_approval','approved','deploying','active',
                                         'failed','rejected','cancelled','superseded')),
    note               text,
    -- Copied from the policy when requested, so a later policy change does not move the bar.
    required_approvals integer NOT NULL DEFAULT 0 CHECK (required_approvals BETWEEN 0 AND 3),
    requested_by       uuid REFERENCES users(id) ON DELETE SET NULL,
    requested_at       timestamptz NOT NULL DEFAULT now(),
    started_at         timestamptz,
    finished_at        timestamptz,
    error              text,
    -- Set when the last approval lands and the policy has `wait_minutes`: the deployment stays
    -- `approved` until then.
    activate_at        timestamptz,
    updated_at         timestamptz NOT NULL DEFAULT now(),
    FOREIGN KEY (environment_id, project_id)
        REFERENCES dbt.environments (id, project_id) ON DELETE CASCADE,
    FOREIGN KEY (release_id, project_id)
        REFERENCES dbt.releases (id, project_id) ON DELETE RESTRICT,
    UNIQUE (id, project_id)
);
CREATE INDEX dbt_deployments_project_newest ON dbt.deployments (project_id, requested_at DESC, id DESC);
CREATE INDEX dbt_deployments_env_newest ON dbt.deployments (environment_id, requested_at DESC, id DESC);
-- Deploy queue: one open deployment per environment.
CREATE UNIQUE INDEX dbt_deployments_one_open_per_env ON dbt.deployments (environment_id)
    WHERE status IN ('pending_approval','approved','deploying');
-- At most one `active` deployment per environment.
CREATE UNIQUE INDEX dbt_deployments_one_active_per_env ON dbt.deployments (environment_id)
    WHERE status = 'active';

CREATE TABLE dbt.deployment_approvals (
    deployment_id uuid NOT NULL REFERENCES dbt.deployments(id) ON DELETE CASCADE,
    user_id       uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    decision      text NOT NULL CHECK (decision IN ('approve','reject')),
    reason        text,
    created_at    timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (deployment_id, user_id)
);

-- Existing environments: production ones need one approval from someone else; the others follow
-- their source environment without approval (the source is set per environment afterwards).
UPDATE dbt.environments
SET promotion_policy = CASE
    WHEN lower(name) IN ('prod','production') OR deployment_type = 'production'
    THEN '{"mode":"manual","source_env":null,"required_approvals":1,"allow_self_approval":false,"wait_minutes":0,"freeze_windows":[]}'::jsonb
    ELSE '{"mode":"auto","source_env":null,"required_approvals":0,"allow_self_approval":false,"wait_minutes":0,"freeze_windows":[]}'::jsonb
END;

-- dev → staging → prod: an existing `staging` environment follows the project's `dev`.
UPDATE dbt.environments e
SET promotion_policy = jsonb_set(e.promotion_policy, '{source_env}', to_jsonb(s.id::text))
FROM dbt.environments s
WHERE s.id = (SELECT d.id FROM dbt.environments d
              WHERE d.project_id = e.project_id AND lower(d.name) IN ('dev','development')
              ORDER BY d.name LIMIT 1)
  AND lower(e.name) IN ('staging','stage')
  AND e.promotion_policy->>'mode' = 'auto';

-- The release a run executed (its pinned environment's, fixed when the run starts). The commit it
-- checked out is the existing `git_sha`.
ALTER TABLE dbt.job_runs ADD COLUMN release_id uuid;
ALTER TABLE dbt.job_runs
    ADD CONSTRAINT dbt_job_runs_release_fk FOREIGN KEY (release_id, project_id)
        REFERENCES dbt.releases (id, project_id) ON DELETE RESTRICT;

-- Permissions (declared in `egret-core::rbac`): `ws_admin` only, like the P3 ones (0258). Every
-- one also needs `dbt:read`; the handlers check both.
INSERT INTO role_permissions (role_id, permission)
SELECT id, p.permission
FROM roles,
     (VALUES ('dbt:release:read'), ('dbt:release:create'), ('dbt:deploy'),
             ('dbt:policy:manage')) AS p(permission)
WHERE roles.scope = 'workspace' AND roles.name = 'ws_admin'
ON CONFLICT DO NOTHING;
