-- P4.5 PR-D: the data diff check of a CI run keeps its counts as `data_diff.json`.
-- Counts only, never a row value (`dbt.ci_artifacts` content is read back by the endpoint, which
-- masks per caller).
ALTER TABLE dbt.ci_artifacts DROP CONSTRAINT ci_artifacts_name_check;
ALTER TABLE dbt.ci_artifacts ADD CONSTRAINT ci_artifacts_name_check
    CHECK (name IN ('manifest.json','run_results.json','plan.json','data_diff.json'));
