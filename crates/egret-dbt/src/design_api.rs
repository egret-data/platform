//! Designs (PR 22, G17): a reviewed document per pipeline, stored in the database as numbered
//! revisions. The state machine is `draft → in_review → approved | rejected`; see
//! `egret-dbt-api::designs` for the shapes and `docs` for the people rules.
//!
//! Order of checks: 401 → 403 (module, permission) → 404 → 422 (body) → 409 (state, stale,
//! in use) → 403 (`design_not_editor`, `design_self_approval`).

use axum::body::Bytes;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, RawQuery, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use egret_core::http::ErrorBody;
use egret_core::{Error, WorkspaceContext, WorkspacePath};
use egret_dbt_api::*;
use egret_workspace::context::WsContext;
use sqlx::FromRow;
use uuid::Uuid;

use crate::change_api::need_to;
use crate::design_store::get as load;
use crate::design_store::*;
use crate::error::{DbtApiError, DbtHttpError, DbtResult};
use crate::routes::DbtState;
use crate::{DBT_CR_READ, DBT_DESIGN_APPROVE, DBT_DESIGN_READ, DBT_DESIGN_WRITE, DBT_MANAGE};

const P: &str = "/ws/{workspace}/dbt/projects/{id}/designs";
const MAX_TITLE: usize = 200;
const MAX_OWNERS: usize = 10;
const MAX_PIPELINES: usize = 50;
const MAX_PIPELINE_NAME: usize = 200;
const MAX_NOTE: usize = 2000;
const MAX_COMMENT: usize = 10_000;
const DEFAULT_LIMIT: i64 = 25;

/// The text of revision 1 of a `pipeline` design.
pub(crate) const PIPELINE_TEMPLATE: &str = "\
## Goal
<!-- What this pipeline delivers and why, in one or two sentences. -->

## Consumers and deadline
<!-- Who uses it, by when it must be ready (SLA). -->

## Sources
<!-- Tables, files or APIs it reads, and how they arrive. -->

## Target models and grain
<!-- The models it produces; one row per … -->

## Pipeline sketch
<!-- Steps in order, schedule, backfill needs. -->

## Risks and open questions
<!-- Late data, schema changes, cost. -->
";

pub fn design_router() -> Router<DbtState> {
    Router::new()
        .route("/ws/{workspace}/dbt/designs", get(list_designs))
        .route(P, get(list_project_designs).post(create_design))
        .route(
            &format!("{P}/{{name}}"),
            get(get_design).put(update_design).delete(delete_design),
        )
        .route(&format!("{P}/{{name}}/submit"), post(submit_design))
        .route(&format!("{P}/{{name}}/withdraw"), post(withdraw_design))
        .route(&format!("{P}/{{name}}/reopen"), post(reopen_design))
        .route(&format!("{P}/{{name}}/approve"), post(approve_design))
        .route(&format!("{P}/{{name}}/reject"), post(reject_design))
        .route(
            &format!("{P}/{{name}}/comments"),
            get(list_design_comments).post(create_design_comment),
        )
        .route(&format!("{P}/{{name}}/history"), get(list_design_history))
        .route(&format!("{P}/{{name}}/export"), get(export_design))
}

// ── errors ──────────────────────────────────────────────────────────────────

fn refuse(
    status: StatusCode,
    code: &'static str,
    msg: impl Into<String>,
    details: serde_json::Value,
) -> DbtApiError {
    DbtApiError::Domain(DbtHttpError::design(status, code, msg, details))
}

fn invalid(code: &'static str, msg: &str, field: &str) -> DbtApiError {
    refuse(
        StatusCode::UNPROCESSABLE_ENTITY,
        code,
        msg,
        serde_json::json!({ "field": field }),
    )
}

fn bad_state(from: &str, action: &str) -> DbtApiError {
    refuse(
        StatusCode::CONFLICT,
        codes::DESIGN_BAD_STATE,
        format!("a design that is {from} cannot be {action}"),
        serde_json::json!({ "from": from, "action": action }),
    )
}

fn not_editor() -> DbtApiError {
    refuse(
        StatusCode::FORBIDDEN,
        codes::DESIGN_NOT_EDITOR,
        "Only the author, an owner or a project manager can change this design",
        serde_json::json!({}),
    )
}

fn self_approval() -> DbtApiError {
    refuse(
        StatusCode::FORBIDDEN,
        codes::DESIGN_SELF_APPROVAL,
        "You wrote or submitted this design, so you cannot decide on it",
        serde_json::json!({}),
    )
}

fn bad(msg: &str) -> DbtApiError {
    Error::InvalidInput(msg.into()).into()
}

fn json_body<T>(r: Result<Json<T>, JsonRejection>) -> DbtResult<T> {
    r.map(|Json(v)| v).map_err(|e| {
        let text = e.body_text();
        // axum prefixes the failing field path: "…into the target type: deadline: <why>".
        if text
            .split_once("target type: ")
            .is_some_and(|(_, rest)| rest.starts_with("deadline:"))
        {
            invalid(
                codes::DESIGN_DEADLINE_INVALID,
                "the deadline is not a date (YYYY-MM-DD)",
                "deadline",
            )
        } else {
            Error::InvalidInput(format!("invalid request body: {text}")).into()
        }
    })
}

fn audit(st: &DbtState, ctx: &WorkspaceContext, action: &str, id: Uuid, detail: serde_json::Value) {
    st.audit.emit(egret_audit::mutation_for(
        &ctx.principal,
        Some(ctx.workspace_id.0),
        action,
        "dbt_design",
        Some(id.to_string()),
        detail,
    ));
}

// ── people and validation ───────────────────────────────────────────────────

async fn who(st: &DbtState, ctx: &WorkspaceContext) -> Who {
    let has =
        |p: &'static str| async move { egret_core::authz::require(&*st.pdp, ctx, p).await.is_ok() };
    Who {
        user: ctx.principal.user_id.0,
        manage: has(DBT_MANAGE).await,
        write: has(DBT_DESIGN_WRITE).await,
        approve: has(DBT_DESIGN_APPROVE).await,
        cr_read: has(DBT_CR_READ).await,
    }
}

fn valid_name(n: &str) -> bool {
    let mut cs = n.chars();
    n != "new"
        && n.len() <= 63
        && cs
            .next()
            .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && cs.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

fn clean_title(t: &str) -> DbtResult<String> {
    let t = t.trim();
    if t.is_empty() || t.chars().count() > MAX_TITLE {
        return Err(invalid(
            codes::DESIGN_INVALID_TITLE,
            "the title is 1 to 200 characters",
            "title",
        ));
    }
    Ok(t.to_string())
}

fn clean_body(b: &str) -> DbtResult<String> {
    if b.len() > MAX_BODY {
        return Err(refuse(
            StatusCode::UNPROCESSABLE_ENTITY,
            codes::DESIGN_BODY_TOO_LARGE,
            "the design is over 262144 bytes",
            serde_json::json!({ "max_bytes": MAX_BODY }),
        ));
    }
    Ok(normalize(b))
}

fn clean_pipelines(p: &[String]) -> DbtResult<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for n in p {
        let n = n.trim();
        if n.is_empty() {
            continue;
        }
        if n.chars().count() > MAX_PIPELINE_NAME {
            return Err(invalid(
                codes::DESIGN_TOO_MANY_ITEMS,
                "a pipeline name is up to 200 characters",
                "pipelines",
            ));
        }
        if !out.iter().any(|o| o == n) {
            out.push(n.to_string());
        }
    }
    if out.len() > MAX_PIPELINES {
        return Err(invalid(
            codes::DESIGN_TOO_MANY_ITEMS,
            "a design names at most 50 pipelines",
            "pipelines",
        ));
    }
    Ok(out)
}

