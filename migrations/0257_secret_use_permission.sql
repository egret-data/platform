-- #955 phase 1: `secret:use`, the workspace-scoped right to bind a secret OWNED BY THAT WORKSPACE
-- to an object (today: the git credential of a dbt project) without being able to read it.
--
-- Until now the bind needed the Platform-scoped `secret:read`, which a workspace admin never
-- holds, so only a platform admin could attach a credential. `secret:use` is the self-service
-- right; `secret:read` stays accepted as a fallback for custom roles that already hold it.
--
-- `ws_admin` only, like `workflow:use_secrets` (0160): attaching a credential lets the server
-- present it to a host of the caller's choosing, so editors and viewers do not get it.
-- Custom workspace roles get nothing automatically. `platform_admin` needs no row (its Cedar
-- template is unrestricted).
INSERT INTO role_permissions (role_id, permission)
SELECT id, 'secret:use' FROM roles WHERE scope = 'workspace' AND name = 'ws_admin'
ON CONFLICT DO NOTHING;
