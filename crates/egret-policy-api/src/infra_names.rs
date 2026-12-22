//! The ONLY place egret's own infrastructure policy names are spelled.
//!
//! Five shapes exist, from three producers. The `all - …` shape is egret's
//! only on Trino profiles, and the query-log shapes (3) only on StarRocks
//! profiles; see [`is_egret_infrastructure_policy`].
//!
//! 1. `egret_policy::default_policies::build_default_policies` mints
//!    `"{prefix} - {resource, chain, ...}"`, once per resource hierarchy, with
//!    the prefix [`ADMIN_ALL_ACCESS_NAME_PREFIX`] (the per-admin seeding) or
//!    [`DEFAULT_ALL_ACCESS_NAME_PREFIX`] (the group-granted default set).
//! 2. `egret_engine_mgmt::delegator_policy` mints exactly four fixed names:
//!    the delegator's [`IMPERSONATE_POLICY_NAME`] (impersonate engines only)
//!    and the per-user baseline every delegating Trino engine gets,
//!    [`SELF_IMPERSONATE_POLICY_NAME`], [`EXECUTE_QUERY_POLICY_NAME`] and
//!    [`QUERY_TIMEOUT_POLICY_NAME`].
//! 3. The StarRocks query log: the loader's allow
//!    [`QUERY_LOG_LOADER_POLICY_NAME`] (`infra_bodies::query_log_loader_policy`)
//!    and the guard `"{QUERY_LOG_GUARD_NAME_PREFIX} - {resource, chain, ...}"`
//!    (`default_policies::query_log_guard_bodies`), both rendered by the
//!    permission IR's infrastructure statements.
//!
//! **Why this list lives here and not beside either producer.** The predicate
//! has to cover both, and this leaf contract crate is the only one all three
//! consumers can import in production: `egret-engine-mgmt` reaches the policy
//! seam only through `egret-policy-api` (`egret-policy` is a dev-dependency
//! there by design), and `egret-policy` and `egret-perm-compile` depend on it
//! too. It is re-exported as `egret_policy::infra_names`. A copy of this list
//! anywhere else would be a second spelling of one fact, which is the failure
//! this programme reproduced five times on the branch merged as #656 — two
//! guards that must agree, written to different shapes.
//!
//! **This predicate is a BACKFILL and a CROSS-CHECK, not the enforcement.**
//! Enforcement is `policy.authz_policies.managed_by`, a column, because a
//! predicate over a name is defeated by a rename and a column is not. This
//! function exists to compute the column's initial value and to assert, in a
//! test, that the column and the names still agree.

/// Name prefix of the per-admin all-access policies
/// (`admin_all_access_bodies` → `build_default_policies(..., "egret-admin", ...)`,
/// written by convergence, `egret_perm_compile::infra`).
pub const ADMIN_ALL_ACCESS_NAME_PREFIX: &str = "egret-admin";

/// Name prefix of the group-granted default policy set
/// (`seed_default_trino_policies` → `build_default_policies(..., "all", ...)`).
///
/// ⚠ Do not confuse this with the access-type alias **also** spelled `all`,
/// which `default_policies::all_access_types` filters out of a grant set. That
/// one is an entry in the service-def's `accessTypes`; this one is a policy
/// name prefix. They are unrelated and a sweep that treats them as one string
/// breaks the access-type filter without failing a test.
pub const DEFAULT_ALL_ACCESS_NAME_PREFIX: &str = "all";

/// The delegator's impersonation policy. Moved here from
/// `egret_engine_mgmt::delegator_policy` so this list has one home; that module
/// re-exports it, so its own callers are unchanged.
pub const IMPERSONATE_POLICY_NAME: &str = "egret-delegator-impersonate";

/// The per-user `query_max_run_time` policy (`systemproperty`, `alter`,
/// users `{USER}`). Same move, same reason. Its name predates the per-user
/// baseline, when only impersonate engines got it; it is now part of that
/// baseline on every delegating Trino engine.
pub const QUERY_TIMEOUT_POLICY_NAME: &str = "egret-query-timeout";

