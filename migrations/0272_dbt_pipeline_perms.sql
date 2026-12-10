-- dbt Studio P4.4-A (contract stage): the two pipeline permissions, declared in
-- `egret-core::rbac`. Nothing else changes in the schema yet: the tables of pipelines, partitions,
-- backfills and pools come with the PRs that use them.
--
-- `ws_admin` only, like `dbt:job:run` and `dbt:job:manage` (0258): Run now and rerun need
-- `pipeline:manage` together with `dbt:job:run`, so giving `pipeline:manage` to an editor would
-- not let them run anything. A custom role gets neither until an admin adds it. Every route also
-- needs `dbt:read`; the handlers check both.
INSERT INTO role_permissions (role_id, permission)
SELECT id, p.permission
FROM roles,
     (VALUES ('pipeline:manage'), ('pipeline:backfill')) AS p(permission)
WHERE roles.scope = 'workspace' AND roles.name = 'ws_admin'
ON CONFLICT DO NOTHING;
