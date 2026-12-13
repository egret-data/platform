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
    let mut dto: DbtPlanDto =
        serde_json::from_slice(&bytes).map_err(|_| ApiError::Domain(DbtHttpError::PlanNotReady))?;
    dto.data_diff_summary = crate::data_diff::summary(st, ctx, cr.id, &cr.head_sha).await?;
    Ok(dto)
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

/// What the caller may see of `<catalog>.<schema>.<table>`, by the perm-* model evaluator
/// (`egret_perm::eval::evaluate`) over the stored grants and rules: the same model Ranger's
/// policies are compiled from. A schema- or catalog-level Read covers a table that was never
/// published, so a new model needs Read on its target schema, as asked. Fails closed: an unknown
/// catalog or a caller without a username reads nothing.
///
/// The rows are read as the run-as account, which sees everything raw, so the preview is refused
/// when ANY policy would change what the caller sees: no Read (at the table, or a column deny),
/// a mask or row filter the caller is not exempt from. A tag rule is assumed to hit (the tags on
/// the table are not known here), so only an exemption lets the caller past it.
pub(crate) struct CallerView {
    subject: egret_perm::Subject,
    catalog_id: Uuid,
    schema: String,
    table: String,
    grants: Vec<egret_perm::Grant>,
    rules: Vec<egret_perm::Rule>,
    tags: Vec<String>,
}

impl CallerView {
    /// `None` when the caller has no username or the catalog is unknown (nothing is readable).
    pub(crate) async fn load(
        st: &DbtState,
        ctx: &WorkspaceContext,
        catalog: &str,
        schema: &str,
        table: &str,
    ) -> DbtResult<Option<Self>> {
        let pool = st.ci.pool();
        let p = &ctx.principal;
        let username: Option<String> =
            sqlx::query_scalar("SELECT username::text FROM users WHERE id = $1")
                .bind(p.user_id.0)
                .fetch_optional(pool)
                .await
                .map_err(internal)?
                .flatten();
        let Some(username) = username else {
            return Ok(None);
        };
        let catalog_id: Option<Uuid> =
            sqlx::query_scalar("SELECT id FROM registry.catalogs WHERE name = $1")
                .bind(catalog)
                .fetch_optional(pool)
                .await
                .map_err(internal)?;
        let Some(catalog_id) = catalog_id else {
            return Ok(None);
        };
        let gids: Vec<Uuid> = p.group_ids.iter().map(|g| g.0).collect();
        let mut groups: Vec<String> =
            sqlx::query_scalar("SELECT name FROM groups WHERE id = ANY($1)")
                .bind(&gids)
                .fetch_all(pool)
                .await
                .map_err(internal)?;
        groups.push(egret_perm::PUBLIC_GROUP.to_string());
        let mut conn = pool.acquire().await.map_err(internal)?;
        let perm = |e: egret_perm::PermError| {
            ApiError::Auth(egret_core::Error::Internal(anyhow::anyhow!(e.to_string())))
        };
        let grants = egret_perm::store::list_grants_via(&mut conn)
            .await
            .map_err(perm)?;
        let rules = egret_perm::store::list_rules_via(&mut conn)
            .await
            .map_err(perm)?;
        let tags = rules
            .iter()
            .filter_map(|r| match &r.selector {
                egret_perm::Selector::Tag { key } => Some(key.clone()),
                egret_perm::Selector::Path(_) => None,
            })
            .collect();
        Ok(Some(Self {
            subject: egret_perm::Subject {
                user: username,
                groups,
                roles: p.platform_roles.clone(),
                workspaces: vec![ctx.workspace_id.0],
            },
            catalog_id,
            schema: schema.to_string(),
            table: table.to_string(),
            grants,
            rules,
            tags,
        }))
    }

    /// Whether the caller sees `column` (the whole table when `None`) exactly as the run-as
    /// account does: allowed, and no mask or row filter applies to them.
    pub(crate) fn sees_raw(&self, column: Option<&str>) -> bool {
        let target = egret_perm::Scope {
            catalog_id: self.catalog_id,
            schema: Some(self.schema.clone()),
            table: Some(self.table.clone()),
            column: column.map(str::to_string),
        };
        let d = egret_perm::eval::evaluate(
            &self.subject,
            egret_perm::Action::Read,
            &target,
            &self.grants,
            &self.rules,
            &self.tags,
            &[],
        );
        d.allowed
            && !d.reasons.iter().any(|r| {
                matches!(
                    r,
                    egret_perm::Reason::MaskedByRule { .. }
                        | egret_perm::Reason::FilteredByRule { .. }
                )
            })
    }
}

