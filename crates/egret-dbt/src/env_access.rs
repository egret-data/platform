//! Who may deploy to an environment (P4.3-C, contract §7 and Q6). A narrowing layer over the
//! static `dbt:deploy` permission: the caller still needs `dbt:deploy` (checked by the handler
//! through `authz::require`), and then, when the environment lists anybody, a row that names
//! them with the flag for what they want to do. The table is the source of truth;
//! `allowed` is a pure function beside `authz::require`.

use egret_core::http::ApiError;
use egret_core::Error;
use egret_dbt_api::*;
use egret_metastore::Db;
use serde_json::json;
use sqlx::Row;
use uuid::Uuid;

use crate::error::{DbtHttpError, DbtResult};
use crate::release_store::AuditNote;

pub(crate) fn internal(e: sqlx::Error) -> ApiError<DbtHttpError> {
    ApiError::from(Error::Internal(e.into()))
}

/// What the caller wants to do in the environment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Want {
    Request,
    Approve,
    Rollback,
}

/// The access list as it applies to one caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Standing {
    /// Rows in the list; 0 means nobody is restricted.
    pub rows: i64,
    pub request: bool,
    pub approve: bool,
    pub rollback: bool,
}

impl Standing {
    /// Whether the caller may do `want` here: an empty list restricts nobody.
    pub fn allows(&self, want: Want) -> bool {
        self.rows == 0
            || match want {
                Want::Request => self.request,
                Want::Approve => self.approve,
                Want::Rollback => self.rollback,
            }
    }
    pub fn viewer_can(&self) -> DbtEnvViewerCan {
        DbtEnvViewerCan {
            request: self.allows(Want::Request),
            approve: self.allows(Want::Approve),
            rollback: self.allows(Want::Rollback),
        }
    }
}

fn kind_str(k: DbtAccessPrincipalKind) -> &'static str {
    match k {
        DbtAccessPrincipalKind::User => "user",
        DbtAccessPrincipalKind::Role => "role",
        DbtAccessPrincipalKind::Group => "group",
    }
}

fn kind_of(s: &str) -> DbtAccessPrincipalKind {
    match s {
        "role" => DbtAccessPrincipalKind::Role,
        "group" => DbtAccessPrincipalKind::Group,
        _ => DbtAccessPrincipalKind::User,
    }
}

pub const MAX_ITEMS: usize = 200;

pub struct EnvAccessRepo {
    db: Db,
}

impl EnvAccessRepo {
    pub fn new(db: Db) -> Self {
        Self { db }
    }

