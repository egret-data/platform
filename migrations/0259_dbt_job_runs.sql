-- dbt Studio P3 (BE#2): job runs, their steps, step logs and artifacts.
--
-- Workspace scoping is by project, as for jobs: every statement joins `dbt.projects` on
-- `workspace_id`, so a run id from another workspace is "not found".
CREATE TABLE dbt.job_runs (
    id              uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    project_id      uuid NOT NULL REFERENCES dbt.projects(id) ON DELETE CASCADE,
    job_id          uuid NOT NULL,
    environment_id  uuid NOT NULL,
    status          text NOT NULL DEFAULT 'queued'
                    CHECK (status IN ('queued','running','success','error','cancelled','timed_out')),
    -- Commit the run checked out; set when it starts.
    git_sha         text,
    -- Overrides of a manual run (`dbt:job:manage` only); NULL: the job's and environment's own.
    git_ref         text,
    steps_override  text[],
    triggered_kind  text NOT NULL CHECK (triggered_kind IN ('user','schedule','api')),
    triggered_user  uuid REFERENCES users(id) ON DELETE SET NULL,
    queued_at       timestamptz NOT NULL DEFAULT now(),
    started_at      timestamptz,
    finished_at     timestamptz,
    error           text,
    overlap_skipped boolean NOT NULL DEFAULT false,
    -- The ephemeral pod (and its Secret) of the run; NULL before it starts and after cleanup.
    pod_ref         text,
    cancel_requested boolean NOT NULL DEFAULT false,
    -- Lease (several egret replicas share this table): the replica that drives a running run
    -- names itself in `claimed_by` and bumps `heartbeat_at` while it does. Only a run whose
    -- heartbeat is overdue is anybody's to reap.
    claimed_by      text,
    heartbeat_at    timestamptz,
    FOREIGN KEY (job_id, project_id) REFERENCES dbt.jobs (id, project_id) ON DELETE CASCADE,
    FOREIGN KEY (environment_id, project_id) REFERENCES dbt.environments (id, project_id)
        ON DELETE CASCADE,
    UNIQUE (id, project_id)
);
CREATE INDEX dbt_job_runs_project_queued ON dbt.job_runs (project_id, queued_at DESC, id DESC);
CREATE INDEX dbt_job_runs_job_queued ON dbt.job_runs (job_id, queued_at DESC, id DESC);
CREATE INDEX dbt_job_runs_active ON dbt.job_runs (status) WHERE status IN ('queued','running');
-- One run of a job runs at a time unless on_overlap = queue (then the later ones wait `queued`).
CREATE UNIQUE INDEX dbt_job_runs_one_running_per_job ON dbt.job_runs (job_id) WHERE status = 'running';

CREATE TABLE dbt.job_run_steps (
    run_id        uuid NOT NULL REFERENCES dbt.job_runs(id) ON DELETE CASCADE,
    idx           integer NOT NULL,
    command       text NOT NULL,
    status        text NOT NULL DEFAULT 'queued'
                  CHECK (status IN ('queued','running','success','error','cancelled','timed_out')),
    started_at    timestamptz,
    finished_at   timestamptz,
    PRIMARY KEY (run_id, idx)
);

CREATE TABLE dbt.job_run_step_logs (
    run_id   uuid NOT NULL,
    idx      integer NOT NULL,
    seq      bigint NOT NULL,
    ts       timestamptz NOT NULL DEFAULT now(),
    level    text NOT NULL,
    message  text NOT NULL,
    PRIMARY KEY (run_id, idx, seq),
    FOREIGN KEY (run_id, idx) REFERENCES dbt.job_run_steps (run_id, idx) ON DELETE CASCADE
);

-- Only the four known names; the content is read through the run, never by a stored path.
CREATE TABLE dbt.job_run_artifacts (
    run_id   uuid NOT NULL REFERENCES dbt.job_runs(id) ON DELETE CASCADE,
    name     text NOT NULL CHECK (name IN ('manifest.json','run_results.json','catalog.json','sources.json')),
    size     bigint NOT NULL,
    content  bytea NOT NULL,
    PRIMARY KEY (run_id, name)
);
