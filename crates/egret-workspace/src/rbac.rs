//! RBAC: most-permissive union of permissions across a principal's roles (direct + group).

use egret_core::{Error, Result, UserId, WorkspaceId};
use egret_metastore::Db;

use crate::model::PLATFORM_ROLES;
use crate::workspaces::db_err;

#[derive(Clone)]
pub struct Authorizer {
    db: Db,
}

impl Authorizer {
    pub fn new(db: Db) -> Self {
        Self { db }
    }

    /// The principal's workspace role names for `ws` (direct + group), for display
    /// precedence. Live `allow` grants only (`egret_auth::live_allow_grant!`):
    /// `WsContext` admits a member by this list being non-empty, so a `deny`
    /// grant must not put a role in it.
    pub async fn workspace_roles_for(
        &self,
        user_id: UserId,
        ws: WorkspaceId,
    ) -> Result<Vec<String>> {
        let rows: Vec<(String,)> = sqlx::query_as(concat!(
            "SELECT DISTINCT r.name FROM access_grants ag \
             JOIN roles r ON r.id = ag.role_id \
             WHERE ag.scope_type = 'workspace' AND ag.scope_id = $1 \
               AND ",
            egret_auth::live_allow_grant!("ag"),
            " \
               AND ( (ag.principal_type = 'user'  AND ag.principal_id = $2) \
                  OR (ag.principal_type = 'group' AND ag.principal_id IN \
                         (SELECT group_id FROM user_groups WHERE user_id = $2)) )",
        ))
        .bind(ws.0)
        .bind(user_id.0)
        .fetch_all(&self.db.pool)
        .await
        .map_err(db_err)?;
        Ok(rows.into_iter().map(|(r,)| r).collect())
    }

