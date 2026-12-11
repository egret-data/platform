//! The real personal-schema provisioner (spec §11): an explicit `perm.grants` allow for the
//! developer on `<dev_catalog>.<personal schema>`, compiled into the engine's Ranger profile in
//! the same transaction, then a bounded wait until a plugin reports holding that policy version.
//!
//! Ranger-only: OPA, the embedded catalog and iceberg-rest do not enforce `create`/`manage`, so
//! a personal schema cannot be fenced there and the call fails instead of pretending.

use crate::launcher::{PersonalSchemaProvisioner, ProvisionRequest};
use egret_metastore::Db;
use egret_perm::model::{
    Action, Effect, Grant, GrantOrigin, Principal, PrincipalKind, PrincipalSet, Scope,
};
use egret_perm::store::create_grant_in_tx;
use egret_policy::{plugins_hold_policy_version, PolicyStore};
use sqlx::PgPool;
use std::time::Duration;
use uuid::Uuid;

/// The exact grant `grant` makes (an explicit allow of all four actions to one user on one
/// schema), nothing broader: `revoke` deletes by this, so it can never remove a hand-written
/// or deny grant.
const EXISTING_GRANT_SQL: &str = "SELECT g.id FROM perm.grants g \
       JOIN perm.grant_principals p ON p.grant_id = g.id \
      WHERE g.catalog_id = $1 AND g.schema_name = $2 AND g.table_name IS NULL \
        AND g.column_name IS NULL AND g.effect = 'allow'::perm.effect \
        AND g.origin = 'explicit' \
        AND g.actions @> ARRAY['read','write','create','manage']::text[] \
        AND g.actions <@ ARRAY['read','write','create','manage']::text[] \
        AND p.kind = 'user'::perm.principal_kind AND ($3::text IS NULL OR p.ref = $3) \
        AND p.mode = 'include'::perm.principal_mode \
        AND (SELECT count(*) FROM perm.grant_principals x WHERE x.grant_id = g.id) = 1";

pub struct RangerProvisioner {
    pool: PgPool,
    policy: PolicyStore,
    audit: Option<egret_audit::AuditSink>,
    /// How long to wait for the plugin to hold the new policy version.
    wait: Duration,
    poll: Duration,
    /// A plugin silent for longer than this is not counted as holding anything.
    recent: Duration,
}

impl RangerProvisioner {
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

