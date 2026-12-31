//! The conversation of a pull request (routes 27 to 29): its commits, read from the git host, and
//! plain comments, which are stored in Egret only as `comment` rows of the timeline. A comment
//! never counts for the merge gate, never changes a review and links nothing.

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use chrono::{DateTime, Utc};
use egret_core::http::ErrorBody;
use egret_core::{WorkspaceContext, WorkspacePath};
use egret_dbt_api::*;
use egret_workspace::context::WsContext;
use uuid::Uuid;

use crate::change_api::need_to;
use crate::cr_api::{event_dto, open_host, Commenter};
use crate::error::{DbtApiError, DbtHttpError, DbtResult};
use crate::planning::errors::PlanError;
use crate::planning::mentioning;
use crate::planning::notices::{self, Target};
use crate::planning::rules::check_comment;
use crate::reviewers;
use crate::routes::DbtState;
use crate::{DBT_CR_CREATE, DBT_CR_READ};

/// Most comments of one pull request, as on an issue.
const MAX_COMMENTS: i64 = 2000;

fn internal(e: sqlx::Error) -> DbtApiError {
    egret_core::Error::Internal(e.into()).into()
}

fn not_found() -> DbtApiError {
    egret_core::Error::NotFound("comment".into()).into()
}

/// The name of a commit's author as it may be shown. Git takes any text as a name; an email
/// address there gives way to the host login, else to what stands before its `@`.
fn shown_author(name: String, login: Option<&str>) -> String {
    let Some((local, _)) = name.split_once('@') else {
        return name;
    };
    match login {
        Some(login) => login.to_string(),
        None if local.trim().is_empty() => "Unknown user".to_string(),
        None => local.trim().to_string(),
    }
}

/// A comment says something: text of white space only is refused.
fn check_body(body: &str) -> DbtResult<()> {
    if body.trim().is_empty() {
        return Err(PlanError::Invalid("comment must not be empty".into()).into());
    }
    Ok(check_comment(body)?)
}

/// Both permissions of a comment write.
async fn may_comment(st: &DbtState, ctx: &WorkspaceContext) -> DbtResult<()> {
    need_to(st, ctx, DBT_CR_READ, "read pull requests").await?;
    need_to(st, ctx, DBT_CR_CREATE, "comment on pull requests").await?;
    Ok(())
}

/// The caller's write budget, the one of issue comments.
pub(crate) fn charge(st: &DbtState, ctx: &WorkspaceContext) -> DbtResult<()> {
    if st
        .planning
        .comments
        .admit(ctx.workspace_id.0, ctx.principal.user_id.0)
    {
        Ok(())
    } else {
        Err(egret_core::Error::TooManyRequests.into())
    }
}

/// The pull request of this workspace.
async fn cr_id(st: &DbtState, ws: Uuid, project: Uuid, n: i32) -> DbtResult<Uuid> {
    st.projects.get(ws, project).await?;
    Ok(st
        .changes
        .get_cr(ws, project, n)
        .await?
        .ok_or(DbtApiError::Domain(DbtHttpError::ChangeRequestNotFound))?
        .id)
}

fn audit(st: &DbtState, ctx: &WorkspaceContext, cr: Uuid, comment: Uuid, op: &str, n: i32) {
    st.audit.emit(egret_audit::mutation_for(
        &ctx.principal,
        Some(ctx.workspace_id.0),
        "dbt_change_request:comment",
        "dbt_change_request",
        Some(cr.to_string()),
        serde_json::json!({ "op": op, "comment_id": comment, "number": n }),
    ));
}

/// Everybody the save adds must be able to open the pull request. Returns who was checked.
async fn check_mentions(
    st: &DbtState,
    ctx: &WorkspaceContext,
    old: &str,
    new: &str,
) -> DbtResult<Vec<Uuid>> {
    let mut checked = Vec::new();
    for user in mentioning::change(old, new)?.added {
        if user == ctx.principal.user_id.0 {
            continue;
        }
        if !reviewers::can_open(st, ctx.workspace_id.0, user).await? {
            return Err(PlanError::PersonNotAllowed.into());
        }
        checked.push(user);
    }
    Ok(checked)
}

