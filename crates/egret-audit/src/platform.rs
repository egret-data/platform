//! Audit vocabulary for platform control-plane mutations (KI-134): secrets,
//! storage connections, workspaces, groups (and their members), roles, users,
//! notification settings (SMTP, Slack), engines, catalog registrations and
//! warehouses. Governance (grants, rules, clearances) lives in [`crate::governance`].
//!
//! Every action is `<resource>:<verb>` and names the permission that guards it,
//! so the Action filter and the permission list read the same way. Handlers
//! build events with [`crate::mutation_for`]; `detail` never carries a secret
//! value, a password, an SMTP password, a Slack token, an engine/catalog/warehouse
//! credential, an access key or a connection string: only names, ids and the keys
//! that changed.

pub mod action {
    pub const SECRET_CREATE: &str = "secret:create";
    pub const SECRET_UPDATE: &str = "secret:update";
    pub const SECRET_DELETE: &str = "secret:delete";
    pub const SIGNING_KEY_ROTATE: &str = "signing_key:rotate";
    pub const STORAGE_CREATE: &str = "storage:create";
    pub const STORAGE_UPDATE: &str = "storage:update";
    pub const STORAGE_DELETE: &str = "storage:delete";
    pub const WORKSPACE_CREATE: &str = "workspace:create";
    pub const WORKSPACE_UPDATE: &str = "workspace:update";
    pub const WORKSPACE_ARCHIVE: &str = "workspace:archive";
    pub const WORKSPACE_RESTORE: &str = "workspace:restore";
    pub const GROUP_CREATE: &str = "group:create";
    pub const GROUP_UPDATE: &str = "group:update";
    pub const GROUP_DELETE: &str = "group:delete";
    pub const ROLE_CREATE: &str = "role:create";
    pub const ROLE_UPDATE: &str = "role:update";
    pub const ROLE_DELETE: &str = "role:delete";
    pub const ROLE_SET_PERMISSIONS: &str = "role:set_permissions";
    pub const USER_CREATE: &str = "user:create";
    pub const USER_UPDATE: &str = "user:update";
    pub const USER_RESET_PASSWORD: &str = "user:reset_password";
    pub const SMTP_SAVE: &str = "smtp:save";
    pub const SMTP_DELETE: &str = "smtp:delete";
    pub const SMTP_TEST: &str = "smtp:test";
    pub const SLACK_SAVE: &str = "slack:save";
    pub const SLACK_DELETE: &str = "slack:delete";
    pub const GROUP_ADD_MEMBER: &str = "group:add_member";
    pub const GROUP_REMOVE_MEMBER: &str = "group:remove_member";
    pub const TAG_CREATE: &str = "tag:create";
    pub const TAG_UPDATE: &str = "tag:update";
    pub const TAG_DELETE: &str = "tag:delete";
    pub const ENGINE_CREATE: &str = "engine:create";
    pub const ENGINE_UPDATE: &str = "engine:update";
    pub const ENGINE_DELETE: &str = "engine:delete";
    pub const ENGINE_RESTART: &str = "engine:restart";
    pub const ENGINE_POD_EXEC: &str = "engine:pod_exec";
    pub const ENGINE_SET_WORKSPACES: &str = "engine:set_workspaces";
    pub const ENGINE_ASSIGN_WORKSPACE: &str = "engine:assign_workspace";
    pub const ENGINE_UNASSIGN_WORKSPACE: &str = "engine:unassign_workspace";
    pub const ENGINE_ROTATE_SECRETS: &str = "engine:rotate_secrets";
    pub const ENGINE_ROTATE_RANGER_CREDENTIAL: &str = "engine:rotate_ranger_credential";
    pub const ENGINE_RETIRE_RANGER_CREDENTIAL: &str = "engine:retire_ranger_credential";
    pub const ENGINE_SECURITY_UPGRADE: &str = "engine:security_upgrade";
    pub const ENGINE_QUERY_LOG_SETUP: &str = "engine:query_log_setup";
    pub const ENGINE_KILL_QUERY: &str = "engine:kill_query";
    pub const CATALOG_CREATE: &str = "catalog:create";
    pub const CATALOG_UPDATE: &str = "catalog:update";
    pub const CATALOG_DELETE: &str = "catalog:delete";
    pub const CATALOG_ATTACH: &str = "catalog:attach";
    pub const CATALOG_DETACH: &str = "catalog:detach";
    pub const CATALOG_SET_WORKSPACES: &str = "catalog:set_workspaces";
    pub const CATALOG_REAPPLY: &str = "catalog:reapply";
    pub const CATALOG_APPLY: &str = "catalog:apply";
    pub const WAREHOUSE_CREATE: &str = "warehouse:create";
    pub const WAREHOUSE_DELETE: &str = "warehouse:delete";
    pub const DATABASE_CREATE: &str = "database:create";
    pub const DATABASE_UPDATE: &str = "database:update";
    pub const DATABASE_DELETE: &str = "database:delete";
    pub const AIRFLOW_INSTANCE_CREATE: &str = "airflow_instance:create";
    pub const AIRFLOW_INSTANCE_STOP: &str = "airflow_instance:stop";
    pub const AIRFLOW_INSTANCE_START: &str = "airflow_instance:start";
    pub const AIRFLOW_INSTANCE_CHECK: &str = "airflow_instance:check";
    pub const AIRFLOW_INSTANCE_DELETE: &str = "airflow_instance:delete";
    pub const AIRFLOW_INSTANCE_MAP: &str = "airflow_instance:map_environment";
    pub const AIRFLOW_INSTANCE_UNMAP: &str = "airflow_instance:unmap_environment";
    pub const AIRFLOW_KEY_ROTATE: &str = "airflow_key:rotate";
}