    /// True if `user_id` (directly or via a group) holds an object-scoped grant on
    /// any object that lives in workspace `ws`. Used by `WsContext` to admit an
    /// "object-guest" — a non-member share recipient — so per-object handlers can
    /// run `require_object`. This carries NO workspace permissions; workspace-level
    /// `require` still denies them.
    pub async fn has_object_grant_in_workspace(
        &self,
        user_id: UserId,
        ws: WorkspaceId,
    ) -> Result<bool> {
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS( \
               SELECT 1 FROM access_grants ag \
               WHERE ( (ag.principal_type = 'user'  AND ag.principal_id = $1) \
                    OR (ag.principal_type = 'group' AND ag.principal_id IN \
                          (SELECT group_id FROM user_groups WHERE user_id = $1)) ) \
                 AND ag.scope_type = 'object' \
                 AND ag.effect = 'allow' \
                 AND (ag.expires_at IS NULL OR ag.expires_at > now()) \
                 AND ( (ag.object_type = 'folder'    AND ag.scope_id IN (SELECT id FROM analytics.folders    WHERE workspace_id = $2)) \
                    OR (ag.object_type = 'dashboard' AND ag.scope_id IN (SELECT id FROM analytics.dashboards WHERE workspace_id = $2)) \
                    OR (ag.object_type = 'chart'     AND ag.scope_id IN (SELECT id FROM analytics.charts     WHERE workspace_id = $2)) \
                    OR (ag.object_type = 'dataset'   AND ag.scope_id IN (SELECT id FROM analytics.datasets   WHERE workspace_id = $2)) \
                    OR (ag.object_type = 'saved_query' AND ag.scope_id IN (SELECT id FROM analytics.saved_queries WHERE workspace_id = $2)) \
                    OR (ag.object_type = 'app'       AND ag.scope_id IN (SELECT id FROM analytics.apps       WHERE workspace_id = $2)) \
                    OR (ag.object_type = 'sheet'     AND ag.scope_id IN (SELECT id FROM sheets.workbooks      WHERE workspace_id = $2)) \
                    OR (ag.object_type = 'workflow'  AND ag.scope_id IN (SELECT id FROM workflow.flows       WHERE workspace_id = $2)) \
                    OR (ag.object_type = 'alert'     AND ag.scope_id IN (SELECT id FROM automation.schedules WHERE workspace_id = $2)) ) )",
        )
        .bind(user_id.0)
        .bind(ws.0)
        .fetch_one(&self.db.pool)
        .await
        .map_err(db_err)?;
        Ok(exists)
    }

    /// Replace the user's platform role assignments with the supplied (validated) role names.
    ///
    /// Refused with `Conflict` (`egret_auth::roles::LAST_ADMIN_REFUSAL`) when
    /// the new set would leave no active platform admin, under
    /// `egret_auth::roles::LastAdminGuard` on this transaction (KI-284).
    pub async fn replace_platform_roles(&self, user_id: UserId, roles: &[String]) -> Result<()> {
        for r in roles {
            if !PLATFORM_ROLES.contains(&r.as_str()) {
                return Err(Error::InvalidInput(format!("unknown platform role: {r}")));
            }
        }
        let mut tx = self.db.pool.begin().await.map_err(db_err)?;
        // SA4: this path writes `access_grants` itself, bypassing the
        // `with_recompile_in_tx` chokepoint, so it carries the same refusal: a
        // service account can never hold `platform_admin`. Before any write.
        if roles.iter().any(|r| r == "platform_admin") {
            let is_service: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM users WHERE id = $1 AND provider = 'service')",
            )
            .bind(user_id.0)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_err)?;
            if is_service {
                return Err(Error::Conflict(
                    "a service account cannot hold platform_admin".to_string(),
                ));
            }
        }
        // KI-284: taken before the reads below and the profile locks
        // (`LastAdminGuard`'s doc for the lock order).
        let guard = egret_auth::roles::LastAdminGuard::lock_via(&mut tx).await?;

        // **SP4c Task 3, input 3: who holds the clearing role.** This method
        // REPLACES a user's whole platform role set, so the affected services are
        // the union over the roles they are about to LOSE and the ones they are
        // about to gain — the old half read before the DELETE, because after it
        // there is nothing left to read it from. A role whose holders are
        // enumerated into a clearance's `denyExceptions` or a `role` grant's users
        // goes stale here exactly as it does at the single-role grant handler;
        // this path just changes several at once.
        let mut affected: Vec<i64> = Vec::new();
        let losing: Vec<String> = sqlx::query_scalar(
            "SELECT DISTINCT r.name FROM access_grants ag JOIN roles r ON r.id = ag.role_id \
              WHERE ag.principal_type = 'user' AND ag.principal_id = $1 \
                AND ag.scope_type = 'platform' ORDER BY r.name",
        )
        .bind(user_id.0)
        .fetch_all(&mut *tx)
        .await
        .map_err(db_err)?;
        for name in losing
            .iter()
            .map(String::as_str)
            .chain(roles.iter().map(String::as_str))
        {
            affected.extend(
                egret_perm_compile::affected_services_for_role_membership(&mut tx, name)
                    .await
                    .map_err(|e| Error::Internal(anyhow::anyhow!(e)))?,
            );
        }
        affected.sort_unstable();
        affected.dedup();
        // Ascending, and BEFORE any `access_grants` row is touched — the global
        // lock order `egret_perm_compile::lock_services_in_tx` documents, which is
        // what turns two overlapping recompiles into a queue instead of a deadlock.
        debug_assert!(
            affected.is_sorted(),
            "profile locks must be taken ascending"
        );
        egret_perm_compile::lock_services_in_tx(&mut tx, &affected)
            .await
            .map_err(|e| Error::Internal(anyhow::anyhow!(e)))?;

        sqlx::query(
            "DELETE FROM access_grants \
             WHERE principal_type = 'user' AND principal_id = $1 AND scope_type = 'platform'",
        )
        .bind(user_id.0)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
        for r in roles {
            // NOT EXISTS rather than ON CONFLICT: platform grants have a NULL
            // scope_id, which the UNIQUE index treats as distinct, so ON CONFLICT
            // would never dedupe a repeated role name in `roles`.
            sqlx::query(
                "INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type, scope_id) \
                 SELECT 'user', $1, ro.id, 'platform', NULL FROM roles ro \
                 WHERE ro.scope = 'platform' AND ro.name = $2 \
                   AND NOT EXISTS ( \
                     SELECT 1 FROM access_grants ag \
                     WHERE ag.principal_type = 'user' AND ag.principal_id = $1 \
                       AND ag.role_id = ro.id AND ag.scope_type = 'platform')",
            )
            .bind(user_id.0)
            .bind(r)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
        }
        guard.refuse_if_emptied_via(&mut tx).await?;
        // SP3c-1 (review Fix 1): after the role-principal migration each role this
        // bulk replace touches is referenced by its managed `role:<name> holders`
        // group, and the recompile below re-expands that group from
        // `public.user_groups`. So every changed role's holder group must be
        // re-synced from the just-written `access_grants` FIRST — in this same
        // transaction, before the single recompile — or revoking a platform role
        // through this path fails OPEN (the ex-holder lingers in the group until
        // the boot repair). Pre-migration this path was fail-CLOSED (the
        // `kind='role'` grant expanded straight from `access_grants`), so the
        // migration would otherwise turn a safe admin path into an open one. The
        // helper is guarded on the managed group already existing, so it is a
        // no-op before the migration has run; it does not recompile (one recompile
        // below over the `affected` set, which already includes the group-ref
        // profiles via `affected_services_for_role_membership`).
        for name in losing
            .iter()
            .map(String::as_str)
            .chain(roles.iter().map(String::as_str))
        {
            egret_perm_compile::role_holder_group::sync_role_holder_group_if_present_in_tx(
                &mut tx, name,
            )
            .await
            .map_err(|e| Error::Internal(anyhow::anyhow!(e)))?;
        }
        // A recompile FAILURE fails the whole replace, deliberately: a committed
        // role set whose engine policies were never rewritten is worse than a
        // rejected one, because egret's UI shows the new set as in force.
        egret_perm_compile::recompile_services_in_tx(&mut tx, &affected)
            .await
            .map_err(|e| Error::Internal(anyhow::anyhow!(e)))?;
        tx.commit().await.map_err(db_err)?;
        Ok(())
    }
}
