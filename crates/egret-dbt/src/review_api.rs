//! P4.3 review, merge gate, diff views, policy and host identities. P4.3-A is real: reviews, the
//! host-login identity map and the `egret/review` commit status. The gate, merge, diff views,
//! policy and classification routes are real too and none answers 501. The shapes are final; see `egret-dbt-api::review` and `drafts/p4.3-api-contract.md`.

use std::collections::{HashMap, HashSet};

use axum::extract::rejection::{JsonRejection, QueryRejection};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use egret_core::http::{ApiError, ErrorBody};
use egret_core::ids::{GroupId, UserId, WorkspaceId};
use egret_core::{Error, WorkspacePath};
use egret_dbt_api::*;
use egret_workspace::context::WsContext;
use utoipa::IntoParams;
use uuid::Uuid;

use crate::change_api::need_to;
use crate::change_store::CrRow;
use crate::error::{DbtHttpError, DbtResult};
use crate::gate::ReviewFact;
use crate::review_store::{IdentityRow, ReviewRow, ReviewWrite};
use crate::routes::DbtState;
use crate::{
    DBT_CR_READ, DBT_GATE_FLOOR, DBT_GATE_OVERRIDE, DBT_MERGE, DBT_POLICY_MANAGE, DBT_REVIEW,
};

/// `?path=` of `GET .../diff`.
#[derive(serde::Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct DbtCrDiffQuery {
    /// Path of the file, as listed by `/files`.
    pub path: String,
}

const MAX_REVIEW_BODY: usize = 10_000;
/// Approvals the `egret/review` status asks for until the project policy (P4.3-C) sets it.
const REQUIRED_APPROVALS: usize = 1;

fn audit(
    st: &DbtState,
    ctx: &egret_core::WorkspaceContext,
    action: &str,
    kind: &str,
    id: Uuid,
    detail: serde_json::Value,
) {
    st.audit.emit(egret_audit::mutation_for(
        &ctx.principal,
        Some(ctx.workspace_id.0),
        action,
        kind,
        Some(id.to_string()),
        detail,
    ));
}

fn write_error(e: ReviewWrite) -> ApiError<DbtHttpError> {
    match e {
        ReviewWrite::NotOpen => ApiError::Domain(DbtHttpError::ChangeRequestNotOpen),
        ReviewWrite::HeadChanged => ApiError::Domain(DbtHttpError::ReviewHeadChanged),
        ReviewWrite::NotFound => ApiError::Domain(DbtHttpError::ReviewNotFound),
        ReviewWrite::Db(e) => e.into(),
    }
}

async fn cr_of(st: &DbtState, ws: Uuid, project: Uuid, n: i32) -> DbtResult<CrRow> {
    st.changes
        .get_cr(ws, project, n)
        .await?
        .ok_or(ApiError::Domain(DbtHttpError::ChangeRequestNotFound))
}

/// A GitHub login: letters, digits, `-`, `_` and the `[bot]` suffix, up to 64.
fn valid_login(l: &str) -> bool {
    !l.is_empty()
        && l.len() <= 64
        && l.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '[' | ']'))
}

/// The egret users who count as the author of the change request: whoever opened it through
/// egret, and the user an admin mapped the pull request's host login to.
pub(crate) async fn author_users(st: &DbtState, ws: Uuid, cr: &CrRow) -> DbtResult<Vec<Uuid>> {
    let mut v: Vec<Uuid> = cr.author_user_id.into_iter().collect();
    if let Some(u) = st.changes.identity_user(ws, &cr.author_login).await? {
        v.push(u);
    }
    Ok(v)
}

async fn holds_review(st: &DbtState, ws: Uuid, user: Uuid) -> bool {
    let groups = st.changes.group_ids_of(user).await.unwrap_or_default();
    let subject = egret_core::authz::Subject {
        impersonator: None,
        user_id: UserId(user),
        group_ids: groups.into_iter().map(GroupId).collect(),
    };
    st.pdp
        .probe(
            &subject,
            DBT_REVIEW,
            &egret_core::authz::Resource::Workspace(WorkspaceId(ws)),
        )
        .await
        .is_ok_and(|d| d.allow)
}

pub(crate) struct Evaluated {
    pub(crate) row: ReviewRow,
    pub(crate) counts: bool,
    reason: Option<DbtReviewNotCounted>,
}

/// Which reviews count toward the gate, and why the others do not. `rows` is newest first. Only
/// the newest verdict of each reviewer counts.
pub(crate) async fn evaluate(
    st: &DbtState,
    ws: Uuid,
    cr: &CrRow,
    rows: Vec<ReviewRow>,
) -> Vec<Evaluated> {
    let authors = author_users(st, ws, cr).await.unwrap_or_default();
    let mut may_review: HashMap<Uuid, bool> = Default::default();
    for row in &rows {
        if let Some(u) = row.user_id {
            if needs_permission(&cr.head_sha, &cr.author_login, &authors, row)
                && !may_review.contains_key(&u)
            {
                let ok = holds_review(st, ws, u).await;
                may_review.insert(u, ok);
            }
        }
    }
    judge(&cr.head_sha, &cr.author_login, &authors, &may_review, rows)
}

/// The first reason a review does not count, from the review itself.
fn own_reason(
    head_sha: &str,
    author_login: &str,
    authors: &[Uuid],
    row: &ReviewRow,
) -> Option<DbtReviewNotCounted> {
    if row.state == "dismissed" {
        Some(DbtReviewNotCounted::Dismissed)
    } else if row.state == "stale" || row.head_sha != head_sha {
        Some(DbtReviewNotCounted::Stale)
    } else if row.verdict == "comment" {
        None
    } else if row
        .login
        .as_deref()
        .is_some_and(|l| l.eq_ignore_ascii_case(author_login))
        || row.user_id.is_some_and(|u| authors.contains(&u))
    {
        Some(DbtReviewNotCounted::Author)
    } else if row.user_id.is_none() {
        Some(DbtReviewNotCounted::UnmappedLogin)
    } else {
        None
    }
}

/// Whether the answer for this review depends on its reviewer holding `dbt:review`.
pub(crate) fn needs_permission(
    head_sha: &str,
    author_login: &str,
    authors: &[Uuid],
    row: &ReviewRow,
) -> bool {
    row.verdict != "comment" && own_reason(head_sha, author_login, authors, row).is_none()
}

/// The rule of which reviews count, without a database: the merge gate and the pull request list
/// share it. `rows` is newest first; `may_review` says who holds `dbt:review`.
pub(crate) fn judge(
    head_sha: &str,
    author_login: &str,
    authors: &[Uuid],
    may_review: &HashMap<Uuid, bool>,
    rows: Vec<ReviewRow>,
) -> Vec<Evaluated> {
    let mut seen: HashSet<Uuid> = Default::default();
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let mut reason = own_reason(head_sha, author_login, authors, &row);
        if reason.is_none() && row.verdict != "comment" {
            if let Some(u) = row.user_id {
                if !may_review.get(&u).copied().unwrap_or(false) {
                    reason = Some(DbtReviewNotCounted::MissingPermission);
                } else if !seen.insert(u) {
                    reason = Some(DbtReviewNotCounted::Dismissed);
                }
            }
        }
        let counts = reason.is_none() && row.verdict != "comment";
        out.push(Evaluated {
            row,
            counts,
            reason,
        });
    }
    out
}

/// The reviews as the gate's rules read them: comments left out.
pub(crate) fn review_facts(evals: Vec<Evaluated>) -> Vec<ReviewFact> {
    evals
        .into_iter()
        .filter(|e| e.row.verdict != "comment")
        .map(|e| ReviewFact {
            verdict: if e.row.verdict == "request_changes" {
                "changes_requested".into()
            } else {
                e.row.verdict.clone()
            },
            counted: e.counts,
            reviewer: e.row.user_id.map(|id| DbtUserRef {
                id,
                display_name: e.row.user_name.clone().unwrap_or_default(),
            }),
        })
        .collect()
}

