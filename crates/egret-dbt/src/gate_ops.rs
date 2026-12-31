//! Gathers the facts of the merge gate (P4.3-B) from the database and, where allowed, the host:
//! the stored policy, the file snapshot, the change class, the reviews, CI and owners. The
//! decision itself is `gate::evaluate_merge_gate`; nothing here decides.

use std::collections::HashSet;

use chrono::Utc;
use egret_core::http::ApiError;
use egret_core::WorkspaceContext;
use egret_dbt_api::*;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::change_store::CrRow;
use crate::error::{DbtHttpError, DbtResult};
use crate::gate::*;
use crate::githost::{ChangedFile, ChangedFiles, GitHost, GitHostError, PrInfo};
use crate::policy;
use crate::routes::DbtState;

pub(crate) const MAX_FILE: usize = 256 * 1024;
pub(crate) const FILE_CAP: usize = 3000;

/// One changed file as kept in `dbt.cr_snapshots` (the patch is not kept: `/diff` asks the host).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct SnapFile {
    pub path: String,
    pub status: String,
    pub previous_path: Option<String>,
    pub additions: i32,
    pub deletions: i32,
    pub too_large: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct SnapDesign {
    pub path: String,
    pub status: Option<String>,
}

pub(crate) struct PolicyState {
    pub effective: DbtProjectPolicyDoc,
    pub floor: DbtPolicyFloor,
    pub source: DbtPolicySource,
    pub source_sha: Option<String>,
    pub errors: Vec<DbtPolicyError>,
    pub raised: Vec<String>,
    pub loaded_at: Option<chrono::DateTime<Utc>>,
}

pub(crate) async fn floor_of(st: &DbtState, ws: Uuid) -> DbtResult<DbtPolicyFloor> {
    Ok(st
        .changes
        .floor_doc(ws)
        .await?
        .and_then(|d| serde_json::from_value(d).ok())
        .unwrap_or_else(policy::default_floor))
}

/// The macros the project's stored policy lets a pipeline run (`run_operations` of `egret.yml`
/// at the base commit): none when the project has no stored policy or its document cannot be
/// read, so a doubt never allows a macro. The project id comes from a row of the caller's
/// workspace; the floor does not touch this list. A database error is an error, not "none".
pub(crate) async fn allowed_macros(
    db: &egret_metastore::Db,
    project: Uuid,
) -> egret_core::Result<Vec<String>> {
    let doc: Option<serde_json::Value> =
        sqlx::query_scalar("SELECT doc FROM dbt.project_policy WHERE project_id = $1")
            .bind(project)
            .fetch_optional(&db.pool)
            .await
            .map_err(|e| egret_core::Error::Internal(e.into()))?;
    Ok(doc
        .and_then(|d| serde_json::from_value::<DbtProjectPolicyDoc>(d).ok())
        .map(|d| d.run_operations)
        .unwrap_or_default())
}

/// The findings about a spec's `dbt.run_operation` macros against the project's allowlist
/// (`run_operations` of `egret.yml`), read from the stored policy. Shared by validate and the
/// release list so both agree. A spec with no `dbt.run_operation` step reads no policy.
pub(crate) async fn allowlist_issues(
    db: &egret_metastore::Db,
    project: Uuid,
    spec: &DbtPipelineSpec,
) -> DbtResult<Vec<DbtPipelineIssue>> {
    if !spec
        .steps
        .iter()
        .any(|s| s.step_type == DbtStepType::DbtRunOperation)
    {
        return Ok(Vec::new());
    }
    let allowed = allowed_macros(db, project).await?;
    Ok(crate::pipeline_spec::check_allowlist(spec, &allowed))
}

