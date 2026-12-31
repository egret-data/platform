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
WITH per_release AS ( \
  SELECT DISTINCT ON (d.environment_id, d.release_id) \
         d.environment_id, d.release_id, d.requested_at, d.wap \
    FROM dbt.deployments d \
   WHERE d.project_id = $2 AND d.status IN ('active','superseded') \
   ORDER BY d.environment_id, d.release_id, d.requested_at DESC, d.id DESC \
), recent AS ( \
  SELECT environment_id, release_id, wap, \
         row_number() OVER (PARTITION BY environment_id \
                            ORDER BY requested_at DESC, release_id DESC) AS rn \
    FROM per_release \
), needed AS ( \
  SELECT r.environment_id, r.release_id, v.value AS schema_name \
    FROM recent r CROSS JOIN LATERAL \
         jsonb_each_text(COALESCE(r.wap->'views_after', '{}'::jsonb)) v \
   WHERE r.rn <= 3 \
  UNION \
  SELECT r.environment_id, r.release_id, ref.schema_name \
    FROM recent r \
    JOIN dbt.release_schema_refs ref \
      ON ref.environment_id = r.environment_id AND ref.release_id = r.release_id \
     AND ref.dropped_at IS NULL \
   WHERE r.rn <= 3 AND NOT (r.wap ? 'views_after') \
  UNION \
  SELECT e.id, e.release_id, ref.schema_name \
    FROM dbt.environments e \
    JOIN dbt.release_schema_refs ref \
      ON ref.environment_id = e.id AND ref.dropped_at IS NULL \
   WHERE e.project_id = $2 AND e.release_id IS NOT NULL \
     AND EXISTS (SELECT 1 FROM jsonb_each_text(COALESCE(e.wap->'views', '{}'::jsonb)) v \
                  WHERE v.value = ref.schema_name) \
  UNION \
  SELECT ref.environment_id, ref.release_id, ref.schema_name \
    FROM (SELECT DISTINCT ON (environment_id) environment_id, kind, wap \
            FROM dbt.deployments \
           WHERE project_id = $2 AND status IN ('active','superseded') \
           ORDER BY environment_id, requested_at DESC, id DESC) d \
    JOIN dbt.release_schema_refs ref \
      ON ref.environment_id = d.environment_id AND ref.dropped_at IS NULL \
   WHERE d.kind = 'redeploy' \
     AND EXISTS (SELECT 1 FROM jsonb_each_text(COALESCE(d.wap->'views_before', '{}'::jsonb)) v \
                  WHERE v.value = ref.schema_name) \
) \
SELECT r.release_id, r.schema_name FROM dbt.release_schema_refs r \
 WHERE r.environment_id = $1 AND r.dropped_at IS NULL AND r.published_view_count = 0 \
   AND NOT EXISTS (SELECT 1 FROM needed n \
                    WHERE n.environment_id = r.environment_id AND n.release_id = r.release_id \
                      AND n.schema_name = r.schema_name) \
   AND NOT EXISTS (SELECT 1 FROM dbt.deployments x \
                    WHERE x.project_id = $2 AND x.status = 'deploying' \
                      AND x.wap->'schemas' ? r.schema_name) \
   AND NOT EXISTS ( \
     SELECT 1 FROM dbt.release_schema_refs o \
       JOIN dbt.environments oe ON oe.id = o.environment_id AND oe.project_id = $2 \
      WHERE o.schema_name = r.schema_name AND o.dropped_at IS NULL \
        AND (o.environment_id, o.release_id, o.schema_name) \
            <> (r.environment_id, r.release_id, r.schema_name) \
        AND (o.published_view_count > 0 OR EXISTS ( \
              SELECT 1 FROM needed n2 \
               WHERE n2.environment_id = o.environment_id AND n2.release_id = o.release_id \
                 AND n2.schema_name = o.schema_name))) \
 ORDER BY r.created_at, r.schema_name";