fn user_ref(id: Option<Uuid>, name: Option<String>) -> Option<DbtUserRef> {
    id.map(|id| DbtUserRef {
        id,
        display_name: name.unwrap_or_default(),
    })
}

fn verdict_of(s: &str) -> DbtReviewVerdict {
    match s {
        "approve" => DbtReviewVerdict::Approve,
        "request_changes" => DbtReviewVerdict::RequestChanges,
        _ => DbtReviewVerdict::Comment,
    }
}

fn state_of(s: &str) -> DbtReviewState {
    match s {
        "stale" => DbtReviewState::Stale,
        "dismissed" => DbtReviewState::Dismissed,
        _ => DbtReviewState::Active,
    }
}

/// A review as a timeline entry carries it.
pub(crate) fn timeline_review(r: ReviewRow) -> DbtCrTimelineReview {
    DbtCrTimelineReview {
        id: r.id,
        verdict: verdict_of(&r.verdict),
        state: state_of(&r.state),
        reviewer: DbtReviewer {
            user: user_ref(r.user_id, r.user_name),
            host_login: r.login,
        },
        head_sha: r.head_sha,
        body: r.body,
        dismiss_reason: r.dismiss_reason,
        submitted_at: r.submitted_at,
    }
}

fn review_dto(e: Evaluated) -> DbtCrReview {
    let r = e.row;
    DbtCrReview {
        id: r.id,
        verdict: verdict_of(&r.verdict),
        state: state_of(&r.state),
        reviewer: DbtReviewer {
            user: user_ref(r.user_id, r.user_name),
            host_login: r.login,
        },
        source: if r.source == "github" {
            DbtReviewSource::Github
        } else {
            DbtReviewSource::Egret
        },
        head_sha: r.head_sha,
        body: r.body,
        submitted_at: r.submitted_at,
        dismissed_by: user_ref(r.dismissed_by, r.dismissed_by_name),
        dismiss_reason: r.dismiss_reason,
        counts_toward_gate: e.counts,
        not_counted_reason: e.reason,
    }
}

async fn one_review(st: &DbtState, ws: Uuid, cr: &CrRow, id: Uuid) -> DbtResult<DbtCrReview> {
    let row = st
        .changes
        .get_review(ws, cr.id, id)
        .await?
        .ok_or(ApiError::Domain(DbtHttpError::ReviewNotFound))?;
    // The newest-first order matters to `evaluate`: give it the whole list and pick the row.
    let all = st.changes.list_reviews(ws, cr.id).await?;
    let found = evaluate(st, ws, cr, all)
        .await
        .into_iter()
        .find(|e| e.row.id == id);
    Ok(review_dto(found.unwrap_or(Evaluated {
        row,
        counts: false,
        reason: Some(DbtReviewNotCounted::Stale),
    })))
}

fn identity_dto(r: IdentityRow) -> DbtHostIdentity {
    DbtHostIdentity {
        host_kind: DbtGitHostKind::Github,
        login: r.login,
        user: DbtUserRef {
            id: r.user_id,
            display_name: r.user_name.unwrap_or_default(),
        },
        confirmed_by: user_ref(r.confirmed_by, r.confirmed_by_name),
        confirmed_at: r.confirmed_at,
    }
}

/// The `egret/review` status the reviews of one head add up to.
pub(crate) fn review_status(evals: &[Evaluated]) -> (&'static str, String) {
    let counted = |v: &str| {
        evals
            .iter()
            .filter(|e| e.counts && e.row.verdict == v)
            .count()
    };
    let changes = counted("request_changes");
    let approvals = counted("approve");
    if changes > 0 {
        (
            "failure",
            format!("Changes requested by {changes} reviewer(s)"),
        )
    } else if approvals >= REQUIRED_APPROVALS {
        ("success", format!("Approved by {approvals} reviewer(s)"))
    } else {
        ("pending", "Waiting for a review".to_string())
    }
}

/// Posts (queues) the `egret/review` status of an open change request's current head. Never
/// fails the caller's work.
pub(crate) async fn refresh_status(st: &DbtState, ws: Uuid, project: Uuid, n: i32) {
    let Ok(Some(cr)) = st.changes.get_cr(ws, project, n).await else {
        return;
    };
    if cr.status != "open" {
        return;
    }
    let Ok(rows) = st.changes.list_reviews(ws, cr.id).await else {
        return;
    };
    let evals = evaluate(st, ws, &cr, rows).await;
    let (state, desc) = review_status(&evals);
    st.changes
        .enqueue_review_status(project, &cr.head_sha, state, &desc)
        .await;
}

/// A mapping changed: the reviews of that login may now count, or stop counting.
async fn refresh_for_login(st: &DbtState, ws: Uuid, login: &str) {
    for (project, n) in st
        .changes
        .open_crs_reviewed_by(ws, login)
        .await
        .unwrap_or_default()
    {
        refresh_status(st, ws, project, n).await;
    }
}

/// Reads the host's reviews of a pull request into the change request, then refreshes the
/// status. A host that cannot be asked is logged and skipped: reviews are never invented.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn sync_reviews(
    st: &DbtState,
    ws: Uuid,
    project: Uuid,
    host: &dyn crate::githost::GitHost,
    repo: &str,
    cr: Uuid,
    n: i32,
    head_sha: &str,
) {
    match host.list_reviews(repo, n).await {
        Ok(reviews) => {
            match st
                .changes
                .sync_host_reviews(project, cr, head_sha, &reviews)
                .await
            {
                Ok(_) => refresh_status(st, ws, project, n).await,
                Err(e) => tracing::warn!(%project, n, error = %e, "dbt reviews: sync failed"),
            }
        }
        Err(e) => tracing::warn!(%project, n, error = ?e, "dbt reviews: host reviews not read"),
    }
}

impl DbtState {
    /// `apply_pr`, then the `egret/review` status of a new change request or a new head.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn apply_pr_settled(
        &self,
        ws: Uuid,
        project: Uuid,
        asked: &str,
        pr: &crate::githost::PrInfo,
        author_user: Option<Uuid>,
        actor: Option<Uuid>,
        heard: crate::planning::links::Heard,
        merged_by: Option<Uuid>,
    ) -> egret_core::Result<crate::change_store::Applied> {
        let a = match self
            .changes
            .apply_pr(ws, project, asked, pr, author_user, actor, heard, merged_by)
            .await
        {
            Err(egret_core::Error::Conflict(m)) if m == crate::change_store::REPOSITORY_CHANGED => {
                if let Err(e) = self.other_repository(ws, project, pr.base_repo_id).await {
                    tracing::warn!(%project, error = %e, "dbt: repository change not marked");
                }
                return Err(egret_core::Error::Conflict(m));
            }
            other => other?,
        };
        if pr.state == crate::githost::PrState::Open
            && a.kinds
                .iter()
                .any(|k| matches!(*k, "opened" | "head_updated"))
        {
            refresh_status(self, ws, project, pr.number).await;
        }
        Ok(a)
    }

    /// Whether `seen`, the repository id the host just reported, is another repository than the
    /// project's. When it is, marks the connection, with one audit entry for the change of state.
    /// An answer without an id says nothing.
    pub(crate) async fn other_repository(
        &self,
        ws: Uuid,
        project: Uuid,
        seen: Option<i64>,
    ) -> egret_core::Result<bool> {
        crate::repo_write::other_repository(&self.changes, &self.audit, ws, project, seen).await
    }

    /// Asked before every write a request makes on the host: see [`crate::repo_write`].
    pub(crate) async fn may_write(
        &self,
        ws: Uuid,
        project: Uuid,
        host: &dyn crate::githost::GitHost,
        repo: &str,
    ) -> DbtResult<()> {
        use crate::repo_write::NoWrite;
        crate::repo_write::may_write(&self.changes, &self.audit, ws, project, host, repo)
            .await
            .map_err(|e| match e {
                NoWrite::Host(e) => crate::cr_api::host_error(e),
                NoWrite::OtherRepository(why) => Error::Conflict(why.into()).into(),
                NoWrite::Failed(e) => e.into(),
            })
    }
}

