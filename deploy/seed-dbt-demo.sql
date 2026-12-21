-- DEMO / TEST ONLY. SQL half of the dbt seed run by `just demo-up` and `just demo-up-build` (deploy/demo/seed-dbt.sh, see deploy/demo/dbt/README.md).
-- Idempotent. psql variable :ws is the workspace slug (default `default`).
-- member-sso gets nothing beyond ws_editor, which is what data-team already is in the other workspaces.

-- 1) dbt is off by default per workspace.
INSERT INTO workspace_features (workspace_id, feature, enabled)
SELECT id, 'dbt', true FROM workspaces WHERE slug = :'ws'
ON CONFLICT (workspace_id, feature) DO UPDATE SET enabled = true, updated_at = now();

-- 2) SSO groups, platform-admins -> platform_admin, data-team -> ws_editor in this workspace.
INSERT INTO groups (name, source) VALUES ('platform-admins', 'oidc'), ('data-team', 'oidc')
ON CONFLICT (name) DO NOTHING;

INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type, scope_id, granted_by)
SELECT 'group', g.id, r.id, 'platform', NULL, a.id
FROM groups g
JOIN roles r ON r.scope = 'platform' AND r.name = 'platform_admin'
JOIN users a ON a.email = 'admin@egret.local'
WHERE g.name = 'platform-admins'
  AND NOT EXISTS (SELECT 1 FROM access_grants p WHERE p.principal_type = 'group' AND p.principal_id = g.id
                  AND p.role_id = r.id AND p.scope_type = 'platform');

INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type, scope_id, granted_by)
SELECT 'group', g.id, r.id, 'workspace', w.id, a.id
FROM workspaces w
JOIN groups g ON g.name = 'data-team'
JOIN roles r ON r.scope = 'workspace' AND r.name = 'ws_editor'
JOIN users a ON a.email = 'admin@egret.local'
WHERE w.slug = :'ws'
  AND NOT EXISTS (SELECT 1 FROM access_grants m WHERE m.principal_type = 'group' AND m.principal_id = g.id
                  AND m.role_id = r.id AND m.scope_type = 'workspace' AND m.scope_id = w.id);

-- 3) reviewer@egret.local / Reviewer12345! (local user; the merge gate needs someone other than the author).
INSERT INTO users (provider, email, name, password_hash)
VALUES ('local', 'reviewer@egret.local', 'Demo Reviewer',
        '$argon2id$v=19$m=65536,t=3,p=4$ayQzhcoHItVFstA4rewKow$cweZDMO1GoPqD7YcXiJ7qj1wFNO+YvoUmIXSH8OHzI8')
ON CONFLICT (email) DO NOTHING;

INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type, scope_id, granted_by)
SELECT 'user', u.id, r.id, 'workspace', w.id, a.id
FROM workspaces w
JOIN users u ON u.email = 'reviewer@egret.local'
JOIN roles r ON r.scope = 'workspace' AND r.name = 'ws_editor'
JOIN users a ON a.email = 'admin@egret.local'
WHERE w.slug = :'ws'
  AND NOT EXISTS (SELECT 1 FROM access_grants m WHERE m.principal_type = 'user' AND m.principal_id = u.id
                  AND m.role_id = r.id AND m.scope_type = 'workspace' AND m.scope_id = w.id);
