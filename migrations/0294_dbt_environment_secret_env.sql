-- G16: environment secret_env, variable name -> NAME of a workspace secret. Only names are
-- stored; the value is read from the secret store when a run starts.
ALTER TABLE dbt.environments
    ADD COLUMN secret_env jsonb NOT NULL DEFAULT '{}'::jsonb;
