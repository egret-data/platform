-- A custom check gets the engine token only when egret.yml says `needs_engine: true`; the run
-- keeps the choice it was queued with.
ALTER TABLE dbt.ci_checks ADD COLUMN needs_engine boolean NOT NULL DEFAULT false;
