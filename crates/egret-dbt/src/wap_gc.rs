//! Garbage collection of release schemas by reference (spec §4.4, Q14).
//!
//! A schema `<schema>__r<n>` is dropped only when no release the environment still needs
//! (its active release and the two it ran before) refers to it, no other environment of the
//! project needs it, AND no published view points into it (`published_view_count = 0`). The grant
//! on the schema is revoked after the drop, and each drop is audited as `dbt_release:gc`. The
//! environment can switch it off with `wap.gc_enabled = false`.

use sqlx::PgPool;
use uuid::Uuid;

use crate::ci_guard::{CiSchemaGuard, CiSchemaRequest};
use crate::wap_adopt::{WapSql, WapTarget};

/// The environment whose schemas are collected.
#[derive(Debug, Clone)]
pub struct GcEnv {
    pub workspace: Uuid,
    pub project: Uuid,
    pub environment: Uuid,
    pub database: Uuid,
    pub catalog: String,
    pub run_as: String,
}

/// What a collection did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct GcOutcome {
    pub dropped: Vec<String>,
    /// Schemas that were eligible but whose drop failed (retried on the next collection).
    pub failed: Vec<(String, String)>,
}

const CANDIDATES: &str = "\
WITH needed AS ( \
  SELECT e.id AS environment_id, e.release_id FROM dbt.environments e \
   WHERE e.project_id = $2 AND e.release_id IS NOT NULL \
  UNION \
  SELECT x.environment_id, x.release_id FROM ( \
     SELECT d.environment_id, d.release_id, \
            row_number() OVER (PARTITION BY d.environment_id ORDER BY d.requested_at DESC, d.id DESC) rn \
       FROM dbt.deployments d \
      WHERE d.project_id = $2 AND d.status IN ('active','superseded')) x \
   WHERE x.rn <= 3 \
) \
SELECT r.release_id, r.schema_name FROM dbt.release_schema_refs r \
 WHERE r.environment_id = $1 AND r.dropped_at IS NULL AND r.published_view_count = 0 \
   AND NOT EXISTS (SELECT 1 FROM needed n \
                    WHERE n.environment_id = r.environment_id AND n.release_id = r.release_id) \
   AND NOT EXISTS ( \
     SELECT 1 FROM dbt.release_schema_refs o \
       JOIN dbt.environments oe ON oe.id = o.environment_id AND oe.project_id = $2 \
       LEFT JOIN needed n2 ON n2.environment_id = o.environment_id AND n2.release_id = o.release_id \
      WHERE o.schema_name = r.schema_name AND o.dropped_at IS NULL \
        AND (o.environment_id, o.release_id) <> (r.environment_id, r.release_id) \
        AND (o.published_view_count > 0 OR n2.release_id IS NOT NULL)) \
 ORDER BY r.created_at, r.schema_name";

pub async fn collect(
    pool: &PgPool,
    sql: &dyn WapSql,
    guard: &dyn CiSchemaGuard,
    audit: Option<&egret_audit::AuditSink>,
    env: &GcEnv,
) -> Result<GcOutcome, sqlx::Error> {
    let wap: serde_json::Value =
        sqlx::query_scalar("SELECT wap FROM dbt.environments WHERE id = $1 AND project_id = $2")
            .bind(env.environment)
            .bind(env.project)
            .fetch_one(pool)
            .await?;
    if wap.get("gc_enabled").and_then(serde_json::Value::as_bool) == Some(false) {
        return Ok(GcOutcome::default());
    }
    let rows: Vec<(Uuid, String)> = sqlx::query_as(CANDIDATES)
        .bind(env.environment)
        .bind(env.project)
        .fetch_all(pool)
        .await?;
    let target = WapTarget {
        workspace: env.workspace,
        database: env.database,
        catalog: env.catalog.clone(),
        run_as: env.run_as.clone(),
    };
    let mut out = GcOutcome::default();
    for (release, schema) in rows {
        if let Err(e) = sql.drop_wap_schema(&target, &schema).await {
            out.failed.push((schema, e));
            continue;
        }
        // The grant goes after the drop: a failure here leaves a harmless deny on a schema that
        // is gone, and the next collection (the row is marked dropped below) does not retry it,
        // so a failure is reported, not hidden.
        let revoked = guard
            .release(&CiSchemaRequest {
                workspace_id: env.workspace,
                engine_database_id: env.database,
                catalog: env.catalog.clone(),
                schema: schema.clone(),
                run_as: env.run_as.clone(),
            })
            .await;
        sqlx::query(
            "UPDATE dbt.release_schema_refs SET dropped_at = now() \
             WHERE release_id = $1 AND environment_id = $2 AND schema_name = $3",
        )
        .bind(release)
        .bind(env.environment)
        .bind(&schema)
        .execute(pool)
        .await?;
        if let Some(sink) = audit {
            sink.emit(egret_audit::AuditEvent::Mutation {
                actor: None,
                impersonator: None,
                workspace_id: Some(env.workspace),
                action: "dbt_release:gc".into(),
                resource_type: "dbt_release".into(),
                resource_id: Some(release.to_string()),
                detail: serde_json::json!({
                    "actor": "system", "project_id": env.project,
                    "environment_id": env.environment, "catalog": env.catalog,
                    "schema": schema, "grant_revoked": revoked.as_ref().copied().unwrap_or(false),
                    "revoke_error": revoked.err(),
                }),
            });
        }
        out.dropped.push(schema);
    }
    Ok(out)
}