/// The policy in force for a project, from the database only.
pub(crate) async fn policy_state(st: &DbtState, ws: Uuid, project: Uuid) -> DbtResult<PolicyState> {
    let floor = floor_of(st, ws).await?;
    let row = st.changes.policy_row(ws, project).await?;
    let (doc, source, sha, errors, at) = match row {
        Some(r) => {
            let parsed: Option<DbtProjectPolicyDoc> = serde_json::from_value(r.doc.clone()).ok();
            let errs: Vec<DbtPolicyError> = serde_json::from_value(r.errors).unwrap_or_default();
            match parsed {
                Some(d) => (
                    d,
                    DbtPolicySource::EgretYml,
                    r.source_sha,
                    errs,
                    Some(r.loaded_at),
                ),
                None => (
                    policy::default_policy(),
                    DbtPolicySource::Default,
                    r.source_sha,
                    errs,
                    Some(r.loaded_at),
                ),
            }
        }
        None => (
            policy::default_policy(),
            DbtPolicySource::Default,
            None,
            vec![],
            None,
        ),
    };
    let (effective, raised) = policy::apply_floor(&doc, &floor);
    Ok(PolicyState {
        effective,
        floor,
        source,
        source_sha: sha,
        errors,
        raised,
        loaded_at: at,
    })
}

/// Reads `egret.yml` at `git_ref` and stores it: a valid file replaces the policy, a missing one
/// resets to the defaults, a broken one only records its errors. Returns those errors.
pub(crate) async fn refresh_policy(
    st: &DbtState,
    project: Uuid,
    host: &dyn GitHost,
    repo: &str,
    git_ref: &str,
    source_sha: Option<&str>,
) -> DbtResult<Vec<DbtPolicyError>> {
    // A read at a change request's base (`source_sha` set) says which review rules apply to that
    // request; it never changes which macros a pipeline may run. Only a read of the default
    // branch (`source_sha` none, the reload) sets that list, so an old request cannot bring back
    // a macro that was removed since.
    let keep_allowlist = source_sha.is_some();
    let file = host
        .get_file(repo, "egret.yml", git_ref, policy::MAX_POLICY_BYTES)
        .await
        .map_err(crate::cr_api::host_error)?;
    let parsed = match &file {
        None => Ok(policy::default_policy()),
        Some(f) => policy::parse_policy(&f.text),
    };
    match parsed {
        Ok(doc) => {
            // No file at all stores `{}`, which reads back as the built-in defaults.
            let v = if file.is_some() {
                serde_json::to_value(&doc).unwrap_or_default()
            } else {
                serde_json::json!({})
            };
            st.changes
                .put_policy(
                    project,
                    Some((&v, source_sha)),
                    &serde_json::json!([]),
                    keep_allowlist,
                )
                .await?;
            Ok(vec![])
        }
        Err(errs) => {
            st.changes
                .put_policy(
                    project,
                    None,
                    &serde_json::to_value(&errs).unwrap_or_default(),
                    keep_allowlist,
                )
                .await?;
            Ok(errs)
        }
    }
}

pub(crate) fn snap_files(files: &[ChangedFile]) -> Vec<SnapFile> {
    files
        .iter()
        .map(|f| SnapFile {
            path: f.path.clone(),
            status: f.status.clone(),
            previous_path: f.previous_path.clone(),
            additions: f.additions,
            deletions: f.deletions,
            too_large: f.patch.is_none() && (f.additions > 0 || f.deletions > 0),
        })
        .collect()
}

/// Front matter `status:` of a design record (`---` fenced, first lines of the file).
pub(crate) fn design_status(text: &str) -> Option<String> {
    let mut lines = text.lines();
    if lines.next()?.trim() != "---" {
        return None;
    }
    for l in lines {
        let l = l.trim();
        if l == "---" {
            break;
        }
        if let Some(v) = l.strip_prefix("status:") {
            return Some(v.trim().trim_matches(['"', '\'']).to_lowercase());
        }
    }
    None
}

