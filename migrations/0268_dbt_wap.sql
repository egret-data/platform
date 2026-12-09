-- dbt Studio P4.2 PR-B: write-audit-publish (WAP) per environment, deployment phases, and the
-- reference table that decides which physical `<schema>__r<n>` schemas may be dropped.

-- `enabled`: the environment builds into `<schema>__r<release number>` and publishes views.
-- `adopted`: the tables that already lived in the published schema were moved to the first
-- release schema (spec 4.5). `gc_enabled`: drop schemas nothing needs any more.
ALTER TABLE dbt.environments
    ADD COLUMN wap jsonb NOT NULL
        DEFAULT '{"enabled":false,"adopted":false,"gc_enabled":true}'::jsonb;

-- A deployment moves through granting -> writing -> auditing -> publishing -> gc. A failure keeps
-- the phase it stopped in.
ALTER TABLE dbt.deployments
    ADD COLUMN phase        text CHECK (phase IN ('granting','writing','auditing','publishing','gc')),
    ADD COLUMN failed_phase text CHECK (failed_phase IN ('granting','writing','auditing','publishing','gc')),
    ADD COLUMN wap          jsonb NOT NULL DEFAULT '{}'::jsonb,
    ADD COLUMN run_id       uuid REFERENCES dbt.job_runs(id) ON DELETE SET NULL;

ALTER TABLE dbt.job_runs
    ADD COLUMN deployment_id    uuid REFERENCES dbt.deployments(id) ON DELETE SET NULL,
    ADD COLUMN purpose          text NOT NULL DEFAULT 'job' CHECK (purpose IN ('job','deploy','ci')),
    ADD COLUMN wap_state        text CHECK (wap_state IN ('writing','audited','published','discarded')),
    ADD COLUMN physical_schemas text[] NOT NULL DEFAULT '{}';

-- A release made outside egret's own pipeline (its data may not exist in `__r<n>` form).
ALTER TABLE dbt.releases ADD COLUMN out_of_process boolean NOT NULL DEFAULT false;

-- One row per (release, physical schema) a release's build created. `published_view_count` is how
-- many published views of any environment still point into the schema. A schema is dropped only
-- when no release that an environment still needs refers to it AND that count is 0.
CREATE TABLE dbt.release_schema_refs (
    release_id            uuid NOT NULL REFERENCES dbt.releases(id) ON DELETE CASCADE,
    environment_id        uuid NOT NULL REFERENCES dbt.environments(id) ON DELETE CASCADE,
    schema_name           text NOT NULL,
    published_view_count  integer NOT NULL DEFAULT 0 CHECK (published_view_count >= 0),
    created_at            timestamptz NOT NULL DEFAULT now(),
    dropped_at            timestamptz,
    PRIMARY KEY (release_id, environment_id, schema_name)
);
CREATE INDEX dbt_release_schema_refs_env ON dbt.release_schema_refs (environment_id) WHERE dropped_at IS NULL;
