-- Deployments and tries of dbt projects on Airflow (design 2027-01-02). As in 0333 the rules a
-- wrong statement must not break are here, and no column holds free text about a failure apart
-- from the log of an archive that could not be built.

-- A release, or a commit that is checked or tried, packed for Airflow (design 2027-01-02 §4.1).
CREATE TABLE airflow.archives (
    version     uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    project_id  uuid NOT NULL REFERENCES dbt.projects(id) ON DELETE CASCADE,
    release_id  uuid,
    commit      text NOT NULL CHECK (commit ~ '^[0-9a-f]{40}$'),
    state       text NOT NULL DEFAULT 'building' CHECK (state IN ('building', 'ready', 'failed')),
    sha256      text CHECK (sha256 ~ '^[0-9a-f]{64}$'),
    bytes       bigint CHECK (bytes BETWEEN 1 AND 104857600),
    reason      text CHECK (reason IN ('archive_failed', 'archive_too_large')),
    log_tail    text CHECK (octet_length(log_tail) <= 4096),
    pod_ref     text,
    attempts    smallint NOT NULL DEFAULT 0 CHECK (attempts BETWEEN 0 AND 3),
    next_at     timestamptz NOT NULL DEFAULT now(),
    claim_token uuid,
    lease_until timestamptz,
    created_at  timestamptz NOT NULL DEFAULT now(),
    finished_at timestamptz,
    UNIQUE (version, project_id),
    FOREIGN KEY (release_id, project_id) REFERENCES dbt.releases (id, project_id) ON DELETE CASCADE,
    CONSTRAINT archives_version_is_release CHECK (release_id IS NULL OR version = release_id),
    CONSTRAINT archives_ready CHECK ((state = 'ready') = (sha256 IS NOT NULL)
                                     AND (sha256 IS NULL) = (bytes IS NULL)),
    CONSTRAINT archives_failed CHECK ((state = 'failed') = (reason IS NOT NULL)),
    CONSTRAINT archives_claim CHECK ((claim_token IS NULL) = (lease_until IS NULL))
);
CREATE UNIQUE INDEX archives_commit ON airflow.archives (project_id, commit) WHERE release_id IS NULL;
CREATE INDEX archives_due ON airflow.archives (next_at) WHERE state = 'building';

CREATE TABLE airflow.dag_checks (
    id          uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    project_id  uuid NOT NULL,
    commit      text NOT NULL CHECK (commit ~ '^[0-9a-f]{40}$'),
    version     uuid NOT NULL,
    image       text NOT NULL,
    state       text NOT NULL DEFAULT 'queued'
                CHECK (state IN ('queued', 'running', 'passed', 'failed', 'errored')),
    reason      text CHECK (reason IN ('archive_failed', 'archive_too_large', 'check_timeout',
                                       'check_unavailable', 'result_too_large')),
    seconds     integer CHECK (seconds >= 0),
    result      jsonb CHECK (octet_length(result::text) <= 5242880),
    attempts    smallint NOT NULL DEFAULT 0 CHECK (attempts BETWEEN 0 AND 3),
    next_at     timestamptz NOT NULL DEFAULT now(),
    claim_token uuid,
    lease_until timestamptz,
    created_at  timestamptz NOT NULL DEFAULT now(),
    finished_at timestamptz,
    UNIQUE (version, image),
    FOREIGN KEY (version, project_id) REFERENCES airflow.archives (version, project_id) ON DELETE CASCADE,
    CONSTRAINT dag_checks_reason CHECK ((state = 'errored') = (reason IS NOT NULL)),
    CONSTRAINT dag_checks_claim CHECK ((claim_token IS NULL) = (lease_until IS NULL))
);
CREATE INDEX dag_checks_due ON airflow.dag_checks (next_at) WHERE state IN ('queued', 'running');

-- What an instance loads for a project (§4.2). Made and removed with the mapping.
CREATE TABLE airflow.pointers (
    instance_id     uuid NOT NULL,
    project_id      uuid NOT NULL,
    environment_id  uuid NOT NULL UNIQUE,
    version         uuid REFERENCES airflow.archives (version),
    moved_at        timestamptz,
    confirmed_at    timestamptz,
    holder_kind     text CHECK (holder_kind IN ('deployment', 'try')),
    holder_id       uuid,
    held_since      timestamptz,
    fetched_version uuid,
    fetched_at      timestamptz,
    PRIMARY KEY (instance_id, project_id),
    FOREIGN KEY (instance_id, project_id)
        REFERENCES airflow.environment_instances (instance_id, project_id) ON DELETE CASCADE,
    CONSTRAINT pointers_holder CHECK ((holder_kind IS NULL) = (holder_id IS NULL)
                                      AND (holder_id IS NULL) = (held_since IS NULL))
);

