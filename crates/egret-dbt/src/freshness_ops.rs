//! P4.5 freshness: the YAML snippet of a rule and "Check now".
//!
//! "Check now" runs `dbt source freshness` through the ordinary job runner: each environment gets
//! one hidden job (`__freshness-<environment id>`, never listed with the jobs, no schedule) and a
//! check is a run of it with the steps of the request. It therefore shows in Runs, takes a
//! workspace slot like any run, and the `sources.json` it leaves is read like that of any other run.

use egret_core::http::ApiError;
use egret_dbt_api::*;
use serde_json::Value;
use uuid::Uuid;

use crate::error::{DbtHttpError, DbtResult};
use crate::routes::DbtState;
use crate::run_store::{Created, Trigger};

/// Most `unique_id`s one check may name.
const MAX_SELECT: usize = 100;
const MAX_ID: usize = 200;

fn bad(msg: &str) -> crate::error::DbtApiError {
    egret_core::Error::InvalidInput(msg.into()).into()
}

fn domain(e: DbtHttpError) -> crate::error::DbtApiError {
    ApiError::Domain(e)
}

fn internal(e: sqlx::Error) -> crate::error::DbtApiError {
    tracing::error!(error = %e, "freshness: database error");
    ApiError::from(egret_core::Error::Internal(e.into()))
}

/// dbt's `{count, period}` of a number of seconds: whole days, else hours, minutes, seconds.
fn period(s: i64) -> (i64, &'static str) {
    for (n, unit) in [(86_400, "day"), (3600, "hour"), (60, "minute")] {
        if s % n == 0 {
            return (s / n, unit);
        }
    }
    (s, "second")
}

