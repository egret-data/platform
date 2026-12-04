-- dbt Studio (P1a): permission seeding for the `dbt:*` actions declared in
-- `egret-core::rbac`. The feature key `dbt` is OFF by default (no `workspace_features`
-- row needed); these grants only say who may use it once a platform admin turns it on.
--
-- `dbt:read` (see projects) and `dbt:develop` (own session, edit, run in the personal
-- schema, commit and push a branch) follow `workflow:manage`/`workflow:read` (0132/0133):
-- editor and above, not viewers. `dbt:manage` (create/edit/delete projects, bind a git
-- repository and a credential to an engine) is `ws_admin` only, like
-- `workflow:use_secrets` (0160).
INSERT INTO role_permissions (role_id, permission)
SELECT id, p.permission
FROM roles, (VALUES ('dbt:read'), ('dbt:develop')) AS p(permission)
WHERE roles.scope = 'workspace' AND roles.name IN ('ws_editor', 'ws_admin')
ON CONFLICT DO NOTHING;

INSERT INTO role_permissions (role_id, permission)
SELECT id, 'dbt:manage' FROM roles WHERE scope = 'workspace' AND name = 'ws_admin'
ON CONFLICT DO NOTHING;