async fn clean_owners(st: &DbtState, ws: Uuid, owners: &[Uuid]) -> DbtResult<Vec<Uuid>> {
    let mut out: Vec<Uuid> = Vec::new();
    for o in owners {
        if !out.contains(o) {
            out.push(*o);
        }
    }
    if out.len() > MAX_OWNERS {
        return Err(invalid(
            codes::DESIGN_TOO_MANY_ITEMS,
            "a design has at most 10 owners",
            "owners",
        ));
    }
    let mut missing = Vec::new();
    for o in &out {
        if !st.changes.is_workspace_user(ws, *o).await? {
            missing.push(*o);
        }
    }
    if !missing.is_empty() {
        return Err(refuse(
            StatusCode::UNPROCESSABLE_ENTITY,
            codes::DESIGN_OWNER_INVALID,
            "an owner is not a member of this workspace",
            serde_json::json!({ "user_ids": missing }),
        ));
    }
    Ok(out)
}

// ── reading ─────────────────────────────────────────────────────────────────

fn encode_cursor(at: DateTime<Utc>, id: Uuid) -> String {
    format!("{}.{}", at.timestamp_micros(), id)
}

fn decode_cursor(c: &str) -> Result<(DateTime<Utc>, Uuid), DbtApiError> {
    let invalid = || DbtApiError::Domain(DbtHttpError::InvalidCursor);
    let (a, b) = c.split_once('.').ok_or_else(invalid)?;
    let micros: i64 = a.parse().map_err(|_| invalid())?;
    let at = DateTime::from_timestamp_micros(micros).ok_or_else(invalid)?;
    Ok((at, b.parse().map_err(|_| invalid())?))
}

#[derive(Default)]
struct ListQ {
    project: Option<Uuid>,
    states: Vec<String>,
    owner: Option<Uuid>,
    mine: bool,
    needs: bool,
    q: Option<String>,
    limit: i64,
    cursor: Option<(DateTime<Utc>, Uuid)>,
}

fn flag(v: &str, what: &str) -> DbtResult<bool> {
    match v {
        "true" | "1" => Ok(true),
        "false" | "0" | "" => Ok(false),
        _ => Err(bad(&format!("invalid {what}"))),
    }
}

fn parse_list(raw: Option<&str>, with_project: bool) -> DbtResult<ListQ> {
    let mut q = ListQ {
        limit: DEFAULT_LIMIT,
        ..Default::default()
    };
    for (k, v) in url::form_urlencoded::parse(raw.unwrap_or_default().as_bytes()) {
        let v = v.into_owned();
        match k.as_ref() {
            "project" if with_project => {
                q.project = Some(v.parse().map_err(|_| bad("invalid project"))?)
            }
            "state" => {
                for s in v.split(',').filter(|s| !s.is_empty()) {
                    if !matches!(s, "draft" | "in_review" | "approved" | "rejected") {
                        return Err(bad("invalid state"));
                    }
                    q.states.push(s.to_string());
                }
            }
            "owner" => q.owner = Some(v.parse().map_err(|_| bad("invalid owner"))?),
            "mine" => q.mine = flag(&v, "mine")?,
            "needs_my_decision" => q.needs = flag(&v, "needs_my_decision")?,
            "q" => {
                if v.chars().count() > 100 {
                    return Err(bad("q is up to 100 characters"));
                }
                q.q = Some(v).filter(|s| !s.is_empty());
            }
            "limit" => {
                q.limit = v
                    .parse::<i64>()
                    .map_err(|_| bad("invalid limit"))?
                    .clamp(1, 100)
            }
            "cursor" => q.cursor = Some(decode_cursor(&v)?),
            _ => {}
        }
    }
    Ok(q)
}

/// `$1` workspace, `$2` project, `$3` states, `$4` owner, `$5` mine, `$6` caller, `$7` needs my
/// decision, `$8` caller may approve, `$9` text.
const FILTER: &str = " WHERE p.workspace_id = $1 AND ($2::uuid IS NULL OR d.project_id = $2) \
    AND ($3::text[] IS NULL OR d.state = ANY($3)) \
    AND ($4::uuid IS NULL OR $4 = ANY(d.owners)) \
    AND (NOT $5::bool OR d.created_by = $6::uuid OR $6::uuid = ANY(d.owners)) \
    AND (NOT $7::bool OR ($8::bool AND d.state = 'in_review' \
         AND d.created_by IS DISTINCT FROM $6::uuid AND d.submitted_by IS DISTINCT FROM $6::uuid)) \
    AND ($9::text IS NULL OR strpos(lower(d.name), lower($9)) > 0 \
         OR strpos(lower(d.title), lower($9)) > 0)";

macro_rules! bind_filter {
    ($query:expr, $ws:expr, $q:expr, $states:expr, $who:expr) => {
        $query
            .bind($ws)
            .bind($q.project)
            .bind($states)
            .bind($q.owner)
            .bind($q.mine)
            .bind($who.user)
            .bind($q.needs)
            .bind($who.approve)
            .bind($q.q.clone())
    };
}

async fn page(
    st: &DbtState,
    ctx: &WorkspaceContext,
    mut q: ListQ,
    project: Option<Uuid>,
) -> DbtResult<DbtDesignPage> {
    let ws = ctx.workspace_id.0;
    let w = who(st, ctx).await;
    if project.is_some() {
        q.project = project;
    }
    let pool = &st.projects.db().pool;
    let states: Option<Vec<String>> = (!q.states.is_empty()).then(|| q.states.clone());
    let sql = format!(
        "{}{FILTER} AND ($10::timestamptz IS NULL OR (d.updated_at, d.id) < ($10, $11)) \
         ORDER BY d.updated_at DESC, d.id DESC LIMIT $12",
        select()
    );
    let mut rows: Vec<DesignRow> = bind_filter!(
        sqlx::query_as::<_, DesignRow>(sqlx::AssertSqlSafe(sql)),
        ws,
        q,
        states,
        w
    )
    .bind(q.cursor.map(|c| c.0))
    .bind(q.cursor.map(|c| c.1).unwrap_or_else(Uuid::nil))
    .bind(q.limit + 1)
    .fetch_all(pool)
    .await
    .map_err(internal)?;
    let next = (rows.len() as i64 > q.limit).then(|| {
        rows.truncate(q.limit as usize);
        let l = rows.last().expect("limit >= 1");
        encode_cursor(l.updated_at, l.id)
    });
    let ids: Vec<Uuid> = rows.iter().flat_map(|r| r.owners.clone()).collect();
    let names = names(st, &ids).await?;
    let mut cache = Default::default();
    let mut items = Vec::with_capacity(rows.len());
    for r in &rows {
        let asks = gate_asks(st, ws, r.project_id, &mut cache).await?;
        items.push(list_item(r, &w, &names, asks));
    }
    let counts_sql = format!(
        "SELECT d.state, count(*)::int, \
           count(*) FILTER (WHERE $8::bool AND d.state = 'in_review' \
             AND d.created_by IS DISTINCT FROM $6::uuid \
             AND d.submitted_by IS DISTINCT FROM $6::uuid)::int \
         FROM dbt.designs d JOIN dbt.projects p ON p.id = d.project_id{FILTER} GROUP BY d.state"
    );
    let none: Option<Vec<String>> = None;
    let counted: Vec<(String, i32, i32)> = bind_filter!(
        sqlx::query_as::<_, (String, i32, i32)>(sqlx::AssertSqlSafe(counts_sql)),
        ws,
        q,
        none,
        w
    )
    .fetch_all(pool)
    .await
    .map_err(internal)?;
    let mut counts = DbtDesignCounts {
        draft: 0,
        in_review: 0,
        approved: 0,
        rejected: 0,
        needs_my_decision: 0,
    };
    for (s, n, m) in counted {
        match s.as_str() {
            "draft" => counts.draft = n,
            "in_review" => counts.in_review = n,
            "approved" => counts.approved = n,
            _ => counts.rejected = n,
        }
        counts.needs_my_decision += m;
    }
    Ok(DbtDesignPage {
        items,
        next_cursor: next,
        counts,
    })
}

