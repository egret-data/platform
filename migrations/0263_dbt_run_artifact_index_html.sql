-- A job with generate_docs keeps the docs site of its run: dbt's static page, stored as `index.html`.
ALTER TABLE dbt.job_run_artifacts DROP CONSTRAINT IF EXISTS job_run_artifacts_name_check;
ALTER TABLE dbt.job_run_artifacts ADD CONSTRAINT job_run_artifacts_name_check
    CHECK (name IN ('manifest.json','run_results.json','catalog.json','sources.json','index.html'));
