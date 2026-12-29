//! Fences a CI schema `ci_<project8>_<n>` (spec §17.3, spike S2).
//!
//! A table the CI build creates in `ci_*` carries none of the policy of the public schema it
//! copies (no mask, no row filter), and a user who has Read on the whole catalog reads it raw.
//! So before the build, through perm-* (compiled to Ranger, audited), egret writes two grants on
//! exactly that schema name, never a wildcard:
//!
//! - a **deny** of every action to everyone (`public`), except the run-as service account of the
//!   CI environment and the platform admins (compiled as the deny's exception);
//! - an **allow** of read/write/create/manage to the run-as account.
//!
//! Both are effective on the engine (a plugin reports holding the version) before `protect`
//! returns, and both are removed by `release` when the schema is dropped. Ranger-only, like the
//! personal-schema provisioner: other mechanisms cannot fence a schema, so the call fails.

use std::time::Duration;

use egret_metastore::Db;
use egret_perm::model::{
    Action, Effect, Grant, GrantOrigin, Principal, PrincipalKind, PrincipalSet, Scope,
};
use egret_perm::store::{create_grant_in_tx, delete_grant_in_tx};
use egret_perm::PUBLIC_GROUP;
use egret_policy::{plugins_hold_policy_version, PolicyStore};
use sqlx::PgPool;
use uuid::Uuid;

/// What a guard's error starts with when the engine has not loaded the grant in time (the
/// deployment then fails with `error: grant_not_effective`).
pub const GRANT_NOT_EFFECTIVE: &str = "grant_not_effective";

#[derive(Debug, Clone)]
pub struct CiSchemaRequest {
    pub workspace_id: Uuid,
    pub engine_database_id: Uuid,
    pub catalog: String,
    /// Exactly `ci_<project8>_<n>`.
    pub schema: String,
    /// Engine username of the CI environment's run-as account (`svc_dbt_<ws>_<env>`).
    pub run_as: String,
}

#[async_trait::async_trait]
pub trait CiSchemaGuard: Send + Sync {
    /// Deny for everyone else and allow for the run-as account, effective on the engine.
    async fn protect(&self, req: &CiSchemaRequest) -> Result<(), String>;
    /// Removes both grants (the schema is gone). `true` when something was removed.
    async fn release(&self, req: &CiSchemaRequest) -> Result<bool, String>;
}

/// `ci_<8 hex>_<number>`, at most 63 characters: the only names egret creates.
pub fn is_ci_schema_name(s: &str) -> bool {
    let Some(rest) = s.strip_prefix("ci_") else {
        return false;
    };
    let Some((p8, n)) = rest.split_once('_') else {
        return false;
    };
    s.len() <= 63
        && p8.len() == 8
        && p8
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        && !n.is_empty()
        && n.bytes().all(|b| b.is_ascii_digit())
        && !n.starts_with('0')
}

/// `<schema>__r<n>` or `<schema>__r<n>_<build>`: the physical schema of release `n` under
/// write-audit-publish (spec §4.1), and of a rerun of it (a build number). `<schema>` is a
/// non-empty engine identifier (lowercase letters, digits, `_`), `n` and the build have no
/// leading zero, and the whole name fits in 63 characters. A `ci_*` name never matches.
pub fn is_wap_schema_name(s: &str) -> bool {
    let Some((base, rest)) = s.rsplit_once("__r") else {
        return false;
    };
    let no_leading_zero =
        |v: &str| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()) && !v.starts_with('0');
    let (n, build) = match rest.split_once('_') {
        Some((n, b)) => (n, Some(b)),
        None => (rest, None),
    };
    s.len() <= 63
        && !base.is_empty()
        && !is_ci_schema_name(s)
        && base
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        && no_leading_zero(n)
        && build.is_none_or(no_leading_zero)
}

/// The physical schema of release `number` for the published schema `schema`.
pub fn wap_schema_name(schema: &str, number: i32) -> String {
    format!("{schema}__r{number}")
}

/// The physical schema of build `build` of release `number` for a rerun.
pub fn wap_build_schema_name(schema: &str, number: i32, build: i64) -> String {
    format!("{schema}__r{number}_{build}")
}

/// The schema name for change request `n` of `project`.
pub fn ci_schema_name(project: Uuid, n: i32) -> String {
    format!("ci_{}_{n}", &project.simple().to_string()[..8])
}

