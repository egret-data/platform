//! Change requests: the egret view of a project's pull requests. Reads come from the database;
//! every write goes to the git host first and the answer is what is stored, so the two cannot
//! drift apart. The reconcile pass catches what happened on the host while nobody watched.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use egret_core::http::ApiError;
use egret_core::{Error, WorkspaceContext};
use egret_dbt_api::*;
use serde_json::Value;
use uuid::Uuid;

use crate::change_store::{encode_cursor, CrFilter, CrRow, EventRow};
use crate::error::{DbtHttpError, DbtResult, RenameUnchecked};
use crate::githost::{GitHost, GitHostError, NewPr, PrInfo, PrPatch, PrState};
use crate::planning::links::Heard;
use crate::planning::people;
use crate::planning::text::mentions_in_text;
use crate::projects::credential;
use crate::routes::DbtState;
use crate::{DBT_CI_PREVIEW, DBT_CI_RUN, DBT_MANAGE};

const DEFAULT_LIMIT: u32 = 50;
const MAX_LIMIT: u32 = 100;
/// Open pull requests read per project per reconcile pass.
const RECONCILE_CAP: usize = 500;
const TIMELINE_ON_DETAIL: i64 = 20;

fn audit(st: &DbtState, ctx: &WorkspaceContext, action: &str, cr: Uuid, detail: serde_json::Value) {
    st.audit.emit(egret_audit::mutation_for(
        &ctx.principal,
        Some(ctx.workspace_id.0),
        action,
        "dbt_change_request",
        Some(cr.to_string()),
        detail,
    ));
}

pub fn host_error(e: GitHostError) -> ApiError<DbtHttpError> {
    ApiError::Domain(match e {
        GitHostError::Unauthorized => DbtHttpError::GitHostUnauthorized,
        GitHostError::Blocked | GitHostError::Unreachable => DbtHttpError::GitHostUnreachable,
        GitHostError::NotFound => DbtHttpError::GitHostError,
        GitHostError::Host(m) => {
            tracing::warn!("git host call failed: {m}");
            DbtHttpError::GitHostError
        }
    })
}

/// The project's host, opened with its token, and the `owner/name` it works on.
pub(crate) async fn open_host(
    st: &DbtState,
    ws: Uuid,
    project: Uuid,
) -> DbtResult<(Arc<dyn GitHost>, String, egret_dbt_api::DbtProjectDto)> {
    let p = st.projects.get(ws, project).await?;
    let row = st
        .changes
        .git_host(ws, project)
        .await?
        .ok_or(ApiError::Domain(DbtHttpError::GitHostNotConnected))?;
    let repo = crate::githost::repo_slug(&p.repo_url).ok_or_else(|| {
        Error::InvalidInput("the project's repository URL has no owner/name".into())
    })?;
    let token = match credential(st, ws, row.token_secret_id).await {
        Ok(Some(crate::git::GitCredential::Basic { password, .. })) => password,
        _ => return Err(ApiError::Domain(DbtHttpError::GitHostUnauthorized)),
    };
    Ok((
        st.githosts.open(row.api_base_url.as_deref(), &token),
        repo,
        p,
    ))
}

/// The id the host of the project's connection reports for the repository at `repo_url`; `None`
/// when the host names none. The error is why it cannot be used. An old name the host only
/// forwards does not count: that name can be given to another repository later.
pub(crate) async fn repository_id(
    st: &DbtState,
    ws: Uuid,
    project: Uuid,
    repo_url: &str,
) -> Result<Option<i64>, RenameUnchecked> {
    let (host, _, _) = open_host(st, ws, project).await.map_err(|e| match e {
        ApiError::Domain(DbtHttpError::GitHostUnauthorized) => RenameUnchecked::CannotRead,
        ApiError::Domain(DbtHttpError::GitHostNotConnected) => RenameUnchecked::NotConnected,
        _ => RenameUnchecked::NoAnswer,
    })?;
    let Some(repo) = crate::githost::repo_slug(repo_url) else {
        return Ok(None);
    };
    let info = host.check(&repo).await.map_err(|e| match e {
        GitHostError::Unauthorized | GitHostError::NotFound => RenameUnchecked::CannotRead,
        GitHostError::Blocked | GitHostError::Unreachable | GitHostError::Host(_) => {
            RenameUnchecked::NoAnswer
        }
    })?;
    match info.full_name {
        Some(name) if name.eq_ignore_ascii_case(&repo) => Ok(info.repository_id),
        Some(_) => Err(RenameUnchecked::OldName),
        None => Ok(None),
    }
}