pub fn review_router() -> Router<DbtState> {
    Router::new()
        .route(
            "/ws/{workspace}/dbt/projects/{id}/change-requests/{n}/reviews",
            get(list_reviews).post(submit_review),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/change-requests/{n}/reviews/{review}/dismiss",
            post(dismiss_review),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/change-requests/{n}/classification",
            post(raise_classification),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/change-requests/{n}/gate",
            get(get_gate),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/change-requests/{n}/merge",
            post(merge_change_request),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/change-requests/{n}/files",
            get(list_cr_files),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/change-requests/{n}/diff",
            get(get_cr_diff),
        )
        .route(
            "/ws/{workspace}/dbt/projects/{id}/change-requests/{n}/manifest-diff",
            get(get_manifest_diff),
        )
        .route("/ws/{workspace}/dbt/projects/{id}/policy", get(get_policy))
        .route(
            "/ws/{workspace}/dbt/projects/{id}/policy/reload",
            post(reload_policy),
        )
        .route(
            "/ws/{workspace}/dbt/policy-floor",
            get(get_policy_floor).put(put_policy_floor),
        )
        .route(
            "/ws/{workspace}/dbt/host-identities",
            get(list_host_identities).put(put_host_identity),
        )
        .route(
            "/ws/{workspace}/dbt/host-identities/{login}",
            delete(delete_host_identity),
        )
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/change-requests/{n}/reviews",
    summary = "List reviews of a pull request",
    description = "Newest first. Stale and dismissed reviews are included, with `not_counted_reason`, so the UI can say why a review does not count toward the gate.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("n" = i32, Path, description = "Pull request number (the number on the host)"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtCrReviewList),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:cr:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Pull request not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn list_reviews(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, n)): Path<(String, Uuid, i32)>,
) -> DbtResult<Json<DbtCrReviewList>> {
    need_to(&st, &ctx, DBT_CR_READ, "read reviews").await?;
    let ws = ctx.workspace_id.0;
    st.projects.get(ws, id).await?;
    let cr = cr_of(&st, ws, id, n).await?;
    let items = evaluate(&st, ws, &cr, st.changes.list_reviews(ws, cr.id).await?)
        .await
        .into_iter()
        .map(review_dto)
        .collect();
    Ok(Json(DbtCrReviewList { items }))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/change-requests/{n}/reviews",
    summary = "Approve, request changes or comment",
    description = "`head_sha` is required and must be the current head: 409 `review_head_changed` otherwise. `request_changes` needs a `body`. The author cannot approve or request changes on their own pull request (403 `self_review`). A new review by the same person on the same head replaces the old one. 409 `change_request_not_open` once merged or closed.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("n" = i32, Path, description = "Pull request number (the number on the host)"),
    ),
    request_body = DbtSubmitReviewRequest,
    responses(
        (status = 200, description = "OK", body = DbtCrReview),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read, dbt:cr:read or dbt:review, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Pull request not found", body = ErrorBody),
        (status = 409, description = "`review_head_changed` or `change_request_not_open`", body = ErrorBody),
        (status = 400, description = "`validation`: missing body for request_changes", body = ErrorBody),
        (status = 502, description = "`approve` only: the host could not be asked for the head", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn submit_review(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, n)): Path<(String, Uuid, i32)>,
    body: Result<Json<DbtSubmitReviewRequest>, JsonRejection>,
) -> DbtResult<Json<DbtCrReview>> {
    need_to(&st, &ctx, DBT_REVIEW, "review pull requests").await?;
    need_to(&st, &ctx, DBT_CR_READ, "review pull requests").await?;
    let Json(req) = body.map_err(crate::change_api::body_error)?;
    let ws = ctx.workspace_id.0;
    st.projects.get(ws, id).await?;
    let cr = cr_of(&st, ws, id, n).await?;
    let body = req.body.as_deref().map(str::trim).filter(|b| !b.is_empty());
    if req.verdict == DbtReviewVerdict::RequestChanges && body.is_none() {
        return Err(Error::InvalidInput("a request for changes needs a body".into()).into());
    }
    if body.is_some_and(|b| b.chars().count() > MAX_REVIEW_BODY) {
        return Err(
            Error::InvalidInput(format!("the body is over {MAX_REVIEW_BODY} characters")).into(),
        );
    }
    let user = ctx.principal.user_id.0;
    if req.verdict != DbtReviewVerdict::Comment && author_users(&st, ws, &cr).await?.contains(&user)
    {
        return Err(ApiError::Domain(DbtHttpError::SelfReview));
    }
    let verdict = match req.verdict {
        DbtReviewVerdict::Approve => "approve",
        DbtReviewVerdict::RequestChanges => "request_changes",
        DbtReviewVerdict::Comment => "comment",
    };
    // The host may have a push Egret has not heard of. An approval needs its answer.
    let on_host = match crate::cr_api::open_host(&st, ws, id).await {
        Ok((host, repo, _p)) => host
            .get_pr(&repo, n)
            .await
            .map(|pr| (repo, pr))
            .map_err(crate::cr_api::host_error),
        Err(e) => Err(e),
    };
    match on_host {
        Ok((repo, pr)) => {
            crate::gate_ops::take_in(&st, ws, &cr, &repo, &pr).await?;
            if pr.head_sha != req.head_sha.trim() {
                return Err(ApiError::Domain(DbtHttpError::ReviewHeadChanged));
            }
        }
        Err(e) if req.verdict == DbtReviewVerdict::Approve => return Err(e),
        Err(_) => {}
    }
    let rid = st
        .changes
        .submit_review(id, n, req.head_sha.trim(), user, verdict, body)
        .await
        .map_err(write_error)?;
    audit(
        &st,
        &ctx,
        "dbt_review:submit",
        "dbt_review",
        rid,
        serde_json::json!({"change_request": n, "verdict": verdict}),
    );
    refresh_status(&st, ws, id, n).await;
    let cr = cr_of(&st, ws, id, n).await?;
    one_review(&st, ws, &cr, rid).await.map(Json)
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/change-requests/{n}/reviews/{review}/dismiss",
    summary = "Dismiss a review",
    description = "`reason` is required. The review's author can withdraw their own; dismissing someone else's needs `dbt:policy:manage`. The review stays in the history. Audited.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("n" = i32, Path, description = "Pull request number (the number on the host)"),
        ("review" = Uuid, Path, description = "Review id"),
    ),
    request_body = DbtDismissReviewRequest,
    responses(
        (status = 200, description = "OK", body = DbtCrReview),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read, dbt:review (and dbt:policy:manage for another person's review), or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Pull request or review not found (`review_not_found`)", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn dismiss_review(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, n, review)): Path<(String, Uuid, i32, Uuid)>,
    body: Result<Json<DbtDismissReviewRequest>, JsonRejection>,
) -> DbtResult<Json<DbtCrReview>> {
    need_to(&st, &ctx, DBT_REVIEW, "dismiss a review").await?;
    let Json(req) = body.map_err(crate::change_api::body_error)?;
    let ws = ctx.workspace_id.0;
    st.projects.get(ws, id).await?;
    let cr = cr_of(&st, ws, id, n).await?;
    let reason = req.reason.trim();
    if reason.is_empty() || reason.contains('\0') || reason.chars().count() > MAX_REVIEW_BODY {
        return Err(Error::InvalidInput(format!(
            "reason is required, up to {MAX_REVIEW_BODY} characters"
        ))
        .into());
    }
    let user = ctx.principal.user_id.0;
    let row = st
        .changes
        .get_review(ws, cr.id, review)
        .await?
        .ok_or(ApiError::Domain(DbtHttpError::ReviewNotFound))?;
    // Withdrawing your own review needs `dbt:review`; anyone else's needs `dbt:policy:manage`.
    if row.source != "egret" || row.user_id != Some(user) {
        need_to(
            &st,
            &ctx,
            DBT_POLICY_MANAGE,
            "dismiss another person's review",
        )
        .await?;
    }
    st.changes
        .dismiss_review(id, n, review, user, reason)
        .await
        .map_err(write_error)?;
    audit(
        &st,
        &ctx,
        "dbt_review:dismiss",
        "dbt_review",
        review,
        serde_json::json!({"change_request": n, "own": row.user_id == Some(user)}),
    );
    refresh_status(&st, ws, id, n).await;
    one_review(&st, ws, &cr, review).await.map(Json)
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/change-requests/{n}/classification",
    summary = "Raise the class of a pull request",
    description = "Needs `dbt:policy:manage`. Only `model_extending` is accepted: a class is raised, never lowered (422 `classification_downgrade`). Audited.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("n" = i32, Path, description = "Pull request number (the number on the host)"),
    ),
    request_body = DbtRaiseClassificationRequest,
    responses(
        (status = 200, description = "OK", body = DbtCrClassification),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read, dbt:cr:read or dbt:policy:manage, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Pull request not found", body = ErrorBody),
        (status = 422, description = "`classification_downgrade`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn raise_classification(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, n)): Path<(String, Uuid, i32)>,
    body: Result<Json<DbtRaiseClassificationRequest>, JsonRejection>,
) -> DbtResult<Json<DbtCrClassification>> {
    // §8: raising the class belongs to `dbt:policy:manage`, not to every reviewer.
    need_to(
        &st,
        &ctx,
        DBT_POLICY_MANAGE,
        "raise the class of a pull request",
    )
    .await?;
    need_to(&st, &ctx, DBT_CR_READ, "raise the class of a pull request").await?;
    let body = body.map_err(crate::change_api::body_error)?;
    let ws = ctx.workspace_id.0;
    let cr = cr_of(&st, ws, id, n).await?;
    // Only up: anything but `model_extending` would lower or keep the automatic class.
    if body.class != DbtChangeClass::ModelExtending {
        return Err(ApiError::Domain(DbtHttpError::ClassificationDowngrade));
    }
    let reason = body.reason.trim();
    if reason.is_empty() || reason.chars().count() > 500 {
        return Err(Error::InvalidInput("reason must be 1 to 500 characters".into()).into());
    }
    if cr.status != "open" {
        return Err(ApiError::Domain(DbtHttpError::ChangeRequestNotOpen));
    }
    let before = crate::gate_ops::classification_of(&st, &cr).await?;
    st.changes.put_class_override(cr.id).await?;
    st.changes
        .add_event(
            cr.id,
            "reclassified",
            Some(ctx.principal.user_id.0),
            &serde_json::json!({"class": "model_extending", "reason": reason,
                                 "from": before.overridden_to.unwrap_or(before.class)}),
        )
        .await?;
    audit(
        &st,
        &ctx,
        "dbt_cr:reclassify",
        "dbt_change_request",
        cr.id,
        serde_json::json!({"number": n, "class": "model_extending", "reason": reason}),
    );
    crate::gate_ops::classification_of(&st, &cr).await.map(Json)
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/change-requests/{n}/gate",
    summary = "Merge gate of a pull request",
    description = "One answer to why the pull request cannot be merged yet and what to do. Evaluated from the database; the changed files are loaded from the git host once per head when no snapshot exists yet, so owner rules never wait for the Files tab.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("n" = i32, Path, description = "Pull request number (the number on the host)"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtMergeGate),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:cr:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Pull request not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn get_gate(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, n)): Path<(String, Uuid, i32)>,
) -> DbtResult<Json<DbtMergeGate>> {
    need_to(&st, &ctx, DBT_CR_READ, "read the merge gate").await?;
    let ws = ctx.workspace_id.0;
    let mut cr = cr_of(&st, ws, id, n).await?;
    let pol = crate::gate_ops::policy_state(&st, ws, id).await?;
    // The files come from the snapshot of this head. Without one the gate loads them from the
    // host once (and stores the snapshot), so it never depends on someone opening the Files
    // tab first. A host that cannot answer leaves them unloaded and the owner rules pending.
    let files = match st.changes.snapshot(cr.id, &cr.head_sha).await? {
        Some(s) => Some((
            serde_json::from_value(s.files).unwrap_or_default(),
            serde_json::from_value(s.design_records).unwrap_or_default(),
        )),
        None => match crate::cr_api::open_host(&st, ws, id).await {
            Ok((host, repo, _p)) => {
                match crate::gate_ops::files_of(&st, ws, &*host, &repo, &cr, &pol.effective).await {
                    Ok((f, _, d)) => Some((f, d)),
                    // The head moved: answer for the new one, with its files still to load.
                    Err(ApiError::Domain(DbtHttpError::ReviewHeadChanged)) => {
                        cr = cr_of(&st, ws, id, n).await?;
                        None
                    }
                    Err(_) => None,
                }
            }
            Err(_) => None,
        },
    };
    let input = crate::gate_ops::gate_input(&st, &ctx, &cr, &pol, files, &cr.head_sha).await?;
    Ok(Json(crate::gate::evaluate_merge_gate(&input)))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/change-requests/{n}/merge",
    summary = "Merge a pull request",
    description = "Needs the gate satisfied at `head_sha`, or a valid `override`. 409 `merge_head_changed`, `gate_not_satisfied` (the body carries the gate), `merge_conflict`, `merge_blocked_by_host`, `merge_in_progress`, `change_request_not_open`; 422 `merge_method_not_allowed`; 403 `override_disabled` or `self_override`; 400 `override_reason_required`. Audited, with a snapshot of the gate.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("n" = i32, Path, description = "Pull request number (the number on the host)"),
    ),
    request_body = DbtMergeRequest,
    responses(
        (status = 200, description = "OK", body = DbtMergeResult),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read, dbt:cr:read or dbt:merge (or `override_disabled` / `self_override`), or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Pull request not found", body = ErrorBody),
        (status = 409, description = "`gate_not_satisfied` (body has the gate), `merge_head_changed`, `merge_conflict`, `merge_blocked_by_host`, `merge_in_progress` or `change_request_not_open`", body = DbtMergeErrorBody),
        (status = 422, description = "`merge_method_not_allowed`", body = ErrorBody),
        (status = 400, description = "`override_reason_required`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn merge_change_request(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, n)): Path<(String, Uuid, i32)>,
    body: Result<Json<DbtMergeRequest>, JsonRejection>,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    // The route's permissions are checked here, before anything is read or parsed.
    if let Err(e) = need_to(&st, &ctx, DBT_MERGE, "merge pull requests").await {
        return e.into_response();
    }
    let r = merge_inner(&st, &ctx, id, n, body).await;
    match r {
        Ok(Ok(done)) => Json(done).into_response(),
        Ok(Err(gate)) => (
            StatusCode::CONFLICT,
            Json(DbtMergeErrorBody {
                error: DbtHttpError::GateNotSatisfied.message(),
                code: Some(egret_dbt_api::codes::GATE_NOT_SATISFIED.to_string()),
                gate: Some(*gate),
            }),
        )
            .into_response(),
        Err(e) => e.into_response(),
    }
}

fn method_str(m: DbtMergeMethod) -> &'static str {
    match m {
        DbtMergeMethod::Squash => "squash",
        DbtMergeMethod::Merge => "merge",
        DbtMergeMethod::Rebase => "rebase",
    }
}

/// Everything that happens after the merge attempt is claimed. It runs in its own task so
/// that a client that disconnects does not leave the claim behind: the work finishes, ends
/// the claim and records the result. `merged_by` is passed only to the write of the merge
/// this task itself succeeds in; the webhook path never guesses from the claim.
#[allow(clippy::too_many_arguments)]
async fn merge_attempt(
    st: DbtState,
    ctx: egret_core::WorkspaceContext,
    ws: Uuid,
    project: Uuid,
    n: i32,
    me: Uuid,
    cr_id: Uuid,
    head_sha: String,
    title: String,
    message: String,
    attempt: Uuid,
    method: DbtMergeMethod,
    method_name: &'static str,
    override_reason: Option<String>,
    gate: DbtMergeGate,
    host: std::sync::Arc<dyn crate::githost::GitHost>,
    repo: String,
) -> DbtResult<DbtMergeResult> {
    // The host is the truth about the pull request: a webhook may be late, and a merge asked
    // for twice must not merge, record or audit twice. Read it before asking to merge.
    if let Err(e) = st.may_write(ws, project, &*host, &repo).await {
        st.changes.release_merge(cr_id, attempt, "failed").await?;
        return Err(e);
    }
    match host.get_pr(&repo, n).await {
        Ok(pr) => {
            // A repository made again can have the same number and head: never merge into it.
            if st.other_repository(ws, project, pr.base_repo_id).await? {
                st.changes.release_merge(cr_id, attempt, "failed").await?;
                return Err(Error::Conflict(crate::change_store::REPOSITORY_CHANGED.into()).into());
            }
            if pr.merged || pr.state != crate::githost::PrState::Open {
                st.changes.release_merge(cr_id, attempt, "failed").await?;
                if let Err(e) = st
                    .apply_pr_settled(
                        ws,
                        project,
                        &repo,
                        &pr,
                        None,
                        None,
                        crate::planning::links::Heard::Other,
                        None,
                    )
                    .await
                {
                    tracing::warn!(cr = n, error = %e, "closed on the host; change request not updated");
                }
                return Err(ApiError::Domain(DbtHttpError::ChangeRequestNotOpen));
            }
            if pr.head_sha != head_sha {
                st.changes.release_merge(cr_id, attempt, "failed").await?;
                let _ = st
                    .apply_pr_settled(
                        ws,
                        project,
                        &repo,
                        &pr,
                        None,
                        None,
                        crate::planning::links::Heard::Other,
                        None,
                    )
                    .await;
                return Err(ApiError::Domain(DbtHttpError::MergeHeadChanged));
            }
        }
        Err(e) => {
            st.changes.release_merge(cr_id, attempt, "failed").await?;
            return Err(crate::cr_api::host_error(e));
        }
    }
    let outcome = host
        .merge_pr(&repo, n, &head_sha, method_name, &title, &message)
        .await;
    use crate::githost::MergeOutcome as M;
    let merged_sha = match outcome {
        Ok(M::Merged { sha }) => sha,
        Ok(M::HeadChanged) => {
            st.changes.release_merge(cr_id, attempt, "failed").await?;
            if let Ok(pr) = host.get_pr(&repo, n).await {
                let _ = st
                    .apply_pr_settled(
                        ws,
                        project,
                        &repo,
                        &pr,
                        None,
                        None,
                        crate::planning::links::Heard::Other,
                        None,
                    )
                    .await;
            }
            return Err(ApiError::Domain(DbtHttpError::MergeHeadChanged));
        }
        Ok(M::NotMergeable(why)) => {
            tracing::info!(cr = n, %why, "host cannot merge");
            st.changes.release_merge(cr_id, attempt, "failed").await?;
            return Err(ApiError::Domain(DbtHttpError::MergeConflict));
        }
        Ok(M::BlockedByHost(why)) => {
            st.changes.release_merge(cr_id, attempt, "failed").await?;
            // Shown by the gate (`host_protection`) until the head changes.
            st.changes
                .put_host_block(cr_id, Some(&why), &head_sha)
                .await?;
            return Err(ApiError::Domain(DbtHttpError::MergeBlockedByHost));
        }
        Ok(M::MethodNotAllowed) => {
            st.changes.release_merge(cr_id, attempt, "failed").await?;
            return Err(ApiError::Domain(DbtHttpError::MergeMethodNotAllowed));
        }
        Err(e) => {
            // No answer: the merge may have happened. Read the pull request before deciding.
            st.changes.release_merge(cr_id, attempt, "unknown").await?;
            match host.get_pr(&repo, n).await {
                Ok(pr) if pr.merged => pr.merged_sha.clone().unwrap_or_default(),
                _ => return Err(crate::cr_api::host_error(e)),
            }
        }
    };
    // The host's merged state goes through the same path as the webhook, so the change request,
    // its timeline and the clean-up after a merge are the ones P4.2 has.
    if let Ok(pr) = host.get_pr(&repo, n).await {
        if let Err(e) = st
            .apply_pr_settled(
                ws,
                project,
                &repo,
                &pr,
                None,
                Some(me),
                crate::planning::links::Heard::Other,
                Some(me),
            )
            .await
        {
            tracing::warn!(cr = n, error = %e, "merged on the host; change request not updated");
        }
    }
    // When the webhook's write got there first, the issues were closed without a name; this
    // merge succeeded, so its person is the one who closed them.
    if let Err(e) =
        crate::planning::store::name_merger(&st.planning.db.pool, ws, project, n, me).await
    {
        tracing::warn!(cr = n, error = ?e, "merged on the host; merger not named on closed issues");
    }
    let gate_json = serde_json::to_value(&gate).unwrap_or_default();
    st.changes
        .finish_merge(
            cr_id,
            me,
            method_name,
            override_reason.as_deref(),
            &serde_json::json!({
                "gate": gate_json, "method": method_name, "sha": merged_sha,
                "overridden": override_reason.is_some(),
                "override_reason": override_reason,
            }),
        )
        .await?;
    audit(
        &st,
        &ctx,
        if override_reason.is_some() {
            "dbt_cr:merge_override"
        } else {
            "dbt_cr:merge"
        },
        "dbt_change_request",
        cr_id,
        serde_json::json!({"number": n, "head_sha": head_sha, "merged_sha": merged_sha,
                            "method": method_name, "override_reason": override_reason,
                            "gate": gate_json}),
    );
    Ok(DbtMergeResult {
        merged_sha,
        method,
        overridden: override_reason.is_some(),
    })
}

/// `Ok(Err(gate))` is the 409 `gate_not_satisfied` with the gate in the body.
async fn merge_inner(
    st: &DbtState,
    ctx: &egret_core::WorkspaceContext,
    id: Uuid,
    n: i32,
    body: Result<Json<DbtMergeRequest>, JsonRejection>,
) -> DbtResult<Result<DbtMergeResult, Box<DbtMergeGate>>> {
    need_to(st, ctx, DBT_CR_READ, "merge pull requests").await?;
    // A body that does not parse is refused; it is never read as "no override".
    let body = body.map_err(crate::change_api::body_error)?.0;
    // An override is a second, platform-level right on top of `dbt:merge`; without it the
    // answer is `override_disabled`, so the UI can tell it from a missing `dbt:merge`.
    if body.r#override.is_some() {
        match egret_core::authz::require(&*st.pdp, ctx, DBT_GATE_OVERRIDE).await {
            Err(egret_core::Error::Forbidden) => {
                return Err(ApiError::Domain(DbtHttpError::OverrideDisabled));
            }
            other => other?,
        }
    }
    let ws = ctx.workspace_id.0;
    let me = ctx.principal.user_id.0;
    let cr = cr_of(st, ws, id, n).await?;
    if cr.status != "open" {
        return Err(ApiError::Domain(DbtHttpError::ChangeRequestNotOpen));
    }
    if body.head_sha != cr.head_sha {
        return Err(ApiError::Domain(DbtHttpError::MergeHeadChanged));
    }
    let (host, repo, _p) = crate::cr_api::open_host(st, ws, id).await?;
    // The policy is read from the target branch's commit, never from the change request.
    let mut pol = crate::gate_ops::policy_state(st, ws, id).await?;
    if let Some(base) = cr.base_sha.as_deref() {
        if pol.source_sha.as_deref() != Some(base) {
            crate::gate_ops::refresh_policy(st, id, &*host, &repo, base, Some(base)).await?;
            pol = crate::gate_ops::policy_state(st, ws, id).await?;
        }
    }
    let method = body.method.unwrap_or_else(|| {
        pol.effective
            .merge
            .methods
            .first()
            .copied()
            .unwrap_or(DbtMergeMethod::Squash)
    });
    if !pol.effective.merge.methods.contains(&method) {
        return Err(ApiError::Domain(DbtHttpError::MergeMethodNotAllowed));
    }
    let (files, _trunc, design) =
        crate::gate_ops::files_of(st, ws, &*host, &repo, &cr, &pol.effective)
            .await
            .map_err(|e| match e {
                ApiError::Domain(DbtHttpError::ReviewHeadChanged) => {
                    ApiError::Domain(DbtHttpError::MergeHeadChanged)
                }
                e => e,
            })?;
    let input =
        crate::gate_ops::gate_input(st, ctx, &cr, &pol, Some((files, design)), &body.head_sha)
            .await?;
    let gate = crate::gate::evaluate_merge_gate(&input);
    let mut override_reason: Option<String> = None;
    if !gate.can_merge {
        let Some(o) = &body.r#override else {
            return Ok(Err(Box::new(gate)));
        };
        let reason = o.reason.trim();
        if reason.chars().count() < 10 {
            return Err(ApiError::Domain(DbtHttpError::OverrideReasonRequired));
        }
        if !pol.floor.allow_override {
            return Err(ApiError::Domain(DbtHttpError::OverrideDisabled));
        }
        if input.viewer.is_author {
            return Err(ApiError::Domain(DbtHttpError::SelfOverride));
        }
        override_reason = Some(reason.to_string());
    }
    let attempt = Uuid::new_v4();
    if !st
        .changes
        .claim_merge(cr.id, &cr.head_sha, attempt, me)
        .await?
    {
        // Someone else is merging, or the head moved since the check above.
        let now = cr_of(st, ws, id, n).await?;
        return Err(ApiError::Domain(if now.status != "open" {
            DbtHttpError::ChangeRequestNotOpen
        } else if now.head_sha != cr.head_sha {
            DbtHttpError::MergeHeadChanged
        } else {
            DbtHttpError::MergeInProgress
        }));
    }
    let title = body
        .commit_title
        .clone()
        .filter(|t| !t.trim().is_empty())
        .unwrap_or_else(|| format!("{} (#{n})", cr.title));
    let message = body.commit_message.clone().unwrap_or_default();
    let method_name = method_str(method);
    let job = {
        let st = st.clone();
        let ctx = ctx.clone();
        let cr_id = cr.id;
        let head_sha = cr.head_sha.clone();
        tokio::spawn(async move {
            merge_attempt(
                st,
                ctx,
                ws,
                id,
                n,
                me,
                cr_id,
                head_sha,
                title,
                message,
                attempt,
                method,
                method_name,
                override_reason,
                gate,
                host,
                repo,
            )
            .await
        })
    };
    match job.await {
        Ok(result) => result.map(Ok),
        Err(e) => Err(Error::Internal(e.into()).into()),
    }
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/change-requests/{n}/files",
    summary = "Files changed by a pull request",
    description = "From the host, cached by head. At most 3000 files; beyond that `truncated` is true.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("n" = i32, Path, description = "Pull request number (the number on the host)"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtCrFiles),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:cr:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Pull request not found", body = ErrorBody),
        (status = 409, description = "`review_head_changed`: the host has a newer head, now taken in; reload", body = ErrorBody),
        (status = 502, description = "`git_host_unreachable`, `git_host_unauthorized` or `git_host_error`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn list_cr_files(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, n)): Path<(String, Uuid, i32)>,
) -> DbtResult<Json<DbtCrFiles>> {
    need_to(&st, &ctx, DBT_CR_READ, "read the changed files").await?;
    let ws = ctx.workspace_id.0;
    let cr = cr_of(&st, ws, id, n).await?;
    let (host, repo, _p) = crate::cr_api::open_host(&st, ws, id).await?;
    let pol = refreshed_policy(&st, ws, id, &cr, &*host, &repo).await?;
    let (files, truncated, _) =
        crate::gate_ops::files_of(&st, ws, &*host, &repo, &cr, &pol.effective).await?;
    Ok(Json(DbtCrFiles {
        head_sha: cr.head_sha.clone(),
        truncated,
        files: files
            .into_iter()
            .map(|f| file_dto(&pol.effective, f))
            .collect(),
    }))
}