/// The stored row as the timeline shows it to the caller.
async fn entry(
    st: &DbtState,
    ctx: &WorkspaceContext,
    cr: Uuid,
    comment: Uuid,
) -> DbtResult<DbtCrEvent> {
    let row = st
        .changes
        .event(ctx.workspace_id.0, cr, comment)
        .await?
        .ok_or_else(not_found)?;
    let mut entry = [event_dto(row, &Commenter::of(st, ctx).await, None)];
    crate::cr_api::name_mentions(st, ctx.workspace_id.0, &mut entry).await?;
    let [entry] = entry;
    Ok(entry)
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/change-requests/{n}/comments",
    summary = "Comment on a pull request",
    description = "A plain comment, kept in Egret; it is not sent to the git host, does not count for the merge gate and changes no review. At most 10,000 characters, 2,000 comments per pull request and 30 comments a minute by this person (shared with issue comments). Allowed after merging and closing.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("n" = i32, Path, description = "Pull request number"),
    ),
    request_body = DbtCrCommentRequest,
    responses(
        (status = 201, description = "Created", body = DbtCrEvent),
        (status = 400, description = "`invalid_input`", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read, dbt:cr:read or dbt:cr:create, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "`change_request_not_found`", body = ErrorBody),
        (status = 409, description = "`plan_limit_reached` (2,000 comments)", body = ErrorBody),
        (status = 422, description = "`plan_text_too_long` or `plan_too_many` (`details.field`, `details.max`), or `plan_person_not_allowed`", body = ErrorBody),
        (status = 429, description = "More than 30 comments a minute by this person", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
pub(crate) async fn create_cr_comment(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, n)): Path<(String, Uuid, i32)>,
    body: Result<Json<DbtCrCommentRequest>, JsonRejection>,
) -> DbtResult<(StatusCode, Json<DbtCrEvent>)> {
    may_comment(&st, &ctx).await?;
    let Json(req) = body.map_err(crate::change_api::body_error)?;
    let ws = ctx.workspace_id.0;
    let cr = cr_id(&st, ws, id, n).await?;
    charge(&st, &ctx)?;
    check_body(&req.body_md)?;
    let checked = check_mentions(&st, &ctx, "", &req.body_md).await?;
    let by = ctx.principal.user_id.0;
    let mentions = mentioning::change("", &req.body_md)?;
    mentioning::all_checked(&mentions, by, &checked)?;
    let mut tx = st.planning.db.pool.begin().await.map_err(internal)?;
    // Two writers cannot pass the limit together.
    sqlx::query("SELECT 1 FROM dbt.change_requests WHERE id = $1 FOR NO KEY UPDATE")
        .bind(cr)
        .execute(&mut *tx)
        .await
        .map_err(internal)?;
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM dbt.change_request_events WHERE cr_id = $1 AND kind = 'comment'",
    )
    .bind(cr)
    .fetch_one(&mut *tx)
    .await
    .map_err(internal)?;
    if count >= MAX_COMMENTS {
        return Err(PlanError::LimitReached.into());
    }
    let comment: Uuid = sqlx::query_scalar(
        "INSERT INTO dbt.change_request_events (project_id, cr_id, kind, actor, data) \
         VALUES ($1, $2, 'comment', $3, jsonb_build_object('body_md', $4::text)) RETURNING id",
    )
    .bind(id)
    .bind(cr)
    .bind(ctx.principal.user_id.0)
    .bind(&req.body_md)
    .fetch_one(&mut *tx)
    .await
    .map_err(internal)?;
    let target = Target::ChangeRequest { cr, project: id };
    notices::mention(&mut tx, ws, target, comment, by, &mentions.added)
        .await
        .map_err(internal)?;
    tx.commit().await.map_err(internal)?;
    audit(&st, &ctx, cr, comment, "create", n);
    Ok((
        StatusCode::CREATED,
        Json(entry(&st, &ctx, cr, comment).await?),
    ))
}

/// The author of a live comment of this pull request, with its row locked.
async fn lock_comment(
    tx: &mut sqlx::PgConnection,
    cr: Uuid,
    comment: Uuid,
) -> DbtResult<Option<Uuid>> {
    let row: Option<(Option<Uuid>,)> = sqlx::query_as(
        "SELECT actor FROM dbt.change_request_events \
         WHERE cr_id = $1 AND id = $2 AND kind = 'comment' AND NOT data ? 'deleted' FOR UPDATE",
    )
    .bind(cr)
    .bind(comment)
    .fetch_optional(tx)
    .await
    .map_err(internal)?;
    row.map(|r| r.0).ok_or_else(not_found)
}