pub mod resource {
    pub const SECRET: &str = "secret";
    pub const SIGNING_KEY: &str = "signing_key";
    pub const STORAGE: &str = "storage";
    pub const WORKSPACE: &str = "workspace";
    pub const GROUP: &str = "group";
    pub const ROLE: &str = "role";
    pub const USER: &str = "user";
    pub const NOTIFICATION_SETTINGS: &str = "notification_settings";
    pub const TAG: &str = "tag";
    pub const ENGINE: &str = "engine";
    pub const CATALOG: &str = "catalog";
    pub const WAREHOUSE: &str = "warehouse";
    pub const DATABASE: &str = "database";
    pub const AIRFLOW_INSTANCE: &str = "airflow_instance";
    pub const AIRFLOW_KEY: &str = "airflow_key";
}

/// Every action [`action`] defines, once. The Action filter offers these (with
/// the governance and legacy names) so nobody has to know the exact string.
pub const PLATFORM_ACTIONS: &[&str] = &[
    action::SECRET_CREATE,
    action::SECRET_UPDATE,
    action::SECRET_DELETE,
    action::STORAGE_CREATE,
    action::STORAGE_UPDATE,
    action::STORAGE_DELETE,
    action::WORKSPACE_CREATE,
    action::WORKSPACE_UPDATE,
    action::WORKSPACE_ARCHIVE,
    action::WORKSPACE_RESTORE,
    action::GROUP_CREATE,
    action::GROUP_UPDATE,
    action::GROUP_DELETE,
    action::ROLE_CREATE,
    action::ROLE_UPDATE,
    action::ROLE_DELETE,
    action::ROLE_SET_PERMISSIONS,
    action::USER_CREATE,
    action::USER_UPDATE,
    action::USER_RESET_PASSWORD,
    action::SMTP_SAVE,
    action::SMTP_DELETE,
    action::SMTP_TEST,
    action::SLACK_SAVE,
    action::SLACK_DELETE,
    action::GROUP_ADD_MEMBER,
    action::GROUP_REMOVE_MEMBER,
    action::TAG_CREATE,
    action::TAG_UPDATE,
    action::TAG_DELETE,
    action::ENGINE_CREATE,
    action::ENGINE_UPDATE,
    action::ENGINE_DELETE,
    action::ENGINE_RESTART,
    action::ENGINE_POD_EXEC,
    action::ENGINE_SET_WORKSPACES,
    action::ENGINE_ASSIGN_WORKSPACE,
    action::ENGINE_UNASSIGN_WORKSPACE,
    action::ENGINE_ROTATE_SECRETS,
    action::ENGINE_ROTATE_RANGER_CREDENTIAL,
    action::ENGINE_RETIRE_RANGER_CREDENTIAL,
    action::ENGINE_SECURITY_UPGRADE,
    action::ENGINE_QUERY_LOG_SETUP,
    action::ENGINE_KILL_QUERY,
    action::CATALOG_CREATE,
    action::CATALOG_UPDATE,
    action::CATALOG_DELETE,
    action::CATALOG_ATTACH,
    action::CATALOG_DETACH,
    action::CATALOG_SET_WORKSPACES,
    action::CATALOG_REAPPLY,
    action::CATALOG_APPLY,
    action::WAREHOUSE_CREATE,
    action::WAREHOUSE_DELETE,
    action::DATABASE_CREATE,
    action::DATABASE_UPDATE,
    action::DATABASE_DELETE,
    action::AIRFLOW_INSTANCE_CREATE,
    action::AIRFLOW_INSTANCE_STOP,
    action::AIRFLOW_INSTANCE_START,
    action::AIRFLOW_INSTANCE_CHECK,
    action::AIRFLOW_INSTANCE_DELETE,
    action::AIRFLOW_INSTANCE_MAP,
    action::AIRFLOW_INSTANCE_UNMAP,
    action::AIRFLOW_KEY_ROTATE,
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actions_are_unique_and_resource_verb_shaped() {
        let mut seen = std::collections::HashSet::new();
        for a in PLATFORM_ACTIONS {
            assert!(seen.insert(*a), "duplicate {a}");
            let (r, v) = a.split_once(':').expect("resource:verb");
            assert!(!r.is_empty() && !v.is_empty(), "{a}");
        }
    }

    #[test]
    fn no_overlap_with_governance_actions() {
        for a in PLATFORM_ACTIONS {
            assert!(
                !crate::governance::GOVERNANCE_ACTIONS.contains(a),
                "{a} is also a governance action"
            );
        }
    }
}
