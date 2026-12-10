-- dbt Studio P4.3-C: who may deploy to an environment, on top of the static `dbt:deploy`
-- permission (contract §7, Q6). An environment with no row keeps the P4.1 behaviour (anyone with
-- `dbt:deploy`); with at least one row only a caller who matches a row with the right flag may
-- request, approve or roll back there.
--
-- Workspace scoping is by project, with the composite foreign key of 0267, so a row can never name
-- an environment of another project. A role or group is stored by name (as `egret.yml` owners
-- are), a user by id.
CREATE TABLE dbt.environment_access (
    environment_id uuid NOT NULL,
    project_id     uuid NOT NULL,
    principal_kind text NOT NULL CHECK (principal_kind IN ('user','role','group')),
    principal_id   text NOT NULL CHECK (length(principal_id) BETWEEN 1 AND 200),
    can_request    boolean NOT NULL DEFAULT false,
    can_approve    boolean NOT NULL DEFAULT false,
    can_rollback   boolean NOT NULL DEFAULT false,
    created_by     uuid REFERENCES users(id) ON DELETE SET NULL,
    created_at     timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (environment_id, principal_kind, principal_id),
    FOREIGN KEY (environment_id, project_id) REFERENCES dbt.environments (id, project_id) ON DELETE CASCADE
);
CREATE INDEX dbt_environment_access_project ON dbt.environment_access (project_id);