/// Per-user baseline: each user may become THEMSELF (`trinouser = {USER}`,
/// `impersonate`, users `{USER}`). Trino 483's Ranger plugin implements
/// `checkCanSetUser` as this check and runs it on every session, even when
/// principal == user (DG Task 6b, live result §4.8).
pub const SELF_IMPERSONATE_POLICY_NAME: &str = "egret-user-impersonate-self";

/// Per-user baseline: each user may execute queries (`queryid = *`,
/// `execute`, users `{USER}`) — Trino's `checkCanExecuteQuery`.
pub const EXECUTE_QUERY_POLICY_NAME: &str = "egret-user-execute-query";

/// Per-user baseline: each user may read Trino's `system.metadata` schema
/// (`catalog = system`, `schema = metadata`, `select`, users `{USER}`).
/// dbt-trino lists relations through `system.metadata.*`; Trino filters those
/// rows by what the asker may already see, so this exposes nothing new.
pub const SYSTEM_METADATA_POLICY_NAME: &str = "egret-user-system-metadata";

/// The native monitor's allow: `egret-monitor` may `impersonate` any
/// `trinouser`, which is how Trino's Ranger plugin authorises viewing
/// (`checkCanViewQueryOwnedBy`) and killing (`checkCanKillQueryOwnedBy`) a
/// query owned by that user. Trino profiles only.
pub const MONITOR_VIEW_QUERIES_POLICY_NAME: &str = "egret-monitor-view-queries";

/// The delegator's allow: `egret_delegator` may `select` (and `use` to reach
/// it) the snapshot-pin columns (`snapshot_id`, `is_current_ancestor`,
/// `made_current_at`) of any `*$history` table, nothing else. Sheets
/// reads a tab's snapshot pin as the engine's service identity and then runs
/// every data query as the viewer. Trino profiles with an impersonate engine
/// only (`infra_bodies::delegator_snapshot_read_policy`).
pub const DELEGATOR_SNAPSHOT_READ_POLICY_NAME: &str = "egret-delegator-history-snapshot";

/// The StarRocks AuditLoader's allow: `insert` on the query-log table for
/// `egret_core::engine_principals::QUERY_LOG_LOADER_PRINCIPAL`
/// (`infra_bodies::query_log_loader_policy`). StarRocks profiles only.
pub const QUERY_LOG_LOADER_POLICY_NAME: &str = "egret-query-log-loader";

/// Name prefix of the query-log guard, one row per StarRocks resource
/// hierarchy under `database` (`default_policies::query_log_guard_bodies`),
/// spelled `"{prefix} - {resource, chain, ...}"` like the seeded sets.
/// StarRocks profiles only.
pub const QUERY_LOG_GUARD_NAME_PREFIX: &str = "egret-query-log-guard";

/// The database the StarRocks AuditLoader plugin writes the query log into.
pub const QUERY_LOG_DATABASE: &str = "starrocks_audit_db__";

/// The table the StarRocks AuditLoader plugin writes the query log into.
pub const QUERY_LOG_TABLE: &str = "starrocks_audit_tbl__";

/// The one service type the query-log loader and guard are infrastructure on.
const QUERY_LOG_SERVICE_TYPE: &str = "starrocks";

/// The separator `build_default_policies` puts between the prefix and the
/// resource chain: `format!("{} - {}", name_prefix, names.join(", "))`. Matching
/// on the prefix alone would claim an operator's `"all-hands-reporting"` as
/// infrastructure and lock them out of it.
const SEEDED_NAME_SEPARATOR: &str = " - ";

