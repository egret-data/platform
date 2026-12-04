-- dbt Studio P1a-3a: the dbt version the session server reports at runtime (NULL until ready).
ALTER TABLE dbt.sessions ADD COLUMN dbt_version text;