#[derive(FromRow)]
struct RevRow {
    body_md: String,
    content_sha: String,
}

async fn revision_of(st: &DbtState, design: Uuid, rev: i32) -> DbtResult<Option<RevRow>> {
    sqlx::query_as(
        "SELECT body_md, content_sha FROM dbt.design_revisions WHERE design_id = $1 AND rev = $2",
    )
    .bind(design)
    .bind(rev)
    .fetch_optional(&st.projects.db().pool)
    .await
    .map_err(internal)
}

async fn cr_refs(st: &DbtState, r: &DesignRow, asks: bool) -> DbtResult<Vec<DbtDesignCrRef>> {
    let rows: Vec<(i32, String, String)> = sqlx::query_as(
        "SELECT number, title, status FROM dbt.change_requests WHERE design_id = $1 \
         ORDER BY updated_at DESC, id DESC",
    )
    .bind(r.id)
    .fetch_all(&st.projects.db().pool)
    .await
    .map_err(internal)?;
    Ok(rows
        .into_iter()
        .map(|(number, title, status)| DbtDesignCrRef {
            number,
            title,
            status: cr_status_of(&status),
            gate_met: asks.then_some(r.state == "approved"),
        })
        .collect())
}

async fn detail(
    st: &DbtState,
    ctx: &WorkspaceContext,
    r: DesignRow,
    revision: Option<i32>,
) -> DbtResult<DbtDesignDetailDto> {
    let w = who(st, ctx).await;
    let rev = revision.unwrap_or(r.current_revision);
    let body = revision_of(st, r.id, rev).await?.ok_or_else(|| {
        refuse(
            StatusCode::NOT_FOUND,
            codes::DESIGN_REVISION_NOT_FOUND,
            "the design has no such revision",
            serde_json::json!({ "revision": rev }),
        )
    })?;
    let names = names(st, &r.owners).await?;
    let asks = gate_asks(
        st,
        ctx.workspace_id.0,
        r.project_id,
        &mut Default::default(),
    )
    .await?;
    let crs = if w.cr_read {
        cr_refs(st, &r, asks).await?
    } else {
        Vec::new()
    };
    let design = list_item(&r, &w, &names, asks);
    Ok(DbtDesignDetailDto {
        design,
        body_md: body.body_md,
        content_sha: body.content_sha,
        revision: rev,
        path: path_of(&r.name),
        submitted_revision: r.submitted_revision,
        submitted_by: user_ref(r.submitted_by, r.submitted_by_name.clone()),
        approved_by: user_ref(r.approved_by, r.approved_by_name.clone()),
        approved_at: r.approved_at,
        rejected_reason: r.rejected_reason.clone(),
        rejected_by: user_ref(r.rejected_by, r.rejected_by_name.clone()),
        rejected_at: r.rejected_at,
        change_requests: crs,
        viewer: viewer(&r, &w),
    })
}

// ── writing ─────────────────────────────────────────────────────────────────

type Tx<'a> = sqlx::Transaction<'a, sqlx::Postgres>;

async fn lock(tx: &mut Tx<'_>, ws: Uuid, project: Uuid, name: &str) -> DbtResult<DesignRow> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{} WHERE p.workspace_id = $1 AND d.project_id = $2 AND d.name = $3 FOR UPDATE OF d",
        select()
    )))
    .bind(ws)
    .bind(project)
    .bind(name)
    .fetch_optional(&mut **tx)
    .await
    .map_err(internal)?
    .ok_or_else(|| not_found(name))
}

#[allow(clippy::too_many_arguments)]
async fn push_event(
    tx: &mut Tx<'_>,
    design: Uuid,
    event: &str,
    actor: Option<Uuid>,
    revision: Option<i32>,
    sha: Option<&str>,
    data: serde_json::Value,
) -> DbtResult<()> {
    sqlx::query(
        "INSERT INTO dbt.design_comments (design_id, kind, author, event, revision, content_sha, data) \
         VALUES ($1, 'event', $2, $3, $4, $5, $6)",
    )
    .bind(design)
    .bind(actor)
    .bind(event)
    .bind(revision)
    .bind(sha)
    .bind(data)
    .execute(&mut **tx)
    .await
    .map_err(internal)?;
    Ok(())
}

async fn push_comment(tx: &mut Tx<'_>, design: Uuid, author: Uuid, body: &str) -> DbtResult<Uuid> {
    sqlx::query_scalar(
        "INSERT INTO dbt.design_comments (design_id, kind, author, body_md) \
         VALUES ($1, 'comment', $2, $3) RETURNING id",
    )
    .bind(design)
    .bind(author)
    .bind(body)
    .fetch_one(&mut **tx)
    .await
    .map_err(internal)
}

async fn rev_sha(tx: &mut Tx<'_>, design: Uuid, rev: i32) -> DbtResult<String> {
    sqlx::query_scalar(
        "SELECT content_sha FROM dbt.design_revisions WHERE design_id = $1 AND rev = $2",
    )
    .bind(design)
    .bind(rev)
    .fetch_one(&mut **tx)
    .await
    .map_err(internal)
}

/// Records that a change request linked or unlinked the design (its history).
pub(crate) async fn note_link(
    tx: &mut sqlx::PgConnection,
    design: Uuid,
    actor: Uuid,
    linked: bool,
    number: i32,
) -> DbtResult<()> {
    sqlx::query(
        "INSERT INTO dbt.design_comments (design_id, kind, author, event, data) \
         VALUES ($1, 'event', $2, $3, $4)",
    )
    .bind(design)
    .bind(actor)
    .bind(if linked { "linked_cr" } else { "unlinked_cr" })
    .bind(serde_json::json!({ "number": number }))
    .execute(tx)
    .await
    .map_err(internal)?;
    Ok(())
}

/// A design named by a change request: found in the change request's project, or refused with
/// `design_project_mismatch` when the name exists only in another project of the workspace.
pub(crate) async fn for_link(
    st: &DbtState,
    ws: Uuid,
    project: Uuid,
    name: &str,
) -> DbtResult<DesignRow> {
    if let Some(d) = find(st, ws, project, name).await? {
        return Ok(d);
    }
    let other: Option<Uuid> = sqlx::query_scalar(
        "SELECT d.project_id FROM dbt.designs d JOIN dbt.projects p ON p.id = d.project_id \
         WHERE p.workspace_id = $1 AND d.name = $2 AND d.project_id <> $3 \
         ORDER BY d.created_at LIMIT 1",
    )
    .bind(ws)
    .bind(name)
    .bind(project)
    .fetch_optional(&st.projects.db().pool)
    .await
    .map_err(internal)?;
    match other {
        Some(p) => Err(refuse(
            StatusCode::CONFLICT,
            codes::DESIGN_PROJECT_MISMATCH,
            "the design belongs to another project",
            serde_json::json!({ "design_project_id": p }),
        )),
        None => Err(not_found(name)),
    }
}

async fn project_ok(st: &DbtState, ctx: &WorkspaceContext, id: Uuid) -> DbtResult<()> {
    st.projects.get(ctx.workspace_id.0, id).await?;
    Ok(())
}

