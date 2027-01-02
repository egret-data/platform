-- Airflow instances Egret installs and runs (design 2027-01-01 §4). The rules a wrong statement
-- must not break are here; the API's checks (the listed namespaces, the environment's type, the
-- pod cap) come on top.
--
-- No column holds free text about a failure: `reason` is a code, and the sentence shown for it is
-- fixed in the server, so a raw error cannot be stored.
CREATE SCHEMA IF NOT EXISTS airflow;

CREATE TABLE airflow.instances (
    id                  uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    name                text NOT NULL CHECK (name ~ '^[a-z0-9]([a-z0-9-]{0,38}[a-z0-9])?$'),
    -- Null only once the instance is `deleted` and its workspace has gone. The CHECK below makes
    -- `SET NULL` refuse the deletion of a workspace whose instance still exists.
    workspace_id        uuid REFERENCES workspaces(id) ON DELETE SET NULL,
    workspace_name      text NOT NULL,
    tier                text NOT NULL CHECK (tier IN ('production', 'non_production')),
    namespace           text NOT NULL,
    desired             text NOT NULL DEFAULT 'running'
                        CHECK (desired IN ('running', 'stopped', 'deleted')),
    delete_data         boolean NOT NULL DEFAULT false,
    max_task_pods       integer NOT NULL CHECK (max_task_pods >= 1),
    generation          bigint NOT NULL DEFAULT 1,
    observed_generation bigint NOT NULL DEFAULT 0,
    phase               text NOT NULL DEFAULT 'waiting'
                        CHECK (phase IN ('waiting', 'checking', 'installing', 'migrating',
                                         'starting', 'running', 'degraded', 'stopping', 'stopped',
                                         'blocked', 'deleting', 'deleted')),
    reason              text CHECK (reason IN ('namespace', 'admission_policy', 'network_policy',
                                               'database_access', 'database_unreachable', 'keys',
                                               'log_store', 'image', 'migration', 'quota')),
    phase_since         timestamptz NOT NULL DEFAULT now(),
    running_image       text,
    running_version     text,
    lease_token         uuid,
    lease_until         timestamptz,
    next_at             timestamptz NOT NULL DEFAULT now(),
    tries               integer NOT NULL DEFAULT 0,
    created_at          timestamptz NOT NULL DEFAULT now(),
    -- What the reconciler last saw. Null: not known.
    running_task_pods   integer CHECK (running_task_pods >= 0),
    namespace_gone      boolean NOT NULL DEFAULT false,
    -- Set once, by the trigger below: the creation steps are over after it.
    first_ran_at        timestamptz,
    CONSTRAINT instances_delete_data_only_on_delete
        CHECK (NOT delete_data OR desired = 'deleted'),
    CONSTRAINT instances_workspace_until_deleted
        CHECK (workspace_id IS NOT NULL OR phase = 'deleted'),
    CONSTRAINT instances_reason_only_blocked
        CHECK (reason IS NULL OR phase = 'blocked')
);

-- A `deleted` row stays as a record; until then its names are taken.
CREATE UNIQUE INDEX instances_name_live
    ON airflow.instances (name) WHERE phase <> 'deleted';
CREATE UNIQUE INDEX instances_namespace_live
    ON airflow.instances (namespace) WHERE phase <> 'deleted';
CREATE UNIQUE INDEX instances_workspace_tier_live
    ON airflow.instances (workspace_id, tier) WHERE phase <> 'deleted';

CREATE FUNCTION airflow.keep_first_run() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    NEW.first_ran_at := now();
    RETURN NEW;
END $$;
CREATE TRIGGER instances_first_run
    BEFORE INSERT OR UPDATE OF phase ON airflow.instances
    FOR EACH ROW WHEN (NEW.phase = 'running' AND NEW.first_ran_at IS NULL)
    EXECUTE FUNCTION airflow.keep_first_run();

-- The parts of a running instance and the walls around it (design §6), as last seen.
CREATE TABLE airflow.instance_components (
    instance_id    uuid NOT NULL REFERENCES airflow.instances(id) ON DELETE CASCADE,
    component      text NOT NULL
                   CHECK (component IN ('api_server', 'scheduler', 'dag_processor', 'triggerer')),
    ready          boolean NOT NULL DEFAULT false,
    replicas       integer CHECK (replicas >= 0),
    ready_replicas integer CHECK (ready_replicas >= 0),
    PRIMARY KEY (instance_id, component)
);