/// Takes a head Egret does not have yet in, as a webhook would.
pub(crate) async fn take_in(
    st: &DbtState,
    ws: Uuid,
    cr: &CrRow,
    repo: &str,
    pr: &PrInfo,
) -> DbtResult<()> {
    if pr.head_sha != cr.head_sha {
        let heard = crate::planning::links::Heard::Other;
        st.apply_pr_settled(ws, cr.project_id, repo, pr, None, None, heard, None)
            .await?;
    }
    Ok(())
}

/// Refuses with `review_head_changed` when the host's head is no longer `cr.head_sha`. What the
/// host lists for a pull request belongs to the head it has at that moment, so it is asked before
/// and after a fetch whose result is shown or stored as `cr.head_sha`. Answers the pull request.
async fn confirm_head(
    st: &DbtState,
    ws: Uuid,
    host: &dyn GitHost,
    repo: &str,
    cr: &CrRow,
) -> DbtResult<PrInfo> {
    let pr = host
        .get_pr(repo, cr.number)
        .await
        .map_err(crate::cr_api::host_error)?;
    if pr.head_sha == cr.head_sha {
        return Ok(pr);
    }
    take_in(st, ws, cr, repo, &pr).await?;
    Err(ApiError::Domain(DbtHttpError::ReviewHeadChanged))
}

/// The host's file list of the change request, proven to be of `cr.head_sha`: the head is the
/// same before and after, which a push that is forced back in between passes, so the entries
/// must name that commit too. A list of nothing but removals names none; it is then read by
/// comparing the two commits. The host compares at most [`crate::githost::MAX_COMPARE_FILES`] files: past that
/// the pull request's list is kept, and must be what the two commits' trees differ by.
pub(crate) async fn files_at_head(
    st: &DbtState,
    ws: Uuid,
    host: &dyn GitHost,
    repo: &str,
    cr: &CrRow,
) -> DbtResult<ChangedFiles> {
    let pr = confirm_head(st, ws, host, repo, cr).await?;
    let listed = host
        .list_pr_files(repo, cr.number, FILE_CAP)
        .await
        .map_err(crate::cr_api::host_error)?;
    confirm_head(st, ws, host, repo, cr).await?;
    let moved = || ApiError::Domain(DbtHttpError::ReviewHeadChanged);
    if listed.named_heads.iter().any(|h| *h != cr.head_sha) {
        return Err(moved());
    }
    let base = pr.base_sha.as_deref().or(cr.base_sha.as_deref());
    let (true, Some(base)) = (listed.named_heads.is_empty(), base) else {
        return Ok(listed);
    };
    let exact = host
        .compare_files(repo, base, &cr.head_sha)
        .await
        .map_err(crate::cr_api::host_error)?;
    if !exact.truncated {
        return Ok(exact);
    }
    let all = host
        .tree_changes(repo, base, &cr.head_sha)
        .await
        .map_err(crate::cr_api::host_error)?;
    if all.truncated {
        return Err(crate::cr_api::host_error(GitHostError::Host(
            "too many directories to compare".into(),
        )));
    }
    let paths: HashSet<&str> = listed.files.iter().map(|f| f.path.as_str()).collect();
    let removed: HashSet<&str> = all
        .files
        .iter()
        .filter(|f| f.status == "removed")
        .map(|f| f.path.as_str())
        .collect();
    // A list cut at its cap holds only a part of them.
    let same = removed.len() == all.files.len()
        && paths.is_subset(&removed)
        && (listed.truncated || paths.len() == removed.len());
    if !same {
        return Err(moved());
    }
    Ok(listed)
}