/// The policy, re-read at the change request's base commit when the stored one is from another.
async fn refreshed_policy(
    st: &DbtState,
    ws: Uuid,
    project: Uuid,
    cr: &CrRow,
    host: &dyn crate::githost::GitHost,
    repo: &str,
) -> DbtResult<crate::gate_ops::PolicyState> {
    let mut pol = crate::gate_ops::policy_state(st, ws, project).await?;
    if let Some(base) = cr.base_sha.as_deref() {
        if pol.source_sha.as_deref() != Some(base) {
            crate::gate_ops::refresh_policy(st, project, host, repo, base, Some(base)).await?;
            pol = crate::gate_ops::policy_state(st, ws, project).await?;
        }
    }
    Ok(pol)
}

fn file_kind(path: &str) -> DbtCrFileKind {
    let ext = path.rsplit('.').next().unwrap_or("");
    let top = path.split('/').next().unwrap_or("");
    match (top, ext) {
        ("models", "sql") => DbtCrFileKind::Model,
        ("models", "yml" | "yaml") => DbtCrFileKind::Yaml,
        ("tests", _) => DbtCrFileKind::Test,
        ("macros", _) => DbtCrFileKind::Macro,
        ("seeds", _) => DbtCrFileKind::Seed,
        ("snapshots", _) => DbtCrFileKind::Snapshot,
        (_, "yml" | "yaml") => DbtCrFileKind::Yaml,
        _ => DbtCrFileKind::Other,
    }
}