const PLATFORM_ADMIN_ROLE: &str = "platform_admin";

const ALL: [Action; 4] = [Action::Read, Action::Write, Action::Create, Action::Manage];

/// The deny `protect` writes: explicit, all four actions, one principal (`public`) included.
const DENY_SQL: &str = "SELECT g.id FROM perm.grants g \
       JOIN perm.grant_principals p ON p.grant_id = g.id \
      WHERE g.catalog_id = $1 AND g.schema_name = $2 AND g.table_name IS NULL \
        AND g.column_name IS NULL AND g.effect = 'deny'::perm.effect AND g.origin = 'explicit' \
        AND g.actions @> ARRAY['read','write','create','manage']::text[] \
        AND g.actions <@ ARRAY['read','write','create','manage']::text[] \
        AND p.kind = 'group'::perm.principal_kind AND p.ref = $3 \
        AND p.mode = 'include'::perm.principal_mode";

/// The allow `protect` writes for the run-as account.
const ALLOW_SQL: &str = "SELECT g.id FROM perm.grants g \
       JOIN perm.grant_principals p ON p.grant_id = g.id \
      WHERE g.catalog_id = $1 AND g.schema_name = $2 AND g.table_name IS NULL \
        AND g.column_name IS NULL AND g.effect = 'allow'::perm.effect AND g.origin = 'explicit' \
        AND g.actions @> ARRAY['read','write','create','manage']::text[] \
        AND g.actions <@ ARRAY['read','write','create','manage']::text[] \
        AND p.kind = 'user'::perm.principal_kind AND p.ref = $3 \
        AND p.mode = 'include'::perm.principal_mode \
        AND (SELECT count(*) FROM perm.grant_principals x WHERE x.grant_id = g.id) = 1";

pub struct RangerCiGuard {
    pool: PgPool,
    policy: PolicyStore,
    audit: Option<egret_audit::AuditSink>,
    wait: Duration,
    poll: Duration,
    recent: Duration,
}

struct Target {
    /// Every authz service of every engine the catalog is attached to, ascending: the deny has
    /// to reach all of them, whichever engine the build goes through.
    services: Vec<i64>,
    catalog_id: Uuid,
    engine_id: Uuid,
}

fn db(e: sqlx::Error) -> String {
    tracing::error!(error = %e, "ci schema guard: database error");
    "database error".into()
}

impl RangerCiGuard {
    pub fn new(db: Db, audit: Option<egret_audit::AuditSink>, wait: Duration) -> Self {
        Self {
            pool: db.pool.clone(),
            policy: PolicyStore::new(db),
            audit,
            wait,
            poll: Duration::from_secs(1),
            recent: Duration::from_secs(90),
        }
    }

    pub fn with_poll(mut self, poll: Duration) -> Self {
        self.poll = poll;
        self
    }