/// The files of the change request at its head, from the snapshot or, once per head, the host.
pub(crate) async fn files_of(
    st: &DbtState,
    ws: Uuid,
    host: &dyn GitHost,
    repo: &str,
    cr: &CrRow,
    pol: &DbtProjectPolicyDoc,
) -> DbtResult<(Vec<SnapFile>, bool, Vec<SnapDesign>)> {
    if let Some(s) = st.changes.snapshot(cr.id, &cr.head_sha).await? {
        let files = serde_json::from_value(s.files).unwrap_or_default();
        let design = serde_json::from_value(s.design_records).unwrap_or_default();
        return Ok((files, s.truncated, design));
    }
    let listed = files_at_head(st, ws, host, repo, cr).await?;
    let files = snap_files(&listed.files);
    let mut design = Vec::new();
    if pol.design_gate.enabled {
        for f in listed
            .files
            .iter()
            .filter(|f| f.status != "removed" && policy::glob_match(&pol.design_gate.path, &f.path))
            .take(50)
        {
            let status = match host.get_file(repo, &f.path, &cr.head_sha, MAX_FILE).await {
                Ok(Some(c)) => design_status(&c.text),
                _ => None,
            };
            design.push(SnapDesign {
                path: f.path.clone(),
                status,
            });
        }
    }
    st.changes
        .put_snapshot(
            cr.id,
            cr.project_id,
            &cr.head_sha,
            &serde_json::to_value(&files).unwrap_or_default(),
            listed.truncated,
            &serde_json::to_value(&design).unwrap_or_default(),
        )
        .await?;
    Ok((files, listed.truncated, design))
}

/// The class of the change request at its head: from the manifests of CI (`unknown` without
/// them), with the reasons, raised when a person raised it. Stored for the head.
pub(crate) async fn classification_of(st: &DbtState, cr: &CrRow) -> DbtResult<DbtCrClassification> {
    let (head_m, base_m) = st.changes.manifests(cr.id, &cr.head_sha).await?;
    let head = head_m.and_then(|b| crate::plan::parse_manifest(&b).ok());
    let base = base_m.and_then(|(_, _, b)| crate::plan::parse_manifest(&b).ok());
    let mut c = crate::plan::classify(&cr.head_sha, base.as_ref(), head.as_ref());
    let row = st.changes.class_row(cr.id).await?;
    let class = match c.class {
        DbtChangeClass::Minor => "minor",
        DbtChangeClass::ModelExtending => "model_extending",
        DbtChangeClass::Unknown => "unknown",
    };
    if row.change_class.as_deref() != Some(class)
        || row.class_head_sha.as_deref() != Some(&cr.head_sha)
    {
        st.changes.put_class(cr.id, class, &cr.head_sha).await?;
    }
    if row.class_override.is_some() {
        c.overridden_to = Some(DbtChangeClass::ModelExtending);
    }
    Ok(c)
}