#[utoipa::path(
    patch,
    path = "/api/ws/{workspace}/dbt/projects/{id}/change-requests/{n}/comments/{comment}",
    summary = "Edit a pull request comment",
    description = "Only the author may edit a comment; anyone else is 403 `plan_not_author`.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("n" = i32, Path, description = "Pull request number"),
        ("comment" = Uuid, Path, description = "Comment id"),
    ),
    request_body = DbtCrCommentRequest,
    responses(
        (status = 200, description = "OK", body = DbtCrEvent),
        (status = 400, description = "`invalid_input`", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read, dbt:cr:read or dbt:cr:create, or 403 `plan_not_author`", body = ErrorBody),
        (status = 404, description = "No such pull request or comment", body = ErrorBody),
        (status = 422, description = "`plan_text_too_long` or `plan_too_many` (`details.field`, `details.max`), or `plan_person_not_allowed`", body = ErrorBody),
        (status = 429, description = "More than 30 comments a minute by this person", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
pub(crate) async fn update_cr_comment(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, n, comment)): Path<(String, Uuid, i32, Uuid)>,
    body: Result<Json<DbtCrCommentRequest>, JsonRejection>,
) -> DbtResult<Json<DbtCrEvent>> {
    may_comment(&st, &ctx).await?;
    let Json(req) = body.map_err(crate::change_api::body_error)?;
    let cr = cr_id(&st, ctx.workspace_id.0, id, n).await?;
    charge(&st, &ctx)?;
    check_body(&req.body_md)?;
    let by = ctx.principal.user_id.0;
    // Only the author's own live comment is compared; the lock below answers every other case.
    let old: Option<String> = sqlx::query_scalar(
        "SELECT data->>'body_md' FROM dbt.change_request_events \
         WHERE cr_id = $1 AND id = $2 AND kind = 'comment' AND actor = $3 \
           AND NOT data ? 'deleted'",
    )
    .bind(cr)
    .bind(comment)
    .bind(by)
    .fetch_optional(&st.planning.db.pool)
    .await
    .map_err(internal)?;
    let checked = match &old {
        Some(old) => check_mentions(&st, &ctx, old, &req.body_md).await?,
        None => Vec::new(),
    };
    let mut tx = st.planning.db.pool.begin().await.map_err(internal)?;
    if lock_comment(&mut tx, cr, comment).await? != Some(by) {
        return Err(PlanError::NotAuthor.into());
    }
    let old: String =
        sqlx::query_scalar("SELECT data->>'body_md' FROM dbt.change_request_events WHERE id = $1")
            .bind(comment)
            .fetch_one(&mut *tx)
            .await
            .map_err(internal)?;
    let mentions = mentioning::change(&old, &req.body_md)?;
    mentioning::all_checked(&mentions, by, &checked)?;
    let edited_at: DateTime<Utc> = Utc::now();
    sqlx::query("UPDATE dbt.change_request_events SET data = $2 WHERE id = $1")
        .bind(comment)
        .bind(serde_json::json!({ "body_md": req.body_md, "edited_at": edited_at }))
        .execute(&mut *tx)
        .await
        .map_err(internal)?;
    notices::unmention(&mut tx, comment, &mentions.removed)
        .await
        .map_err(internal)?;
    let target = Target::ChangeRequest { cr, project: id };
    let ws = ctx.workspace_id.0;
    notices::mention(&mut tx, ws, target, comment, by, &mentions.added)
        .await
        .map_err(internal)?;
    tx.commit().await.map_err(internal)?;
    audit(&st, &ctx, cr, comment, "update", n);
    Ok(Json(entry(&st, &ctx, cr, comment).await?))
}

#[utoipa::path(
    delete,
    path = "/api/ws/{workspace}/dbt/projects/{id}/change-requests/{n}/comments/{comment}",
    summary = "Delete a pull request comment",
    description = "The author or someone with `dbt:manage`; anyone else is 403 `plan_not_author`. The comment keeps its place without text.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("n" = i32, Path, description = "Pull request number"),
        ("comment" = Uuid, Path, description = "Comment id"),
    ),
    responses(
        (status = 204, description = "Deleted"),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read, dbt:cr:read or dbt:cr:create, or 403 `plan_not_author`", body = ErrorBody),
        (status = 404, description = "No such pull request or comment", body = ErrorBody),
        (status = 429, description = "More than 30 comment writes a minute by this person", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
pub(crate) async fn delete_cr_comment(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, n, comment)): Path<(String, Uuid, i32, Uuid)>,
) -> DbtResult<StatusCode> {
    may_comment(&st, &ctx).await?;
    charge(&st, &ctx)?;
    let cr = cr_id(&st, ctx.workspace_id.0, id, n).await?;
    let who = Commenter::of(&st, &ctx).await;
    let mut tx = st.planning.db.pool.begin().await.map_err(internal)?;
    if lock_comment(&mut tx, cr, comment).await? != Some(who.user) && !who.manages {
        return Err(PlanError::NotAuthor.into());
    }
    // The text leaves the database; the row keeps its place.
    sqlx::query("UPDATE dbt.change_request_events SET data = '{\"deleted\": true}' WHERE id = $1")
        .bind(comment)
        .execute(&mut *tx)
        .await
        .map_err(internal)?;
    notices::remove_text(&mut tx, comment)
        .await
        .map_err(internal)?;
    tx.commit().await.map_err(internal)?;
    audit(&st, &ctx, cr, comment, "delete", n);
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/change-requests/{n}/commits",
    summary = "List the commits of a pull request",
    description = "Read from the git host, oldest first, at most 250. Needs `dbt:cr:read`. 60 git host list requests a minute per person (shared with the branch list).",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("n" = i32, Path, description = "Pull request number"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtCommitList),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:cr:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "`change_request_not_found`", body = ErrorBody),
        (status = 409, description = "`git_host_not_connected`", body = ErrorBody),
        (status = 422, description = "`git_host_unauthorized`", body = ErrorBody),
        (status = 429, description = "Too many requests", body = ErrorBody),
        (status = 502, description = "`git_host_error` or `git_host_unreachable`", body = ErrorBody),
    ),
)]
pub(crate) async fn list_cr_commits(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, n)): Path<(String, Uuid, i32)>,
) -> DbtResult<Json<DbtCommitList>> {
    need_to(&st, &ctx, DBT_CR_READ, "read pull requests").await?;
    let ws = ctx.workspace_id.0;
    cr_id(&st, ws, id, n).await?;
    let (host, repo, _) = open_host(&st, ws, id).await?;
    if !st.planning.branch_lists.admit(ws, ctx.principal.user_id.0) {
        return Err(egret_core::Error::TooManyRequests.into());
    }
    let (commits, truncated) = host.list_commits(&repo, n).await.map_err(|e| {
        crate::branch_list::refused(&e, "GitHub says this project's token may not list commits")
    })?;
    Ok(Json(DbtCommitList {
        items: commits
            .into_iter()
            .map(|c| DbtCommit {
                sha: c.sha,
                message_first_line: c.message_first_line,
                author_name: shown_author(c.author_name, c.author_login.as_deref()),
                author_login: c.author_login,
                committed_at: c.committed_at,
            })
            .collect(),
        truncated,
    }))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/change-requests/{n}/comments/people",
    summary = "Search people to mention in a pull request",
    description = "At most 10 active members who can open the pull request. `q` (at most 100 characters) matches the shown name only. Needs what writing a comment needs.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("n" = i32, Path, description = "Pull request number"),
        ("q" = Option<String>, Query, description = "Search text (at most 100 characters)"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtPlanningPersonList),
        (status = 400, description = "`invalid_input`", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read, dbt:cr:read or dbt:cr:create, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "`change_request_not_found`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
pub(crate) async fn list_cr_mention_people(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, n)): Path<(String, Uuid, i32)>,
    Query(query): Query<PeopleQuery>,
) -> DbtResult<Json<DbtPlanningPersonList>> {
    may_comment(&st, &ctx).await?;
    let ws = ctx.workspace_id.0;
    cr_id(&st, ws, id, n).await?;
    let q = query.q.as_deref();
    if q.is_some_and(|q| q.chars().count() > 100 || q.contains('\0')) {
        return Err(PlanError::Invalid("q must be at most 100 characters".into()).into());
    }
    Ok(Json(DbtPlanningPersonList {
        people: reviewers::mention_candidates(&st, ws, q).await?,
    }))
}

#[derive(serde::Deserialize)]
pub(crate) struct PeopleQuery {
    q: Option<String>,
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/change-requests/{n}/read",
    summary = "Mark a pull request as read",
    description = "Marks the caller's own notices of this pull request (mentions and review requests) as read, so that no mail follows for them. Changes nothing anybody else sees.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("n" = i32, Path, description = "Pull request number"),
    ),
    responses(
        (status = 204, description = "Marked"),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:cr:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "`change_request_not_found`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
pub(crate) async fn read_cr(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, n)): Path<(String, Uuid, i32)>,
) -> DbtResult<StatusCode> {
    need_to(&st, &ctx, DBT_CR_READ, "read pull requests").await?;
    let ws = ctx.workspace_id.0;
    let cr = cr_id(&st, ws, id, n).await?;
    notices::mark_cr_read(&st.planning.db.pool, ws, cr, ctx.principal.user_id.0)
        .await
        .map_err(internal)?;
    Ok(StatusCode::NO_CONTENT)
}