CREATE TABLE airflow.instance_checks (
    instance_id uuid NOT NULL REFERENCES airflow.instances(id) ON DELETE CASCADE,
    check_name  text NOT NULL CHECK (check_name IN ('namespace', 'network', 'database', 'keys',
                                                    'logs', 'api_access', 'task_pods')),
    state       text NOT NULL CHECK (state IN ('passed', 'failed', 'not_checked')),
    checked_at  timestamptz,
    PRIMARY KEY (instance_id, check_name)
);

CREATE TABLE airflow.environment_instances (
    environment_id uuid PRIMARY KEY,
    instance_id    uuid NOT NULL REFERENCES airflow.instances(id) ON DELETE CASCADE,
    project_id     uuid NOT NULL,
    -- No ON DELETE: a mapped environment cannot be deleted, unmap it first.
    CONSTRAINT environment_instances_environment
        FOREIGN KEY (environment_id, project_id) REFERENCES dbt.environments (id, project_id),
    UNIQUE (instance_id, project_id)
);

CREATE TABLE airflow.instance_keys (
    id           uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    instance_id  uuid REFERENCES airflow.instances(id) ON DELETE CASCADE,
    purpose      text NOT NULL CHECK (purpose IN ('exec_signing', 'fernet', 'api_secret',
                                                  'db_password', 'log_store', 'airflow_api')),
    kid          text NOT NULL,
    secret_id    uuid NOT NULL REFERENCES secrets(id),
    state        text NOT NULL CHECK (state IN ('next', 'active', 'retired')),
    created_at   timestamptz NOT NULL DEFAULT now(),
    activated_at timestamptz,
    retired_at   timestamptz,
    -- Only Egret's own key for the Airflow API belongs to no instance.
    CONSTRAINT instance_keys_own CHECK (instance_id IS NOT NULL OR purpose = 'airflow_api')
);
CREATE UNIQUE INDEX instance_keys_one_active
    ON airflow.instance_keys (instance_id, purpose) WHERE state = 'active';
CREATE UNIQUE INDEX instance_keys_one_active_own
    ON airflow.instance_keys (purpose) WHERE state = 'active' AND instance_id IS NULL;
CREATE UNIQUE INDEX instance_keys_kid ON airflow.instance_keys (instance_id, kid);
CREATE UNIQUE INDEX instance_keys_kid_own
    ON airflow.instance_keys (kid) WHERE instance_id IS NULL;

-- What the reconciler did and why it stopped. It keeps the last 200 per instance.
CREATE TABLE airflow.instance_events (
    id          bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    instance_id uuid NOT NULL REFERENCES airflow.instances(id) ON DELETE CASCADE,
    at          timestamptz NOT NULL DEFAULT now(),
    phase       text NOT NULL
                CHECK (phase IN ('waiting', 'checking', 'installing', 'migrating', 'starting',
                                 'running', 'degraded', 'stopping', 'stopped', 'blocked',
                                 'deleting', 'deleted')),
    reason      text CHECK (reason IN ('namespace', 'admission_policy', 'network_policy',
                                       'database_access', 'database_unreachable', 'keys',
                                       'log_store', 'image', 'migration', 'quota'))
);
CREATE INDEX instance_events_by_instance ON airflow.instance_events (instance_id, id DESC);

-- What must stay true between rows. Each side locks the row it depends on, so of two writers at
-- once the second waits and then sees what the first did.

-- A mapping (design §8): one workspace, a type that fits the tier, an instance that is not going.
-- Project first, then environment: the order in which the deletion of a project takes them.
CREATE FUNCTION airflow.check_mapping() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    of_workspace uuid;
    kind         text;
    inst         record;
BEGIN
    SELECT workspace_id INTO of_workspace
      FROM dbt.projects WHERE id = NEW.project_id FOR SHARE;
    SELECT deployment_type INTO kind
      FROM dbt.environments WHERE id = NEW.environment_id AND project_id = NEW.project_id
       FOR SHARE;
    -- No such environment: the foreign key says so.
    IF kind IS NULL THEN
        RETURN NEW;
    END IF;
    SELECT workspace_id, tier, phase, desired INTO inst
      FROM airflow.instances WHERE id = NEW.instance_id FOR SHARE;
    IF NOT FOUND THEN
        RETURN NEW;
    END IF;
    IF inst.workspace_id IS DISTINCT FROM of_workspace THEN
        RAISE EXCEPTION 'the environment and the instance belong to different workspaces'
            USING ERRCODE = 'check_violation', CONSTRAINT = 'environment_instances_one_workspace';
    END IF;
    IF (inst.tier = 'production') <> (kind = 'production') THEN
        RAISE EXCEPTION 'the type of the environment does not fit the tier of the instance'
            USING ERRCODE = 'check_violation', CONSTRAINT = 'environment_instances_tier';
    END IF;
    IF inst.desired = 'deleted' OR inst.phase IN ('deleting', 'deleted') THEN
        RAISE EXCEPTION 'the instance is being deleted'
            USING ERRCODE = 'check_violation',
                  CONSTRAINT = 'environment_instances_instance_going';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER environment_instances_check
    BEFORE INSERT OR UPDATE ON airflow.environment_instances
    FOR EACH ROW EXECUTE FUNCTION airflow.check_mapping();