    async fn target(
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        req: &CiSchemaRequest,
        need_ranger: bool,
    ) -> Result<Option<Target>, String> {
        if !is_ci_schema_name(&req.schema) && !is_wap_schema_name(&req.schema) {
            return Err(
                "not a CI schema name (ci_<project8>_<n>) or WAP schema name (<schema>__r<n>)"
                    .into(),
            );
        }
        let row: Option<(Uuid, Option<i64>, Option<String>, Uuid)> = sqlx::query_as(
            "SELECT d.workspace_id, e.authz_service_id, s.mechanism, e.id \
               FROM query.databases d \
               JOIN engine_mgmt.engines e ON e.id = d.engine_id \
          LEFT JOIN policy.authz_services s ON s.id = e.authz_service_id \
              WHERE d.id = $1",
        )
        .bind(req.engine_database_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(db)?;
        let Some((ws, service, mechanism, engine_id)) = row else {
            // A database made through the API on an external engine has no engine row of ours
            // (`engine_id` is NULL): there is no profile to write a deny into. Fail closed and
            // say why; supporting it is P4.3.
            let external: Option<bool> =
                sqlx::query_scalar("SELECT engine_id IS NULL FROM query.databases WHERE id = $1")
                    .bind(req.engine_database_id)
                    .fetch_optional(&mut **tx)
                    .await
                    .map_err(db)?;
            return Err(if external == Some(true) {
                "this database is on an external engine, which the CI/WAP schema guard does not \
                 support yet (it cannot write a deny there): not supported, the schema is not \
                 protected"
                    .into()
            } else {
                "the engine has no access-control profile".into()
            });
        };
        if ws != req.workspace_id {
            return Err("the engine belongs to another workspace".into());
        }
        let (Some(service), Some(mechanism)) = (service, mechanism) else {
            return if need_ranger {
                Err("the engine has no access-control profile".into())
            } else {
                Ok(None)
            };
        };
        if need_ranger && mechanism != "ranger" {
            return Err(format!(
                "CI schemas need a Ranger-enforced engine (this one uses {mechanism})"
            ));
        }
        let catalog_id: Option<Uuid> = sqlx::query_scalar(
            "SELECT c.id FROM registry.catalogs c \
               JOIN registry.engine_catalog_attachments a ON a.catalog_id = c.id \
              WHERE c.name = $1 AND a.engine_id = $2",
        )
        .bind(&req.catalog)
        .bind(engine_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(db)?;
        let Some(catalog_id) = catalog_id else {
            return if need_ranger {
                Err(format!(
                    "catalog {} is not attached to the engine",
                    req.catalog
                ))
            } else {
                Ok(None)
            };
        };
        // The catalog can be on several engines with different profiles (a Trino and a StarRocks
        // over the same Iceberg catalog): a deny compiled for one is not a deny on the other.
        let others: Vec<(i64, String)> = sqlx::query_as(
            "SELECT DISTINCT s.id, s.mechanism FROM registry.engine_catalog_attachments a \
               JOIN engine_mgmt.engines e ON e.id = a.engine_id \
               JOIN policy.authz_services s ON s.id = e.authz_service_id \
              WHERE a.catalog_id = $1 ORDER BY s.id",
        )
        .bind(catalog_id)
        .fetch_all(&mut **tx)
        .await
        .map_err(db)?;
        if need_ranger {
            if let Some((_, m)) = others.iter().find(|(_, m)| m != "ranger") {
                return Err(format!(
                    "catalog {} is also on an engine whose access control is {m}, which the \
                     guard cannot confirm; the schema is not protected",
                    req.catalog
                ));
            }
        }
        let mut services: Vec<i64> = others.into_iter().map(|(id, _)| id).collect();
        if !services.contains(&service) {
            services.push(service);
            services.sort_unstable();
        }
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(format!("dbt-ci-schema:{catalog_id}:{}", req.schema))
            .execute(&mut **tx)
            .await
            .map_err(db)?;
        Ok(Some(Target {
            services,
            catalog_id,
            engine_id,
        }))
    }

    fn emit(&self, req: &CiSchemaRequest, action: &str, ids: &[Uuid], engine: Uuid) {
        if let Some(sink) = &self.audit {
            for id in ids {
                sink.emit(egret_audit::AuditEvent::Mutation {
                    actor: None,
                    impersonator: None,
                    workspace_id: Some(req.workspace_id),
                    action: action.into(),
                    resource_type: "perm_grant".into(),
                    resource_id: Some(id.to_string()),
                    detail: serde_json::json!({
                        "actor": "system", "engine_id": engine,
                        "catalog": req.catalog, "schema": req.schema, "run_as": req.run_as,
                    }),
                });
            }
        }
    }
}

#[async_trait::async_trait]
impl CiSchemaGuard for RangerCiGuard {
    async fn protect(&self, req: &CiSchemaRequest) -> Result<(), String> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let t = Self::target(&mut tx, req, true)
            .await?
            .ok_or("the engine has no access-control profile")?;
        // Profiles first, then rows (the order every other compile takes): writing a grant
        // takes `perm.compiled` rows, and a background recompile that holds the service lock
        // and wants those rows would otherwise deadlock with this transaction.
        egret_perm_compile::trigger::lock_services_in_tx(&mut tx, &t.services)
            .await
            .map_err(|e| format!("could not lock the access policy: {e}"))?;
        // The run-as account must exist by that exact engine name: a deny exception that names
        // nobody would deny the account the build runs as, and a typo would never be noticed.
        let run_as: Option<String> =
            sqlx::query_scalar("SELECT username::text FROM users WHERE username = $1")
                .bind(&req.run_as)
                .fetch_optional(&mut *tx)
                .await
                .map_err(db)?;
        let Some(run_as) = run_as else {
            return Err("the CI environment's run-as account does not exist".into());
        };
        let scope = Scope {
            catalog_id: t.catalog_id,
            schema: Some(req.schema.clone()),
            table: None,
            column: None,
        };
        let have_deny: Option<Uuid> = sqlx::query_scalar(DENY_SQL)
            .bind(t.catalog_id)
            .bind(&req.schema)
            .bind(PUBLIC_GROUP)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db)?;
        let have_allow: Option<Uuid> = sqlx::query_scalar(ALLOW_SQL)
            .bind(t.catalog_id)
            .bind(&req.schema)
            .bind(&run_as)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db)?;
        let prefix = if is_wap_schema_name(&req.schema) {
            "dbt_wap"
        } else {
            "dbt_ci"
        };
        let mut created: Vec<(Uuid, String)> = Vec::new();
        if have_deny.is_none() {
            // The platform-admin role, not a list of admins: perm-* expands a role principal
            // when it compiles, and a change of who holds the role recompiles every profile
            // that names it, so an admin made later is excepted too.
            let exclude = vec![
                Principal {
                    kind: PrincipalKind::User,
                    r#ref: run_as.clone(),
                },
                Principal {
                    kind: PrincipalKind::Role,
                    r#ref: PLATFORM_ADMIN_ROLE.into(),
                },
            ];
            let id = create_grant_in_tx(
                &mut tx,
                &Grant {
                    id: Uuid::nil(),
                    effect: Effect::Deny,
                    actions: ALL.to_vec(),
                    scope: scope.clone(),
                    principals: PrincipalSet {
                        include: vec![Principal {
                            kind: PrincipalKind::Group,
                            r#ref: PUBLIC_GROUP.into(),
                        }],
                        exclude,
                    },
                    origin: GrantOrigin::Explicit,
                },
            )
            .await
            .map_err(|e| format!("could not record the deny: {e}"))?;
            created.push((id, format!("{prefix}:deny")));
        }
        if have_allow.is_none() {
            let id = create_grant_in_tx(
                &mut tx,
                &Grant {
                    id: Uuid::nil(),
                    effect: Effect::Allow,
                    actions: ALL.to_vec(),
                    scope,
                    principals: PrincipalSet {
                        include: vec![Principal {
                            kind: PrincipalKind::User,
                            r#ref: run_as,
                        }],
                        exclude: Vec::new(),
                    },
                    origin: GrantOrigin::Explicit,
                },
            )
            .await
            .map_err(|e| format!("could not record the grant: {e}"))?;
            created.push((id, format!("{prefix}:grant")));
        }
        // Always: the grants may exist already (made through another engine, or by an earlier
        // run) while an engine's compiled policy does not carry them. A recompile that changes
        // nothing does not move the version, so this costs nothing when all is in place.
        egret_perm_compile::trigger::recompile_services_in_tx(&mut tx, &t.services)
            .await
            .map_err(|e| format!("could not compile the access policy: {e}"))?;
        let mut versions: Vec<(i64, i64)> = Vec::new();
        for svc in &t.services {
            let v: i64 = sqlx::query_scalar(
                "SELECT policy_version FROM policy.authz_services WHERE id = $1",
            )
            .bind(svc)
            .fetch_one(&mut *tx)
            .await
            .map_err(db)?;
            versions.push((*svc, v));
        }
        tx.commit().await.map_err(db)?;
        for (id, action) in &created {
            self.emit(req, action, &[*id], t.engine_id);
        }
        // Every service must report that it holds the version just compiled (the plugins'
        // reported `lastKnownVersion` is compared with it, not merely that they polled lately);
        // one that has not by the deadline fails the whole call.
        let deadline = tokio::time::Instant::now() + self.wait;
        loop {
            let mut waiting: Vec<String> = Vec::new();
            for (svc, version) in &versions {
                let held = plugins_hold_policy_version(&self.policy, *svc, *version, self.recent)
                    .await
                    .map_err(|e| {
                        tracing::error!(error = %e, "ci schema guard: ledger read");
                        "database error".to_string()
                    })?;
                if !held.confirmed {
                    waiting.extend(
                        held.waiting_on
                            .iter()
                            .map(|p| format!("{p} of service {svc}")),
                    );
                }
            }
            if waiting.is_empty() {
                return Ok(());
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(format!(
                    "{GRANT_NOT_EFFECTIVE}: the CI schema's access policy was written but the \
                     engine has not loaded it yet (waiting on {}); the build does not start",
                    waiting.join(", ")
                ));
            }
            tokio::time::sleep(self.poll).await;
        }
    }

    async fn release(&self, req: &CiSchemaRequest) -> Result<bool, String> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let Some(t) = Self::target(&mut tx, req, false).await? else {
            return Ok(false); // the engine or catalog is gone and took its grants with it
        };
        // Profiles first, then rows (the order every other compile takes): writing a grant
        // takes `perm.compiled` rows, and a background recompile that holds the service lock
        // and wants those rows would otherwise deadlock with this transaction.
        egret_perm_compile::trigger::lock_services_in_tx(&mut tx, &t.services)
            .await
            .map_err(|e| format!("could not lock the access policy: {e}"))?;
        let mut ids: Vec<Uuid> = sqlx::query_scalar(DENY_SQL)
            .bind(t.catalog_id)
            .bind(&req.schema)
            .bind(PUBLIC_GROUP)
            .fetch_all(&mut *tx)
            .await
            .map_err(db)?;
        let allows: Vec<Uuid> = sqlx::query_scalar(ALLOW_SQL)
            .bind(t.catalog_id)
            .bind(&req.schema)
            .bind(&req.run_as)
            .fetch_all(&mut *tx)
            .await
            .map_err(db)?;
        ids.extend(allows);
        if ids.is_empty() {
            return Ok(false);
        }
        for id in &ids {
            delete_grant_in_tx(&mut tx, *id)
                .await
                .map_err(|e| format!("could not remove the grant: {e}"))?;
        }
        egret_perm_compile::trigger::recompile_services_in_tx(&mut tx, &t.services)
            .await
            .map_err(|e| format!("could not compile the access policy: {e}"))?;
        tx.commit().await.map_err(db)?;
        let prefix = if is_wap_schema_name(&req.schema) {
            "dbt_wap"
        } else {
            "dbt_ci"
        };
        self.emit(req, &format!("{prefix}:revoke"), &ids, t.engine_id);
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wap_names_are_exact() {
        assert_eq!(wap_schema_name("analytics", 7), "analytics__r7");
        for ok in [
            "analytics__r7",
            "a__r1",
            "my_mart__r123",
            "a_b__r2",
            "analytics__r7_2",
            "my_mart__r123_45",
        ] {
            assert!(is_wap_schema_name(ok), "{ok}");
        }
        for bad in [
            "analytics",
            "analytics__r0",
            "analytics__r07",
            "analytics__r",
            "__r1",
            "analytics__rx",
            "analytics_r1",
            "analytics__r1_0",
            "analytics__r1_02",
            "analytics__r1_",
            "analytics__r1_x",
            "analytics__r1_2_3",
            "Analytics__r1",
            "ci_abcdef12_1",
            "a-b__r1",
            "a%__r1",
        ] {
            assert!(!is_wap_schema_name(bad), "{bad}");
        }
        assert!(!is_wap_schema_name(&format!("{}__r1", "a".repeat(61))));
    }

    #[test]
    fn only_the_names_egret_makes_count() {
        let p = Uuid::parse_str("abcdef12-0000-0000-0000-000000000000").unwrap();
        assert_eq!(ci_schema_name(p, 7), "ci_abcdef12_7");
        for ok in ["ci_abcdef12_7", "ci_00000000_123"] {
            assert!(is_ci_schema_name(ok), "{ok}");
        }
        for bad in [
            "ci_*",
            "ci_",
            "ci_abcdef12",
            "ci_abcdef12_",
            "ci_abcdef12_0",
            "ci_abcdef12_07",
            "ci_abcdeg12_1",
            "ci_ABCDEF12_1",
            "ci_abcdef12_1x",
            "ci_abcdef12_1_2",
            "pa",
            "ci_%",
            "dbt_alice",
            "CI_abcdef12_1",
        ] {
            assert!(!is_ci_schema_name(bad), "{bad}");
        }
    }
}
