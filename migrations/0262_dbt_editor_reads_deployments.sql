-- An editor can see a project's deployment environments, jobs and run history (what a developer
-- sees in dbt Cloud), so the Deploy pages open for them instead of answering 403. Changing or
-- running anything stays with `ws_admin`: `dbt:environment:manage`, `dbt:environment:set_run_as`,
-- `dbt:job:manage`, `dbt:job:run`. Each one is still checked together with `dbt:read`.
-- Run history carries logs and artifacts, which hold compiled SQL: what a person with
-- `dbt:develop` already sees in their own session, for the same project.
INSERT INTO role_permissions (role_id, permission)
SELECT id, p.permission
FROM roles,
     (VALUES ('dbt:environment:read'), ('dbt:job:read'), ('dbt:run:read')) AS p(permission)
WHERE roles.scope = 'workspace' AND roles.name = 'ws_editor'
ON CONFLICT DO NOTHING;
