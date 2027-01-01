-- Airflow A2 Task 8: the switches, permissions and sharing of the removed user
-- workflows. 0326 deleted the flows; nothing below can be undone.
--
-- `workflow:use_secrets` and the `workflow_containers` switch stay: dbt pipeline
-- script steps ask for them. `perm.cedar_grants` follows `access_grants` through
-- the trigger of 0240.
DELETE FROM role_permissions    WHERE permission IN ('workflow:read', 'workflow:manage');
DELETE FROM access_grants       WHERE scope_type = 'object' AND object_type = 'workflow';
DELETE FROM analytics.folders   WHERE entity_type = 'flow';
DELETE FROM analytics.bookmarks WHERE entity_type IN ('flow', 'workflow');
DELETE FROM tag_assignments     WHERE object_type = 'workflow';
DELETE FROM workspace_features  WHERE feature IN ('workflows', 'workflow_kestra_plugins');
