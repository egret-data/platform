//! Plan and data preview of a change request (P4.2).
//!
//! The plan is what the CI run's `impact` check stored. The preview reads a few rows of a model
//! the latest passed run built, from the CI schema, as the environment's run-as service account.
//! That account sees the raw data, so the preview refuses (403 `preview_forbidden`) whenever a
//! mask or row filter could apply to the model, instead of trying to work out the caller's view.

use egret_core::http::ApiError;
use egret_core::WorkspaceContext;
use egret_dbt_api::*;
use serde_json::Value;
use uuid::Uuid;

use crate::error::{DbtHttpError, DbtResult};
use crate::routes::DbtState;

const MAX_ROWS: u32 = 100;
const DEFAULT_ROWS: u32 = 20;
const MAX_COLUMNS: usize = 50;
const MAX_CELL: usize = 2_000;

fn internal(e: sqlx::Error) -> ApiError<DbtHttpError> {
    ApiError::Auth(egret_core::Error::Internal(anyhow::anyhow!(e.to_string())))
}

async fn artifact(st: &DbtState, run: Uuid, name: &str) -> DbtResult<Option<Vec<u8>>> {
    sqlx::query_scalar("SELECT content FROM dbt.ci_artifacts WHERE run_id = $1 AND name = $2")
        .bind(run)
        .bind(name)
        .fetch_optional(st.ci.pool())
        .await
        .map_err(internal)
}

pub async fn plan(
    st: &DbtState,
    ctx: &WorkspaceContext,
    project: Uuid,
    n: i32,
) -> DbtResult<DbtPlanDto> {
    let ws = ctx.workspace_id.0;
    st.projects.get(ws, project).await?;
    let cr = st
        .changes
        .get_cr(ws, project, n)
        .await?
        .ok_or(ApiError::Domain(DbtHttpError::ChangeRequestNotFound))?;
    let bytes: Option<Vec<u8>> = sqlx::query_scalar(
        "SELECT a.content FROM dbt.ci_artifacts a JOIN dbt.ci_runs r ON r.id = a.run_id \
          WHERE r.cr_id = $1 AND a.name = 'plan.json' \
          ORDER BY (r.head_sha = $2) DESC, r.queued_at DESC LIMIT 1",
    )
    .bind(cr.id)
    .bind(&cr.head_sha)
    .fetch_optional(st.ci.pool())
    .await
    .map_err(internal)?;
    let bytes = bytes.ok_or(ApiError::Domain(DbtHttpError::PlanNotReady))?;
    serde_json::from_slice(&bytes).map_err(|_| ApiError::Domain(DbtHttpError::PlanNotReady))
}

/// Whether `run_results.json` says the run built `model`.
fn built(run_results: &[u8], model: &str) -> bool {
    let Ok(v) = serde_json::from_slice::<Value>(run_results) else {
        return false;
    };
    v.get("results")
        .and_then(Value::as_array)
        .map(|rs| {
            rs.iter().any(|r| {
                let id = r.get("unique_id").and_then(Value::as_str).unwrap_or("");
                let ok = matches!(
                    r.get("status").and_then(Value::as_str),
                    Some("success" | "pass")
                );
                ok && id.starts_with("model.") && id.rsplit('.').next() == Some(model)
            })
        })
        .unwrap_or(false)
}