fn ident(s: &str) -> bool {
    !s.is_empty() && s.len() <= 128 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// The newest manifest the project has, the place a rule is written for.
async fn newest_manifest(st: &DbtState, ws: Uuid, project: Uuid) -> DbtResult<Option<Value>> {
    let bytes: Option<Vec<u8>> = sqlx::query_scalar(
        "SELECT m.content FROM dbt.releases r \
         JOIN dbt.projects p ON p.id = r.project_id \
         JOIN dbt.release_manifests m ON m.release_id = r.id AND m.project_id = r.project_id \
         WHERE p.workspace_id = $1 AND p.id = $2 ORDER BY r.number DESC LIMIT 1",
    )
    .bind(ws)
    .bind(project)
    .fetch_optional(&st.projects.db().pool)
    .await
    .map_err(internal)?;
    Ok(bytes.and_then(|b| serde_json::from_slice(&b).ok()))
}

/// `POST .../freshness/snippet`: what to write and where. Writes nothing.
pub async fn snippet(
    st: &DbtState,
    ws: Uuid,
    project: Uuid,
    req: DbtFreshnessSnippetRequest,
) -> DbtResult<DbtFreshnessSnippet> {
    st.projects.get(ws, project).await?;
    for (what, v) in [
        ("warn_after_s", req.warn_after_s),
        ("error_after_s", req.error_after_s),
    ] {
        if v.is_some_and(|v| v <= 0) {
            return Err(bad(&format!("{what} must be more than 0")));
        }
    }
    if req.warn_after_s.is_none() && req.error_after_s.is_none() {
        return Err(bad("set warn_after_s or error_after_s"));
    }
    if let (Some(w), Some(e)) = (req.warn_after_s, req.error_after_s) {
        if w >= e {
            return Err(bad("warn_after_s must be less than error_after_s"));
        }
    }
    if req.measure != DbtFreshnessMeasure::LoadedAtField {
        return Err(bad(
            "a rule can be written for a source with measure loaded_at_field only",
        ));
    }
    let manifest = newest_manifest(st, ws, project)
        .await?
        .ok_or_else(|| domain(DbtHttpError::NodeNotFound))?;
    let node = manifest
        .get("sources")
        .and_then(|s| s.get(&req.node))
        .ok_or_else(|| domain(DbtHttpError::NodeNotFound))?;
    let column = match req
        .column
        .as_deref()
        .map(str::trim)
        .filter(|c| !c.is_empty())
    {
        Some(c) if ident(c) => Some(c.to_string()),
        Some(_) => return Err(bad("column is not a column name")),
        None => None,
    };
    let column = column
        .or_else(|| {
            node.get("loaded_at_field")
                .and_then(Value::as_str)
                .filter(|c| ident(c))
                .map(str::to_string)
        })
        .ok_or_else(|| bad("column is required: the source has no loaded_at_field"))?;
    let mut yaml = String::from("freshness:\n");
    for (key, v) in [
        ("warn_after", req.warn_after_s),
        ("error_after", req.error_after_s),
    ] {
        if let Some(v) = v {
            let (count, unit) = period(v);
            yaml.push_str(&format!("  {key}: {{count: {count}, period: {unit}}}\n"));
        }
    }
    yaml.push_str(&format!("loaded_at_field: {column}\n"));
    let had = crate::freshness::source_policy(node).is_some();
    Ok(DbtFreshnessSnippet {
        path: node
            .get("original_file_path")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        line: None,
        yaml,
        action: if had {
            DbtSnippetAction::Replace
        } else {
            DbtSnippetAction::Insert
        },
    })
}

/// `dbt` selector of a source `unique_id` (`source.pkg.src.table` is `source:pkg.src.table`).
fn selector(id: &str) -> Option<String> {
    let rest = id.strip_prefix("source.")?;
    let ok = !rest.is_empty()
        && id.len() <= MAX_ID
        && rest
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'));
    ok.then(|| format!("source:{rest}"))
}

/// The hidden job of the environment, made on the first check.
async fn check_job(
    st: &DbtState,
    ws: Uuid,
    project: Uuid,
    env: Uuid,
    user: Uuid,
) -> DbtResult<Uuid> {
    sqlx::query_scalar(
        "INSERT INTO dbt.jobs (project_id, environment_id, name, steps, on_overlap, created_by) \
         SELECT p.id, $3, $4, ARRAY['source freshness'], 'skip', $5 FROM dbt.projects p \
         WHERE p.id = $2 AND p.workspace_id = $1 \
         ON CONFLICT (project_id, name) DO UPDATE SET updated_at = dbt.jobs.updated_at \
         RETURNING id",
    )
    .bind(ws)
    .bind(project)
    .bind(env)
    .bind(format!("__freshness-{env}"))
    .bind(user)
    .fetch_one(&st.projects.db().pool)
    .await
    .map_err(internal)
}

/// `POST .../environments/{env}/freshness/check`: queue the run, answer its id.
pub async fn check(
    st: &DbtState,
    ctx: &egret_core::WorkspaceContext,
    project: Uuid,
    env: Uuid,
    req: DbtFreshnessCheckRequest,
) -> DbtResult<Uuid> {
    let ws = ctx.workspace_id.0;
    let user = ctx.principal.user_id.0;
    let scope = st
        .jobs
        .repo
        .history()
        .env_scope(ws, project, Some(env))
        .await?;
    // The environment access list of P4.3-C narrows `dbt:job:run`.
    let standing = crate::env_access::EnvAccessRepo::new(st.projects.db())
        .standing(ws, env, user)
        .await?;
    if !standing.allows(crate::env_access::Want::Request) {
        return Err(domain(DbtHttpError::MissingPermission(
            "You are not on the access list of this environment".into(),
        )));
    }
    if !st.jobs.enabled() {
        return Err(domain(DbtHttpError::NotImplemented));
    }
    let release = scope
        .release_id
        .ok_or_else(|| domain(DbtHttpError::NotPinned))?;
    let manifest: Option<Value> = st
        .jobs
        .repo
        .history()
        .manifest(ws, project, release)
        .await?
        .and_then(|b| serde_json::from_slice(&b).ok());
    let with_rule: Vec<String> = manifest
        .as_ref()
        .map(|m| {
            crate::freshness::manifest_sources(m)
                .into_iter()
                .map(|(id, _, _)| id.to_string())
                .collect()
        })
        .unwrap_or_default();
    let mut step = String::from("source freshness");
    match req.select.as_deref() {
        None => {
            if with_rule.is_empty() {
                return Err(domain(DbtHttpError::FreshnessNotConfigured));
            }
        }
        Some([]) => return Err(bad("select must name at least one node, or be null")),
        Some(ids) => {
            if ids.len() > MAX_SELECT {
                return Err(bad("select names too many nodes"));
            }
            let mut sel = Vec::new();
            for id in ids {
                let s = selector(id).ok_or_else(|| bad("select holds an invalid unique_id"))?;
                if !with_rule.iter().any(|w| w == id) {
                    return Err(domain(DbtHttpError::FreshnessNotConfigured));
                }
                sel.push(s);
            }
            step.push_str(" --select ");
            step.push_str(&sel.join(" "));
        }
    }
    let job = check_job(st, ws, project, env, user).await?;
    let steps = vec![step];
    let id = match st
        .jobs
        .repo
        .create(ws, project, job, Trigger::User(user), None, Some(&steps))
        .await?
    {
        Created::Run(id) => id,
        Created::Overlap | Created::Skipped(_) => {
            return Err(domain(DbtHttpError::FreshnessCheckRunning))
        }
    };
    st.audit.emit(egret_audit::mutation_for(
        &ctx.principal,
        Some(ws),
        "dbt_freshness:check",
        "dbt_environment",
        Some(env.to_string()),
        serde_json::json!({"run_id": id, "nodes": req.select.as_ref().map(Vec::len)}),
    ));
    let _ = st.jobs.tick().await;
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn periods_use_the_largest_whole_unit() {
        assert_eq!(period(86_400), (1, "day"));
        assert_eq!(period(172_800), (2, "day"));
        assert_eq!(period(7200), (2, "hour"));
        assert_eq!(period(90 * 60), (90, "minute"));
        assert_eq!(period(45), (45, "second"));
    }

    #[test]
    fn selectors_come_only_from_plain_source_ids() {
        assert_eq!(
            selector("source.shop.raw.orders").as_deref(),
            Some("source:shop.raw.orders")
        );
        assert!(selector("model.shop.orders").is_none());
        assert!(selector("source.shop.raw; rm -rf").is_none());
        assert!(selector("source.").is_none());
    }
}