struct Viewer {
    user: Uuid,
    manage: bool,
    run: bool,
    preview: bool,
}

async fn viewer(st: &DbtState, ctx: &WorkspaceContext) -> Viewer {
    let has =
        |p: &'static str| async move { egret_core::authz::require(&*st.pdp, ctx, p).await.is_ok() };
    Viewer {
        user: ctx.principal.user_id.0,
        manage: has(DBT_MANAGE).await,
        run: has(DBT_CI_RUN).await,
        preview: has(DBT_CI_PREVIEW).await,
    }
}

fn can_act(v: &Viewer, r: &CrRow) -> bool {
    v.manage || r.author_user_id == Some(v.user)
}

fn user_ref(id: Option<Uuid>, name: Option<String>) -> Option<DbtUserRef> {
    id.map(|id| DbtUserRef {
        id,
        display_name: name.unwrap_or_default(),
    })
}

/// The stored status of a CI run; no run is `none`.
pub(crate) fn ci_state(status: Option<&str>) -> DbtCiState {
    match status {
        Some("queued") => DbtCiState::Queued,
        Some("running") => DbtCiState::Running,
        Some("passed") => DbtCiState::Passed,
        Some("failed") => DbtCiState::Failed,
        Some("errored") => DbtCiState::Errored,
        Some("cancelled") => DbtCiState::Cancelled,
        _ => DbtCiState::None,
    }
}

fn to_dto(r: CrRow, v: &Viewer, with_description: bool) -> DbtChangeRequestDto {
    let open = r.status == "open";
    let ci_state = ci_state(r.ci_status.as_deref());
    let can = DbtCrViewerCan {
        edit: open && can_act(v, &r),
        close: open && can_act(v, &r),
        reopen: r.status == "closed" && can_act(v, &r),
        rerun_ci: open && v.run,
        preview: open && v.preview,
    };
    let design = crate::design_store::ref_of_cr(&r);
    DbtChangeRequestDto {
        id: r.id,
        number: r.number,
        title: r.title,
        description: if with_description {
            r.description
        } else {
            None
        },
        status: match r.status.as_str() {
            "merged" => DbtChangeRequestStatus::Merged,
            "closed" => DbtChangeRequestStatus::Closed,
            _ => DbtChangeRequestStatus::Open,
        },
        draft: r.draft,
        head_branch: r.head_branch,
        base_branch: r.base_branch,
        head_sha: r.head_sha,
        base_sha: r.base_sha,
        host: DbtCrHost {
            kind: DbtGitHostKind::Github,
            url: r.host_url,
            mergeable: r.mergeable,
        },
        author: DbtCrAuthor {
            user: user_ref(r.author_user_id, r.author_name),
            host_login: r.author_login,
        },
        created_at: r.created_at,
        updated_at: r.updated_at,
        merged_at: r.merged_at,
        merged_sha: r.merged_sha,
        closed_at: r.closed_at,
        closed_by: user_ref(r.closed_by, r.closed_by_name),
        ci: DbtCrCi {
            state: ci_state,
            run_id: r.ci_id,
            head_sha: r.ci_head,
            finished_at: r.ci_finished,
        },
        schema: DbtCrSchema {
            name: r.schema_name,
            state: match r.schema_state.as_str() {
                "active" => DbtCiSchemaState::Active,
                "dropped" => DbtCiSchemaState::Dropped,
                "drop_failed" => DbtCiSchemaState::DropFailed,
                _ => DbtCiSchemaState::None,
            },
        },
        sync: DbtCrSync {
            state: match r.sync_state.as_str() {
                "stale" => DbtSyncState::Stale,
                "disconnected" => DbtSyncState::Disconnected,
                _ => DbtSyncState::Ok,
            },
            last_synced_at: r.last_synced_at,
        },
        release_ids: r.release_ids,
        viewer_can: can,
        design,
    }
}

fn limit_of(q: Option<u32>) -> i64 {
    i64::from(q.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT))
}

/// What the caller may do with the comments of a timeline.
pub(crate) struct Commenter {
    pub user: Uuid,
    /// `dbt:manage`: may delete anyone's comment.
    pub manages: bool,
    /// `dbt:cr:create`: may write comments at all.
    writes: bool,
}

