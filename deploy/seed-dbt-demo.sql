-- DEMO / TEST ONLY. SQL half of `just demo-dbt-up` (deploy/demo/seed-dbt.sh, see deploy/demo/dbt/README.md).
-- Idempotent. psql variable :ws is the workspace slug (default `default`).
-- member-sso gets nothing beyond ws_editor, which is what data-team already is in the other workspaces.

-- 1) dbt is off by default per workspace.
INSERT INTO workspace_features (workspace_id, feature, enabled)
SELECT id, 'dbt', true FROM workspaces WHERE slug = :'ws'
ON CONFLICT (workspace_id, feature) DO UPDATE SET enabled = true, updated_at = now();

-- 2) SSO groups, platform-admins -> platform_admin, data-team -> ws_editor in this workspace.
INSERT INTO groups (name, source) VALUES ('platform-admins', 'oidc'), ('data-team', 'oidc')
ON CONFLICT (name) DO NOTHING;

INSERT INTO platform_role_assignments (principal_type, principal_id, role_id)
SELECT 'group', g.id, r.id FROM groups g
JOIN roles r ON r.scope = 'platform' AND r.name = 'platform_admin'
WHERE g.name = 'platform-admins'
  AND NOT EXISTS (SELECT 1 FROM platform_role_assignments p
                  WHERE p.principal_type = 'group' AND p.principal_id = g.id AND p.role_id = r.id);

INSERT INTO workspace_members (workspace_id, principal_type, principal_id, role, added_by)
SELECT w.id, 'group', g.id, 'ws_editor', a.id
FROM workspaces w
JOIN groups g ON g.name = 'data-team'
JOIN users a ON a.email = 'admin@egret.local'
WHERE w.slug = :'ws'
  AND NOT EXISTS (SELECT 1 FROM workspace_members m
                  WHERE m.workspace_id = w.id AND m.principal_type = 'group' AND m.principal_id = g.id);

-- 3) reviewer@egret.local / Reviewer12345! (local user; the merge gate needs someone other than the author).
INSERT INTO users (provider, email, name, password_hash)
VALUES ('local', 'reviewer@egret.local', 'Demo Reviewer',
        '$argon2id$v=19$m=65536,t=3,p=4$ayQzhcoHItVFstA4rewKow$cweZDMO1GoPqD7YcXiJ7qj1wFNO+YvoUmIXSH8OHzI8')
ON CONFLICT (email) DO NOTHING;

INSERT INTO workspace_members (workspace_id, principal_type, principal_id, role, added_by)
SELECT w.id, 'user', u.id, 'ws_editor', a.id
FROM workspaces w
JOIN users u ON u.email = 'reviewer@egret.local'
JOIN users a ON a.email = 'admin@egret.local'
WHERE w.slug = :'ws'
  AND NOT EXISTS (SELECT 1 FROM workspace_members m
                  WHERE m.workspace_id = w.id AND m.principal_type = 'user' AND m.principal_id = u.id);