// ── handlers ────────────────────────────────────────────────────────────────

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/designs",
    summary = "List designs of the workspace",
    description = "Most recently updated first, cursor pagination. `counts` ignore the `state` filter and honour the others.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("project" = Option<Uuid>, Query, description = "Only this project"),
        ("state" = Option<String>, Query, description = "Comma list of `draft`, `in_review`, `approved`, `rejected`"),
        ("owner" = Option<Uuid>, Query, description = "Only designs this user owns"),
        ("mine" = Option<bool>, Query, description = "Only designs the caller wrote or owns"),
        ("needs_my_decision" = Option<bool>, Query, description = "Only designs in review that the caller may approve or reject"),
        ("q" = Option<String>, Query, description = "Up to 100 characters; case-insensitive part of the name or title"),
        ("limit" = Option<u32>, Query, description = "Page size, 1 to 100 (default 25)"),
        ("cursor" = Option<String>, Query, description = "`next_cursor` of the previous page"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtDesignPage),
        (status = 400, description = "`invalid_cursor`, or a malformed filter", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:design:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn list_designs(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path(_ws): Path<String>,
    RawQuery(raw): RawQuery,
) -> DbtResult<Json<DbtDesignPage>> {
    need_to(&st, &ctx, DBT_DESIGN_READ, "list designs").await?;
    let q = parse_list(raw.as_deref(), true)?;
    Ok(Json(page(&st, &ctx, q, None).await?))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/designs",
    summary = "List designs of a project",
    description = "Same filters as the workspace list, without `project`.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("state" = Option<String>, Query, description = "Comma list of `draft`, `in_review`, `approved`, `rejected`"),
        ("owner" = Option<Uuid>, Query, description = "Only designs this user owns"),
        ("mine" = Option<bool>, Query, description = "Only designs the caller wrote or owns"),
        ("needs_my_decision" = Option<bool>, Query, description = "Only designs in review that the caller may approve or reject"),
        ("q" = Option<String>, Query, description = "Up to 100 characters; case-insensitive part of the name or title"),
        ("limit" = Option<u32>, Query, description = "Page size, 1 to 100 (default 25)"),
        ("cursor" = Option<String>, Query, description = "`next_cursor` of the previous page"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtDesignPage),
        (status = 400, description = "`invalid_cursor`, or a malformed filter", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:design:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn list_project_designs(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    RawQuery(raw): RawQuery,
) -> DbtResult<Json<DbtDesignPage>> {
    need_to(&st, &ctx, DBT_DESIGN_READ, "list designs").await?;
    project_ok(&st, &ctx, id).await?;
    let q = parse_list(raw.as_deref(), false)?;
    Ok(Json(page(&st, &ctx, q, Some(id)).await?))
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/designs",
    summary = "Create a design",
    description = "A draft with revision 1 from the template (`pipeline`: six sections; `blank`: empty) or from `body_md`. `owners` defaults to the caller. Audited.",
    tag = "dbt",
    params(WorkspacePath, ("id" = Uuid, Path, description = "Project id")),
    request_body = DbtCreateDesignRequest,
    responses(
        (status = 201, description = "Created", body = DbtDesignDetailDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:design:write, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project not found", body = ErrorBody),
        (status = 409, description = "`design_exists` (`details.name`)", body = ErrorBody),
        (status = 422, description = "`design_invalid_name`, `design_invalid_title`, `design_deadline_invalid`, `design_too_many_items` (`details.field`); `design_owner_invalid` (`details.user_ids`); `design_body_too_large` (`details.max_bytes`)", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn create_design(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id)): Path<(String, Uuid)>,
    body: Result<Json<DbtCreateDesignRequest>, JsonRejection>,
) -> DbtResult<(StatusCode, Json<DbtDesignDetailDto>)> {
    need_to(&st, &ctx, DBT_DESIGN_WRITE, "create designs").await?;
    let req = json_body(body)?;
    let ws = ctx.workspace_id.0;
    project_ok(&st, &ctx, id).await?;
    let user = ctx.principal.user_id.0;
    let name = req.name.trim().to_string();
    if !valid_name(&name) {
        return Err(invalid(
            codes::DESIGN_INVALID_NAME,
            "the name is lowercase letters, digits, - and _ (up to 63), and is not `new`",
            "name",
        ));
    }
    let title = clean_title(&req.title)?;
    let text = match (&req.body_md, req.template) {
        (Some(b), _) => b.clone(),
        (None, DbtDesignTemplate::Pipeline) => PIPELINE_TEMPLATE.to_string(),
        (None, DbtDesignTemplate::Blank) => String::new(),
    };
    let text = clean_body(&text)?;
    let pipelines = clean_pipelines(req.pipelines.as_deref().unwrap_or_default())?;
    let owners = match &req.owners {
        Some(o) => clean_owners(&st, ws, o).await?,
        None => vec![user],
    };
    if find(&st, ws, id, &name).await?.is_some() {
        return Err(exists(&name));
    }
    let sha = sha_of(&text);
    let mut tx = st.projects.db().pool.begin().await.map_err(internal)?;
    let did: Result<Uuid, sqlx::Error> = sqlx::query_scalar(
        "INSERT INTO dbt.designs (project_id, name, title, owners, deadline, pipelines, created_by) \
         VALUES ($1, $2, $3, $4, $5, $6, $7) RETURNING id",
    )
    .bind(id)
    .bind(&name)
    .bind(&title)
    .bind(&owners)
    .bind(req.deadline)
    .bind(&pipelines)
    .bind(user)
    .fetch_one(&mut *tx)
    .await;
    let did = match did {
        Ok(d) => d,
        Err(sqlx::Error::Database(e)) if e.is_unique_violation() => return Err(exists(&name)),
        Err(e) => return Err(internal(e)),
    };
    sqlx::query(
        "INSERT INTO dbt.design_revisions (design_id, rev, body_md, content_sha, author) \
         VALUES ($1, 1, $2, $3, $4)",
    )
    .bind(did)
    .bind(&text)
    .bind(&sha)
    .bind(user)
    .execute(&mut *tx)
    .await
    .map_err(internal)?;
    push_event(
        &mut tx,
        did,
        "created",
        Some(user),
        Some(1),
        Some(&sha),
        serde_json::json!({ "template": req.template }),
    )
    .await?;
    tx.commit().await.map_err(internal)?;
    audit(
        &st,
        &ctx,
        "dbt_design:create",
        did,
        serde_json::json!({ "project": id, "name": name }),
    );
    let row = load(&st, ws, id, &name).await?;
    Ok((
        StatusCode::CREATED,
        Json(detail(&st, &ctx, row, None).await?),
    ))
}

fn exists(name: &str) -> DbtApiError {
    refuse(
        StatusCode::CONFLICT,
        codes::DESIGN_EXISTS,
        "a design with this name already exists in the project",
        serde_json::json!({ "name": name }),
    )
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/designs/{name}",
    summary = "Get a design",
    description = "With `revision`, `body_md` and `content_sha` are those of that revision and every other field is current.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("name" = String, Path, description = "Design name"),
        ("revision" = Option<i32>, Query, description = "An older revision"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtDesignDetailDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:design:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project, `design_not_found` or `design_revision_not_found`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn get_design(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, name)): Path<(String, Uuid, String)>,
    RawQuery(raw): RawQuery,
) -> DbtResult<Json<DbtDesignDetailDto>> {
    need_to(&st, &ctx, DBT_DESIGN_READ, "read designs").await?;
    project_ok(&st, &ctx, id).await?;
    let mut revision = None;
    for (k, v) in url::form_urlencoded::parse(raw.unwrap_or_default().as_bytes()) {
        if k == "revision" {
            revision = Some(v.parse::<i32>().map_err(|_| bad("invalid revision"))?);
        }
    }
    let row = load(&st, ctx.workspace_id.0, id, &name).await?;
    Ok(Json(detail(&st, &ctx, row, revision).await?))
}

#[utoipa::path(
    put,
    path = "/api/ws/{workspace}/dbt/projects/{id}/designs/{name}",
    summary = "Edit a design",
    description = "Only in `draft` or `rejected`, by the author, an owner or `dbt:manage` holding `dbt:design:write`. Absent fields stay. A new revision is made only when the body changed. Audited.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("name" = String, Path, description = "Design name"),
    ),
    request_body = DbtUpdateDesignRequest,
    responses(
        (status = 200, description = "OK", body = DbtDesignDetailDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:design:write, or the module is disabled; `design_not_editor`", body = ErrorBody),
        (status = 404, description = "Project or `design_not_found`", body = ErrorBody),
        (status = 409, description = "`design_stale` (`details.current_revision`, `current_sha`); `design_bad_state`", body = ErrorBody),
        (status = 422, description = "As for create", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn update_design(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, name)): Path<(String, Uuid, String)>,
    body: Result<Json<DbtUpdateDesignRequest>, JsonRejection>,
) -> DbtResult<Json<DbtDesignDetailDto>> {
    need_to(&st, &ctx, DBT_DESIGN_WRITE, "edit designs").await?;
    let req = json_body(body)?;
    let ws = ctx.workspace_id.0;
    project_ok(&st, &ctx, id).await?;
    let w = who(&st, &ctx).await;
    let mut tx = st.projects.db().pool.begin().await.map_err(internal)?;
    let d = lock(&mut tx, ws, id, &name).await?;
    // 422
    let title = req.title.as_deref().map(clean_title).transpose()?;
    let body = req.body_md.as_deref().map(clean_body).transpose()?;
    let pipelines = req.pipelines.as_deref().map(clean_pipelines).transpose()?;
    let owners = match &req.owners {
        Some(o) => Some(clean_owners(&st, ws, o).await?),
        None => None,
    };
    // 409, then 403
    if !matches!(d.state.as_str(), "draft" | "rejected") {
        return Err(bad_state(&d.state, "update"));
    }
    let cur_sha = rev_sha(&mut tx, d.id, d.current_revision).await?;
    if req.base_revision != d.current_revision {
        return Err(refuse(
            StatusCode::CONFLICT,
            codes::DESIGN_STALE,
            "the design changed since you opened it",
            serde_json::json!({
                "current_revision": d.current_revision,
                "current_sha": cur_sha,
            }),
        ));
    }
    if !w.is_editor(&d) {
        return Err(not_editor());
    }
    let mut changed: Vec<&str> = Vec::new();
    let mut revision = d.current_revision;
    let mut sha = cur_sha.clone();
    if let Some(b) = &body {
        let new_sha = sha_of(b);
        if new_sha != cur_sha {
            revision += 1;
            sqlx::query(
                "INSERT INTO dbt.design_revisions (design_id, rev, body_md, content_sha, author) \
                 VALUES ($1, $2, $3, $4, $5)",
            )
            .bind(d.id)
            .bind(revision)
            .bind(b)
            .bind(&new_sha)
            .bind(w.user)
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
            sha = new_sha;
            changed.push("body");
        }
    }
    let new_title = title.filter(|t| *t != d.title);
    if new_title.is_some() {
        changed.push("title");
    }
    let new_owners = owners.filter(|o| *o != d.owners);
    if new_owners.is_some() {
        changed.push("owners");
    }
    let new_pipes = pipelines.filter(|p| *p != d.pipelines);
    if new_pipes.is_some() {
        changed.push("pipelines");
    }
    let new_deadline = req.deadline.filter(|dl| *dl != d.deadline);
    if new_deadline.is_some() {
        changed.push("deadline");
    }
    if !changed.is_empty() {
        sqlx::query(
            "UPDATE dbt.designs SET current_revision = $2, \
               title = COALESCE($3, title), owners = COALESCE($4, owners), \
               pipelines = COALESCE($5, pipelines), \
               deadline = CASE WHEN $6 THEN $7 ELSE deadline END, updated_at = now() \
             WHERE id = $1",
        )
        .bind(d.id)
        .bind(revision)
        .bind(new_title)
        .bind(new_owners)
        .bind(new_pipes)
        .bind(new_deadline.is_some())
        .bind(new_deadline.flatten())
        .execute(&mut *tx)
        .await
        .map_err(internal)?;
        push_event(
            &mut tx,
            d.id,
            "edited",
            Some(w.user),
            Some(revision),
            Some(&sha),
            serde_json::json!({ "fields": changed }),
        )
        .await?;
    }
    tx.commit().await.map_err(internal)?;
    if !changed.is_empty() {
        audit(
            &st,
            &ctx,
            "dbt_design:update",
            d.id,
            serde_json::json!({ "name": name, "fields": changed, "revision": revision }),
        );
    }
    let row = load(&st, ws, id, &name).await?;
    Ok(Json(detail(&st, &ctx, row, None).await?))
}

#[utoipa::path(
    delete,
    path = "/api/ws/{workspace}/dbt/projects/{id}/designs/{name}",
    summary = "Delete a design",
    description = "Only in `draft` or `rejected`, and only while no change request links it. Revisions and comments go with it. Audited.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("name" = String, Path, description = "Design name"),
    ),
    responses(
        (status = 204, description = "Deleted"),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:design:write, or the module is disabled; `design_not_editor`", body = ErrorBody),
        (status = 404, description = "Project or `design_not_found`", body = ErrorBody),
        (status = 409, description = "`design_bad_state`; `design_in_use` (`details.change_requests`)", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn delete_design(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, name)): Path<(String, Uuid, String)>,
) -> DbtResult<StatusCode> {
    need_to(&st, &ctx, DBT_DESIGN_WRITE, "delete designs").await?;
    let ws = ctx.workspace_id.0;
    project_ok(&st, &ctx, id).await?;
    let w = who(&st, &ctx).await;
    let mut tx = st.projects.db().pool.begin().await.map_err(internal)?;
    let d = lock(&mut tx, ws, id, &name).await?;
    if !matches!(d.state.as_str(), "draft" | "rejected") {
        return Err(bad_state(&d.state, "delete"));
    }
    let linked: Vec<i32> = sqlx::query_scalar(
        "SELECT number FROM dbt.change_requests WHERE design_id = $1 ORDER BY number",
    )
    .bind(d.id)
    .fetch_all(&mut *tx)
    .await
    .map_err(internal)?;
    if !linked.is_empty() {
        return Err(in_use(&linked, w.cr_read));
    }
    if !w.is_editor(&d) {
        return Err(not_editor());
    }
    let gone = sqlx::query("DELETE FROM dbt.designs WHERE id = $1")
        .bind(d.id)
        .execute(&mut *tx)
        .await;
    match gone {
        Ok(_) => {}
        // A change request linked it between the check and the delete: the database refuses.
        Err(sqlx::Error::Database(e)) if e.is_foreign_key_violation() => {
            return Err(in_use(&[], w.cr_read))
        }
        Err(e) => return Err(internal(e)),
    }
    tx.commit().await.map_err(internal)?;
    audit(
        &st,
        &ctx,
        "dbt_design:delete",
        d.id,
        serde_json::json!({ "name": name }),
    );
    Ok(StatusCode::NO_CONTENT)
}

/// The change requests that link the design are listed only for someone who may read change
/// requests (`dbt:cr:read`); for anyone else the list is empty, as in `cr_refs`.
fn in_use(crs: &[i32], cr_read: bool) -> DbtApiError {
    let crs: &[i32] = if cr_read { crs } else { &[] };
    refuse(
        StatusCode::CONFLICT,
        codes::DESIGN_IN_USE,
        "change requests link this design",
        serde_json::json!({ "change_requests": crs }),
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Act {
    Submit,
    Withdraw,
    Reopen,
    Approve,
    Reject,
}

impl Act {
    fn word(self) -> &'static str {
        match self {
            Act::Submit => "submit",
            Act::Withdraw => "withdraw",
            Act::Reopen => "reopen",
            Act::Approve => "approve",
            Act::Reject => "reject",
        }
    }

    fn valid_from(self, state: &str) -> bool {
        match self {
            Act::Submit => matches!(state, "draft" | "rejected"),
            Act::Withdraw | Act::Approve | Act::Reject => state == "in_review",
            Act::Reopen => state == "approved",
        }
    }
}

/// The five state changes. `note` is the approve comment or the reject reason.
async fn transition(
    st: &DbtState,
    ctx: &WorkspaceContext,
    project: Uuid,
    name: &str,
    act: Act,
    note: Option<String>,
) -> DbtResult<DbtDesignDetailDto> {
    let ws = ctx.workspace_id.0;
    project_ok(st, ctx, project).await?;
    let w = who(st, ctx).await;
    let mut tx = st.projects.db().pool.begin().await.map_err(internal)?;
    let d = lock(&mut tx, ws, project, name).await?;
    // 422: the text that came with the request.
    let note = note.map(|n| n.trim().to_string());
    match act {
        Act::Reject => match note.as_deref() {
            None | Some("") => {
                return Err(invalid(
                    codes::DESIGN_REASON_REQUIRED,
                    "say what has to change",
                    "reason",
                ))
            }
            Some(n) if n.chars().count() > MAX_NOTE => {
                return Err(invalid(
                    codes::DESIGN_COMMENT_TOO_LONG,
                    "the reason is up to 2000 characters",
                    "reason",
                ))
            }
            _ => {}
        },
        Act::Approve
            if note
                .as_deref()
                .is_some_and(|n| n.chars().count() > MAX_NOTE) =>
        {
            return Err(invalid(
                codes::DESIGN_COMMENT_TOO_LONG,
                "the comment is up to 2000 characters",
                "comment",
            ));
        }
        _ => {}
    }
    // 409
    if !act.valid_from(&d.state) {
        return Err(bad_state(&d.state, act.word()));
    }
    if act == Act::Submit {
        let body: String = sqlx::query_scalar(
            "SELECT body_md FROM dbt.design_revisions WHERE design_id = $1 AND rev = $2",
        )
        .bind(d.id)
        .bind(d.current_revision)
        .fetch_one(&mut *tx)
        .await
        .map_err(internal)?;
        let b = body.trim();
        if b.is_empty() || b == PIPELINE_TEMPLATE.trim() {
            return Err(refuse(
                StatusCode::UNPROCESSABLE_ENTITY,
                codes::DESIGN_EMPTY,
                "write the design before you submit it",
                serde_json::json!({}),
            ));
        }
    }
    // 403
    match act {
        Act::Submit | Act::Withdraw | Act::Reopen => {
            if !w.is_editor(&d) {
                return Err(not_editor());
            }
        }
        Act::Approve | Act::Reject => {
            if d.created_by == Some(w.user) || d.submitted_by == Some(w.user) {
                return Err(self_approval());
            }
        }
    }
    let (sql, event) = match act {
        Act::Submit => (
            "UPDATE dbt.designs SET state = 'in_review', submitted_revision = current_revision, \
               submitted_by = $2, rejected_reason = NULL, rejected_by = NULL, rejected_at = NULL, \
               updated_at = now() WHERE id = $1",
            "submitted",
        ),
        Act::Withdraw => (
            "UPDATE dbt.designs SET state = 'draft', submitted_revision = NULL, submitted_by = NULL, \
               updated_at = now() WHERE id = $1 AND $2::uuid IS NOT NULL",
            "withdrawn",
        ),
        Act::Approve => (
            "UPDATE dbt.designs SET state = 'approved', \
               approved_revision = COALESCE(submitted_revision, current_revision), \
               approved_by = $2, approved_at = now(), updated_at = now() WHERE id = $1",
            "approved",
        ),
        Act::Reject => (
            "UPDATE dbt.designs SET state = 'rejected', rejected_by = $2, rejected_at = now(), \
               rejected_reason = $3, updated_at = now() WHERE id = $1",
            "rejected",
        ),
        Act::Reopen => (
            "UPDATE dbt.designs SET state = 'draft', approved_revision = NULL, approved_by = NULL, \
               approved_at = NULL, submitted_revision = NULL, submitted_by = NULL, \
               updated_at = now() WHERE id = $1 AND $2::uuid IS NOT NULL",
            "reopened",
        ),
    };
    let mut q = sqlx::query(sql).bind(d.id).bind(w.user);
    if act == Act::Reject {
        q = q.bind(note.clone());
    }
    q.execute(&mut *tx).await.map_err(internal)?;
    let revision = match act {
        Act::Approve => d.submitted_revision.unwrap_or(d.current_revision),
        _ => d.current_revision,
    };
    let sha = rev_sha(&mut tx, d.id, revision).await?;
    if let Some(n) = note.as_deref().filter(|n| !n.is_empty()) {
        push_comment(&mut tx, d.id, w.user, n).await?;
    }
    push_event(
        &mut tx,
        d.id,
        event,
        Some(w.user),
        Some(revision),
        Some(&sha),
        serde_json::json!({}),
    )
    .await?;
    tx.commit().await.map_err(internal)?;
    audit(
        st,
        ctx,
        &format!("dbt_design:{}", act.word()),
        d.id,
        serde_json::json!({ "name": name, "from": d.state, "revision": revision }),
    );
    let row = load(st, ws, project, name).await?;
    detail(st, ctx, row, None).await
}

macro_rules! action_doc {
    ($fn:ident, $path:literal, $summary:literal, $desc:literal, $perm:literal, $req:ty, $conflict:literal) => {
        #[utoipa::path(
            post,
            path = $path,
            summary = $summary,
            description = $desc,
            tag = "dbt",
            params(
                WorkspacePath,
                ("id" = Uuid, Path, description = "Project id"),
                ("name" = String, Path, description = "Design name"),
            ),
            request_body(content = $req, description = "May be left out"),
            responses(
                (status = 200, description = "OK", body = DbtDesignDetailDto),
                (status = 401, description = "Not authenticated", body = ErrorBody),
                (status = 403, description = $perm, body = ErrorBody),
                (status = 404, description = "Project or `design_not_found`", body = ErrorBody),
                (status = 409, description = $conflict, body = ErrorBody),
                (status = 422, description = "See the description", body = ErrorBody),
                (status = 500, description = "Internal error", body = ErrorBody),
            ),
        )]
        async fn $fn(
            State(st): State<DbtState>,
            WsContext(ctx): WsContext,
            Path((_ws, id, name)): Path<(String, Uuid, String)>,
            body: Bytes,
        ) -> DbtResult<Json<DbtDesignDetailDto>> {
            $fn::run(&st, &ctx, id, &name, body).await.map(Json)
        }
    };
}

fn optional_json<T: serde::de::DeserializeOwned + Default>(b: &Bytes) -> DbtResult<T> {
    if b.iter().all(u8::is_ascii_whitespace) {
        return Ok(T::default());
    }
    serde_json::from_slice(b).map_err(|e| bad(&format!("invalid request body: {e}")))
}

mod submit_design {
    use super::*;
    pub(super) async fn run(
        st: &DbtState,
        ctx: &WorkspaceContext,
        id: Uuid,
        name: &str,
        body: Bytes,
    ) -> DbtResult<DbtDesignDetailDto> {
        need_to(st, ctx, DBT_DESIGN_WRITE, "submit designs").await?;
        let _: DbtDesignActionRequest = optional_json(&body)?;
        transition(st, ctx, id, name, Act::Submit, None).await
    }
}
mod withdraw_design {
    use super::*;
    pub(super) async fn run(
        st: &DbtState,
        ctx: &WorkspaceContext,
        id: Uuid,
        name: &str,
        body: Bytes,
    ) -> DbtResult<DbtDesignDetailDto> {
        need_to(st, ctx, DBT_DESIGN_WRITE, "withdraw designs").await?;
        let _: DbtDesignActionRequest = optional_json(&body)?;
        transition(st, ctx, id, name, Act::Withdraw, None).await
    }
}
mod reopen_design {
    use super::*;
    pub(super) async fn run(
        st: &DbtState,
        ctx: &WorkspaceContext,
        id: Uuid,
        name: &str,
        body: Bytes,
    ) -> DbtResult<DbtDesignDetailDto> {
        need_to(st, ctx, DBT_DESIGN_WRITE, "reopen designs").await?;
        let _: DbtDesignActionRequest = optional_json(&body)?;
        transition(st, ctx, id, name, Act::Reopen, None).await
    }
}
mod approve_design {
    use super::*;
    pub(super) async fn run(
        st: &DbtState,
        ctx: &WorkspaceContext,
        id: Uuid,
        name: &str,
        body: Bytes,
    ) -> DbtResult<DbtDesignDetailDto> {
        need_to(st, ctx, DBT_DESIGN_APPROVE, "approve designs").await?;
        let req: DbtApproveDesignRequest = optional_json(&body)?;
        transition(st, ctx, id, name, Act::Approve, req.comment).await
    }
}
mod reject_design {
    use super::*;
    pub(super) async fn run(
        st: &DbtState,
        ctx: &WorkspaceContext,
        id: Uuid,
        name: &str,
        body: Bytes,
    ) -> DbtResult<DbtDesignDetailDto> {
        need_to(st, ctx, DBT_DESIGN_APPROVE, "reject designs").await?;
        // A missing or empty body is a missing reason, not a malformed request.
        let req: DbtRejectDesignRequest = if body.iter().all(u8::is_ascii_whitespace) {
            DbtRejectDesignRequest {
                reason: String::new(),
            }
        } else {
            serde_json::from_slice(&body).map_err(|e| bad(&format!("invalid request body: {e}")))?
        };
        transition(st, ctx, id, name, Act::Reject, Some(req.reason)).await
    }
}

action_doc!(
    submit_design,
    "/api/ws/{workspace}/dbt/projects/{id}/designs/{name}/submit",
    "Submit a design for review",
    "`draft` or `rejected` to `in_review`, by an editor of the design. The body must not be empty or the untouched template (`design_empty`, 422). Audited.",
    "Missing dbt:read or dbt:design:write, or the module is disabled; `design_not_editor`",
    DbtDesignActionRequest,
    "`design_bad_state` (`details.from`, `action`)"
);
action_doc!(
    withdraw_design,
    "/api/ws/{workspace}/dbt/projects/{id}/designs/{name}/withdraw",
    "Withdraw a design from review",
    "`in_review` to `draft`, by an editor of the design. Audited.",
    "Missing dbt:read or dbt:design:write, or the module is disabled; `design_not_editor`",
    DbtDesignActionRequest,
    "`design_bad_state` (`details.from`, `action`)"
);
action_doc!(
    reopen_design,
    "/api/ws/{workspace}/dbt/projects/{id}/designs/{name}/reopen",
    "Reopen an approved design",
    "`approved` to `draft`, by an editor of the design. The approval is gone, so change requests that link the design no longer meet the design requirement of the merge gate (`change_requests` on the answer lists them). Audited.",
    "Missing dbt:read or dbt:design:write, or the module is disabled; `design_not_editor`",
    DbtDesignActionRequest,
    "`design_bad_state` (`details.from`, `action`)"
);
action_doc!(
    approve_design,
    "/api/ws/{workspace}/dbt/projects/{id}/designs/{name}/approve",
    "Approve a design",
    "`in_review` to `approved`. Not for the design's author nor for whoever submitted it (`design_self_approval`). `comment` (up to 2000 characters, `design_comment_too_long`) is saved as a comment. Audited.",
    "Missing dbt:read or dbt:design:approve, or the module is disabled; `design_self_approval`",
    DbtApproveDesignRequest,
    "`design_bad_state` (`details.from`, `action`)"
);
action_doc!(
    reject_design,
    "/api/ws/{workspace}/dbt/projects/{id}/designs/{name}/reject",
    "Ask for changes on a design",
    "`in_review` to `rejected` (shown as \"Changes requested\"). `reason` is required (`design_reason_required`, 422) and also saved as a comment. Not for the author nor the submitter (`design_self_approval`). Audited.",
    "Missing dbt:read or dbt:design:approve, or the module is disabled; `design_self_approval`",
    DbtRejectDesignRequest,
    "`design_bad_state` (`details.from`, `action`)"
);

#[derive(FromRow)]
struct CommentRow {
    id: Uuid,
    kind: String,
    author: Option<Uuid>,
    author_name: Option<String>,
    event: Option<String>,
    body_md: Option<String>,
    revision: Option<i32>,
    content_sha: Option<String>,
    data: Option<serde_json::Value>,
    created_at: DateTime<Utc>,
}

type PageCursor = Option<(DateTime<Utc>, Uuid)>;

fn page_args(raw: Option<&str>) -> DbtResult<(i64, PageCursor)> {
    let q = parse_list(raw, false)?;
    Ok((q.limit, q.cursor))
}

const COMMENT_COLS: &str = "SELECT c.id, c.kind, c.author, \
    COALESCE(NULLIF(u.name, ''), u.id::text) AS author_name, c.event, c.body_md, c.revision, \
    c.content_sha, c.data, c.created_at \
    FROM dbt.design_comments c LEFT JOIN users u ON u.id = c.author WHERE c.design_id = $1";

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/designs/{name}/comments",
    summary = "List the comments of a design",
    description = "Comments and events, oldest first.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("name" = String, Path, description = "Design name"),
        ("limit" = Option<u32>, Query, description = "Page size, 1 to 100 (default 25)"),
        ("cursor" = Option<String>, Query, description = "`next_cursor` of the previous page"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtDesignCommentPage),
        (status = 400, description = "`invalid_cursor`", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:design:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project or `design_not_found`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn list_design_comments(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, name)): Path<(String, Uuid, String)>,
    RawQuery(raw): RawQuery,
) -> DbtResult<Json<DbtDesignCommentPage>> {
    need_to(&st, &ctx, DBT_DESIGN_READ, "read designs").await?;
    project_ok(&st, &ctx, id).await?;
    let (limit, cursor) = page_args(raw.as_deref())?;
    let d = load(&st, ctx.workspace_id.0, id, &name).await?;
    let mut rows: Vec<CommentRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{COMMENT_COLS} AND ($2::timestamptz IS NULL OR (c.created_at, c.id) > ($2, $3)) \
         ORDER BY c.created_at, c.id LIMIT $4"
    )))
    .bind(d.id)
    .bind(cursor.map(|c| c.0))
    .bind(cursor.map(|c| c.1).unwrap_or_else(Uuid::nil))
    .bind(limit + 1)
    .fetch_all(&st.projects.db().pool)
    .await
    .map_err(internal)?;
    let next = (rows.len() as i64 > limit).then(|| {
        rows.truncate(limit as usize);
        let l = rows.last().expect("limit >= 1");
        encode_cursor(l.created_at, l.id)
    });
    Ok(Json(DbtDesignCommentPage {
        items: rows.into_iter().map(comment_dto).collect(),
        next_cursor: next,
    }))
}