/// Whether a view of the catalog, outside `schema`, reads from it: the engine's own word, so a
/// view egret lost track of still protects its data. Anything unclear is an error, and keeps.
async fn read_by_a_view(sql: &dyn WapSql, t: &WapTarget, schema: &str) -> Result<bool, String> {
    let catalog = crate::wap_adopt::ident(&t.catalog).map_err(|e| e.to_string())?;
    let schema = crate::wap_adopt::ident(schema).map_err(|e| e.to_string())?;
    let got = sql
        .query(
            t,
            &format!(
                "SELECT view_definition FROM \"{catalog}\".information_schema.views \
                 WHERE table_schema <> '{schema}' \
                   AND strpos(lower(view_definition), '{schema}') > 0"
            ),
            1000,
        )
        .await?;
    if got.truncated {
        return Ok(true);
    }
    // `mart__r1` is not a mention of `mart__r1_5`.
    let part = |c: char| c.is_ascii_alphanumeric() || c == '_';
    Ok(got.rows.iter().any(|row| {
        let Some(def) = row.first().and_then(serde_json::Value::as_str) else {
            return true;
        };
        let def = def.to_ascii_lowercase();
        def.match_indices(schema)
            .any(|(i, _)| !def[..i].ends_with(part) && !def[i + schema.len()..].starts_with(part))
    }))
}

/// Removes a release schema of a Trino project without `CASCADE`: each listed relation is
/// dropped on its own, then the schema. A relation the login cannot list is left where it is and
/// the engine refuses to drop the schema around it, so the caller keeps it and tries again.
pub(crate) async fn drop_release_schema(
    sql: &dyn WapSql,
    t: &WapTarget,
    schema: &str,
) -> Result<(), String> {
    let catalog = &t.catalog;
    // Trino lists a materialized view as `BASE TABLE`, and `DROP TABLE` does not take one.
    let materialized: std::collections::BTreeSet<String> = listed(
        sql,
        t,
        &format!(
            "SELECT name FROM system.metadata.materialized_views \
             WHERE catalog_name = '{catalog}' AND schema_name = '{schema}'"
        ),
    )
    .await?
    .iter()
    .map(|row| text(row, 0))
    .collect::<Result<_, _>>()?;
    let relations = listed(
        sql,
        t,
        &format!(
            "SELECT table_name, table_type FROM \"{catalog}\".information_schema.tables \
             WHERE table_schema = '{schema}'"
        ),
    )
    .await?;
    let mut drops = Vec::with_capacity(relations.len());
    for row in &relations {
        let name = text(row, 0)?;
        let (order, kind) = if text(row, 1)? == "VIEW" {
            (0, "VIEW")
        } else if materialized.contains(&name) {
            (1, "MATERIALIZED VIEW")
        } else {
            (2, "TABLE")
        };
        drops.push((order, kind, name));
    }
    drops.sort();
    for (_, kind, name) in drops {
        let name = name.replace('"', "\"\"");
        sql.execute(
            t,
            &format!("DROP {kind} IF EXISTS \"{catalog}\".\"{schema}\".\"{name}\""),
        )
        .await?;
    }
    sql.execute(
        t,
        &format!("DROP SCHEMA IF EXISTS \"{catalog}\".\"{schema}\""),
    )
    .await
}

/// Every row of a listing; a cut list is an error, not a shorter schema.
async fn listed(
    sql: &dyn WapSql,
    t: &WapTarget,
    statement: &str,
) -> Result<Vec<Vec<serde_json::Value>>, String> {
    let got = sql.query(t, statement, 10_000).await?;
    if got.truncated {
        return Err("too many tables in one schema to list".into());
    }
    Ok(got.rows)
}

fn text(row: &[serde_json::Value], i: usize) -> Result<String, String> {
    row.get(i)
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| "the engine listed a relation without a name".to_string())
}

const STILL_READ: &str = "kept: a view still reads it";
const STILL_UNPUBLISHED: &str = "kept: base tables have no published name";

