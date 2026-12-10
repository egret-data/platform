-- P4.3-D: custom checks. A run's custom checks are copied from the project policy when the run
-- is queued, so the run keeps the command it started with even if egret.yml changes meanwhile.
ALTER TABLE dbt.ci_checks DROP CONSTRAINT ci_checks_name_check;
ALTER TABLE dbt.ci_checks
    ADD CONSTRAINT ci_checks_name_check CHECK (name ~ '^[a-z0-9][a-z0-9_-]{0,39}$'),
    ADD COLUMN kind text NOT NULL DEFAULT 'builtin' CHECK (kind IN ('builtin','custom')),
    ADD COLUMN command text,
    ADD COLUMN timeout_s integer,
    ADD CONSTRAINT ci_checks_custom_has_command
        CHECK ((kind = 'custom') = (command IS NOT NULL AND timeout_s BETWEEN 1 AND 900));