fn comment_dto(r: CommentRow) -> DbtDesignCommentDto {
    let mut data = r.data;
    // The revision an event is about is part of its data too, for the Discussion tab.
    if let (Some(rev), Some(serde_json::Value::Object(m))) = (r.revision, data.as_mut()) {
        m.entry("revision").or_insert(serde_json::json!(rev));
    }
    DbtDesignCommentDto {
        id: r.id,
        kind: if r.kind == "event" {
            DbtDesignCommentKind::Event
        } else {
            DbtDesignCommentKind::Comment
        },
        author: user_ref(r.author, r.author_name),
        event: r.event.as_deref().and_then(event_of),
        body_md: r.body_md,
        data,
        created_at: r.created_at,
    }
}

#[utoipa::path(
    post,
    path = "/api/ws/{workspace}/dbt/projects/{id}/designs/{name}/comments",
    summary = "Comment on a design",
    description = "Allowed in every state. Audited.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("name" = String, Path, description = "Design name"),
    ),
    request_body = DbtCreateDesignCommentRequest,
    responses(
        (status = 201, description = "Created", body = DbtDesignCommentDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:design:write, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project or `design_not_found`", body = ErrorBody),
        (status = 422, description = "`design_comment_empty`, `design_comment_too_long` (`details.field`)", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn create_design_comment(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, name)): Path<(String, Uuid, String)>,
    body: Result<Json<DbtCreateDesignCommentRequest>, JsonRejection>,
) -> DbtResult<(StatusCode, Json<DbtDesignCommentDto>)> {
    need_to(&st, &ctx, DBT_DESIGN_WRITE, "comment on designs").await?;
    let req = json_body(body)?;
    project_ok(&st, &ctx, id).await?;
    let d = load(&st, ctx.workspace_id.0, id, &name).await?;
    let text = req.body_md.trim();
    if text.is_empty() {
        return Err(invalid(
            codes::DESIGN_COMMENT_EMPTY,
            "write something",
            "body_md",
        ));
    }
    if text.chars().count() > MAX_COMMENT {
        return Err(invalid(
            codes::DESIGN_COMMENT_TOO_LONG,
            "a comment is up to 10000 characters",
            "body_md",
        ));
    }
    let user = ctx.principal.user_id.0;
    let mut tx = st.projects.db().pool.begin().await.map_err(internal)?;
    let cid = push_comment(&mut tx, d.id, user, text).await?;
    tx.commit().await.map_err(internal)?;
    audit(
        &st,
        &ctx,
        "dbt_design:comment",
        d.id,
        serde_json::json!({ "name": name, "comment": cid }),
    );
    let row: CommentRow =
        sqlx::query_as(sqlx::AssertSqlSafe(format!("{COMMENT_COLS} AND c.id = $2")))
            .bind(d.id)
            .bind(cid)
            .fetch_one(&st.projects.db().pool)
            .await
            .map_err(internal)?;
    Ok((StatusCode::CREATED, Json(comment_dto(row))))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/designs/{name}/history",
    summary = "History of a design",
    description = "The events (created, edited, submitted, withdrawn, approved, rejected, reopened, linked and unlinked change requests), newest first. Events about the content carry `revision` and `content_sha`.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("name" = String, Path, description = "Design name"),
        ("limit" = Option<u32>, Query, description = "Page size, 1 to 100 (default 25)"),
        ("cursor" = Option<String>, Query, description = "`next_cursor` of the previous page"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtDesignHistoryPage),
        (status = 400, description = "`invalid_cursor`", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:design:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project or `design_not_found`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn list_design_history(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, name)): Path<(String, Uuid, String)>,
    RawQuery(raw): RawQuery,
) -> DbtResult<Json<DbtDesignHistoryPage>> {
    need_to(&st, &ctx, DBT_DESIGN_READ, "read designs").await?;
    project_ok(&st, &ctx, id).await?;
    let (limit, cursor) = page_args(raw.as_deref())?;
    let d = load(&st, ctx.workspace_id.0, id, &name).await?;
    let mut rows: Vec<CommentRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{COMMENT_COLS} AND c.kind = 'event' \
         AND ($2::timestamptz IS NULL OR (c.created_at, c.id) < ($2, $3)) \
         ORDER BY c.created_at DESC, c.id DESC LIMIT $4"
    )))
    .bind(d.id)
    .bind(cursor.map(|c| c.0))
    .bind(cursor.map(|c| c.1).unwrap_or_else(Uuid::nil))
    .bind(limit + 1)
    .fetch_all(&st.projects.db().pool)
    .await
    .map_err(internal)?;
    let next = (rows.len() as i64 > limit).then(|| {
        rows.truncate(limit as usize);
        let l = rows.last().expect("limit >= 1");
        encode_cursor(l.created_at, l.id)
    });
    Ok(Json(DbtDesignHistoryPage {
        items: rows
            .into_iter()
            .filter_map(|r| {
                Some(DbtDesignHistoryItem {
                    at: r.created_at,
                    actor: user_ref(r.author, r.author_name),
                    event: r.event.as_deref().and_then(event_of)?,
                    revision: r.revision,
                    content_sha: r.content_sha,
                    data: r.data,
                })
            })
            .collect(),
        next_cursor: next,
    }))
}

