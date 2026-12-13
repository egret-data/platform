//! Cleans up CI schemas: a change request that merged or closed, or an open one idle longer than
//! the project's `stale_days`, loses its `ci_<project8>_<n>` schema; a failed drop is retried with
//! backoff. The order is the reverse of the build's: the schema is dropped on the engine first,
//! and only then are the guard's grants released, so no moment exists in which the schema is
//! readable by anyone the fence kept out.

use std::sync::Arc;

use egret_core::{Error, Result};
use egret_metastore::Db;
use serde_json::json;
use sqlx::FromRow;
use uuid::Uuid;

use crate::ci_guard::{CiSchemaGuard, CiSchemaRequest};
use crate::engine_sql::EngineSql;

fn internal(e: sqlx::Error) -> Error {
    tracing::error!(error = %e, "ci cleanup: database error");
    Error::Internal(e.into())
}

/// Drops are given up after this many failures (the row stays `drop_failed` for an operator).
pub const MAX_DROP_ATTEMPTS: i32 = 10;

/// Seconds to wait after the `attempts`-th failed drop.
pub fn drop_backoff_s(attempts: i32) -> i64 {
    (30i64 << attempts.clamp(0, 10)).min(3600)
}

#[derive(Clone)]
pub struct CiCleaner {
    db: Db,
    sql: Arc<dyn EngineSql>,
    guard: Arc<dyn CiSchemaGuard>,
    audit: egret_audit::AuditSink,
    default_stale_days: i32,
}

#[derive(FromRow)]
struct Target {
    id: Uuid,
    number: i32,
    status: String,
    schema_name: String,
    attempts: i32,
    workspace_id: Uuid,
    engine_database_id: Uuid,
    catalog: Option<String>,
    run_as: Option<String>,
    active_run: bool,
}

/// What a drop attempt did.
#[derive(Debug, PartialEq, Eq)]
pub enum Dropped {
    Done,
    /// A CI run is still using the schema: it was asked to stop and the drop waits.
    Busy,
    Failed,
    /// Nothing to drop.
    Nothing,
}

impl CiCleaner {
    pub fn new(
        db: Db,
        sql: Arc<dyn EngineSql>,
        guard: Arc<dyn CiSchemaGuard>,
        audit: egret_audit::AuditSink,
        default_stale_days: i32,
    ) -> Self {
        Self {
            db,
            sql,
            guard,
            audit,
            default_stale_days,
        }
    }

    async fn target(&self, cr: Uuid) -> Result<Option<Target>> {
        sqlx::query_as(
            "SELECT cr.id, cr.number, cr.status, cr.schema_name, cr.drop_attempts AS attempts, \
                    p.workspace_id, p.engine_database_id, \
                    (SELECT e.target_catalog FROM dbt.environments e WHERE e.id = COALESCE( \
                        (SELECT r.environment_id FROM dbt.ci_runs r WHERE r.cr_id = cr.id \
                          ORDER BY r.queued_at DESC LIMIT 1), s.environment_id)) AS catalog, \
                    (SELECT e.run_as_principal FROM dbt.environments e WHERE e.id = COALESCE( \
                        (SELECT r.environment_id FROM dbt.ci_runs r WHERE r.cr_id = cr.id \
                          ORDER BY r.queued_at DESC LIMIT 1), s.environment_id)) AS run_as, \
                    EXISTS (SELECT 1 FROM dbt.ci_runs r WHERE r.cr_id = cr.id \
                             AND r.status IN ('queued','running')) AS active_run \
               FROM dbt.change_requests cr JOIN dbt.projects p ON p.id = cr.project_id \
               LEFT JOIN dbt.ci_settings s ON s.project_id = cr.project_id \
              WHERE cr.id = $1 AND cr.schema_name IS NOT NULL \
                AND cr.schema_state IN ('active','drop_failed')",
        )
        .bind(cr)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(internal)
    }

    fn emit(&self, t: &Target, action: &str, detail: serde_json::Value) {
        self.audit.emit(egret_audit::AuditEvent::Mutation {
            actor: None,
            impersonator: None,
            workspace_id: Some(t.workspace_id),
            action: action.into(),
            resource_type: "dbt_change_request".into(),
            resource_id: Some(t.id.to_string()),
            detail,
        });
    }