-- While mapped, an environment keeps its type and project. The row is locked before this runs.
CREATE FUNCTION airflow.keep_mapped_environment() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF EXISTS (SELECT 1 FROM airflow.environment_instances WHERE environment_id = OLD.id) THEN
        RAISE EXCEPTION 'the environment uses an Airflow instance'
            USING ERRCODE = 'check_violation', CONSTRAINT = 'environments_airflow_mapped';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER environments_airflow_mapped
    BEFORE UPDATE OF deployment_type, project_id ON dbt.environments
    FOR EACH ROW WHEN (OLD.deployment_type IS DISTINCT FROM NEW.deployment_type
                       OR OLD.project_id IS DISTINCT FROM NEW.project_id)
    EXECUTE FUNCTION airflow.keep_mapped_environment();

CREATE FUNCTION airflow.keep_mapped_project() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF EXISTS (SELECT 1 FROM airflow.environment_instances WHERE project_id = OLD.id) THEN
        RAISE EXCEPTION 'an environment of the project uses an Airflow instance'
            USING ERRCODE = 'check_violation', CONSTRAINT = 'projects_airflow_mapped';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER projects_airflow_mapped
    BEFORE UPDATE OF workspace_id ON dbt.projects
    FOR EACH ROW WHEN (OLD.workspace_id IS DISTINCT FROM NEW.workspace_id)
    EXECUTE FUNCTION airflow.keep_mapped_project();

CREATE FUNCTION airflow.keep_mapped_instance() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF EXISTS (SELECT 1 FROM airflow.environment_instances WHERE instance_id = OLD.id) THEN
        RAISE EXCEPTION 'environments use the instance'
            USING ERRCODE = 'check_violation', CONSTRAINT = 'instances_mapped';
    END IF;
    RETURN NEW;
END $$;
-- A null workspace is the CHECK's: only a deleted instance may lose it.
CREATE TRIGGER instances_mapped
    BEFORE UPDATE OF workspace_id, tier ON airflow.instances
    FOR EACH ROW WHEN (NEW.workspace_id IS NOT NULL
                       AND (OLD.workspace_id IS DISTINCT FROM NEW.workspace_id
                            OR OLD.tier IS DISTINCT FROM NEW.tier))
    EXECUTE FUNCTION airflow.keep_mapped_instance();

-- An instance is made in, or moved to, an active workspace only.
CREATE FUNCTION airflow.need_active_workspace() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    of_status text;
BEGIN
    SELECT status INTO of_status FROM workspaces WHERE id = NEW.workspace_id FOR SHARE;
    -- No such workspace: the foreign key says so.
    IF of_status <> 'active' THEN
        RAISE EXCEPTION 'the workspace is not active'
            USING ERRCODE = 'check_violation', CONSTRAINT = 'instances_active_workspace';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER instances_active_workspace
    BEFORE INSERT OR UPDATE OF workspace_id ON airflow.instances
    FOR EACH ROW WHEN (NEW.workspace_id IS NOT NULL AND NEW.phase <> 'deleted')
    EXECUTE FUNCTION airflow.need_active_workspace();

-- And such a workspace stays active until its instances are removed.
CREATE FUNCTION airflow.keep_workspace_of_instances() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF EXISTS (SELECT 1 FROM airflow.instances
                WHERE workspace_id = OLD.id AND phase <> 'deleted') THEN
        RAISE EXCEPTION 'the workspace has an Airflow instance'
            USING ERRCODE = 'check_violation', CONSTRAINT = 'workspaces_airflow_instance';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER workspaces_airflow_instance
    BEFORE UPDATE OF status ON workspaces
    FOR EACH ROW WHEN (OLD.status IS DISTINCT FROM NEW.status AND NEW.status <> 'active')
    EXECUTE FUNCTION airflow.keep_workspace_of_instances();