fn yaml(s: &str) -> String {
    // A JSON string is a valid YAML double-quoted scalar.
    serde_json::Value::String(s.to_string()).to_string()
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/designs/{name}/export",
    summary = "Export a design as a file",
    description = "The file text for `docs/designs/<name>.md`: YAML front matter (`title`, `state`, `owners` as display names, `deadline`, `pipelines`, `revision`) and the current body. `file_sha` is the sha256 of `content_md` (front matter and body); it differs from the `content_sha` of the design detail, which hashes the normalized body only. Studio commits it to `path`; the API never writes to the repository.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("name" = String, Path, description = "Design name"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtDesignExportDto),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:design:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Project or `design_not_found`", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn export_design(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, name)): Path<(String, Uuid, String)>,
) -> DbtResult<Json<DbtDesignExportDto>> {
    need_to(&st, &ctx, DBT_DESIGN_READ, "read designs").await?;
    project_ok(&st, &ctx, id).await?;
    let d = load(&st, ctx.workspace_id.0, id, &name).await?;
    let body = revision_of(&st, d.id, d.current_revision)
        .await?
        .ok_or_else(|| not_found(&name))?;
    let names = names(&st, &d.owners).await?;
    let mut text = String::from("---\n");
    text.push_str(&format!("title: {}\n", yaml(&d.title)));
    text.push_str(&format!("state: {}\n", d.state));
    let owners: Vec<String> = d
        .owners
        .iter()
        .filter_map(|o| names.get(o))
        .map(|n| format!("  - {}\n", yaml(n)))
        .collect();
    if owners.is_empty() {
        text.push_str("owners: []\n");
    } else {
        text.push_str("owners:\n");
        owners.iter().for_each(|o| text.push_str(o));
    }
    match d.deadline {
        Some(dl) => text.push_str(&format!("deadline: {dl}\n")),
        None => text.push_str("deadline: null\n"),
    }
    if d.pipelines.is_empty() {
        text.push_str("pipelines: []\n");
    } else {
        text.push_str("pipelines:\n");
        for p in &d.pipelines {
            text.push_str(&format!("  - {}\n", yaml(p)));
        }
    }
    text.push_str(&format!("revision: {}\n---\n\n", d.current_revision));
    text.push_str(&body.body_md);
    Ok(Json(DbtDesignExportDto {
        path: path_of(&d.name),
        file_sha: sha_of(&text),
        content_md: text,
        state: state_of(&d.state),
    }))
}

#[derive(utoipa::OpenApi)]
#[openapi(
    paths(
        list_designs,
        list_project_designs,
        create_design,
        get_design,
        update_design,
        delete_design,
        submit_design,
        withdraw_design,
        reopen_design,
        approve_design,
        reject_design,
        list_design_comments,
        create_design_comment,
        list_design_history,
        export_design,
    ),
    components(schemas(
        DbtDesignState,
        DbtDesignTemplate,
        DbtDesignEvent,
        DbtPipelineStage,
        DbtDesignRefDto,
        DbtDesignCrRef,
        DbtDesignListItemDto,
        DbtDesignViewer,
        DbtDesignDetailDto,
        DbtDesignCounts,
        DbtDesignPage,
        DbtDesignCommentKind,
        DbtDesignCommentDto,
        DbtDesignCommentPage,
        DbtDesignHistoryItem,
        DbtDesignHistoryPage,
        DbtDesignExportDto,
        DbtCreateDesignRequest,
        DbtUpdateDesignRequest,
        DbtDesignActionRequest,
        DbtApproveDesignRequest,
        DbtRejectDesignRequest,
        DbtCreateDesignCommentRequest,
    ))
)]
pub struct DesignApi;
