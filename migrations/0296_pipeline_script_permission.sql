-- R1.5 PR 5: the permission to write and release pipelines with `script.container` steps,
-- declared in `egret-core::rbac`.
--
-- `ws_admin` only, like `pipeline:manage` (0272): a step runs a container, so it is an admin's
-- decision to let someone else do it. A custom role gets it only when an admin adds it. The step
-- also needs the workspace feature `workflow_containers` and an image on the allowlist; calling
-- `secret()` in its `env` needs `workflow:use_secrets` as everywhere else.
INSERT INTO role_permissions (role_id, permission)
SELECT id, 'pipeline:script'
FROM roles
WHERE roles.scope = 'workspace' AND roles.name = 'ws_admin'
ON CONFLICT DO NOTHING;