/// Base tables of the release schema `schema` whose name is neither a view nor a table in the
/// published schema it belongs to (`<published>__r<n>`): dropping it would lose their only copy.
/// What dbt leaves behind (`__dbt_tmp`, `__dbt_backup`) counts under the model's own name.
async fn unpublished_base_tables(
    sql: &dyn WapSql,
    t: &WapTarget,
    schema: &str,
) -> Result<Vec<String>, String> {
    let Some((published_schema, _)) = schema.rsplit_once("__r") else {
        return Err("not a release schema name".into());
    };
    let base = sql.base_tables_in(t, schema).await?;
    if base.is_empty() {
        return Ok(Vec::new());
    }
    let relations: std::collections::BTreeSet<String> = sql
        .tables_in(t, published_schema)
        .await?
        .into_iter()
        .map(|r| r.to_ascii_lowercase())
        .collect();
    let mut missing: Vec<String> = base
        .into_iter()
        .map(|b| b.to_ascii_lowercase())
        .filter(|b| {
            let model = b
                .strip_suffix("__dbt_tmp")
                .or_else(|| b.strip_suffix("__dbt_backup"))
                .unwrap_or(b);
            !relations.contains(model)
        })
        .collect();
    missing.sort();
    missing.dedup();
    Ok(missing)
}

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
        match unpublished_base_tables(sql, &target, &schema).await {
            Ok(v) if v.is_empty() => {}
            Ok(v) => {
                let names = v.join(", ");
                tracing::warn!(schema, tables = %names, "{STILL_UNPUBLISHED}");
                out.failed
                    .push((schema, format!("{STILL_UNPUBLISHED}: {names}")));
                continue;
            }
            Err(e) => {
                let why = format!("kept: the base tables could not be read: {e}");
                tracing::warn!(schema, error = %e, "{why}");
                out.failed.push((schema, why));
                continue;
            }
        }
        match read_by_a_view(sql, &target, &schema).await {
            Ok(false) => {}
            Ok(true) => {
                tracing::warn!(schema, "{STILL_READ}");
                out.failed.push((schema, STILL_READ.into()));
                continue;
            }
            Err(e) => {
                out.failed
                    .push((schema, format!("kept: the views could not be read: {e}")));
                continue;
            }
        }
        if let Err(e) = sql.drop_wap_schema(&target, &schema).await {
            tracing::warn!(schema, error = %e, "release schema drop failed, kept");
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

/// Drop the `__r<n>` schemas that a red (failed) write-audit-publish run left behind, once the
/// run has been failed for `older_than` (so it can be inspected for a day). The drop and the
/// grant revoke go through the same `WapSql` and guard as GC, each sweep is audited as
/// `dbt_deployment:sweep`, and the deployment is marked `wap.swept_at` so a second pass skips it.
/// A schema that a live release row still refers to (it was published by another run of the same
/// release) is never dropped. Returns how many deployments were swept.
pub async fn sweep_red_wap_schemas(
    pool: &PgPool,
    sql: &dyn WapSql,
    guard: &dyn CiSchemaGuard,
    audit: Option<&egret_audit::AuditSink>,
    older_than: std::time::Duration,
    only_workspace: Option<Uuid>,
) -> Result<usize, sqlx::Error> {
    type Row = (
        Uuid,
        Uuid,
        Uuid,
        Uuid,
        Uuid,
        String,
        String,
        serde_json::Value,
    );
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT d.id, p.workspace_id, d.project_id, d.environment_id, p.engine_database_id, \
                e.target_catalog, COALESCE(e.run_as_principal, ''), \
                (d.wap->'schemas') || COALESCE(d.wap->'abandoned', '[]'::jsonb) \
           FROM dbt.deployments d \
           JOIN dbt.projects p ON p.id = d.project_id \
           JOIN dbt.environments e ON e.id = d.environment_id \
          WHERE d.status = 'failed' AND d.wap ? 'schemas' AND NOT d.wap ? 'swept_at' \
            AND d.finished_at < now() - make_interval(secs => $1) \
            AND ($2::uuid IS NULL OR p.workspace_id = $2) \
          ORDER BY (d.wap->>'sweep_failed_at')::float8 NULLS FIRST, d.finished_at LIMIT 50",
    )
    .bind(older_than.as_secs_f64())
    .bind(only_workspace)
    .fetch_all(pool)
    .await?;
    let mut swept = 0;
    for (id, workspace, project, environment, database, catalog, run_as, schemas) in rows {
        let target = WapTarget {
            workspace,
            database,
            catalog: catalog.clone(),
            run_as: run_as.clone(),
        };
        let mut dropped = Vec::new();
        let mut kept = Vec::new();
        let mut failed = false;
        for schema in schemas
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(serde_json::Value::as_str)
        {
            let live: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM dbt.release_schema_refs r \
                   JOIN dbt.environments e ON e.id = r.environment_id \
                  WHERE e.project_id = $1 AND r.schema_name = $2 AND r.dropped_at IS NULL \
                    AND r.published_view_count > 0) \
                   OR EXISTS (SELECT 1 FROM dbt.deployments d \
                  WHERE d.project_id = $1 AND d.status IN ('active','superseded','deploying') \
                    AND (d.wap->'schemas' ? $2 OR EXISTS (SELECT 1 FROM jsonb_each_text( \
                          COALESCE(d.wap->'views_after', '{}'::jsonb)) v WHERE v.value = $2))) \
                   OR EXISTS (SELECT 1 FROM dbt.environments e \
                  WHERE e.project_id = $1 \
                    AND EXISTS (SELECT 1 FROM jsonb_each_text( \
                          COALESCE(e.wap->'views', '{}'::jsonb)) v \
                       WHERE v.value = $2))",
            )
            .bind(project)
            .bind(schema)
            .fetch_one(pool)
            .await?;
            if live {
                kept.push(schema.to_string());
                continue;
            }
            match read_by_a_view(sql, &target, schema).await {
                Ok(false) => {}
                Ok(true) => {
                    tracing::warn!(deployment = %id, schema, "{STILL_READ}");
                    kept.push(schema.to_string());
                    continue;
                }
                Err(e) => {
                    tracing::warn!(deployment = %id, schema, error = %e, "views unreadable, schema kept");
                    failed = true;
                    continue;
                }
            }
            if let Err(e) = sql.drop_wap_schema(&target, schema).await {
                tracing::warn!(deployment = %id, schema, error = %e, "red-run schema drop failed");
                failed = true;
                continue;
            }
            let _ = guard
                .release(&CiSchemaRequest {
                    workspace_id: workspace,
                    engine_database_id: database,
                    catalog: catalog.clone(),
                    schema: schema.to_string(),
                    run_as: run_as.clone(),
                })
                .await;
            sqlx::query(
                "UPDATE dbt.release_schema_refs r SET dropped_at = now() \
                   FROM dbt.environments e \
                  WHERE e.id = r.environment_id AND e.project_id = $1 AND r.schema_name = $2 \
                    AND r.dropped_at IS NULL",
            )
            .bind(project)
            .bind(schema)
            .execute(pool)
            .await?;
            dropped.push(schema.to_string());
        }
        if failed {
            // Retried on a later pass, after everything that has not failed: otherwise fifty
            // that always fail would keep every newer one out of the batch.
            sqlx::query(
                "UPDATE dbt.deployments SET wap = jsonb_set(wap, '{sweep_failed_at}', \
                        to_jsonb(extract(epoch FROM clock_timestamp()))) \
                 WHERE id = $1",
            )
            .bind(id)
            .execute(pool)
            .await?;
            continue;
        }
        sqlx::query(
            "UPDATE dbt.deployments SET wap = jsonb_set(wap, '{swept_at}', to_jsonb(now()::text)) \
             WHERE id = $1",
        )
        .bind(id)
        .execute(pool)
        .await?;
        if let Some(sink) = audit {
            sink.emit(egret_audit::AuditEvent::Mutation {
                actor: None,
                impersonator: None,
                workspace_id: Some(workspace),
                action: "dbt_deployment:sweep".into(),
                resource_type: "dbt_deployment".into(),
                resource_id: Some(id.to_string()),
                detail: serde_json::json!({
                    "actor": "system", "project_id": project, "environment_id": environment,
                    "catalog": catalog, "dropped": dropped, "kept": kept,
                }),
            });
        }
        if !dropped.is_empty() {
            swept += 1;
        }
    }
    Ok(swept)
}

