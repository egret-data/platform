-- 0315_opa_replicas.sql
--
-- Which rules each egret process answers Trino's OPA plugin from. The plugin
-- keeps no rules and never polls, so a change that must be in force before
-- something else happens (a rename of a protected table or column) waits for
-- the processes that answer, as it waits for the polls of Ranger's plugins.
--
-- One row per process and profile. NULL versions: the process holds no rules
-- for the profile and refuses every request on it. A row counts until
-- `counts_until`, which each report moves on; a process that stops without a
-- word is waited for until then.
CREATE TABLE IF NOT EXISTS policy.opa_replicas (
    service_id     bigint      NOT NULL REFERENCES policy.authz_services(id) ON DELETE CASCADE,
    replica        uuid        NOT NULL,
    policy_version bigint,
    tag_version    bigint,
    counts_until   timestamptz NOT NULL,
    PRIMARY KEY (service_id, replica),
    CHECK ((policy_version IS NULL) = (tag_version IS NULL))
);