/// Everything the pure gate needs. `files` is `Some` only when a snapshot exists or `fetch` gave one.
pub(crate) async fn gate_input(
    st: &DbtState,
    ctx: &WorkspaceContext,
    cr: &CrRow,
    pol: &PolicyState,
    files: Option<(Vec<SnapFile>, Vec<SnapDesign>)>,
    head_sha: &str,
) -> DbtResult<GateInput> {
    let ws = ctx.workspace_id.0;
    let rows = st.changes.list_reviews(ws, cr.id).await?;
    let evals = crate::review_api::evaluate(st, ws, cr, rows).await;
    let reviews = crate::review_api::review_facts(evals);
    let ci = st
        .changes
        .ci_for_head(cr.id, &cr.head_sha)
        .await?
        .map(|(run_id, status, checks)| CiFacts {
            run_id,
            status,
            checks: checks
                .into_iter()
                .map(|(name, status)| CheckFact { name, status })
                .collect(),
        });
    let mut owners = Vec::new();
    for r in &pol.effective.owners {
        let mut us = Vec::new();
        for o in &r.owners {
            us.extend(st.changes.resolve_owner(ws, o).await?);
        }
        owners.push(us);
    }
    let mut project_owner_users = Vec::new();
    for o in &pol.effective.project_owners {
        project_owner_users.extend(st.changes.resolve_owner(ws, o).await?);
    }
    let mut owner_labels = std::collections::BTreeMap::new();
    let specs: Vec<&String> = pol
        .effective
        .owners
        .iter()
        .flat_map(|r| r.owners.iter())
        .chain(pol.effective.project_owners.iter())
        .filter(|s| s.starts_with("user:"))
        .collect();
    let ids: Vec<Uuid> = specs
        .iter()
        .filter_map(|s| Uuid::parse_str(&s["user:".len()..]).ok())
        .collect();
    if !ids.is_empty() {
        let rows = st.changes.user_labels(ws, &ids).await?;
        for s in specs {
            let Ok(id) = Uuid::parse_str(&s["user:".len()..]) else {
                continue;
            };
            if let Some((_, name, login)) = rows.iter().find(|r| r.0 == id) {
                owner_labels.insert(
                    s.clone(),
                    crate::gate::OwnerLabel {
                        user: DbtUserRef {
                            id,
                            display_name: name.clone(),
                        },
                        login: login.clone(),
                    },
                );
            }
        }
    }
    let class_row = st.changes.class_row(cr.id).await?;
    let host_block = match (&class_row.host_block_reason, &class_row.host_block_head) {
        (Some(r), Some(h)) if *h == cr.head_sha => Some(r.clone()),
        _ => None,
    };
    let me = ctx.principal.user_id.0;
    let authors = crate::review_api::author_users(st, ws, cr).await?;
    let has =
        |p: &'static str| async move { egret_core::authz::require(&*st.pdp, ctx, p).await.is_ok() };
    let (snap, design) = match files {
        Some((f, d)) => (Some(f.into_iter().map(|f| f.path).collect()), d),
        None => (None, vec![]),
    };
    Ok(GateInput {
        head_sha: head_sha.to_string(),
        evaluated_at: Utc::now(),
        cr: CrFacts {
            status: cr.status.clone(),
            draft: cr.draft,
            mergeable: cr.mergeable,
            head_sha: cr.head_sha.clone(),
            author_user: authors.first().copied(),
            host_block,
        },
        reviews,
        ci,
        files: snap,
        classification: classification_of(st, cr).await?,
        policy: PolicyFacts {
            effective: pol.effective.clone(),
            floor: pol.floor.clone(),
            source: pol.source,
            source_sha: pol.source_sha.clone(),
            errors: pol.errors.iter().map(policy_error_text).collect(),
            floor_applied: !pol.raised.is_empty(),
        },
        owners,
        project_owner_users,
        owner_labels,
        linked_design: linked_design(st, cr).await?,
        design: design
            .into_iter()
            .map(|d| DesignFact {
                path: d.path,
                status: d.status,
            })
            .collect(),
        viewer: ViewerFacts {
            can_review: has(crate::DBT_REVIEW).await,
            can_merge: has(crate::DBT_MERGE).await,
            holds_override: has(crate::DBT_GATE_OVERRIDE).await,
            is_author: authors.contains(&me),
        },
    })
}

pub(crate) fn policy_error_text(e: &DbtPolicyError) -> String {
    match (e.line, e.column) {
        (Some(l), Some(c)) => format!("line {l}, column {c}: {}", e.message),
        _ => e.message.clone(),
    }
}

/// The design the change request links, read from the database on every call.
async fn linked_design(st: &DbtState, cr: &CrRow) -> DbtResult<Option<crate::gate::LinkedDesign>> {
    let Some(id) = cr.design_id else {
        return Ok(None);
    };
    let row: Option<(String, String, String, Option<i32>)> = sqlx::query_as(
        "SELECT name, title, state, approved_revision FROM dbt.designs WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(&st.projects.db().pool)
    .await
    .map_err(crate::design_store::internal)?;
    Ok(row.map(
        |(name, title, state, approved_revision)| crate::gate::LinkedDesign {
            name,
            title,
            state,
            approved_revision,
        },
    ))
}
