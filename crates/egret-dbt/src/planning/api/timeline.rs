//! Timeline, comment and people routes of the planning API (spec 9.1 operations 6 to 9 and
//! 20). Every handler checks its permissions before it reads the path, query or body.

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, RawQuery, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Datelike, Utc};
use egret_core::http::ErrorBody;
use egret_core::{WorkspaceContext, WorkspacePath};
use egret_dbt_api::*;
use egret_workspace::context::WsContext;
use uuid::Uuid;

use crate::error::{DbtApiError, DbtHttpError, DbtResult};
use crate::planning::errors::{PlanError, StoreError};
use crate::planning::read::{self, Reader};
use crate::planning::{mentioning, need_read, need_write, notices, people, rules, store};
use crate::routes::DbtState;
use crate::DBT_MANAGE;

use super::{body, limit, number, parse_query, uuid, value};

pub(crate) fn router() -> Router<DbtState> {
    Router::new()
        .route(
            "/ws/{workspace}/dbt/plan/issues/{n}/timeline",
            get(issue_timeline),
        )
        .route(
            "/ws/{workspace}/dbt/plan/issues/{n}/comments",
            post(create_comment),
        )
        .route(
            "/ws/{workspace}/dbt/plan/comments/{comment}",
            axum::routing::patch(update_comment).delete(delete_comment),
        )
        .route("/ws/{workspace}/dbt/plan/people", get(list_people))
        .route("/ws/{workspace}/dbt/plan/issues/{n}/read", post(read_issue))
}

fn internal(e: sqlx::Error) -> DbtApiError {
    StoreError::Db(e).into()
}

/// A cursor is `<created_at micros>.<uuid>`: the `(created_at, id)` ordering key of the last
/// entry of the previous page.
fn decode_cursor(c: &str) -> DbtResult<(DateTime<Utc>, Uuid)> {
    let invalid = || DbtApiError::Domain(DbtHttpError::InvalidCursor);
    let (a, b) = c.split_once('.').ok_or_else(invalid)?;
    let micros: i64 = a.parse().map_err(|_| invalid())?;
    let at = DateTime::from_timestamp_micros(micros).ok_or_else(invalid)?;
    if !(1970..=9999).contains(&at.year()) {
        return Err(invalid());
    }
    Ok((at, b.parse().map_err(|_| invalid())?))
}

fn charge_comment(st: &DbtState, ws: Uuid, user: Uuid) -> DbtResult<()> {
    if st.planning.comments.admit(ws, user) {
        Ok(())
    } else {
        Err(egret_core::Error::TooManyRequests.into())
    }
}