impl Commenter {
    pub(crate) async fn of(st: &DbtState, ctx: &WorkspaceContext) -> Self {
        let has = |p: &'static str| async move {
            egret_core::authz::require(&*st.pdp, ctx, p).await.is_ok()
        };
        Self {
            user: ctx.principal.user_id.0,
            manages: has(DBT_MANAGE).await,
            writes: has(crate::DBT_CR_CREATE).await,
        }
    }
}

pub(crate) fn event_dto(
    e: EventRow,
    who: &Commenter,
    review: Option<DbtCrTimelineReview>,
) -> DbtCrEvent {
    let mine = e.actor == Some(who.user);
    let mut data = e.data;
    let comment = (e.kind == "comment").then(|| {
        let stored = std::mem::replace(&mut data, serde_json::json!({}));
        let deleted = stored.get("deleted").is_some();
        DbtCrComment {
            body_md: stored
                .get("body_md")
                .and_then(Value::as_str)
                .map(str::to_string),
            edited_at: stored
                .get("edited_at")
                .and_then(|v| serde_json::from_value(v.clone()).ok()),
            deleted,
            can_edit: !deleted && who.writes && mine,
            can_delete: !deleted && who.writes && (mine || who.manages),
        }
    });
    DbtCrEvent {
        id: e.id,
        kind: e.kind,
        actor: user_ref(e.actor, e.actor_name),
        data,
        at: e.at,
        comment,
        review,
        mentions: Vec::new(),
    }
}

/// Fills `mentions` of the comments among `events`.
pub(crate) async fn name_mentions(
    st: &DbtState,
    ws: Uuid,
    events: &mut [DbtCrEvent],
) -> DbtResult<()> {
    let named: Vec<Vec<Uuid>> = events
        .iter()
        .map(|e| {
            let body = e.comment.as_ref().and_then(|c| c.body_md.as_deref());
            body.map(mentions_in_text).unwrap_or_default()
        })
        .collect();
    let names = people::member_names(&st.planning.db.pool, ws, &named.concat())
        .await
        .map_err(|e| egret_core::Error::Internal(e.into()))?;
    for (event, named) in events.iter_mut().zip(named) {
        event.mentions = people::mentioned(&named, &names);
    }
    Ok(())
}

/// Whether the caller may read plans (`dbt:plan:read`); decides what the pull request timeline
/// shows of the issues linked to it.
async fn can_read_plans(st: &DbtState, ctx: &WorkspaceContext) -> bool {
    egret_core::authz::require(&*st.pdp, ctx, crate::DBT_PLAN_READ)
        .await
        .is_ok()
}

fn is_issue_event(kind: &str) -> bool {
    matches!(kind, "issue_linked" | "issue_unlinked")
}

/// The review request entries keep the person's id; the name is read with the page.
async fn name_reviewers(st: &DbtState, ws: Uuid, rows: &mut [EventRow]) -> DbtResult<()> {
    let of = |e: &EventRow| {
        matches!(
            e.kind.as_str(),
            "review_requested" | "review_request_removed"
        )
        .then(|| e.data.get("reviewer_id")?.as_str()?.parse::<Uuid>().ok())
        .flatten()
    };
    let ids: Vec<Uuid> = rows.iter().filter_map(of).collect();
    if ids.is_empty() {
        return Ok(());
    }
    let labels = st.changes.user_labels(ws, &ids).await?;
    for e in rows {
        if let Some(id) = of(e) {
            let name = labels.iter().find(|l| l.0 == id).map(|l| l.1.as_str());
            e.data = serde_json::json!({
                "reviewer": {"id": id, "display_name": name.unwrap_or("Unknown user")}
            });
        }
    }
    Ok(())
}

