-- P4.4 (PR b2a): what the partition grid and the pause switch read.
--
-- `partition_state` is the latest state of one partition of a pipeline in an environment. The
-- trigger below keeps it from the runs themselves (queued, running, finished, however it ended:
-- cancel, timeout and the sweeper included), so no code path can forget it. A `missing` key is
-- never stored; the API generates it.
CREATE TABLE dbt.partition_state (
    environment_id uuid NOT NULL,
    project_id     uuid NOT NULL,
    pipeline       text NOT NULL,
    partition_key  text NOT NULL,
    -- Set when a `wait_asset` step holds the partition (later PR).
    asset_key      text,
    status         text NOT NULL CHECK (status IN ('ready','running','queued','failed','waiting_asset')),
    run_id         uuid REFERENCES dbt.job_runs(id) ON DELETE SET NULL,
    release_id     uuid,
    finished_at    timestamptz,
    duration_s     double precision,
    error_short    text,
    backfill_id    uuid,
    updated_at     timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (environment_id, pipeline, partition_key),
    FOREIGN KEY (environment_id, project_id) REFERENCES dbt.environments (id, project_id) ON DELETE CASCADE
);

CREATE FUNCTION dbt.sync_partition_state() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    s text;
BEGIN
    IF NEW.pipeline_name IS NULL OR NEW.partition_key IS NULL THEN
        RETURN NEW;
    END IF;
    s := CASE NEW.status
        WHEN 'queued' THEN 'queued'
        WHEN 'running' THEN 'running'
        WHEN 'success' THEN 'ready'
        ELSE 'failed'
    END;
    INSERT INTO dbt.partition_state AS ps
        (environment_id, project_id, pipeline, partition_key, status, run_id, release_id,
         finished_at, duration_s, error_short, backfill_id, updated_at)
    VALUES
        (NEW.environment_id, NEW.project_id, NEW.pipeline_name, NEW.partition_key, s, NEW.id,
         NEW.release_id, NEW.finished_at,
         CASE WHEN NEW.finished_at IS NOT NULL AND NEW.started_at IS NOT NULL
              THEN EXTRACT(EPOCH FROM NEW.finished_at - NEW.started_at) END,
         CASE WHEN s = 'failed' THEN left(COALESCE(NEW.error, NEW.status), 200) END,
         NEW.backfill_id, now())
    ON CONFLICT (environment_id, pipeline, partition_key) DO UPDATE SET
        status = EXCLUDED.status, run_id = EXCLUDED.run_id, release_id = EXCLUDED.release_id,
        finished_at = EXCLUDED.finished_at, duration_s = EXCLUDED.duration_s,
        error_short = EXCLUDED.error_short, backfill_id = EXCLUDED.backfill_id,
        asset_key = NULL, updated_at = now()
    -- An old run that is touched again never replaces the state a newer run wrote.
    WHERE ps.run_id IS NOT DISTINCT FROM NEW.id
       OR ps.status NOT IN ('queued','running')
       OR NEW.status IN ('queued','running');
    RETURN NEW;
END $$;

CREATE TRIGGER dbt_job_runs_partition_state
    AFTER INSERT OR UPDATE OF status ON dbt.job_runs
    FOR EACH ROW EXECUTE FUNCTION dbt.sync_partition_state();

-- Pause switch of a pipeline in one environment. A row means a decision was taken; `paused`
-- says which. Resuming keeps the row (who and when stay readable in the audit trail).
CREATE TABLE dbt.pipeline_env_state (
    environment_id uuid NOT NULL,
    project_id     uuid NOT NULL,
    pipeline       text NOT NULL,
    paused         boolean NOT NULL,
    paused_by      uuid REFERENCES users(id) ON DELETE SET NULL,
    paused_at      timestamptz,
    reason         text,
    PRIMARY KEY (environment_id, pipeline),
    FOREIGN KEY (environment_id, project_id) REFERENCES dbt.environments (id, project_id) ON DELETE CASCADE
);