    /// The environment's name and whether it belongs to the project (and so the workspace).
    pub async fn env_name(&self, ws: Uuid, project: Uuid, env: Uuid) -> DbtResult<String> {
        sqlx::query_scalar(
            "SELECT e.name FROM dbt.environments e JOIN dbt.projects p ON p.id = e.project_id \
              WHERE e.id = $1 AND e.project_id = $2 AND p.workspace_id = $3",
        )
        .bind(env)
        .bind(project)
        .bind(ws)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)?
        .ok_or_else(|| ApiError::from(Error::NotFound("dbt environment".into())))
    }

    /// The environment of a deployment, within the project.
    pub async fn deployment_env(&self, project: Uuid, dep: Uuid) -> DbtResult<Uuid> {
        sqlx::query_scalar(
            "SELECT environment_id FROM dbt.deployments WHERE id = $1 AND project_id = $2",
        )
        .bind(dep)
        .bind(project)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)?
        .ok_or_else(|| ApiError::from(Error::NotFound("dbt deployment".into())))
    }

    /// How the list applies to `user`: a row names them, one of their groups, or one of the roles
    /// they hold (directly or through a group, at the platform or in this workspace).
    pub async fn standing(&self, ws: Uuid, env: Uuid, user: Uuid) -> DbtResult<Standing> {
        let row = sqlx::query(
            "SELECT COALESCE(bool_or(a.can_request), false) AS rq, \
                    COALESCE(bool_or(a.can_approve), false) AS ap, \
                    COALESCE(bool_or(a.can_rollback), false) AS rb \
               FROM dbt.environment_access a \
              WHERE a.environment_id = $1 AND ( \
                    (a.principal_kind = 'user' AND a.principal_id = $3::text) \
                 OR (a.principal_kind = 'group' AND a.principal_id IN ( \
                        SELECT g.name FROM user_groups ug JOIN groups g ON g.id = ug.group_id \
                         WHERE ug.user_id = $3)) \
                 OR (a.principal_kind = 'role' AND a.principal_id IN ( \
                        SELECT r.name FROM access_grants ag JOIN roles r ON r.id = ag.role_id \
                         WHERE ag.principal_type = 'user' AND ag.principal_id = $3 \
                           AND (ag.scope_type = 'platform' \
                                OR (ag.scope_type = 'workspace' AND ag.scope_id = $2)) \
                        UNION \
                        SELECT r.name FROM access_grants ag JOIN roles r ON r.id = ag.role_id \
                          JOIN user_groups ug ON ug.group_id = ag.principal_id \
                         WHERE ag.principal_type = 'group' AND ug.user_id = $3 \
                           AND (ag.scope_type = 'platform' \
                                OR (ag.scope_type = 'workspace' AND ag.scope_id = $2))))) ",
        )
        .bind(env)
        .bind(ws)
        .bind(user)
        .fetch_one(&self.db.pool)
        .await
        .map_err(internal)?;
        let total: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM dbt.environment_access WHERE environment_id = $1",
        )
        .bind(env)
        .fetch_one(&self.db.pool)
        .await
        .map_err(internal)?;
        Ok(Standing {
            rows: total,
            request: row.try_get("rq").map_err(internal)?,
            approve: row.try_get("ap").map_err(internal)?,
            rollback: row.try_get("rb").map_err(internal)?,
        })
    }

    pub async fn list(&self, env: Uuid) -> DbtResult<DbtEnvAccess> {
        let rows: Vec<(String, String, bool, bool, bool, String)> = sqlx::query_as(
            "SELECT a.principal_kind, a.principal_id, a.can_request, a.can_approve, \
                    a.can_rollback, \
                    COALESCE((SELECT COALESCE(NULLIF(u.name, ''), u.email::text) FROM users u \
                               WHERE a.principal_kind = 'user' AND u.id::text = a.principal_id), \
                             a.principal_id) \
               FROM dbt.environment_access a WHERE a.environment_id = $1 \
              ORDER BY a.principal_kind, a.principal_id",
        )
        .bind(env)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)?;
        let items: Vec<DbtEnvAccessItem> = rows
            .into_iter()
            .map(|(k, id, rq, ap, rb, name)| DbtEnvAccessItem {
                principal_kind: kind_of(&k),
                principal_id: id,
                principal_name: name,
                can_request: rq,
                can_approve: ap,
                can_rollback: rb,
            })
            .collect();
        Ok(DbtEnvAccess {
            environment_id: env,
            restricted: !items.is_empty(),
            items,
        })
    }

    /// Replaces the list. Each principal must exist in the workspace (a user is a member, a role
    /// or group has that name), so a typo cannot lock everybody out unnoticed. One audit line
    /// carries what was added, removed and changed.
    pub async fn replace(
        &self,
        ws: Uuid,
        project: Uuid,
        env: Uuid,
        by: Uuid,
        req: &DbtPutEnvAccessRequest,
    ) -> DbtResult<Vec<AuditNote>> {
        let bad = |m: &str| ApiError::from(Error::InvalidInput(m.into()));
        if req.items.len() > MAX_ITEMS {
            return Err(bad("too many entries (at most 200)"));
        }
        let mut seen = std::collections::BTreeSet::new();
        for i in &req.items {
            let id = i.principal_id.trim();
            if id.is_empty() || id.len() > 200 {
                return Err(bad("principal_id must be 1 to 200 characters"));
            }
            if !seen.insert((kind_str(i.principal_kind), id.to_string())) {
                return Err(bad("the same principal is listed twice"));
            }
            if !(i.can_request || i.can_approve || i.can_rollback) {
                return Err(bad(
                    "an entry with no right is useless: set a right or remove it",
                ));
            }
        }
        let mut tx = self.db.pool.begin().await.map_err(internal)?;
        let found: Option<Uuid> = sqlx::query_scalar(
            "SELECT e.id FROM dbt.environments e JOIN dbt.projects p ON p.id = e.project_id \
              WHERE e.id = $1 AND e.project_id = $2 AND p.workspace_id = $3 FOR UPDATE OF e",
        )
        .bind(env)
        .bind(project)
        .bind(ws)
        .fetch_optional(&mut *tx)
        .await
        .map_err(internal)?;
        if found.is_none() {
            return Err(ApiError::from(Error::NotFound("dbt environment".into())));
        }
        for i in &req.items {
            let id = i.principal_id.trim();
            let ok: bool = match i.principal_kind {
                DbtAccessPrincipalKind::User => match Uuid::parse_str(id) {
                    Ok(u) => sqlx::query_scalar(
                        "SELECT EXISTS (SELECT 1 FROM users u WHERE u.id = $2 AND ( \
                           EXISTS (SELECT 1 FROM access_grants g WHERE g.scope_type = 'workspace' \
                                   AND g.scope_id = $1 AND g.principal_type = 'user' \
                                   AND g.principal_id = u.id) \
                           OR EXISTS (SELECT 1 FROM access_grants g \
                                        JOIN user_groups ug ON ug.group_id = g.principal_id \
                                       WHERE g.scope_type = 'workspace' AND g.scope_id = $1 \
                                         AND g.principal_type = 'group' AND ug.user_id = u.id)))",
                    )
                    .bind(ws)
                    .bind(u)
                    .fetch_one(&mut *tx)
                    .await
                    .map_err(internal)?,
                    Err(_) => false,
                },
                DbtAccessPrincipalKind::Group => {
                    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM groups WHERE name = $1)")
                        .bind(id)
                        .fetch_one(&mut *tx)
                        .await
                        .map_err(internal)?
                }
                DbtAccessPrincipalKind::Role => {
                    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM roles WHERE name = $1)")
                        .bind(id)
                        .fetch_one(&mut *tx)
                        .await
                        .map_err(internal)?
                }
            };
            if !ok {
                return Err(bad(&format!(
                    "{} `{id}` does not exist in this workspace",
                    kind_str(i.principal_kind)
                )));
            }
        }
        let before: Vec<(String, String, bool, bool, bool)> = sqlx::query_as(
            "SELECT principal_kind, principal_id, can_request, can_approve, can_rollback \
               FROM dbt.environment_access WHERE environment_id = $1",
        )
        .bind(env)
        .fetch_all(&mut *tx)
        .await
        .map_err(internal)?;
        sqlx::query("DELETE FROM dbt.environment_access WHERE environment_id = $1")
            .bind(env)
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
        for i in &req.items {
            sqlx::query(
                "INSERT INTO dbt.environment_access (environment_id, project_id, principal_kind, \
                 principal_id, can_request, can_approve, can_rollback, created_by) \
                 VALUES ($1,$2,$3,$4,$5,$6,$7,$8)",
            )
            .bind(env)
            .bind(project)
            .bind(kind_str(i.principal_kind))
            .bind(i.principal_id.trim())
            .bind(i.can_request)
            .bind(i.can_approve)
            .bind(i.can_rollback)
            .bind(by)
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
        }
        tx.commit().await.map_err(internal)?;
        let key = |k: &str, id: &str| format!("{k}:{id}");
        let old: std::collections::BTreeMap<String, (bool, bool, bool)> = before
            .into_iter()
            .map(|(k, id, a, b, c)| (key(&k, &id), (a, b, c)))
            .collect();
        let new: std::collections::BTreeMap<String, (bool, bool, bool)> = req
            .items
            .iter()
            .map(|i| {
                (
                    key(kind_str(i.principal_kind), i.principal_id.trim()),
                    (i.can_request, i.can_approve, i.can_rollback),
                )
            })
            .collect();
        let added: Vec<&String> = new.keys().filter(|k| !old.contains_key(*k)).collect();
        let removed: Vec<&String> = old.keys().filter(|k| !new.contains_key(*k)).collect();
        let changed: Vec<&String> = new
            .iter()
            .filter(|(k, v)| old.get(*k).is_some_and(|o| o != *v))
            .map(|(k, _)| k)
            .collect();
        if added.is_empty() && removed.is_empty() && changed.is_empty() {
            return Ok(Vec::new());
        }
        Ok(vec![AuditNote {
            action: "dbt_environment:access_set",
            resource_type: "dbt_environment",
            id: env,
            detail: json!({"project_id": project, "added": added, "removed": removed,
                           "changed": changed, "restricted": !new.is_empty()}),
        }])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(rows: i64, rq: bool, ap: bool, rb: bool) -> Standing {
        Standing {
            rows,
            request: rq,
            approve: ap,
            rollback: rb,
        }
    }

    #[test]
    fn an_empty_list_restricts_nobody() {
        let st = s(0, false, false, false);
        assert!(st.allows(Want::Request) && st.allows(Want::Approve) && st.allows(Want::Rollback));
    }

    #[test]
    fn a_listed_environment_needs_the_flag_of_a_matching_row() {
        let st = s(2, true, false, false);
        assert!(st.allows(Want::Request));
        assert!(!st.allows(Want::Approve) && !st.allows(Want::Rollback));
        assert!(!s(2, false, false, false).allows(Want::Request));
        assert_eq!(
            st.viewer_can(),
            DbtEnvViewerCan {
                request: true,
                approve: false,
                rollback: false
            }
        );
    }
}