-- The lock on DAG names of an instance. Old and new names stay until a move is confirmed.
CREATE TABLE airflow.instance_dags (
    instance_id uuid NOT NULL,
    dag_id      text NOT NULL CHECK (length(dag_id) BETWEEN 1 AND 250),
    project_id  uuid NOT NULL,
    PRIMARY KEY (instance_id, dag_id),
    FOREIGN KEY (instance_id, project_id)
        REFERENCES airflow.pointers (instance_id, project_id) ON DELETE CASCADE
);

CREATE TABLE airflow.tries (
    id                uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    project_id        uuid NOT NULL,
    environment_id    uuid NOT NULL,
    instance_id       uuid REFERENCES airflow.instances(id) ON DELETE SET NULL,
    version           uuid NOT NULL,
    version_before    uuid,
    release_before    uuid,
    branch            text NOT NULL,
    commit            text NOT NULL CHECK (commit ~ '^[0-9a-f]{40}$'),
    dag_id            text NOT NULL CHECK (length(dag_id) BETWEEN 1 AND 250),
    dag_check_id      uuid REFERENCES airflow.dag_checks(id) ON DELETE SET NULL,
    state             text NOT NULL DEFAULT 'draining'
                      CHECK (state IN ('draining', 'pointing', 'confirming', 'running', 'stopping',
                                       'returning', 'restoring', 'done')),
    outcome           text CHECK (outcome IN ('passed', 'run_failed', 'not_loaded', 'stopped',
                                              'time_limit', 'error')),
    reason            text CHECK (reason IN ('dags_do_not_load', 'not_confirmed', 'airflow_unreachable')),
    scheduling_before jsonb,
    run_id            text,
    tasks             jsonb NOT NULL DEFAULT '[]'::jsonb,
    requested_by      uuid REFERENCES users(id) ON DELETE SET NULL,
    stop_asked_at     timestamptz,
    stopped_by        uuid REFERENCES users(id) ON DELETE SET NULL,
    confirm_seconds   integer NOT NULL DEFAULT 60 CHECK (confirm_seconds BETWEEN 60 AND 300),
    confirm_until     timestamptz,
    run_until         timestamptz,
    next_at           timestamptz NOT NULL DEFAULT now(),
    claim_token       uuid,
    lease_until       timestamptz,
    created_at        timestamptz NOT NULL DEFAULT now(),
    finished_at       timestamptz,
    FOREIGN KEY (environment_id, project_id) REFERENCES dbt.environments (id, project_id) ON DELETE CASCADE,
    CONSTRAINT tries_done CHECK ((state = 'done') = (finished_at IS NOT NULL)
                                 AND (state <> 'done' OR outcome IS NOT NULL)),
    CONSTRAINT tries_claim CHECK ((claim_token IS NULL) = (lease_until IS NULL))
);
CREATE UNIQUE INDEX tries_one_open ON airflow.tries (environment_id) WHERE state <> 'done';
CREATE INDEX tries_newest ON airflow.tries (environment_id, created_at DESC);
CREATE INDEX tries_commit ON airflow.tries (project_id, commit, created_at DESC);

-- What the loop knows about one deployment to an environment with Airflow.
CREATE TABLE airflow.rollouts (
    deployment_id   uuid PRIMARY KEY REFERENCES dbt.deployments(id) ON DELETE CASCADE,
    instance_id     uuid REFERENCES airflow.instances(id) ON DELETE SET NULL,
    version         uuid NOT NULL,
    version_before  uuid,
    dag_check_id    uuid REFERENCES airflow.dag_checks(id) ON DELETE SET NULL,
    code            text CHECK (code IN ('dags_do_not_load', 'dag_id_taken', 'archive_failed',
                                         'archive_too_large', 'not_confirmed', 'airflow_unreachable')),
    confirm_seconds integer NOT NULL DEFAULT 60 CHECK (confirm_seconds BETWEEN 60 AND 300),
    confirm_until   timestamptz,
    next_at         timestamptz NOT NULL DEFAULT now(),
    claim_token     uuid,
    lease_until     timestamptz,
    CONSTRAINT rollouts_claim CHECK ((claim_token IS NULL) = (lease_until IS NULL))
);

-- The lines the two pages draw.
CREATE TABLE airflow.steps (
    id            bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    deployment_id uuid REFERENCES dbt.deployments(id) ON DELETE CASCADE,
    try_id        uuid REFERENCES airflow.tries(id) ON DELETE CASCADE,
    step          text NOT NULL CHECK (step IN ('checking', 'draining', 'pointing', 'confirming',
                                                'starting', 'running', 'stopping', 'returning',
                                                'restoring')),
    state         text NOT NULL CHECK (state IN ('running', 'done', 'failed')),
    started_at    timestamptz NOT NULL DEFAULT now(),
    finished_at   timestamptz,
    code          text,
    done          integer CHECK (done >= 0),
    total         integer CHECK (total >= 0),
    waiting_for   text[] NOT NULL DEFAULT '{}' CHECK (cardinality(waiting_for) <= 5),
    CONSTRAINT steps_one_owner CHECK (num_nonnulls(deployment_id, try_id) = 1),
    CONSTRAINT steps_end CHECK ((state = 'running') = (finished_at IS NULL)),
    UNIQUE (deployment_id, step),
    UNIQUE (try_id, step)
);