fn audit_comment(
    st: &DbtState,
    ctx: &WorkspaceContext,
    action: &str,
    comment: Uuid,
    issue_number: i32,
) {
    st.audit.emit(egret_audit::mutation_for(
        &ctx.principal,
        Some(ctx.workspace_id.0),
        action,
        "dbt_plan_comment",
        Some(comment.to_string()),
        serde_json::json!({ "issue_number": issue_number }),
    ));
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/plan/issues/{n}/timeline",
    summary = "List an issue's timeline",
    description = "Comments and events, oldest first. For a reader without `dbt:cr:read` the events naming a pull request or branch are left out and `closed` carries `reason` only. A deleted comment keeps its place without text; a deleted user shows as `actor: null`.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("n" = i32, Path, description = "Issue number (shown as EG-<n>)"),
        ("cursor" = Option<String>, Query, description = "`next_cursor` of the previous page"),
        ("limit" = Option<i64>, Query, description = "Page size, 1 to 100 (default 25)"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtPlanningTimelinePage),
        (status = 400, description = "`invalid_input` or `invalid_cursor`", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:plan:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "No such issue in this workspace", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
pub(crate) async fn issue_timeline(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, n)): Path<(String, String)>,
    raw: RawQuery,
) -> DbtResult<Json<DbtPlanningTimelinePage>> {
    need_read(&st, &ctx).await?;
    let n = number(&n, "issue number")?;
    let p = parse_query(raw);
    let limit = limit(&p)?;
    let cursor = match value(&p, "cursor") {
        Some(c) if !c.is_empty() => Some(decode_cursor(&c)?),
        _ => None,
    };
    let reader = Reader::for_ctx(&st, &ctx).await?;
    let page = read::load_timeline(
        &st.planning.db,
        ctx.workspace_id.0,
        n,
        &reader,
        cursor,
        limit,
    )
    .await?;
    Ok(Json(page))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/plan/issues/{n}/comments",
    summary = "Comment on an issue",
    description = "Adds a comment; at most 10,000 characters, at most 2,000 comments per issue and 30 comments a minute by this person. Allowed on a closed issue.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("n" = i32, Path, description = "Issue number (shown as EG-<n>)"),
    ),
    request_body = DbtPlanningCreateComment,
    responses(
        (status = 201, description = "Created", body = DbtPlanningTimelineEntry),
        (status = 400, description = "Invalid body (`invalid_input`) or issue number", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:plan:write, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "No such issue in this workspace", body = ErrorBody),
        (status = 409, description = "`plan_limit_reached` (2,000 comments on the issue)", body = ErrorBody),
        (status = 422, description = "`plan_text_too_long` or `plan_too_many` (`details.field`, `details.max`), or `plan_person_not_allowed`", body = ErrorBody),
        (status = 429, description = "More than 30 comments a minute by this person", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
pub(crate) async fn create_comment(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, n)): Path<(String, String)>,
    raw_body: Result<Json<DbtPlanningCreateComment>, JsonRejection>,
) -> DbtResult<(StatusCode, Json<DbtPlanningTimelineEntry>)> {
    need_write(&st, &ctx).await?;
    let n = number(&n, "issue number")?;
    let req = body(raw_body)?;
    let ws = ctx.workspace_id.0;
    let by = ctx.principal.user_id.0;
    charge_comment(&st, ws, by)?;
    rules::check_comment(&req.body_md)?;
    let mut checked = Vec::new();
    mentioning::check_readers(&st, ws, by, "", &req.body_md, &mut checked).await?;
    let mut tx = st.planning.db.pool.begin().await.map_err(internal)?;
    let written = store::create_comment(&mut tx, ws, by, n, req.body_md, &checked).await?;
    tx.commit().await.map_err(internal)?;
    audit_comment(
        &st,
        &ctx,
        "dbt_plan_comment:create",
        written.id,
        written.issue_number,
    );
    let reader = Reader::for_ctx(&st, &ctx).await?;
    let entry = read::load_comment_entry(&st.planning.db, ws, written.id, &reader).await?;
    Ok((StatusCode::CREATED, Json(entry)))
}

