-- DEMO / TEST ONLY. Marks the connection `dbt-demo-trino` (the demo Trino) as an engine under a Ranger
-- profile, which is all dbt's project check reads (query.databases -> engine_mgmt.engines -> policy.authz_services).
-- The override sets dbt.allow_dev_provisioner, so egret grants no personal schema; the demo Trino has no access control.
INSERT INTO policy.authz_services (name, type, mechanism)
VALUES ('dbt-demo-trino', 'trino', 'ranger')
ON CONFLICT (name) DO NOTHING;

INSERT INTO engine_mgmt.engines (name, type, namespace, warehouse_id, spec, status, authz_service_id)
SELECT 'dbt-demo-trino', 'trino', 'demo', w.id, '{}'::jsonb, 'running', s.id
FROM warehouses w, policy.authz_services s
WHERE w.name = 'demo-warehouse' AND s.name = 'dbt-demo-trino'
ON CONFLICT (name) DO NOTHING;

UPDATE query.databases d SET engine_id = e.id
FROM engine_mgmt.engines e, workspaces ws
WHERE e.name = 'dbt-demo-trino' AND d.name = 'dbt-demo-trino'
  AND ws.slug = :'ws' AND d.workspace_id = ws.id AND d.engine_id IS NULL;