#[cfg(test)]
mod drop_tests {
    use super::*;
    use crate::engine_sql::Selected;
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    /// One release schema of an engine. `hidden` names are in it, and the login cannot list them.
    #[derive(Default)]
    struct Engine {
        held: BTreeMap<String, &'static str>,
        hidden: Vec<String>,
        schema_gone: bool,
        /// The worker dies instead of sending statement number `n`.
        dies_at: Option<usize>,
        sent: Vec<String>,
    }

    struct Fake(Mutex<Engine>);

    fn fake(held: &[(&str, &'static str)], hidden: &[&str]) -> Fake {
        Fake(Mutex::new(Engine {
            held: held.iter().map(|(n, k)| (n.to_string(), *k)).collect(),
            hidden: hidden.iter().map(|n| n.to_string()).collect(),
            ..Default::default()
        }))
    }

    #[async_trait::async_trait]
    impl WapSql for Fake {
        async fn execute(&self, _: &WapTarget, sql: &str) -> Result<(), String> {
            let mut e = self.0.lock().unwrap();
            if e.dies_at == Some(e.sent.len() + 1) {
                e.dies_at = None;
                return Err("the worker died".into());
            }
            e.sent.push(sql.to_string());
            if sql.starts_with("DROP SCHEMA ") {
                if !sql.ends_with(" CASCADE") && !e.held.is_empty() {
                    return Err("Cannot drop non-empty schema".into());
                }
                e.held.clear();
                e.schema_gone = true;
                return Ok(());
            }
            let (kind, rest) = sql
                .strip_prefix("DROP ")
                .and_then(|s| s.split_once(" IF EXISTS \"iceberg\".\"mart__r1\".\""))
                .ok_or("unexpected statement")?;
            let name = rest
                .strip_suffix('"')
                .ok_or("unquoted")?
                .replace("\"\"", "\"");
            match e.held.get(&name) {
                Some(k) if *k == kind => {
                    e.held.remove(&name);
                    Ok(())
                }
                Some(k) => Err(format!("{name} is a {k}, not a {kind}")),
                None => Ok(()),
            }
        }

        async fn query(&self, _: &WapTarget, sql: &str, _: usize) -> Result<Selected, String> {
            let e = self.0.lock().unwrap();
            let shown = e.held.iter().filter(|(n, _)| !e.hidden.contains(n));
            // As Trino does: a materialized view is listed as a base table.
            let rows = if sql.contains("system.metadata.materialized_views") {
                shown
                    .filter(|(_, k)| **k == "MATERIALIZED VIEW")
                    .map(|(n, _)| vec![serde_json::json!(n)])
                    .collect()
            } else {
                assert!(sql.contains("information_schema.tables"), "{sql}");
                shown
                    .map(|(n, k)| {
                        let kind = if *k == "VIEW" { "VIEW" } else { "BASE TABLE" };
                        vec![serde_json::json!(n), serde_json::json!(kind)]
                    })
                    .collect()
            };
            Ok(Selected {
                rows,
                ..Default::default()
            })
        }

        async fn tables_in(&self, _: &WapTarget, _: &str) -> Result<Vec<String>, String> {
            unreachable!()
        }
        async fn base_tables_in(&self, _: &WapTarget, _: &str) -> Result<Vec<String>, String> {
            unreachable!()
        }
        async fn drop_wap_schema(&self, t: &WapTarget, s: &str) -> Result<(), String> {
            drop_release_schema(self, t, s).await
        }
    }

    async fn drop_mart(f: &Fake) -> Result<(), String> {
        let t = WapTarget {
            workspace: Uuid::nil(),
            database: Uuid::nil(),
            catalog: "iceberg".into(),
            run_as: "egret".into(),
        };
        f.drop_wap_schema(&t, "mart__r1").await
    }

    fn left(f: &Fake) -> Vec<String> {
        f.0.lock().unwrap().held.keys().cloned().collect()
    }

    #[tokio::test]
    async fn a_table_that_is_not_listed_survives_and_keeps_the_schema() {
        let f = fake(&[("orders", "TABLE"), ("secret", "TABLE")], &["secret"]);
        let e = drop_mart(&f).await.unwrap_err();
        assert!(e.contains("non-empty"), "{e}");
        assert_eq!(left(&f), ["secret"]);
        assert!(!f.0.lock().unwrap().schema_gone);
    }

    #[tokio::test]
    async fn a_crash_between_two_drops_is_finished_by_the_next_pass() {
        let f = fake(&[("a", "TABLE"), ("b", "TABLE")], &[]);
        f.0.lock().unwrap().dies_at = Some(2);
        drop_mart(&f).await.unwrap_err();
        assert_eq!(left(&f), ["b"]);
        drop_mart(&f).await.unwrap();
        assert!(f.0.lock().unwrap().schema_gone);
    }

    #[tokio::test]
    async fn every_kind_gets_its_own_statement_and_the_schema_goes_last() {
        let f = fake(
            &[
                ("t", "TABLE"),
                ("v", "VIEW"),
                ("mv", "MATERIALIZED VIEW"),
                ("we\"ird", "TABLE"),
            ],
            &[],
        );
        drop_mart(&f).await.unwrap();
        let s = "\"iceberg\".\"mart__r1\"";
        assert_eq!(
            f.0.lock().unwrap().sent,
            [
                format!("DROP VIEW IF EXISTS {s}.\"v\""),
                format!("DROP MATERIALIZED VIEW IF EXISTS {s}.\"mv\""),
                format!("DROP TABLE IF EXISTS {s}.\"t\""),
                format!("DROP TABLE IF EXISTS {s}.\"we\"\"ird\""),
                format!("DROP SCHEMA IF EXISTS {s}"),
            ]
        );
    }
}
