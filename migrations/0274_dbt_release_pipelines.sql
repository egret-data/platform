-- P4.4 pipeline as code: the `pipelines/*.yml` files of a release's commit, read once when the
-- release is made. What runs in an environment is the copy stamped here, never the branch.
-- `spec` is NULL when the file does not parse; `errors` is the list of findings (`code`, `path`,
-- `message`) from the same check `POST .../pipelines/validate` runs.
CREATE TABLE dbt.release_pipelines (
    release_id  uuid        NOT NULL,
    project_id  uuid        NOT NULL,
    name        text        NOT NULL,
    path        text        NOT NULL,
    blob_sha    text        NOT NULL,
    spec        jsonb,
    source_yaml text        NOT NULL,
    errors      jsonb       NOT NULL DEFAULT '[]'::jsonb,
    created_at  timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (release_id, name),
    FOREIGN KEY (release_id, project_id) REFERENCES dbt.releases(id, project_id) ON DELETE CASCADE
);
CREATE INDEX dbt_release_pipelines_project ON dbt.release_pipelines (project_id, name);