async fn timeline_page(
    st: &DbtState,
    ctx: &WorkspaceContext,
    ws: Uuid,
    cr: Uuid,
    limit: i64,
    cursor: Option<&str>,
    plan_read: bool,
) -> DbtResult<DbtCrEventPage> {
    // Without `dbt:plan:read` the issue link events are left out in the query, so pages stay
    // full (spec section 8, "Links do not widen access").
    let mut rows = st
        .changes
        .events(ws, cr, limit + 1, cursor, !plan_read)
        .await?;
    let next = (rows.len() as i64 > limit).then(|| {
        rows.truncate(limit as usize);
        let l = rows.last().expect("limit >= 1");
        encode_cursor(l.at, l.id)
    });
    if plan_read {
        let numbers: Vec<i32> = rows
            .iter()
            .filter(|e| is_issue_event(&e.kind))
            .filter_map(|e| e.data.get("issue").and_then(Value::as_i64))
            .filter_map(|n| i32::try_from(n).ok())
            .collect();
        let refs = crate::planning::read::load_issue_refs(&st.planning.db, ws, &numbers).await?;
        for e in &mut rows {
            if is_issue_event(&e.kind) {
                let number = e
                    .data
                    .get("issue")
                    .and_then(Value::as_i64)
                    .and_then(|n| i32::try_from(n).ok());
                e.data = match number.and_then(|n| refs.get(&n)) {
                    Some(r) => serde_json::json!({
                        "issue": {
                            "number": r.number,
                            "key": r.key,
                            "title": r.title,
                            "state": r.state,
                            "close_reason": r.close_reason,
                        }
                    }),
                    None => serde_json::json!({ "issue": null }),
                };
            }
        }
    }
    // The reviews of the page in one query. `review_stale` and `review_dismissed` also name a
    // review; they stay one-line entries.
    let shown = |e: &EventRow| {
        matches!(e.kind.as_str(), "review_submitted" | "review_synced")
            .then(|| e.data.get("review_id")?.as_str()?.parse::<Uuid>().ok())
            .flatten()
    };
    let ids: Vec<Uuid> = rows.iter().filter_map(shown).collect();
    let mut reviews: HashMap<Uuid, DbtCrTimelineReview> = if ids.is_empty() {
        HashMap::new()
    } else {
        st.changes
            .reviews_by_id(ws, cr, &ids)
            .await?
            .into_iter()
            .map(|r| (r.id, crate::review_api::timeline_review(r)))
            .collect()
    };
    name_reviewers(st, ws, &mut rows).await?;
    let who = Commenter::of(st, ctx).await;
    let mut items: Vec<DbtCrEvent> = rows
        .into_iter()
        .map(|e| {
            let review = shown(&e).and_then(|id| reviews.remove(&id));
            event_dto(e, &who, review)
        })
        .collect();
    name_mentions(st, ws, &mut items).await?;
    Ok(DbtCrEventPage {
        items,
        next_cursor: next,
    })
}

async fn row(st: &DbtState, ctx: &WorkspaceContext, project: Uuid, n: i32) -> DbtResult<CrRow> {
    st.changes
        .get_cr(ctx.workspace_id.0, project, n)
        .await?
        .ok_or(ApiError::Domain(DbtHttpError::ChangeRequestNotFound))
}

/// Filters of `GET .../change-requests`.
#[derive(Default, Clone, Copy)]
pub struct ListQuery<'a> {
    pub status: Option<DbtChangeRequestStatus>,
    pub branch: Option<&'a str>,
    pub mine: bool,
}

fn status_str(s: DbtChangeRequestStatus) -> &'static str {
    match s {
        DbtChangeRequestStatus::Open => "open",
        DbtChangeRequestStatus::Merged => "merged",
        DbtChangeRequestStatus::Closed => "closed",
    }
}

pub async fn list(
    st: &DbtState,
    ctx: &WorkspaceContext,
    project: Uuid,
    q: ListQuery<'_>,
    limit: Option<u32>,
    cursor: Option<&str>,
) -> DbtResult<DbtChangeRequestPage> {
    let ws = ctx.workspace_id.0;
    st.projects.get(ws, project).await?;
    let limit = limit_of(limit);
    let filter = CrFilter {
        status: q.status.map(status_str),
        branch: q.branch,
        author: q.mine.then_some(ctx.principal.user_id.0),
    };
    let mut rows = st
        .changes
        .list_crs(ws, project, &filter, limit + 1, cursor)
        .await?;
    let next = (rows.len() as i64 > limit).then(|| {
        rows.truncate(limit as usize);
        let l = rows.last().expect("limit >= 1");
        encode_cursor(l.updated_at, l.id)
    });
    let v = viewer(st, ctx).await;
    Ok(DbtChangeRequestPage {
        items: rows.into_iter().map(|r| to_dto(r, &v, false)).collect(),
        next_cursor: next,
    })
}

