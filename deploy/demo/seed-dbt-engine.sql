-- DEMO / TEST ONLY. Marks the connection `dbt-demo-trino` (the demo Trino) as an engine under a Ranger
-- profile, which is all dbt's project check reads (query.databases -> engine_mgmt.engines -> policy.authz_services).
-- The override sets dbt.allow_dev_provisioner, so egret grants no personal schema; the demo Trino has no access control.
INSERT INTO policy.authz_services (name, type, mechanism)
VALUES ('dbt-demo-trino', 'trino', 'ranger')
ON CONFLICT (name) DO NOTHING;

INSERT INTO engine_mgmt.engines (name, type, namespace, spec, status, authz_service_id)
SELECT 'dbt-demo-trino', 'trino', 'demo', '{}'::jsonb, 'running', s.id
FROM policy.authz_services s
WHERE s.name = 'dbt-demo-trino'
ON CONFLICT (name) DO NOTHING;

UPDATE query.databases d SET engine_id = e.id
FROM engine_mgmt.engines e, workspaces ws
WHERE e.name = 'dbt-demo-trino' AND d.name = 'dbt-demo-trino'
  AND ws.slug = :'ws' AND d.workspace_id = ws.id AND d.engine_id IS NULL;

-- The connection API drops `options.verify` (ConnOptions has no such field), so it is set straight in the table.
-- dbt reads it from query.databases.options (default true); the trino-tls certificate is self-signed and its
-- names are `githost-stub` and `localhost`, not `trino-tls`, so with verify on the dbt connection would fail.
UPDATE query.databases d SET options = COALESCE(d.options, '{}'::jsonb) || '{"verify":false}'::jsonb
FROM workspaces ws
WHERE d.name = 'dbt-demo-trino' AND ws.slug = :'ws' AND d.workspace_id = ws.id;