fn file_dto(pol: &DbtProjectPolicyDoc, f: crate::gate_ops::SnapFile) -> DbtCrFile {
    let owners_hit = pol
        .owners
        .iter()
        .filter(|r| crate::policy::any_match(&r.paths, &f.path))
        .flat_map(|r| r.owners.iter().cloned())
        .collect();
    DbtCrFile {
        status: match f.status.as_str() {
            "added" => DbtFileChangeStatus::Added,
            "removed" => DbtFileChangeStatus::Removed,
            "renamed" => DbtFileChangeStatus::Renamed,
            _ => DbtFileChangeStatus::Modified,
        },
        kind: file_kind(&f.path),
        model: None,
        owners_hit,
        too_large: f.too_large,
        previous_path: f.previous_path,
        additions: f.additions,
        deletions: f.deletions,
        path: f.path,
    }
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/change-requests/{n}/diff",
    summary = "Unified diff of one file",
    description = "At most 256 KiB per file; a binary or larger file answers `too_large` with a link to the host. 404 `file_not_in_diff` when the path is not part of the pull request.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("n" = i32, Path, description = "Pull request number (the number on the host)"),
        DbtCrDiffQuery,
    ),
    responses(
        (status = 200, description = "OK", body = DbtCrDiff),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:cr:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Pull request not found, or `file_not_in_diff`", body = ErrorBody),
        (status = 409, description = "`review_head_changed`: the host has a newer head, now taken in; reload", body = ErrorBody),
        (status = 502, description = "`git_host_unreachable`, `git_host_unauthorized` or `git_host_error`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn get_cr_diff(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, n)): Path<(String, Uuid, i32)>,
    q: Result<Query<DbtCrDiffQuery>, QueryRejection>,
) -> DbtResult<Json<DbtCrDiff>> {
    need_to(&st, &ctx, DBT_CR_READ, "read a file diff").await?;
    let q = q.map_err(|e| Error::InvalidInput(e.body_text()))?.0;
    let ws = ctx.workspace_id.0;
    let cr = cr_of(&st, ws, id, n).await?;
    let (host, repo, _p) = crate::cr_api::open_host(&st, ws, id).await?;
    let listed = crate::gate_ops::files_at_head(&st, ws, &*host, &repo, &cr).await?;
    let f = listed
        .files
        .into_iter()
        .find(|f| f.path == q.path || f.previous_path.as_deref() == Some(q.path.as_str()))
        .ok_or(ApiError::Domain(DbtHttpError::FileNotInDiff))?;
    let mut d = DbtCrDiff {
        path: f.path.clone(),
        language: language_of(&f.path).to_string(),
        patch: None,
        truncated: false,
        too_large: false,
        host_url: None,
        base_sha: cr.base_sha.clone(),
        head_sha: cr.head_sha.clone(),
    };
    if holds_secrets(&f.path, f.previous_path.as_deref()) {
        // Credentials and keys are never served as a diff, even to a reader of the change
        // request; the language says why.
        d.language = "redacted".into();
        return Ok(Json(d));
    }
    match f.patch {
        Some(p) if p.len() <= crate::gate_ops::MAX_FILE => d.patch = Some(p),
        Some(_) | None => {
            d.too_large = true;
            d.host_url = f.blob_url;
        }
    }
    Ok(Json(d))
}

/// Whether either name of a file is one whose patch is not served.
fn holds_secrets(path: &str, previous: Option<&str>) -> bool {
    [Some(path), previous]
        .into_iter()
        .flatten()
        .any(|p| is_sensitive(&p.to_lowercase()))
}

/// Files that routinely hold secrets: their patch is not served.
fn is_sensitive(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    name == "profiles.yml"
        || name == ".env"
        || name.starts_with(".env.")
        || name.ends_with(".pem")
        || name.ends_with(".key")
        || path.starts_with("secrets/")
        || path.contains("/secrets/")
}

fn language_of(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or("") {
        "sql" => "sql",
        "yml" | "yaml" => "yaml",
        "md" => "markdown",
        "json" => "json",
        "py" => "python",
        "toml" => "toml",
        _ => "plaintext",
    }
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/change-requests/{n}/manifest-diff",
    summary = "dbt-level diff of a pull request",
    description = "Per model: columns added, removed or changed, materialization, grain, unique key, access, contract and checksum. Uses the same manifest parse as the plan; 404 `plan_not_ready` until the impact check has run.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("n" = i32, Path, description = "Pull request number (the number on the host)"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtManifestDiff),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:cr:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Pull request not found, or `plan_not_ready`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn get_manifest_diff(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, n)): Path<(String, Uuid, i32)>,
) -> DbtResult<Json<DbtManifestDiff>> {
    need_to(&st, &ctx, DBT_CR_READ, "read the manifest diff").await?;
    let ws = ctx.workspace_id.0;
    let cr = cr_of(&st, ws, id, n).await?;
    let (head, base) = st.changes.manifests(cr.id, &cr.head_sha).await?;
    let head = head
        .and_then(|b| crate::plan::parse_manifest(&b).ok())
        .ok_or(ApiError::Domain(DbtHttpError::PlanNotReady))?;
    let (baseline, base_m) = match base {
        Some((release_id, release_label, b)) => (
            Some(DbtCiBaseline {
                release_id,
                release_label,
            }),
            crate::plan::parse_manifest(&b).ok(),
        ),
        None => (None, None),
    };
    Ok(Json(crate::plan::diff_manifests(
        &cr.head_sha,
        baseline,
        base_m.as_ref(),
        &head,
    )))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/policy",
    summary = "Effective review and merge policy of a project",
    description = "The project's `egret.yml` as read from the base branch, combined with the workspace floor (the floor wins). An invalid `egret.yml` never loosens the policy: the last valid one stays and `errors` says what is wrong.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtPolicyDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:cr:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn get_policy(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
) -> DbtResult<Json<DbtPolicyDto>> {
    need_to(&st, &ctx, DBT_CR_READ, "read the project policy").await?;
    let ws = ctx.workspace_id.0;
    st.projects.get(ws, id).await?;
    Ok(Json(policy_dto(
        crate::gate_ops::policy_state(&st, ws, id).await?,
    )))
}

fn policy_dto(p: crate::gate_ops::PolicyState) -> DbtPolicyDto {
    DbtPolicyDto {
        source: p.source,
        source_sha: p.source_sha,
        loaded_at: p.loaded_at,
        effective: p.effective,
        floor: p.floor,
        errors: p.errors,
        overridden_by_floor: p.raised,
    }
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/policy/reload",
    summary = "Reload `egret.yml` from the default branch",
    description = "Manual reload; it does not run on a push to the default branch. Change-request reads may re-read the policy at the base commit and keep the stored allowlist. 422 `policy_invalid` or `policy_below_floor` when the file is not usable; the previous policy stays in force. Audited.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtPolicyDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:policy:manage, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project not found", body = ErrorBody),
        (status = 409, description = "No git host connection, or the repository under the project's name is not the one it is connected to", body = ErrorBody),
        (status = 422, description = "`policy_invalid` or `policy_below_floor`. Or `git_host_unauthorized`: the git host refused the token", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 502, description = "The git host did not answer", body = ErrorBody),
    ),
)]
async fn reload_policy(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
) -> DbtResult<Json<DbtPolicyDto>> {
    need_to(&st, &ctx, DBT_POLICY_MANAGE, "reload the project policy").await?;
    let ws = ctx.workspace_id.0;
    let (host, repo, project) = crate::cr_api::open_host(&st, ws, id).await?;
    // The policy becomes the project's: it must come from the project's own repository.
    st.may_write(ws, id, &*host, &repo).await?;
    let errors =
        crate::gate_ops::refresh_policy(&st, id, &*host, &repo, &project.default_branch, None)
            .await?;
    audit(
        &st,
        &ctx,
        "dbt_policy:reload",
        "dbt_project",
        id,
        serde_json::json!({"ok": errors.is_empty(), "errors": errors.len(),
                            "ref": project.default_branch}),
    );
    if !errors.is_empty() {
        // The previous policy stays in force; `GET .../policy` lists what is wrong.
        return Err(ApiError::Domain(DbtHttpError::PolicyInvalid));
    }
    Ok(Json(policy_dto(
        crate::gate_ops::policy_state(&st, ws, id).await?,
    )))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/policy-floor",
    summary = "Workspace floor of the review and merge policy",
    description = "",
    tag = "dbt",
    params(
        WorkspacePath,
    ),
    responses(
        (status = 200, description = "OK", body = DbtPolicyFloor),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:cr:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn get_policy_floor(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path(_ws): Path<String>,
) -> DbtResult<Json<DbtPolicyFloor>> {
    need_to(&st, &ctx, DBT_CR_READ, "read the workspace policy floor").await?;
    crate::gate_ops::floor_of(&st, ctx.workspace_id.0)
        .await
        .map(Json)
}

#[utoipa::path(
    put,
    path = "/api/ws/{workspace}/dbt/policy-floor",
    summary = "Set the workspace floor",
    description = "Applies at once to every project of the workspace, never to a pull request that is already merged. Audited.",
    tag = "dbt",
    params(
        WorkspacePath,
    ),
    request_body = DbtPolicyFloor,
    responses(
        (status = 200, description = "OK", body = DbtPolicyFloor),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:gate:floor, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 400, description = "`validation`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn put_policy_floor(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path(_ws): Path<String>,
    body: Result<Json<DbtPolicyFloor>, JsonRejection>,
) -> DbtResult<Json<DbtPolicyFloor>> {
    need_to(&st, &ctx, DBT_GATE_FLOOR, "set the workspace policy floor").await?;
    let f = body.map_err(crate::change_api::body_error)?.0;
    // The hard minimums: a floor below them would let a project merge unreviewed code.
    if f.min_approvals < 1 || !f.forbid_self_approval {
        return Err(ApiError::Domain(DbtHttpError::PolicyBelowFloor));
    }
    crate::policy::validate_floor(&f).map_err(Error::InvalidInput)?;
    let ws = ctx.workspace_id.0;
    let before = crate::gate_ops::floor_of(&st, ws).await?;
    st.changes
        .put_floor(
            ws,
            &serde_json::to_value(&f).unwrap_or_default(),
            ctx.principal.user_id.0,
        )
        .await?;
    audit(
        &st,
        &ctx,
        "dbt_policy:floor_set",
        "workspace",
        ws,
        serde_json::json!({"before": before, "after": f}),
    );
    Ok(Json(f))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/host-identities",
    summary = "Host logins mapped to egret users",
    description = "Reviews from a login that is not listed here do not count toward the gate.",
    tag = "dbt",
    params(
        WorkspacePath,
    ),
    responses(
        (status = 200, description = "OK", body = DbtHostIdentityList),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:cr:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn list_host_identities(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path(_ws): Path<String>,
) -> DbtResult<Json<DbtHostIdentityList>> {
    need_to(&st, &ctx, DBT_CR_READ, "read host identities").await?;
    let items = st
        .changes
        .list_identities(ctx.workspace_id.0)
        .await?
        .into_iter()
        .map(identity_dto)
        .collect();
    Ok(Json(DbtHostIdentityList { items }))
}

#[utoipa::path(
    put,
    path = "/api/ws/{workspace}/dbt/host-identities",
    summary = "Map a host login to an egret user",
    description = "An admin confirms that the host login belongs to the user; self-declared mappings are not accepted. Audited.",
    tag = "dbt",
    params(
        WorkspacePath,
    ),
    request_body = DbtPutHostIdentityRequest,
    responses(
        (status = 200, description = "OK", body = DbtHostIdentity),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:policy:manage, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "User not found", body = ErrorBody),
        (status = 400, description = "`validation`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn put_host_identity(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path(_ws): Path<String>,
    body: Result<Json<DbtPutHostIdentityRequest>, JsonRejection>,
) -> DbtResult<Json<DbtHostIdentity>> {
    need_to(&st, &ctx, DBT_POLICY_MANAGE, "map a host login to a user").await?;
    let Json(req) = body.map_err(crate::change_api::body_error)?;
    let ws = ctx.workspace_id.0;
    let login = req.login.trim();
    if !valid_login(login) {
        return Err(Error::InvalidInput("login is not a valid host login".into()).into());
    }
    // A user of another workspace is "not found", the same as one that does not exist.
    if !st.changes.is_workspace_user(ws, req.user_id).await? {
        return Err(Error::NotFound("user".into()).into());
    }
    let row = st
        .changes
        .put_identity(ws, login, req.user_id, ctx.principal.user_id.0)
        .await?;
    st.audit.emit(egret_audit::mutation_for(
        &ctx.principal,
        Some(ws),
        "dbt_host_identity:set",
        "dbt_host_identity",
        Some(login.to_ascii_lowercase()),
        serde_json::json!({"user_id": req.user_id}),
    ));
    refresh_for_login(&st, ws, login).await;
    Ok(Json(identity_dto(row)))
}

#[utoipa::path(
    delete,
    path = "/api/ws/{workspace}/dbt/host-identities/{login}",
    summary = "Remove a host login mapping",
    description = "Audited.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("login" = String, Path, description = "Host login"),
    ),
    responses(
        (status = 200, description = "Removed"),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:policy:manage, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Mapping not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn delete_host_identity(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, login)): Path<(String, String)>,
) -> DbtResult<StatusCode> {
    need_to(&st, &ctx, DBT_POLICY_MANAGE, "remove a host login mapping").await?;
    let ws = ctx.workspace_id.0;
    if !st.changes.delete_identity(ws, &login).await? {
        return Err(Error::NotFound("host identity".into()).into());
    }
    st.audit.emit(egret_audit::mutation_for(
        &ctx.principal,
        Some(ws),
        "dbt_host_identity:delete",
        "dbt_host_identity",
        Some(login.to_ascii_lowercase()),
        serde_json::json!({}),
    ));
    refresh_for_login(&st, ws, &login).await;
    Ok(StatusCode::OK)
}

#[derive(utoipa::OpenApi)]
#[openapi(
    paths(
        list_reviews,
        submit_review,
        dismiss_review,
        raise_classification,
        get_gate,
        merge_change_request,
        list_cr_files,
        get_cr_diff,
        get_manifest_diff,
        get_policy,
        reload_policy,
        get_policy_floor,
        put_policy_floor,
        list_host_identities,
        put_host_identity,
        delete_host_identity,
    ),
    components(schemas(
        DbtReviewVerdict,
        DbtReviewState,
        DbtReviewSource,
        DbtReviewNotCounted,
        DbtReviewer,
        DbtCrReview,
        DbtCrReviewList,
        DbtSubmitReviewRequest,
        DbtDismissReviewRequest,
        DbtChangeClass,
        DbtCrClassification,
        DbtRaiseClassificationRequest,
        DbtRequirementStatus,
        DbtGateActionKind,
        DbtGateAction,
        DbtGateFix,
        DbtGateWaitingOn,
        DbtGateCheckEvidence,
        DbtGateEvidence,
        DbtGateRequirement,
        DbtMergeMethod,
        DbtPolicySource,
        DbtGatePolicy,
        DbtGateMethods,
        DbtGateViewer,
        DbtGateNextStep,
        DbtMergeGate,
        DbtMergeOverride,
        DbtMergeRequest,
        DbtMergeResult,
        DbtFileChangeStatus,
        DbtCrFileKind,
        DbtCrFile,
        DbtCrFiles,
        DbtCrDiff,
        DbtValueChange,
        DbtManifestModelDiff,
        DbtManifestDiff,
        DbtModelExtendingPolicy,
        DbtReviewPolicy,
        DbtMergePolicy,
        DbtChecksPolicy,
        DbtCustomCheck,
        DbtOwnerRule,
        DbtDesignGatePolicy,
        DbtProjectPolicyDoc,
        DbtPolicyFloor,
        DbtPolicyError,
        DbtPolicyDto,
        DbtHostIdentity,
        DbtHostIdentityList,
        DbtPutHostIdentityRequest,
        DbtMergeErrorBody,
    ))
)]
pub struct ReviewApi;

#[cfg(test)]
mod tests {
    use super::holds_secrets;

    #[test]
    fn a_file_is_judged_by_both_its_names_in_any_case() {
        assert!(holds_secrets("env.txt", Some(".env")));
        assert!(holds_secrets("config/.ENV", None));
        assert!(holds_secrets("Secrets/a.sql", None));
        assert!(!holds_secrets("models/a.sql", Some("models/b.sql")));
    }
}
