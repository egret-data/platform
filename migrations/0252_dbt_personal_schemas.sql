-- dbt Studio: durable personal-schema ownership.
--
-- A personal schema is granted once per (user, catalog) and NEVER re-issued to anyone else, even
-- after the user's sessions, the project, or the user's email are gone: the grant on the old
-- tables would otherwise carry over to a different person. No FK to users on purpose: deleting
-- a user must not free the name. UNIQUE (catalog, schema_name) makes concurrent allocation safe.
CREATE TABLE dbt.personal_schemas (
    user_id     uuid NOT NULL,
    catalog     text NOT NULL,
    schema_name text NOT NULL,
    created_at  timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (user_id, catalog),
    UNIQUE (catalog, schema_name)
);

-- Names already in use by sessions of an earlier build keep their owner.
INSERT INTO dbt.personal_schemas (user_id, catalog, schema_name)
SELECT DISTINCT ON (s.user_id, p.dev_catalog) s.user_id, p.dev_catalog, s.personal_schema
FROM dbt.sessions s
JOIN dbt.projects p ON p.id = s.project_id
WHERE s.personal_schema IS NOT NULL
ORDER BY s.user_id, p.dev_catalog, s.started_at
ON CONFLICT DO NOTHING;

-- When the last stop attempt began; a `stopping` row whose stop failed is retried from here.
ALTER TABLE dbt.sessions ADD COLUMN stopping_at timestamptz;