pub async fn get(
    st: &DbtState,
    ctx: &WorkspaceContext,
    project: Uuid,
    n: i32,
) -> DbtResult<DbtChangeRequestDetailDto> {
    let ws = ctx.workspace_id.0;
    st.projects.get(ws, project).await?;
    let r = row(st, ctx, project, n).await?;
    let id = r.id;
    let v = viewer(st, ctx).await;
    let plan_read = can_read_plans(st, ctx).await;
    let change_request = to_dto(r, &v, true);
    let stage = if change_request.status == DbtChangeRequestStatus::Merged
        && egret_core::authz::require(&*st.pdp, ctx, crate::DBT_ENVIRONMENT_READ)
            .await
            .is_ok()
    {
        crate::delivery::read::stages(&st.changes.db, ws, &[(project, id)])
            .await
            .map_err(crate::change_store::internal)?
            .remove(&id)
    } else {
        None
    };
    Ok(DbtChangeRequestDetailDto {
        change_request,
        timeline: timeline_page(st, ctx, ws, id, TIMELINE_ON_DETAIL, None, plan_read).await?,
        delivery: stage.map(|s| s.delivery),
        reverted_by: stage.and_then(|s| s.reverted_by),
    })
}

pub async fn timeline(
    st: &DbtState,
    ctx: &WorkspaceContext,
    project: Uuid,
    n: i32,
    limit: Option<u32>,
    cursor: Option<&str>,
) -> DbtResult<DbtCrEventPage> {
    let ws = ctx.workspace_id.0;
    st.projects.get(ws, project).await?;
    let r = row(st, ctx, project, n).await?;
    let plan_read = can_read_plans(st, ctx).await;
    timeline_page(st, ctx, ws, r.id, limit_of(limit), cursor, plan_read).await
}

pub async fn create(
    st: &DbtState,
    ctx: &WorkspaceContext,
    project: Uuid,
    req: DbtCreateChangeRequestRequest,
) -> DbtResult<DbtChangeRequestDto> {
    let ws = ctx.workspace_id.0;
    let (host, repo, p) = open_host(st, ws, project).await?;
    let title = req.title.trim().to_string();
    if title.is_empty() || title.chars().count() > 256 {
        return Err(Error::InvalidInput("title must be 1 to 256 characters".into()).into());
    }
    let head = req.branch.trim().to_string();
    let base = req
        .base
        .as_deref()
        .map(str::trim)
        .filter(|b| !b.is_empty())
        .unwrap_or(&p.default_branch)
        .to_string();
    if head.is_empty() {
        return Err(Error::InvalidInput("branch is required".into()).into());
    }
    if head == base {
        return Err(ApiError::Domain(DbtHttpError::BaseEqualsHead));
    }
    let cred = match p.git_secret_id {
        Some(sid) => credential(st, ws, sid).await.ok().flatten(),
        None => None,
    };
    for b in [&head, &base] {
        match st
            .branches
            .exists(
                &p.repo_url,
                b,
                cred.as_ref(),
                &st.egress_policy,
                &*st.resolver,
            )
            .await
        {
            Ok(false) => return Err(ApiError::Domain(DbtHttpError::BranchNotOnRemote)),
            Ok(true) => {}
            Err(e) => {
                tracing::warn!(error = %e, "branch not checked: the remote could not be asked")
            }
        }
    }
    if st
        .changes
        .open_for_head(project, &head, &base)
        .await?
        .is_some()
    {
        return Err(ApiError::Domain(DbtHttpError::ChangeRequestExists));
    }
    st.may_write(ws, project, &*host, &repo).await?;
    let pr = host
        .create_pr(
            &repo,
            &NewPr {
                head,
                base,
                title,
                body: req.description.clone(),
                draft: req.draft.unwrap_or(false),
            },
        )
        .await
        .map_err(|e| match &e {
            GitHostError::Host(m) if m.starts_with("422 ") && m.contains("No commits between") => {
                ApiError::Domain(DbtHttpError::BranchWithoutCommits)
            }
            _ => host_error(e),
        })?;
    let user = ctx.principal.user_id.0;
    let applied = st
        .apply_pr_settled(
            ws,
            project,
            &repo,
            &pr,
            Some(user),
            Some(user),
            Heard::Other,
            None,
        )
        .await
        .map_err(|e| match e {
            Error::Conflict(m) if m == crate::change_store::BRANCH_TAKEN => {
                ApiError::Domain(DbtHttpError::ChangeRequestExists)
            }
            e => e.into(),
        })?;
    audit(
        st,
        ctx,
        "dbt_change_request:create",
        applied.id,
        serde_json::json!({"project": project, "number": pr.number, "head": pr.head_branch}),
    );
    let r = row(st, ctx, project, pr.number).await?;
    Ok(to_dto(r, &viewer(st, ctx).await, true))
}

/// Author or `dbt:manage`.
fn author_or_manage(v: &Viewer, r: &CrRow, what: &str) -> DbtResult<()> {
    if can_act(v, r) {
        Ok(())
    } else {
        Err(ApiError::Domain(DbtHttpError::MissingPermission(format!(
            "Only the author or someone with {DBT_MANAGE} can {what}"
        ))))
    }
}