    /// Grant (idempotent) and recompile. Returns `(authz service id, policy version to await)`.
    async fn grant(&self, req: &ProvisionRequest) -> Result<Granted, String> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let row: Option<(Uuid, Option<i64>, Option<String>, Uuid)> = sqlx::query_as(
            "SELECT d.workspace_id, e.authz_service_id, s.mechanism, e.id \
               FROM query.databases d \
               JOIN engine_mgmt.engines e ON e.id = d.engine_id \
          LEFT JOIN policy.authz_services s ON s.id = e.authz_service_id \
              WHERE d.id = $1",
        )
        .bind(req.engine_database_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db)?;
        let Some((ws, Some(service), Some(mechanism), engine_id)) = row else {
            return Err("the engine has no access-control profile".into());
        };
        if ws != req.workspace_id {
            return Err("the engine belongs to another workspace".into());
        }
        if mechanism != "ranger" {
            return Err(format!(
                "personal schemas need a Ranger-enforced engine (this one uses {mechanism})"
            ));
        }
        let catalog_id: Option<Uuid> = sqlx::query_scalar(
            "SELECT c.id FROM registry.catalogs c \
               JOIN registry.engine_catalog_attachments a ON a.catalog_id = c.id \
              WHERE c.name = $1 AND a.engine_id = $2",
        )
        .bind(&req.catalog)
        .bind(engine_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db)?;
        let Some(catalog_id) = catalog_id else {
            return Err(format!(
                "catalog {} is not attached to the engine",
                req.catalog
            ));
        };
        let username =
            egret_auth::users::ensure_username_via(&mut tx, egret_core::UserId(req.user_id))
                .await
                .map_err(|e| format!("no username for the user: {e}"))?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(format!(
                "dbt-personal-schema:{catalog_id}:{}:{username}",
                req.schema
            ))
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        let existing: Option<Uuid> = sqlx::query_scalar(EXISTING_GRANT_SQL)
            .bind(catalog_id)
            .bind(&req.schema)
            .bind(&username)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db)?;
        let (grant_id, created) = match existing {
            Some(id) => (id, false),
            None => {
                // Profile locks before any `perm.*` row, the order `lock_services_in_tx`
                // documents: `perm.compiled` cascades from `perm.grants`, so the opposite
                // order deadlocks with a concurrent delete or recompile.
                egret_perm_compile::trigger::lock_services_in_tx(&mut tx, &[service])
                    .await
                    .map_err(|e| format!("could not lock the access profile: {e}"))?;
                let id = create_grant_in_tx(
                    &mut tx,
                    &Grant {
                        id: Uuid::nil(),
                        effect: Effect::Allow,
                        actions: vec![Action::Read, Action::Write, Action::Create, Action::Manage],
                        scope: Scope {
                            catalog_id,
                            schema: Some(req.schema.clone()),
                            table: None,
                            column: None,
                        },
                        principals: PrincipalSet {
                            include: vec![Principal {
                                kind: PrincipalKind::User,
                                r#ref: username,
                            }],
                            exclude: Vec::new(),
                        },
                        origin: GrantOrigin::Explicit,
                    },
                )
                .await
                .map_err(|e| format!("could not record the grant: {e}"))?;
                (id, true)
            }
        };
        // A grant that already exists was compiled in the transaction that created it (or by the
        // recompile of whoever edited it), so only a new one needs the whole profile rebuilt; the
        // plugin wait below still covers the version in force.
        if created {
            egret_perm_compile::trigger::recompile_service_in_tx(&mut tx, service)
                .await
                .map_err(|e| format!("could not compile the access policy: {e}"))?;
        }
        let version: i64 =
            sqlx::query_scalar("SELECT policy_version FROM policy.authz_services WHERE id = $1")
                .bind(service)
                .fetch_one(&mut *tx)
                .await
                .map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(Granted {
            service,
            version,
            grant_id,
            created,
            engine_id,
        })
    }

    /// Delete the allow `grant` made and recompile in the same transaction. Only that exact
    /// grant goes: a deny, another user's allow, or anything an operator wrote by hand stays.
    async fn withdraw(&self, req: &ProvisionRequest) -> Result<Option<(i64, Uuid, Uuid)>, String> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let row: Option<(i64, Uuid, Uuid)> = sqlx::query_as(
            "SELECT e.authz_service_id, e.id, c.id \
               FROM query.databases d \
               JOIN engine_mgmt.engines e ON e.id = d.engine_id \
               JOIN registry.engine_catalog_attachments a ON a.engine_id = e.id \
               JOIN registry.catalogs c ON c.id = a.catalog_id \
              WHERE d.id = $1 AND d.workspace_id = $2 AND c.name = $3 \
                AND e.authz_service_id IS NOT NULL",
        )
        .bind(req.engine_database_id)
        .bind(req.workspace_id)
        .bind(&req.catalog)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db)?;
        // The engine, its profile or the catalog attachment is gone: no grant is reachable from
        // here, and a deleted catalog already took its grants with it (ON DELETE CASCADE).
        let Some((service, engine_id, catalog_id)) = row else {
            return Ok(None);
        };
        let username: Option<String> =
            sqlx::query_scalar("SELECT username FROM users WHERE id = $1")
                .bind(req.user_id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(db)?
                .flatten();
        let Some(username) = username else {
            return Ok(None);
        };
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(format!(
                "dbt-personal-schema:{catalog_id}:{}:{username}",
                req.schema
            ))
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        // A session started after the caller decided to revoke (any workspace: the grant is per
        // user + catalog) is using this grant right now; its own start re-grants otherwise.
        let live: bool = sqlx::query_scalar(
            "SELECT EXISTS ( \
               SELECT 1 FROM dbt.sessions o \
                 JOIN dbt.projects op ON op.id = o.project_id \
                 JOIN query.databases od ON od.id = op.engine_database_id \
                WHERE o.user_id = $1 AND op.dev_catalog = $2 AND od.engine_id = $3 \
                  AND o.state IN ('starting','provisioning','ready','stopping'))",
        )
        .bind(req.user_id)
        .bind(&req.catalog)
        .bind(engine_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(db)?;
        if live {
            return Ok(None);
        }
        let ids: Vec<Uuid> = sqlx::query_scalar(EXISTING_GRANT_SQL)
            .bind(catalog_id)
            .bind(&req.schema)
            .bind(Some(&username))
            .fetch_all(&mut *tx)
            .await
            .map_err(db)?;
        if ids.is_empty() {
            return Ok(None);
        }
        // Profile lock first, as in `grant` (see `lock_services_in_tx`).
        egret_perm_compile::trigger::lock_services_in_tx(&mut tx, &[service])
            .await
            .map_err(|e| format!("could not lock the access profile: {e}"))?;
        for id in &ids {
            egret_perm::store::delete_grant_in_tx(&mut tx, *id)
                .await
                .map_err(|e| format!("could not remove the grant: {e}"))?;
        }
        egret_perm_compile::trigger::recompile_service_in_tx(&mut tx, service)
            .await
            .map_err(|e| format!("could not compile the access policy: {e}"))?;
        tx.commit().await.map_err(db)?;
        Ok(Some((service, engine_id, ids[0])))
    }
}