/// What the caller gets of one column.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Fate {
    Raw,
    /// A column mask by a path rule: the cells are returned as `null`.
    Masked,
    /// Anything else (no Read, a row filter, a rule by tag whose tags are not known here).
    Refused,
}

impl CallerView {
    pub(crate) fn fate(&self, column: &str) -> Fate {
        if self.sees_raw(Some(column)) {
            return Fate::Raw;
        }
        let target = egret_perm::Scope {
            catalog_id: self.catalog_id,
            schema: Some(self.schema.clone()),
            table: Some(self.table.clone()),
            column: Some(column.to_string()),
        };
        let d = egret_perm::eval::evaluate(
            &self.subject,
            egret_perm::Action::Read,
            &target,
            &self.grants,
            &self.rules,
            &self.tags,
            &[],
        );
        if !d.allowed {
            return Fate::Refused;
        }
        let mut masked = false;
        for r in &d.reasons {
            match r {
                egret_perm::Reason::FilteredByRule { .. } => return Fate::Refused,
                egret_perm::Reason::MaskedByRule { rule_id, .. } => {
                    let by_path = self
                        .rules
                        .iter()
                        .find(|x| x.id == *rule_id)
                        .is_some_and(|x| matches!(x.selector, egret_perm::Selector::Path(_)));
                    if !by_path {
                        return Fate::Refused;
                    }
                    masked = true;
                }
                _ => {}
            }
        }
        if masked {
            Fate::Masked
        } else {
            Fate::Refused
        }
    }
}

impl CallerView {
    /// What the caller may see of a model's published name, column by column, for the data diff:
    /// no Read at the table is [`Access::Denied`], a row filter anywhere on the table or one of
    /// `columns` is [`Access::Filtered`], and any other column the caller does not see raw
    /// (masked, denied, or hit by a tag rule) is in the `masked` set.
    pub(crate) fn access(&self, columns: &[String]) -> crate::data_diff::Access {
        use crate::data_diff::Access;
        let eval = |column: Option<&str>| {
            egret_perm::eval::evaluate(
                &self.subject,
                egret_perm::Action::Read,
                &egret_perm::Scope {
                    catalog_id: self.catalog_id,
                    schema: Some(self.schema.clone()),
                    table: Some(self.table.clone()),
                    column: column.map(str::to_string),
                },
                &self.grants,
                &self.rules,
                &self.tags,
                &[],
            )
        };
        let filtered = |d: &egret_perm::Decision| {
            d.reasons
                .iter()
                .any(|r| matches!(r, egret_perm::Reason::FilteredByRule { .. }))
        };
        let table = eval(None);
        if !table.allowed {
            return Access::Denied;
        }
        if filtered(&table) {
            return Access::Filtered;
        }
        let mut masked = std::collections::HashSet::new();
        for c in columns {
            let d = eval(Some(c));
            if filtered(&d) {
                return Access::Filtered;
            }
            if self.fate(c) != Fate::Raw {
                masked.insert(c.clone());
            }
        }
        Access::Open { masked }
    }
}

const SELECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// The engine read with a deadline: a timeout is 504 `preview_timeout`, any other engine error
/// 409 `preview_failed` (the engine's own text is not passed on).
async fn run_select<F>(limit: std::time::Duration, fut: F) -> DbtResult<crate::Selected>
where
    F: std::future::Future<Output = Result<crate::Selected, String>>,
{
    match tokio::time::timeout(limit, fut).await {
        Err(_) => Err(ApiError::Domain(DbtHttpError::PreviewTimeout)),
        Ok(Err(e)) => {
            tracing::warn!(error = %e, "dbt preview read failed");
            Err(ApiError::Domain(DbtHttpError::PreviewFailed))
        }
        Ok(Ok(v)) => Ok(v),
    }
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
    // A run with no environment (or one that was deleted since) has nothing to read from: the
    // change request is not ready, not a server error.
    let Some((catalog, run_as, target_schema)): Option<(
        Option<String>,
        Option<String>,
        Option<String>,
    )> = sqlx::query_as(
        "SELECT e.target_catalog, e.run_as_principal, e.target_schema FROM dbt.ci_runs r \
           JOIN dbt.environments e ON e.id = r.environment_id WHERE r.id = $1",
    )
    .bind(run)
    .fetch_optional(st.ci.pool())
    .await
    .map_err(internal)?
    else {
        return Err(ApiError::Domain(DbtHttpError::CiNotReady));
    };
    let (Some(catalog), Some(run_as), Some(target_schema), Some(sql)) =
        (catalog, run_as, target_schema, st.engine_sql.clone())
    else {
        return Err(ApiError::Domain(DbtHttpError::CiNotReady));
    };
    // The rows are read as the run-as account, which sees everything, so the caller must
    // themselves see the model raw: `<target_schema>.<model>` as a table here, and each column
    // of what the engine returns below.
    let view = CallerView::load(st, ctx, &catalog, &target_schema, &req.model).await?;
    let masked = !view.as_ref().is_some_and(|v| v.sees_raw(None));
    let audit = |denied: bool| {
        st.audit.emit(egret_audit::mutation_for(
            &ctx.principal,
            Some(ws),
            if denied {
                "dbt_cr:preview_denied"
            } else {
                "dbt_cr:preview"
            },
            "dbt_change_request",
            Some(cr.id.to_string()),
            serde_json::json!({ "model": req.model, "limit": limit, "ci_run_id": run }),
        ));
    };
    if masked {
        audit(true);
        return Err(ApiError::Domain(DbtHttpError::PreviewForbidden));
    }
    // The engine can be edited after the project was made: SQL only goes to an engine with an executor.
    if let Err(why) =
        crate::engine_sql::require_supported_engine(st.ci.pool(), ws, p.engine_database_id).await
    {
        return Err(egret_core::Error::InvalidInput(why).into());
    }
    let dialect = sql.dialect(ws, p.engine_database_id).await.map_err(|e| {
        tracing::warn!(error = %e, "dbt preview: the engine's dialect is unknown");
        ApiError::Domain(DbtHttpError::PreviewFailed)
    })?;
    let q = format!(
        "SELECT * FROM {} LIMIT {}",
        dialect.table(&catalog, &schema, &req.model),
        limit + 1
    );
    let out = run_select(
        SELECT_TIMEOUT,
        sql.select_within(
            ws,
            p.engine_database_id,
            &catalog,
            &schema,
            &run_as,
            &q,
            limit as usize,
            SELECT_TIMEOUT,
        ),
    )
    .await?;
    // The columns the engine really returned, each checked on its own. A column deny, a row
    // filter or a rule by tag refuses the whole preview and nothing of the read is returned; a
    // column mask by path returns that column as `null`, flagged `masked`.
    let mut masked_cols = vec![false; out.columns.len()];
    if let Some(v) = &view {
        for (i, (name, _)) in out.columns.iter().enumerate() {
            match v.fate(name) {
                Fate::Raw => {}
                Fate::Masked => masked_cols[i] = true,
                Fate::Refused => {
                    audit(true);
                    return Err(ApiError::Domain(DbtHttpError::PreviewForbidden));
                }
            }
        }
    }
    audit(false);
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
                .enumerate()
                .map(|(i, c)| match c {
                    _ if masked_cols.get(i).copied().unwrap_or(false) => Value::Null,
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
            .enumerate()
            .map(|(i, (name, r#type))| DbtCrPreviewColumn {
                name,
                r#type,
                masked: masked_cols.get(i).copied().unwrap_or(false),
            })
            .collect(),
        rows,
        truncated,
        schema,
        ci_run_id: run,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn status(e: ApiError<DbtHttpError>) -> DbtHttpError {
        match e {
            ApiError::Domain(d) => d,
            other => panic!("unexpected {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_slow_engine_is_a_timeout_and_a_failing_one_is_a_conflict() {
        let slow = run_select(Duration::from_millis(20), async {
            tokio::time::sleep(Duration::from_secs(5)).await;
            Err("never".to_string())
        })
        .await;
        assert!(matches!(
            status(slow.unwrap_err()),
            DbtHttpError::PreviewTimeout
        ));
        let failed = run_select(Duration::from_secs(5), async { Err("boom".to_string()) }).await;
        assert!(matches!(
            status(failed.unwrap_err()),
            DbtHttpError::PreviewFailed
        ));
    }
}