fn ident(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

pub async fn preview(
    st: &DbtState,
    ctx: &WorkspaceContext,
    project: Uuid,
    n: i32,
    req: DbtCrPreviewRequest,
) -> DbtResult<DbtCrPreviewDto> {
    if !st.preview_enabled {
        return Err(ApiError::Auth(egret_core::Error::NotFound(
            "preview".into(),
        )));
    }
    let ws = ctx.workspace_id.0;
    let p = st.projects.get(ws, project).await?;
    let cr = st
        .changes
        .get_cr(ws, project, n)
        .await?
        .ok_or(ApiError::Domain(DbtHttpError::ChangeRequestNotFound))?;
    let limit = req.limit.unwrap_or(DEFAULT_ROWS);
    if !(1..=MAX_ROWS).contains(&limit) {
        return Err(egret_core::Error::InvalidInput(format!(
            "limit must be between 1 and {MAX_ROWS}"
        ))
        .into());
    }
    if !ident(&req.model) {
        return Err(ApiError::Domain(DbtHttpError::ModelNotBuilt));
    }
    // The latest run must have passed on the current head.
    let (Some(run), Some("passed"), Some(head)) =
        (cr.ci_id, cr.ci_status.as_deref(), cr.ci_head.as_deref())
    else {
        return Err(ApiError::Domain(DbtHttpError::CiNotReady));
    };
    if head != cr.head_sha || cr.schema_state != "active" {
        return Err(ApiError::Domain(DbtHttpError::CiNotReady));
    }
    let rr = artifact(st, run, "run_results.json").await?;
    if !rr.is_some_and(|b| built(&b, &req.model)) {
        return Err(ApiError::Domain(DbtHttpError::ModelNotBuilt));
    }
    let Some(schema) = cr.schema_name.clone() else {
        return Err(ApiError::Domain(DbtHttpError::CiNotReady));
    };
    let (catalog, run_as): (Option<String>, Option<String>) = sqlx::query_as(
        "SELECT e.target_catalog, e.run_as_principal FROM dbt.ci_runs r \
           JOIN dbt.environments e ON e.id = r.environment_id WHERE r.id = $1",
    )
    .bind(run)
    .fetch_one(st.ci.pool())
    .await
    .map_err(internal)?;
    let (Some(catalog), Some(run_as), Some(sql)) = (catalog, run_as, st.engine_sql.clone()) else {
        return Err(ApiError::Domain(DbtHttpError::CiNotReady));
    };
    // Masks and row filters: any rule that could reach this catalog (a tag rule could reach
    // anything) refuses the preview, because the rows are read as the run-as account.
    let masked: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM perm.rules r WHERE r.selector_kind = 'tag' \
            OR r.catalog_id IN (SELECT id FROM registry.catalogs WHERE name = $1))",
    )
    .bind(&catalog)
    .fetch_one(st.ci.pool())
    .await
    .map_err(internal)?;
    st.audit.emit(egret_audit::mutation_for(
        &ctx.principal,
        Some(ws),
        if masked {
            "dbt_cr:preview_denied"
        } else {
            "dbt_cr:preview"
        },
        "dbt_change_request",
        Some(cr.id.to_string()),
        serde_json::json!({ "model": req.model, "limit": limit, "ci_run_id": run }),
    ));
    if masked {
        return Err(ApiError::Domain(DbtHttpError::PreviewForbidden));
    }
    let q = format!(
        "SELECT * FROM \"{catalog}\".\"{schema}\".\"{}\" LIMIT {}",
        req.model,
        limit + 1
    );
    let out = tokio::time::timeout(
        std::time::Duration::from_secs(30),
        sql.select(
            ws,
            p.engine_database_id,
            &catalog,
            &schema,
            &run_as,
            &q,
            limit as usize,
        ),
    )
    .await
    .map_err(|_| ApiError::Domain(DbtHttpError::CiNotReady))?
    .map_err(|_| ApiError::Domain(DbtHttpError::CiNotReady))?;
    let mut truncated = out.truncated;
    let mut cols = out.columns;
    if cols.len() > MAX_COLUMNS {
        cols.truncate(MAX_COLUMNS);
        truncated = true;
    }
    let rows = out
        .rows
        .into_iter()
        .map(|r| {
            r.into_iter()
                .take(MAX_COLUMNS)
                .map(|c| match c {
                    Value::String(s) if s.len() > MAX_CELL => {
                        Value::String(s.chars().take(MAX_CELL).collect())
                    }
                    v => v,
                })
                .collect()
        })
        .collect();
    Ok(DbtCrPreviewDto {
        columns: cols
            .into_iter()
            .map(|(name, r#type)| DbtCrPreviewColumn { name, r#type })
            .collect(),
        rows,
        truncated,
        schema,
        ci_run_id: run,
    })
}