pub async fn update(
    st: &DbtState,
    ctx: &WorkspaceContext,
    project: Uuid,
    n: i32,
    req: DbtUpdateChangeRequestRequest,
) -> DbtResult<DbtChangeRequestDto> {
    let ws = ctx.workspace_id.0;
    st.projects.get(ws, project).await?;
    let cur = row(st, ctx, project, n).await?;
    let v = viewer(st, ctx).await;
    let touches_host = req.title.is_some() || req.description.is_some() || req.draft.is_some();
    // Linking a design is open to every `dbt:cr:create` holder; the rest is the author's.
    if touches_host || req.design.is_none() {
        author_or_manage(&v, &cur, "edit this pull request")?;
    }
    if req.design.is_some() && cur.status != "open" {
        return Err(ApiError::Domain(DbtHttpError::ChangeRequestNotOpen));
    }
    if cur.status == "merged" {
        return Err(ApiError::Domain(DbtHttpError::ChangeRequestMerged));
    }
    if let Some(t) = &req.title {
        if t.trim().is_empty() || t.chars().count() > 256 {
            return Err(Error::InvalidInput("title must be 1 to 256 characters".into()).into());
        }
    }
    // Resolve the design first so a wrong name changes nothing.
    let link = match &req.design {
        Some(Some(name)) => {
            crate::change_api::need_to(st, ctx, crate::DBT_DESIGN_READ, "link designs").await?;
            Some(Some(
                crate::design_api::for_link(st, ws, project, name.trim()).await?,
            ))
        }
        Some(None) => Some(None),
        None => None,
    };
    if touches_host {
        let (host, repo, _) = open_host(st, ws, project).await?;
        st.may_write(ws, project, &*host, &repo).await?;
        if req.expected_title.is_some() || req.expected_description.is_some() {
            // The host has no conditional write, so this narrows the window, it does not close it.
            let now = host.get_pr(&repo, n).await.map_err(host_error)?;
            let lines = |s: &str| s.replace("\r\n", "\n");
            let description = lines(now.body.as_deref().unwrap_or_default());
            if req.expected_title.as_ref().is_some_and(|t| *t != now.title)
                || req
                    .expected_description
                    .as_ref()
                    .is_some_and(|d| lines(d) != description)
            {
                st.apply_pr_settled(ws, project, &repo, &now, None, None, Heard::Other, None)
                    .await?;
                return Err(ApiError::Domain(DbtHttpError::ChangeRequestTextStale {
                    title: now.title,
                    description,
                }));
            }
        }
        let mut pr = if req.title.is_some() || req.description.is_some() {
            host.update_pr(
                &repo,
                n,
                &PrPatch {
                    title: req.title.as_ref().map(|t| t.trim().to_string()),
                    body: req.description.clone(),
                    ..PrPatch::default()
                },
            )
            .await
            .map_err(host_error)?
        } else {
            host.get_pr(&repo, n).await.map_err(host_error)?
        };
        if let Some(d) = req.draft.filter(|d| *d != pr.draft) {
            let node = pr
                .node_id
                .clone()
                .ok_or(ApiError::Domain(DbtHttpError::GitHostError))?;
            host.set_draft(&node, d).await.map_err(host_error)?;
            pr = host.get_pr(&repo, n).await.map_err(host_error)?;
        }
        st.apply_pr_settled(
            ws,
            project,
            &repo,
            &pr,
            None,
            Some(v.user),
            Heard::Other,
            None,
        )
        .await?;
    }
    if let Some(target) = link {
        let new_id = target.as_ref().map(|d| d.id);
        if cur.design_id != new_id {
            // The link, its two timeline events and the design's history entries commit together.
            let mut tx = st
                .projects
                .db()
                .pool
                .begin()
                .await
                .map_err(crate::design_store::internal)?;
            sqlx::query("UPDATE dbt.change_requests SET design_id = $2 WHERE id = $1")
                .bind(cur.id)
                .bind(new_id)
                .execute(&mut *tx)
                .await
                .map_err(crate::design_store::internal)?;
            if let (Some(old), Some(name)) = (cur.design_id, cur.design_name.as_deref()) {
                cr_design_event(&mut tx, cur.id, "design_unlinked", v.user, name).await?;
                crate::design_api::note_link(&mut tx, old, v.user, false, n).await?;
            }
            if let Some(d) = &target {
                cr_design_event(&mut tx, cur.id, "design_linked", v.user, &d.name).await?;
                crate::design_api::note_link(&mut tx, d.id, v.user, true, n).await?;
            }
            tx.commit().await.map_err(crate::design_store::internal)?;
            audit(
                st,
                ctx,
                if target.is_some() {
                    "dbt_change_request:link_design"
                } else {
                    "dbt_change_request:unlink_design"
                },
                cur.id,
                serde_json::json!({"number": n, "design": target.as_ref().map(|d| d.name.clone())}),
            );
        }
    }
    audit(
        st,
        ctx,
        "dbt_change_request:update",
        cur.id,
        serde_json::json!({"number": n}),
    );
    Ok(to_dto(row(st, ctx, project, n).await?, &v, true))
}