ALTER TABLE dbt.projects ADD COLUMN dags_folder text NOT NULL DEFAULT 'dags';
ALTER TABLE dbt.ci_checks
    ADD COLUMN dag_check_id uuid REFERENCES airflow.dag_checks(id) ON DELETE SET NULL;
ALTER TABLE dbt.deployments
    ADD COLUMN waits_for_try uuid REFERENCES airflow.tries(id) ON DELETE SET NULL,
    ADD CONSTRAINT deployments_waits_approved CHECK (waits_for_try IS NULL OR status = 'approved'),
    DROP CONSTRAINT deployments_phase_check,
    DROP CONSTRAINT deployments_failed_phase_check,
    ADD CONSTRAINT deployments_phase_check CHECK (phase IN ('granting', 'writing', 'auditing',
        'publishing', 'gc', 'checking', 'pointing', 'confirming', 'starting', 'returning')),
    ADD CONSTRAINT deployments_failed_phase_check CHECK (failed_phase IN ('granting', 'writing',
        'auditing', 'publishing', 'gc', 'checking', 'pointing', 'confirming', 'starting', 'returning'));

-- A mapping, replaced: safe publish and Airflow exclude each other. The flag is read from the
-- environment's row, which is locked here, so of the two writers the second sees the first.
CREATE OR REPLACE FUNCTION airflow.check_mapping() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    of_workspace uuid;
    kind         text;
    safe_publish boolean;
    inst         record;
BEGIN
    SELECT workspace_id INTO of_workspace
      FROM dbt.projects WHERE id = NEW.project_id FOR SHARE;
    SELECT deployment_type, COALESCE((wap->>'enabled')::boolean, false)
      INTO kind, safe_publish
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
    IF safe_publish THEN
        RAISE EXCEPTION 'the environment uses safe publish'
            USING ERRCODE = 'check_violation',
                  CONSTRAINT = 'environment_instances_safe_publish';
    END IF;
    IF inst.desired = 'deleted' OR inst.phase IN ('deleting', 'deleted') THEN
        RAISE EXCEPTION 'the instance is being deleted'
            USING ERRCODE = 'check_violation',
                  CONSTRAINT = 'environment_instances_instance_going';
    END IF;
    RETURN NEW;
END $$;
-- And the other side. The environment's row is locked before this runs.
CREATE FUNCTION airflow.refuse_safe_publish() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF EXISTS (SELECT 1 FROM airflow.environment_instances WHERE environment_id = OLD.id) THEN
        RAISE EXCEPTION 'the environment uses an Airflow instance'
            USING ERRCODE = 'check_violation',
                  CONSTRAINT = 'environments_airflow_safe_publish';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER environments_airflow_safe_publish
    BEFORE UPDATE OF wap ON dbt.environments
    FOR EACH ROW WHEN (COALESCE((NEW.wap->>'enabled')::boolean, false)
                       AND NOT COALESCE((OLD.wap->>'enabled')::boolean, false))
    EXECUTE FUNCTION airflow.refuse_safe_publish();

-- Every mapping has a pointer. It goes with the mapping by the foreign key above.
CREATE FUNCTION airflow.make_pointer() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO airflow.pointers (instance_id, project_id, environment_id)
    VALUES (NEW.instance_id, NEW.project_id, NEW.environment_id);
    RETURN NULL;
END $$;
CREATE TRIGGER environment_instances_pointer
    AFTER INSERT ON airflow.environment_instances
    FOR EACH ROW EXECUTE FUNCTION airflow.make_pointer();

-- A mapping whose pointer is held stays. The lock makes a holder being taken now count.
CREATE FUNCTION airflow.keep_held_pointer() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    held uuid;
BEGIN
    SELECT holder_id INTO held
      FROM airflow.pointers WHERE environment_id = OLD.environment_id FOR UPDATE;
    IF held IS NOT NULL THEN
        RAISE EXCEPTION 'a deployment or a try is using the instance'
            USING ERRCODE = 'check_violation', CONSTRAINT = 'pointers_held';
    END IF;
    RETURN OLD;
END $$;
CREATE TRIGGER environment_instances_held
    BEFORE DELETE ON airflow.environment_instances
    FOR EACH ROW EXECUTE FUNCTION airflow.keep_held_pointer();

INSERT INTO airflow.pointers (instance_id, project_id, environment_id)
SELECT instance_id, project_id, environment_id FROM airflow.environment_instances;