/// The one service type the [`DEFAULT_ALL_ACCESS_NAME_PREFIX`] set is
/// infrastructure on. `seed_default_trino_policies` builds that set from the
/// Trino service-def only, and refuses any other profile type, so an
/// `all - …` row on a StarRocks (or any other) profile was never minted by
/// egret: it is an operator's policy, or a pre-0180 leftover of the old
/// unguarded seeder that the real plugin rejects and the operator must be able
/// to delete. Equal to `egret_policy::service_def::TRINO_DEF_NAME`, which a
/// test in `egret-policy` pins (this leaf crate cannot import it).
pub const DEFAULT_ALL_ACCESS_SERVICE_TYPE: &str = "trino";

/// Whether a policy named `name` on a profile of type `service_type` is one
/// egret's own plumbing minted.
///
/// The type matters for one shape only. The four fixed names and the
/// `egret-admin - …` per-admin set are infrastructure on EVERY type (the
/// per-admin set is written StarRocks-shaped on StarRocks profiles, by
/// convergence from `admin_all_access_bodies("starrocks", …)`, and unlocking
/// it would let an operator lock every admin out). The `all - …` default set is
/// infrastructure only on [`DEFAULT_ALL_ACCESS_SERVICE_TYPE`]. There is
/// deliberately no name-only variant: two predicates would be two spellings.
pub fn is_egret_infrastructure_policy(service_type: &str, name: &str) -> bool {
    name == IMPERSONATE_POLICY_NAME
        || name == QUERY_TIMEOUT_POLICY_NAME
        || name == SELF_IMPERSONATE_POLICY_NAME
        || name == EXECUTE_QUERY_POLICY_NAME
        || name == SYSTEM_METADATA_POLICY_NAME
        || name == MONITOR_VIEW_QUERIES_POLICY_NAME
        || name == DELEGATOR_SNAPSHOT_READ_POLICY_NAME
        || is_seeded_hierarchy_name(name, ADMIN_ALL_ACCESS_NAME_PREFIX)
        || (service_type == DEFAULT_ALL_ACCESS_SERVICE_TYPE
            && is_seeded_hierarchy_name(name, DEFAULT_ALL_ACCESS_NAME_PREFIX))
        || (service_type == QUERY_LOG_SERVICE_TYPE && is_query_log_name(name))
}

/// Whether `name` is the query-log loader or one of the query-log guard rows.
fn is_query_log_name(name: &str) -> bool {
    name == QUERY_LOG_LOADER_POLICY_NAME
        || is_seeded_hierarchy_name(name, QUERY_LOG_GUARD_NAME_PREFIX)
}

/// Whether `name` is one of the `egret-admin - …` per-admin all-access
/// policies `build_default_policies` mints, one per resource hierarchy.
pub fn is_admin_all_access_policy_name(name: &str) -> bool {
    is_seeded_hierarchy_name(name, ADMIN_ALL_ACCESS_NAME_PREFIX)
}

fn is_seeded_hierarchy_name(name: &str, prefix: &str) -> bool {
    match name.strip_prefix(prefix) {
        Some(rest) => rest.starts_with(SEEDED_NAME_SEPARATOR),
        None => false,
    }
}