#[utoipa::path(
    patch,
    path = "/api/ws/{workspace}/dbt/plan/comments/{comment}",
    summary = "Edit a comment",
    description = "Only the author may edit a comment; anyone else is 403 `plan_not_author`.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("comment" = Uuid, Path, description = "Comment id"),
    ),
    request_body = DbtPlanningUpdateComment,
    responses(
        (status = 200, description = "OK", body = DbtPlanningTimelineEntry),
        (status = 400, description = "Invalid body (`invalid_input`) or comment id", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:plan:write, or 403 `plan_not_author`", body = ErrorBody),
        (status = 404, description = "No such comment in this workspace", body = ErrorBody),
        (status = 422, description = "`plan_text_too_long` or `plan_too_many` (`details.field`, `details.max`), or `plan_person_not_allowed`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
pub(crate) async fn update_comment(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, comment)): Path<(String, String)>,
    raw_body: Result<Json<DbtPlanningUpdateComment>, JsonRejection>,
) -> DbtResult<Json<DbtPlanningTimelineEntry>> {
    need_write(&st, &ctx).await?;
    let id = uuid(&comment, "comment id")?;
    let req = body(raw_body)?;
    let ws = ctx.workspace_id.0;
    let by = ctx.principal.user_id.0;
    charge_comment(&st, ws, by)?;
    rules::check_comment(&req.body_md)?;
    // Only the author's own live comment is compared; the store answers every other case.
    let old: Option<String> = sqlx::query_scalar(
        "SELECT body_md FROM dbt.plan_timeline \
         WHERE workspace_id = $1 AND id = $2 AND actor = $3 AND kind = 'comment' \
           AND deleted_at IS NULL",
    )
    .bind(ws)
    .bind(id)
    .bind(by)
    .fetch_optional(&st.planning.db.pool)
    .await
    .map_err(internal)?;
    let mut checked = Vec::new();
    if let Some(old) = old {
        mentioning::check_readers(&st, ws, by, &old, &req.body_md, &mut checked).await?;
    }
    let mut tx = st.planning.db.pool.begin().await.map_err(internal)?;
    let written = store::update_comment(&mut tx, ws, by, id, req.body_md, &checked).await?;
    tx.commit().await.map_err(internal)?;
    audit_comment(
        &st,
        &ctx,
        "dbt_plan_comment:update",
        written.id,
        written.issue_number,
    );
    let reader = Reader::for_ctx(&st, &ctx).await?;
    let entry = read::load_comment_entry(&st.planning.db, ws, written.id, &reader).await?;
    Ok(Json(entry))
}

#[utoipa::path(
    delete,
    path = "/api/ws/{workspace}/dbt/plan/comments/{comment}",
    summary = "Delete a comment",
    description = "The author or someone with `dbt:manage`; anyone else is 403 `plan_not_author`. The comment keeps its place without text.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("comment" = Uuid, Path, description = "Comment id"),
    ),
    responses(
        (status = 204, description = "Deleted"),
        (status = 400, description = "Invalid comment id (`invalid_input`)", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:plan:write, or 403 `plan_not_author`", body = ErrorBody),
        (status = 404, description = "No such comment in this workspace", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
pub(crate) async fn delete_comment(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, comment)): Path<(String, String)>,
) -> DbtResult<StatusCode> {
    need_write(&st, &ctx).await?;
    let id = uuid(&comment, "comment id")?;
    let ws = ctx.workspace_id.0;
    let by = ctx.principal.user_id.0;
    let manages = egret_core::authz::require(&*st.pdp, &ctx, DBT_MANAGE)
        .await
        .is_ok();
    let mut tx = st.planning.db.pool.begin().await.map_err(internal)?;
    let removed = store::delete_comment(&mut tx, ws, by, id, manages).await?;
    tx.commit().await.map_err(internal)?;
    audit_comment(
        &st,
        &ctx,
        "dbt_plan_comment:delete",
        removed.id,
        removed.issue_number,
    );
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/plan/people",
    summary = "Search people to assign or mention",
    description = "People who can read plans of the workspace: members through a group, not inactive or service accounts. A name matches everybody called that; at most 10 people. `q` is at most 100 characters. An equal display name gets a `hint`, never the email.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("q" = Option<String>, Query, description = "Search text (at most 100 characters)"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtPlanningPersonList),
        (status = 400, description = "`invalid_input` (search text over 100 characters)", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:plan:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
pub(crate) async fn list_people(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    raw: RawQuery,
) -> DbtResult<Json<DbtPlanningPersonList>> {
    need_read(&st, &ctx).await?;
    let p = parse_query(raw);
    let q = value(&p, "q");
    if let Some(q) = &q {
        if q.chars().count() > 100 {
            return Err(PlanError::Invalid("q must be at most 100 characters".into()).into());
        }
        if q.contains('\0') {
            return Err(PlanError::Invalid("q must not contain a NUL character".into()).into());
        }
    }
    let people = people::search_people(&st, ctx.workspace_id.0, q.as_deref()).await?;
    Ok(Json(DbtPlanningPersonList { people }))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/plan/issues/{n}/read",
    summary = "Mark an issue as read",
    description = "Marks the caller's own notices of this issue (mentions and assignments) as read, so that no mail follows for them. Changes nothing anybody else sees.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("n" = i32, Path, description = "Issue number (shown as EG-<n>)"),
    ),
    responses(
        (status = 204, description = "Marked"),
        (status = 400, description = "Invalid issue number (`invalid_input`)", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:plan:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "No such issue in this workspace", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
pub(crate) async fn read_issue(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, n)): Path<(String, String)>,
) -> DbtResult<StatusCode> {
    need_read(&st, &ctx).await?;
    let n = number(&n, "issue number")?;
    let ws = ctx.workspace_id.0;
    let id: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM dbt.plan_issues \
         WHERE workspace_id = $1 AND number = $2 AND deleted_at IS NULL",
    )
    .bind(ws)
    .bind(n)
    .fetch_optional(&st.planning.db.pool)
    .await
    .map_err(internal)?;
    let Some(id) = id else {
        return Err(StoreError::NotFound.into());
    };
    notices::mark_issue_read(&st.planning.db.pool, ws, id, ctx.principal.user_id.0)
        .await
        .map_err(internal)?;
    Ok(StatusCode::NO_CONTENT)
}