struct Granted {
    service: i64,
    version: i64,
    grant_id: Uuid,
    created: bool,
    engine_id: Uuid,
}

fn db(e: sqlx::Error) -> String {
    tracing::error!(error = %e, "personal schema provisioning: database error");
    "database error".into()
}

#[async_trait::async_trait]
impl PersonalSchemaProvisioner for RangerProvisioner {
    async fn revoke(&self, req: &ProvisionRequest) -> Result<bool, String> {
        let Some((_, engine_id, grant_id)) = self.withdraw(req).await? else {
            return Ok(false);
        };
        if let Some(sink) = &self.audit {
            // Ids and names only; nothing that came from a secret.
            sink.emit(egret_audit::AuditEvent::Mutation {
                actor: None,
                impersonator: None,
                workspace_id: Some(req.workspace_id),
                action: "dbt_personal_schema:revoke".into(),
                resource_type: "perm_grant".into(),
                resource_id: Some(grant_id.to_string()),
                detail: serde_json::json!({
                    "actor": "system", "user_id": req.user_id, "engine_id": engine_id,
                    "catalog": req.catalog, "schema": req.schema,
                }),
            });
        }
        Ok(true)
    }

    async fn revoke_for_removed_user(
        &self,
        user: Uuid,
        catalog: &str,
        schema: &str,
    ) -> Result<Option<usize>, String> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let catalog_id: Option<Uuid> =
            sqlx::query_scalar("SELECT id FROM registry.catalogs WHERE name = $1")
                .bind(catalog)
                .fetch_optional(&mut *tx)
                .await
                .map_err(db)?;
        let Some(catalog_id) = catalog_id else {
            return Ok(Some(0)); // the catalog is gone, and took its grants with it
        };
        // Every engine that serves the catalog: the grant is per catalog, not per engine, and a
        // deleted user's sessions (hence their engine) are gone with them.
        let engines: Vec<(Uuid, i64)> = sqlx::query_as(
            "SELECT e.id, e.authz_service_id FROM registry.engine_catalog_attachments a \
               JOIN engine_mgmt.engines e ON e.id = a.engine_id \
              WHERE a.catalog_id = $1 AND e.authz_service_id IS NOT NULL",
        )
        .bind(catalog_id)
        .fetch_all(&mut *tx)
        .await
        .map_err(db)?;
        // `Some(None)`: a user row without a username never had a grant by name.
        let row: Option<(Option<String>, String)> =
            sqlx::query_as("SELECT username::text, status FROM users WHERE id = $1")
                .bind(user)
                .fetch_optional(&mut *tx)
                .await
                .map_err(db)?;
        let username = row.as_ref().and_then(|r| r.0.clone());
        if matches!(&row, Some((None, _))) {
            return Ok(Some(0));
        }
        // Same lock a session start takes for this user and schema.
        let who = username.clone().unwrap_or_else(|| user.to_string());
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(format!("dbt-personal-schema:{catalog_id}:{schema}:{who}"))
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        // Re-read inside the lock: an account that was re-enabled meanwhile is using its grant.
        let status: Option<String> = sqlx::query_scalar("SELECT status FROM users WHERE id = $1")
            .bind(user)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db)?;
        if status.as_deref() == Some("active") {
            return Ok(None);
        }
        let engine_ids: Vec<Uuid> = engines.iter().map(|e| e.0).collect();
        let live: bool = sqlx::query_scalar(
            "SELECT EXISTS ( \
               SELECT 1 FROM dbt.sessions o \
                 JOIN dbt.projects op ON op.id = o.project_id \
                 JOIN query.databases od ON od.id = op.engine_database_id \
                WHERE o.user_id = $1 AND op.dev_catalog = $2 AND od.engine_id = ANY($3) \
                  AND o.state IN ('starting','provisioning','ready','stopping'))",
        )
        .bind(user)
        .bind(catalog)
        .bind(&engine_ids)
        .fetch_one(&mut *tx)
        .await
        .map_err(db)?;
        if live {
            return Ok(None);
        }
        // A deleted user has no name left to match: the schema is theirs alone (a personal
        // schema name is never issued twice), so the shape of the grant is what identifies it.
        let ids: Vec<Uuid> = sqlx::query_scalar(EXISTING_GRANT_SQL)
            .bind(catalog_id)
            .bind(schema)
            .bind(username.as_deref())
            .fetch_all(&mut *tx)
            .await
            .map_err(db)?;
        if ids.is_empty() {
            return Ok(Some(0));
        }
        let mut services: Vec<i64> = engines.iter().map(|e| e.1).collect();
        services.sort_unstable();
        services.dedup();
        // Every profile lock, ascending, before the first `perm.*` row (`lock_services_in_tx`).
        egret_perm_compile::trigger::lock_services_in_tx(&mut tx, &services)
            .await
            .map_err(|e| format!("could not lock the access profile: {e}"))?;
        for id in &ids {
            egret_perm::store::delete_grant_in_tx(&mut tx, *id)
                .await
                .map_err(|e| format!("could not remove the grant: {e}"))?;
        }
        for service in services {
            egret_perm_compile::trigger::recompile_service_in_tx(&mut tx, service)
                .await
                .map_err(|e| format!("could not compile the access policy: {e}"))?;
        }
        tx.commit().await.map_err(db)?;
        if let Some(sink) = &self.audit {
            for id in &ids {
                sink.emit(egret_audit::AuditEvent::Mutation {
                    actor: None,
                    impersonator: None,
                    workspace_id: None,
                    action: "dbt_personal_schema:revoke".into(),
                    resource_type: "perm_grant".into(),
                    resource_id: Some(id.to_string()),
                    detail: serde_json::json!({
                        "actor": "system", "reason": "user_removed", "user_id": user,
                        "catalog": catalog, "schema": schema,
                    }),
                });
            }
        }
        Ok(Some(ids.len()))
    }

    async fn provision(&self, req: &ProvisionRequest) -> Result<(), String> {
        let Granted {
            service,
            version,
            grant_id,
            created,
            engine_id,
        } = self.grant(req).await?;
        if created {
            if let Some(sink) = &self.audit {
                sink.emit(egret_audit::AuditEvent::Mutation {
                    actor: None,
                    impersonator: None,
                    workspace_id: Some(req.workspace_id),
                    action: "dbt_personal_schema:grant".into(),
                    resource_type: "perm_grant".into(),
                    resource_id: Some(grant_id.to_string()),
                    detail: serde_json::json!({
                        "actor": "system", "user_id": req.user_id,
                        "engine_id": engine_id, "catalog": req.catalog, "schema": req.schema,
                        "actions": ["read", "write", "create", "manage"],
                    }),
                });
            }
        }
        let deadline = tokio::time::Instant::now() + self.wait;
        loop {
            let held = plugins_hold_policy_version(&self.policy, service, version, self.recent)
                .await
                .map_err(|e| {
                    tracing::error!(error = %e, "personal schema provisioning: ledger read");
                    "database error".to_string()
                })?;
            if held.confirmed {
                return Ok(());
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(format!(
                    "the access policy was granted but the engine has not loaded it yet \
                     (waiting on {}); try again shortly",
                    held.waiting_on.join(", ")
                ));
            }
            tokio::time::sleep(self.poll).await;
        }
    }
}