pub async fn set_open(
    st: &DbtState,
    ctx: &WorkspaceContext,
    project: Uuid,
    n: i32,
    open: bool,
) -> DbtResult<DbtChangeRequestDto> {
    let ws = ctx.workspace_id.0;
    st.projects.get(ws, project).await?;
    let cur = row(st, ctx, project, n).await?;
    let v = viewer(st, ctx).await;
    author_or_manage(
        &v,
        &cur,
        if open {
            "reopen this pull request"
        } else {
            "close this pull request"
        },
    )?;
    if cur.status == "merged" {
        return Err(ApiError::Domain(DbtHttpError::ChangeRequestMerged));
    }
    if (cur.status == "open") != open {
        let (host, repo, _) = open_host(st, ws, project).await?;
        st.may_write(ws, project, &*host, &repo).await?;
        let pr = host
            .update_pr(
                &repo,
                n,
                &PrPatch {
                    state: Some(if open { PrState::Open } else { PrState::Closed }),
                    ..PrPatch::default()
                },
            )
            .await
            .map_err(host_error)?;
        st.apply_pr_settled(
            ws,
            project,
            &repo,
            &pr,
            None,
            Some(v.user),
            Heard::Other,
            None,
        )
        .await?;
        if !open {
            st.changes.set_closed_by(cur.id, v.user).await?;
        }
        audit(
            st,
            ctx,
            if open {
                "dbt_change_request:reopen"
            } else {
                "dbt_change_request:close"
            },
            cur.id,
            serde_json::json!({"number": n}),
        );
    }
    Ok(to_dto(row(st, ctx, project, n).await?, &v, true))
}

pub async fn sync(
    st: &DbtState,
    ctx: &WorkspaceContext,
    project: Uuid,
    n: i32,
) -> DbtResult<DbtChangeRequestDto> {
    let ws = ctx.workspace_id.0;
    st.projects.get(ws, project).await?;
    let cur = row(st, ctx, project, n).await?;
    let (host, repo, _) = open_host(st, ws, project).await?;
    match host.get_pr(&repo, n).await {
        Ok(pr) => {
            st.apply_pr_settled(ws, project, &repo, &pr, None, None, Heard::Other, None)
                .await?;
        }
        Err(e) => {
            st.changes.set_sync_state(project, "stale").await?;
            return Err(host_error(e));
        }
    }
    let _ = cur;
    Ok(to_dto(
        row(st, ctx, project, n).await?,
        &viewer(st, ctx).await,
        true,
    ))
}

// ── Reconcile ───────────────────────────────────────────────────────────────