/// Whether a policy named `name` on a profile of type `service_type` is one
/// of the infrastructure policies the permission IR owns (governance SP2a):
/// an `egret-admin - …` row or one of the four fixed names on any type, and
/// the query-log loader or an `egret-query-log-guard - …` row on a
/// `starrocks` profile only. Convergence reads, writes and deletes exactly
/// these. The `all - …` default set is deliberately NOT one: it stays outside
/// the IR, written only by its own route.
///
/// The type matters for the same reason it does in
/// [`is_egret_infrastructure_policy`]: on a Trino profile the query-log names
/// are not reserved, so a row under one is a human's, and convergence must
/// neither adopt nor delete it.
pub fn is_ir_infra_name(service_type: &str, name: &str) -> bool {
    is_admin_all_access_policy_name(name)
        || name == IMPERSONATE_POLICY_NAME
        || name == SELF_IMPERSONATE_POLICY_NAME
        || name == EXECUTE_QUERY_POLICY_NAME
        || name == SYSTEM_METADATA_POLICY_NAME
        || name == QUERY_TIMEOUT_POLICY_NAME
        || name == MONITOR_VIEW_QUERIES_POLICY_NAME
        || name == DELEGATOR_SNAPSHOT_READ_POLICY_NAME
        || (service_type == QUERY_LOG_SERVICE_TYPE && is_query_log_name(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ir_owns_egret_admin_the_fixed_names_and_the_query_log_only() {
        assert!(is_ir_infra_name("starrocks", "egret-admin - catalog"));
        assert!(is_ir_infra_name("starrocks", QUERY_LOG_LOADER_POLICY_NAME));
        assert!(is_ir_infra_name(
            "starrocks",
            "egret-query-log-guard - catalog, database"
        ));
        assert!(
            !is_ir_infra_name("starrocks", "egret-query-log-guard"),
            "no separator"
        );
        assert!(
            !is_ir_infra_name("starrocks", "egret-query-log-guards - x"),
            "another prefix"
        );
        assert!(!is_ir_infra_name("starrocks", "egret-query-log-loader-2"));
        assert!(is_ir_infra_name(
            "starrocks",
            "egret-admin - catalog, schema, table"
        ));
        for fixed in [
            IMPERSONATE_POLICY_NAME,
            SELF_IMPERSONATE_POLICY_NAME,
            EXECUTE_QUERY_POLICY_NAME,
            QUERY_TIMEOUT_POLICY_NAME,
            SYSTEM_METADATA_POLICY_NAME,
            MONITOR_VIEW_QUERIES_POLICY_NAME,
            DELEGATOR_SNAPSHOT_READ_POLICY_NAME,
        ] {
            assert!(is_ir_infra_name("starrocks", fixed), "{fixed} is IR-owned");
        }
        assert!(
            !is_ir_infra_name("starrocks", "all - catalog"),
            "the `all - …` default set stays out of the IR"
        );
        assert!(
            !is_ir_infra_name("starrocks", "egret-admin"),
            "no separator"
        );
        assert!(
            !is_ir_infra_name("starrocks", "egret-admins - x"),
            "another prefix"
        );
        assert!(!is_ir_infra_name("starrocks", "perm-grant-1"));
    }

    #[test]
    fn the_ir_owns_the_query_log_names_on_starrocks_only() {
        for name in [
            QUERY_LOG_LOADER_POLICY_NAME,
            "egret-query-log-guard - catalog, database, table",
        ] {
            assert!(is_ir_infra_name("starrocks", name), "{name}");
            assert!(
                !is_ir_infra_name("trino", name),
                "{name} on trino is a human name"
            );
        }
        assert!(is_ir_infra_name("trino", "egret-admin - catalog"));
        assert!(is_ir_infra_name("trino", IMPERSONATE_POLICY_NAME));
    }

    #[test]
    fn the_query_log_names_are_infrastructure_on_starrocks_only() {
        let guard = "egret-query-log-guard - catalog, database, table";
        for name in [QUERY_LOG_LOADER_POLICY_NAME, guard] {
            assert!(is_egret_infrastructure_policy("starrocks", name), "{name}");
            assert!(!is_egret_infrastructure_policy("trino", name), "{name}");
        }
        assert!(!is_egret_infrastructure_policy(
            "starrocks",
            "egret-query-log-guard"
        ));
    }

    #[test]
    fn the_query_log_names_are_stable() {
        assert_eq!(QUERY_LOG_LOADER_POLICY_NAME, "egret-query-log-loader");
        assert_eq!(QUERY_LOG_GUARD_NAME_PREFIX, "egret-query-log-guard");
        assert_eq!(QUERY_LOG_DATABASE, "starrocks_audit_db__");
        assert_eq!(QUERY_LOG_TABLE, "starrocks_audit_tbl__");
    }
}