    /// Drops the CI schema of one change request, then releases the guard's grants.
    pub async fn drop_for_cr(&self, cr: Uuid, stale: bool) -> Result<Dropped> {
        let Some(t) = self.target(cr).await? else {
            return Ok(Dropped::Nothing);
        };
        if t.active_run {
            // A run still builds in it: stop the run first, the next pass drops.
            sqlx::query(
                "UPDATE dbt.ci_runs SET cancel_requested = true WHERE cr_id = $1 AND status = 'running'",
            )
            .bind(cr)
            .execute(&self.db.pool)
            .await
            .map_err(internal)?;
            sqlx::query(
                "UPDATE dbt.ci_runs SET status = 'cancelled', finished_at = now() \
                  WHERE cr_id = $1 AND status = 'queued'",
            )
            .bind(cr)
            .execute(&self.db.pool)
            .await
            .map_err(internal)?;
            return Ok(Dropped::Busy);
        }
        let (Some(catalog), Some(run_as)) = (t.catalog.clone(), t.run_as.clone()) else {
            return self.fail(&t, "the CI environment is gone").await;
        };
        // Only Trino and StarRocks have an executor; the connection's engine can be edited after the project
        // was made, so it is read here and never assumed.
        if let Err(why) = crate::engine_sql::require_supported_engine(
            &self.db.pool,
            t.workspace_id,
            t.engine_database_id,
        )
        .await
        {
            return self.fail(&t, &why).await;
        }
        if let Err(e) = self
            .sql
            .drop_schema(
                t.workspace_id,
                t.engine_database_id,
                &catalog,
                &t.schema_name,
                &run_as,
            )
            .await
        {
            return self.fail(&t, &e).await;
        }
        // The schema is gone: now the fence goes (idempotent; a failure retries the whole drop).
        let req = CiSchemaRequest {
            workspace_id: t.workspace_id,
            engine_database_id: t.engine_database_id,
            catalog,
            schema: t.schema_name.clone(),
            run_as,
        };
        if let Err(e) = self.guard.release(&req).await {
            return self.fail(&t, &format!("grants not released: {e}")).await;
        }
        sqlx::query(
            "UPDATE dbt.change_requests SET schema_state = 'dropped', drop_attempts = 0, \
                    drop_next_at = NULL, ci_stale = $2 WHERE id = $1",
        )
        .bind(cr)
        .bind(stale)
        .execute(&self.db.pool)
        .await
        .map_err(internal)?;
        self.emit(
            &t,
            "dbt_ci_schema:drop",
            json!({"schema": t.schema_name, "cr": t.number, "cause": if stale {"stale"} else {t.status.as_str()}}),
        );
        Ok(Dropped::Done)
    }

    async fn fail(&self, t: &Target, why: &str) -> Result<Dropped> {
        let attempts = t.attempts + 1;
        tracing::warn!(cr = t.number, error = %why, attempts, "ci schema drop failed");
        sqlx::query(
            "UPDATE dbt.change_requests SET schema_state = 'drop_failed', drop_attempts = $2, \
                    drop_next_at = now() + make_interval(secs => $3) WHERE id = $1",
        )
        .bind(t.id)
        .bind(attempts)
        .bind(drop_backoff_s(attempts) as f64)
        .execute(&self.db.pool)
        .await
        .map_err(internal)?;
        self.emit(
            t,
            "dbt_ci_schema:drop_failed",
            json!({"schema": t.schema_name, "cr": t.number, "attempts": attempts}),
        );
        Ok(Dropped::Failed)
    }

    /// One pass: change requests that are over (merged or closed), open ones idle past the
    /// project's `stale_days`, and failed drops that are due. Returns how many schemas went.
    pub async fn sweep(&self, only: Option<Uuid>) -> Result<usize> {
        let rows: Vec<(Uuid, bool)> = sqlx::query_as(
            "SELECT cr.id, (cr.status = 'open') AS stale \
               FROM dbt.change_requests cr \
               LEFT JOIN dbt.ci_settings s ON s.project_id = cr.project_id \
              WHERE ($2::uuid IS NULL OR cr.project_id = $2) AND cr.schema_name IS NOT NULL AND ( \
                    (cr.schema_state = 'active' AND cr.status <> 'open') \
                 OR (cr.schema_state = 'active' AND cr.status = 'open' AND GREATEST(cr.updated_at, \
                       COALESCE((SELECT max(r.queued_at) FROM dbt.ci_runs r WHERE r.cr_id = cr.id), cr.updated_at)) \
                       < now() - make_interval(days => COALESCE(s.stale_days, $1))) \
                 OR (cr.schema_state = 'drop_failed' AND cr.drop_attempts < $3 \
                       AND cr.drop_next_at <= now())) \
              ORDER BY cr.updated_at LIMIT 50",
        )
        .bind(self.default_stale_days)
        .bind(only)
        .bind(MAX_DROP_ATTEMPTS)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)?;
        let mut n = 0;
        for (cr, stale) in rows {
            if self.drop_for_cr(cr, stale).await? == Dropped::Done {
                n += 1;
            }
        }
        Ok(n)
    }
}
