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
        CHECK (workspace_id IS NOT NULL OR phase = 'deleted')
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