/// One project: adopts pull requests opened on the host, settles the ones that merged or closed
/// there. One pull request that cannot be written does not stop the others: the error is logged,
/// the pass goes on, and the project's open change requests are marked stale at the end so the
/// next pass repeats it.
pub async fn reconcile_project(st: &DbtState, ws: Uuid, project: Uuid) -> Result<(), String> {
    let (host, repo, p) = open_host(st, ws, project)
        .await
        .map_err(|e| format!("{e:?}"))?;
    // Asked on every pass: a repository without pull requests shows itself only here, and the
    // return of the original one clears the mark. A connection made before the id was kept
    // learns it here. A host that does not answer leaves the mark as it is.
    if let Ok(info) = host.check(&repo).await {
        if let Some(id) = info.repository_id {
            if let Err(e) = st.changes.set_repository_id(project, &p.repo_url, id).await {
                tracing::warn!(%project, error = %e, "dbt reconcile: repository id not kept");
            }
        }
        if !crate::repo_write::answered(&st.changes, &st.audit, ws, project, info.repository_id)
            .await
            .map_err(|e| e.to_string())?
        {
            let _ = st.changes.set_sync_state(project, "stale").await;
            return Err(crate::change_store::REPOSITORY_CHANGED.into());
        }
    }
    let result: Result<(), String> = async {
        let open = host
            .list_open_prs(&repo, RECONCILE_CAP)
            .await
            .map_err(|e| format!("{e:?}"))?;
        // The answer says which repository it is about: another one stops the pass here.
        let listed = open.iter().find_map(|p| p.base_repo_id);
        if st
            .other_repository(ws, project, listed)
            .await
            .map_err(|e| e.to_string())?
        {
            return Err(crate::change_store::REPOSITORY_CHANGED.into());
        }
        let seen: std::collections::HashSet<i32> = open.iter().map(|p| p.number).collect();
        let mut first_error: Option<String> = None;
        for pr in open.iter().filter(|p| !p.from_fork()) {
            match st
                .apply_pr_settled(ws, project, &repo, pr, None, None, Heard::Other, None)
                .await
            {
                Ok(a) => {
                    // Reviews are read on every pass, so a lost webhook never leaves the gate
                    // stale.
                    crate::review_api::sync_reviews(
                        st,
                        ws,
                        project,
                        &*host,
                        &repo,
                        a.id,
                        pr.number,
                        &pr.head_sha,
                    )
                    .await;
                }
                Err(e) => {
                    tracing::warn!(
                        %project,
                        number = pr.number,
                        error = %e,
                        "dbt reconcile: pull request not written; going on"
                    );
                    first_error.get_or_insert_with(|| e.to_string());
                }
            }
        }
        for n in st
            .changes
            .open_numbers(project)
            .await
            .map_err(|e| e.to_string())?
        {
            if seen.contains(&n) {
                continue;
            }
            let pr: PrInfo = match host.get_pr(&repo, n).await {
                Ok(pr) => pr,
                Err(e) => {
                    tracing::warn!(
                        %project,
                        number = n,
                        error = ?e,
                        "dbt reconcile: pull request not read; going on"
                    );
                    first_error.get_or_insert_with(|| format!("{e:?}"));
                    continue;
                }
            };
            if st
                .other_repository(ws, project, pr.base_repo_id)
                .await
                .map_err(|e| e.to_string())?
            {
                return Err(crate::change_store::REPOSITORY_CHANGED.into());
            }
            if let Err(e) = st
                .apply_pr_settled(ws, project, &repo, &pr, None, None, Heard::Other, None)
                .await
            {
                tracing::warn!(
                    %project,
                    number = n,
                    error = %e,
                    "dbt reconcile: pull request not written; going on"
                );
                first_error.get_or_insert_with(|| e.to_string());
            }
        }
        match first_error {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }
    .await;
    if result.is_err() {
        let _ = st.changes.set_sync_state(project, "stale").await;
    }
    result
}

/// Every connected project once.
pub async fn reconcile_all(st: &DbtState) {
    let projects = match st.changes.connected_projects().await {
        Ok(p) => p,
        Err(e) => {
            tracing::warn!(error = %e, "dbt change requests: cannot list connected projects");
            return;
        }
    };
    if let Err(e) = st.changes.purge_deliveries().await {
        tracing::warn!(error = %e, "dbt webhook: cannot purge old deliveries");
    }
    for (ws, project) in projects {
        if let Err(e) = reconcile_project(st, ws, project).await {
            tracing::warn!(%project, error = %e, "dbt change requests: reconcile failed");
        }
    }
}

/// [`reconcile_all`] now and then every `every` (5 minutes in production).
pub fn spawn_cr_reconciler(st: DbtState, every: Duration) {
    tokio::spawn(async move {
        loop {
            reconcile_all(&st).await;
            tokio::time::sleep(every).await;
        }
    });
}

/// A `design_linked` / `design_unlinked` entry on the change request's timeline, inside the
/// caller's transaction.
async fn cr_design_event(
    tx: &mut sqlx::PgConnection,
    cr: uuid::Uuid,
    kind: &str,
    actor: uuid::Uuid,
    design: &str,
) -> DbtResult<()> {
    sqlx::query(
        "INSERT INTO dbt.change_request_events (project_id, cr_id, kind, actor, data) \
         SELECT project_id, id, $2, $3, $4 FROM dbt.change_requests WHERE id = $1",
    )
    .bind(cr)
    .bind(kind)
    .bind(actor)
    .bind(serde_json::json!({ "design": design }))
    .execute(tx)
    .await
    .map_err(crate::design_store::internal)?;
    Ok(())
}
