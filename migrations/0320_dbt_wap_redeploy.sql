-- dbt Studio: rerun the current release through write-audit-publish.
-- A redeploy is a new kind of deployment for the environment's current release; it builds into
-- a fresh `<schema>__r<release>_<build>` schema instead of the release's canonical one.
ALTER TABLE dbt.deployments DROP CONSTRAINT deployments_kind_check;
ALTER TABLE dbt.deployments
    ADD CONSTRAINT deployments_kind_check CHECK (kind IN ('promote','rollback','redeploy'));

-- Build numbers of rerun release schemas; unique, never reused.
CREATE SEQUENCE dbt.wap_build_seq AS bigint START WITH 1 INCREMENT BY 1;
