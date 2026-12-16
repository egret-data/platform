-- G8: the permission to write and release pipelines with `dbt.run_operation` steps, declared in
-- `egret-core::rbac`.
--
-- `ws_admin` only, like `pipeline:script` (0296): a step runs a macro of the project against the
-- warehouse, so it is an admin's decision to let someone else do it. A custom role gets it only
-- when an admin adds it. The macro must also be listed in `run_operations` of the project's
-- `egret.yml`.
INSERT INTO role_permissions (role_id, permission)
SELECT id, 'pipeline:run_operation'
FROM roles
WHERE roles.scope = 'workspace' AND roles.name = 'ws_admin'
ON CONFLICT DO NOTHING;
