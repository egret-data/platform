//! Asking people to review a pull request (slice A10, spec 10.6). A request is a row in
//! `dbt.cr_review_requests`; what the list and the inbox say is worked out on read from it, the
//! reviews of the current head and the policy's `user:` owners. The merge gate never reads it.

use std::collections::{HashMap, HashSet};

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, Query, State};
use axum::routing::get;
use axum::{Json, Router};
use egret_core::authz::{Resource, Subject};
use egret_core::http::{ApiError, ErrorBody};
use egret_core::ids::{GroupId, UserId, WorkspaceId};
use egret_core::{Error, WorkspacePath};
use egret_dbt_api::*;
use egret_workspace::context::{ContextError, WsContext};
use utoipa::IntoParams;
use uuid::Uuid;

use crate::change_api::need_to;
use crate::change_store::{ChangeRepo, CrRow};
use crate::error::{DbtHttpError, DbtResult};
use crate::planning::notices;
use crate::planning::people::UNNAMED_USER;
use crate::routes::DbtState;
use crate::{DBT_CR_CREATE, DBT_CR_READ, DBT_READ, DBT_REVIEW};

/// The most people a pull request can be asked of.
const MAX_ASKED: usize = 10;
const CANDIDATE_LIMIT: usize = 10;
const SCAN_BATCH: i64 = 100;

fn internal(e: sqlx::Error) -> Error {
    Error::Internal(e.into())
}

impl ChangeRepo {
    /// Who is asked, in the order they were asked.
    pub(crate) async fn review_requests(&self, cr: Uuid) -> Result<Vec<Uuid>, Error> {
        sqlx::query_scalar(
            "SELECT user_id FROM dbt.cr_review_requests WHERE cr_id = $1 \
             ORDER BY requested_at, user_id",
        )
        .bind(cr)
        .fetch_all(&self.db.pool)
        .await
        .map_err(internal)
    }

    /// Replaces the set and writes one timeline entry per person asked or taken back. The pull
    /// request row is locked, so two saves follow each other. `Ok(None)`: it would add someone
    /// outside `checked`. Returns how many were added and removed.
    async fn set_review_requests(
        &self,
        ws: Uuid,
        cr: &CrRow,
        wanted: &[Uuid],
        checked: &HashSet<Uuid>,
        actor: Uuid,
    ) -> DbtResult<(usize, usize)> {
        let mut tx = self.db.pool.begin().await.map_err(internal)?;
        let status: String =
            sqlx::query_scalar("SELECT status FROM dbt.change_requests WHERE id = $1 FOR UPDATE")
                .bind(cr.id)
                .fetch_one(&mut *tx)
                .await
                .map_err(internal)?;
        if status != "open" {
            return Err(ApiError::Domain(DbtHttpError::ChangeRequestNotOpen));
        }
        let current: Vec<Uuid> =
            sqlx::query_scalar("SELECT user_id FROM dbt.cr_review_requests WHERE cr_id = $1")
                .bind(cr.id)
                .fetch_all(&mut *tx)
                .await
                .map_err(internal)?;
        let added: Vec<Uuid> = wanted
            .iter()
            .filter(|u| !current.contains(u))
            .copied()
            .collect();
        if added.iter().any(|u| !checked.contains(u)) {
            return Err(ApiError::Domain(DbtHttpError::ReviewerNotAllowed));
        }
        let removed: Vec<Uuid> = current
            .iter()
            .filter(|u| !wanted.contains(u))
            .copied()
            .collect();
        sqlx::query("DELETE FROM dbt.cr_review_requests WHERE cr_id = $1 AND user_id = ANY($2)")
            .bind(cr.id)
            .bind(&removed)
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
        for user in &added {
            sqlx::query(
                "INSERT INTO dbt.cr_review_requests (cr_id, project_id, user_id, requested_by) \
                 VALUES ($1, $2, $3, $4)",
            )
            .bind(cr.id)
            .bind(cr.project_id)
            .bind(user)
            .bind(actor)
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
        }
        for (kind, users) in [
            ("review_requested", &added),
            ("review_request_removed", &removed),
        ] {
            for user in users {
                sqlx::query(
                    "INSERT INTO dbt.change_request_events (project_id, cr_id, kind, actor, data) \
                     VALUES ($1, $2, $3, $4, $5)",
                )
                .bind(cr.project_id)
                .bind(cr.id)
                .bind(kind)
                .bind(actor)
                .bind(serde_json::json!({ "reviewer_id": user }))
                .execute(&mut *tx)
                .await
                .map_err(internal)?;
            }
        }
        notices::review_withdrawn(&mut tx, cr.id, &removed)
            .await
            .map_err(internal)?;
        notices::review_requested(&mut tx, ws, cr.id, cr.project_id, actor, &added)
            .await
            .map_err(internal)?;
        tx.commit().await.map_err(internal)?;
        Ok((added.len(), removed.len()))
    }
}

/// Whether the person may be asked: an active person of the workspace who may open the pull
/// request and holds `dbt:review`.
async fn can_be_asked(st: &DbtState, ws: Uuid, user: Uuid) -> DbtResult<bool> {
    holds(st, ws, user, &[DBT_READ, DBT_CR_READ, DBT_REVIEW]).await
}

/// Whether the person may open the pull requests of the workspace, and so be mentioned in one.
pub(crate) async fn can_open(st: &DbtState, ws: Uuid, user: Uuid) -> DbtResult<bool> {
    holds(st, ws, user, &[DBT_READ, DBT_CR_READ]).await
}

async fn holds(
    st: &DbtState,
    ws: Uuid,
    user: Uuid,
    permissions: &[&'static str],
) -> DbtResult<bool> {
    let person: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM users u WHERE u.id = $1 AND u.status = 'active' \
           AND u.provider <> 'service' \
           AND NOT EXISTS (SELECT 1 FROM service_accounts sa WHERE sa.user_id = u.id))",
    )
    .bind(user)
    .fetch_one(&st.projects.db().pool)
    .await
    .map_err(internal)?;
    if !person {
        return Ok(false);
    }
    let ctx = match egret_workspace::context::for_user(&st.planning.db, ws, user).await {
        Ok(ctx) => ctx,
        Err(ContextError::Inactive | ContextError::NotMember) => return Ok(false),
        Err(ContextError::Lookup(e)) => return Err(e.into()),
    };
    for &permission in permissions {
        match egret_core::authz::require(&*st.pdp, &ctx, permission).await {
            Ok(()) => {}
            Err(Error::Forbidden) => return Ok(false),
            Err(e) => return Err(e.into()),
        }
    }
    Ok(true)
}

/// Gives a hint to the people who share a name: never an email or a part of it.
fn people(found: Vec<(Uuid, String)>) -> Vec<DbtPlanningPerson> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    for (_, name) in &found {
        *counts.entry(name.clone()).or_default() += 1;
    }
    found
        .into_iter()
        .map(|(id, display_name)| DbtPlanningPerson {
            id,
            hint: (counts[&display_name] > 1).then(|| id.simple().to_string()[..8].to_string()),
            display_name,
        })
        .collect()
}

/// The `user:` owners a rule that applies to this head names, with the rule's title. Taken from
/// the gate's own answer, over the stored file list (none stored: no rows yet).
async fn required_by_rule(
    st: &DbtState,
    ctx: &egret_core::WorkspaceContext,
    cr: &CrRow,
) -> DbtResult<Vec<(Uuid, String)>> {
    let ws = ctx.workspace_id.0;
    let Some(snapshot) = st.changes.snapshot(cr.id, &cr.head_sha).await? else {
        return Ok(vec![]);
    };
    let files = serde_json::from_value(snapshot.files).unwrap_or_default();
    let design = serde_json::from_value(snapshot.design_records).unwrap_or_default();
    let pol = crate::gate_ops::policy_state(st, ws, cr.project_id).await?;
    let input =
        crate::gate_ops::gate_input(st, ctx, cr, &pol, Some((files, design)), &cr.head_sha).await?;
    let gate = crate::gate::evaluate_merge_gate(&input);
    let applies = |id: &str| {
        gate.requirements.iter().any(|r| {
            r.id == id
                && !matches!(
                    r.status,
                    DbtRequirementStatus::Skipped | DbtRequirementStatus::Pending
                )
        })
    };
    let mut rules: Vec<(String, &Vec<String>)> = pol
        .effective
        .owners
        .iter()
        .filter_map(|rule| {
            let label = rule.paths.first()?;
            applies(&format!("owners:{label}"))
                .then(|| (format!("Owners of {label}"), &rule.owners))
        })
        .collect();
    if applies("owners:project_owners") {
        rules.push(("Project owners".into(), &pol.effective.project_owners));
    }
    let mut out: Vec<(Uuid, String)> = Vec::new();
    for (title, owners) in rules {
        for id in owners
            .iter()
            .filter_map(|o| Uuid::parse_str(o.strip_prefix("user:")?).ok())
        {
            if !out.iter().any(|(u, _)| *u == id) {
                out.push((id, title.clone()));
            }
        }
    }
    Ok(out)
}

/// What a person said about the current head: a verdict wins over a comment.
fn state_of<'a>(verdicts: impl Iterator<Item = &'a str>) -> DbtCrReviewerState {
    let mut state = DbtCrReviewerState::Waiting;
    for v in verdicts {
        match v {
            "approve" => return DbtCrReviewerState::Approved,
            "request_changes" => return DbtCrReviewerState::ChangesRequested,
            _ => state = DbtCrReviewerState::Commented,
        }
    }
    state
}

/// Asked people, then the people a rule requires, then anyone else who reviewed. Role and group
/// owners stay with the gate.
async fn items(
    st: &DbtState,
    ctx: &egret_core::WorkspaceContext,
    cr: &CrRow,
) -> DbtResult<Vec<DbtCrReviewer>> {
    let ws = ctx.workspace_id.0;
    let asked = st.changes.review_requests(cr.id).await?;
    let required = required_by_rule(st, ctx, cr).await?;
    let authors = crate::review_api::author_users(st, ws, cr).await?;
    // Newest first.
    let reviews: Vec<_> = st
        .changes
        .list_reviews(ws, cr.id)
        .await?
        .into_iter()
        .filter(|r| r.state != "dismissed")
        .filter(|r| match r.user_id {
            Some(u) => !authors.contains(&u),
            None => !r
                .login
                .as_deref()
                .is_some_and(|l| l.eq_ignore_ascii_case(&cr.author_login)),
        })
        .collect();
    let mut ids: Vec<Uuid> = Vec::new();
    for id in asked
        .iter()
        .copied()
        .chain(required.iter().map(|r| r.0))
        .chain(reviews.iter().filter_map(|r| r.user_id))
    {
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    let labels = st.changes.user_labels(ws, &ids).await?;
    let logins: HashMap<Uuid, Option<String>> = labels.iter().map(|l| (l.0, l.2.clone())).collect();
    let named = people(
        ids.iter()
            .filter_map(|id| labels.iter().find(|l| l.0 == *id))
            .map(|l| (l.0, l.1.clone()))
            .collect(),
    );
    let mut out: Vec<DbtCrReviewer> = named
        .into_iter()
        .map(|person| DbtCrReviewer {
            login: logins.get(&person.id).cloned().flatten(),
            state: state_of(
                reviews
                    .iter()
                    .filter(|r| r.user_id == Some(person.id) && r.head_sha == cr.head_sha)
                    .map(|r| r.verdict.as_str()),
            ),
            by_rule: required
                .iter()
                .find(|r| r.0 == person.id)
                .map(|r| r.1.clone()),
            asked: asked.contains(&person.id),
            person: Some(person),
        })
        .collect();
    let mut unmapped: Vec<&str> = Vec::new();
    for login in reviews
        .iter()
        .filter(|r| r.user_id.is_none())
        .filter_map(|r| r.login.as_deref())
    {
        if !unmapped.contains(&login) {
            unmapped.push(login);
        }
    }
    out.extend(unmapped.into_iter().map(|login| {
        DbtCrReviewer {
            person: None,
            login: Some(login.to_string()),
            state: state_of(
                reviews
                    .iter()
                    .filter(|r| {
                        r.user_id.is_none()
                            && r.login.as_deref() == Some(login)
                            && r.head_sha == cr.head_sha
                    })
                    .map(|r| r.verdict.as_str()),
            ),
            by_rule: None,
            asked: false,
        }
    }));
    Ok(out)
}

async fn cr_of(st: &DbtState, ws: Uuid, project: Uuid, n: i32) -> DbtResult<CrRow> {
    st.projects.get(ws, project).await?;
    st.changes
        .get_cr(ws, project, n)
        .await?
        .ok_or(ApiError::Domain(DbtHttpError::ChangeRequestNotFound))
}

async fn answer(
    st: &DbtState,
    ctx: &egret_core::WorkspaceContext,
    cr: &CrRow,
) -> DbtResult<Json<DbtCrReviewers>> {
    let may_ask = egret_core::authz::require(&*st.pdp, ctx, DBT_CR_CREATE)
        .await
        .is_ok();
    Ok(Json(DbtCrReviewers {
        items: items(st, ctx, cr).await?,
        can_edit: may_ask && cr.status == "open",
    }))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/change-requests/{n}/reviewers",
    operation_id = "list_cr_reviewers",
    summary = "Reviewers of a pull request",
    description = "The people asked to review, the `user:` owners a policy rule requires for the current head, and anyone who reviewed. `state` counts reviews of the current head only. Never carries an email address.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("n" = i32, Path, description = "Pull request number (the number on the host)"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtCrReviewers),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:cr:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Pull request not found", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn list_cr_reviewers(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, n)): Path<(String, Uuid, i32)>,
) -> DbtResult<Json<DbtCrReviewers>> {
    need_to(&st, &ctx, DBT_CR_READ, "read the reviewers").await?;
    let cr = cr_of(&st, ctx.workspace_id.0, id, n).await?;
    answer(&st, &ctx, &cr).await
}

#[utoipa::path(
    put,
    path = "/api/ws/{workspace}/dbt/projects/{id}/change-requests/{n}/reviewers",
    operation_id = "set_cr_reviewers",
    summary = "Ask people to review a pull request",
    description = "Replaces the set of asked people, at most 10. Each new one must be an active member who can open the pull request and holds `dbt:review`, and is not its author. People a policy rule requires stay listed whatever is sent. Changes nothing in the merge gate. Audited.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("n" = i32, Path, description = "Pull request number (the number on the host)"),
    ),
    request_body = DbtSetCrReviewersRequest,
    responses(
        (status = 200, description = "OK", body = DbtCrReviewers),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read, dbt:cr:read or dbt:cr:create, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Pull request not found", body = ErrorBody),
        (status = 409, description = "`change_request_not_open`", body = ErrorBody),
        (status = 422, description = "`plan_person_not_allowed` or `plan_too_many`", body = ErrorBody),
        (status = 429, description = "More than 30 comment and reviewer writes a minute by this person", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn set_cr_reviewers(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, n)): Path<(String, Uuid, i32)>,
    body: Result<Json<DbtSetCrReviewersRequest>, JsonRejection>,
) -> DbtResult<Json<DbtCrReviewers>> {
    need_to(&st, &ctx, DBT_CR_READ, "ask for reviews").await?;
    need_to(&st, &ctx, DBT_CR_CREATE, "ask for reviews").await?;
    // The budget of comment writes: each change adds timeline and audit rows.
    crate::cr_conversation::charge(&st, &ctx)?;
    let Json(req) = body.map_err(crate::change_api::body_error)?;
    let ws = ctx.workspace_id.0;
    let cr = cr_of(&st, ws, id, n).await?;
    if cr.status != "open" {
        return Err(ApiError::Domain(DbtHttpError::ChangeRequestNotOpen));
    }
    let mut wanted: Vec<Uuid> = Vec::new();
    for u in req.user_ids {
        if !wanted.contains(&u) {
            wanted.push(u);
        }
    }
    if wanted.len() > MAX_ASKED {
        return Err(ApiError::Domain(DbtHttpError::ReviewersTooMany));
    }
    // Someone already asked stays without a new check: they may have lost access since.
    let asked = st.changes.review_requests(cr.id).await?;
    let authors = crate::review_api::author_users(&st, ws, &cr).await?;
    let mut checked = HashSet::new();
    for &u in wanted.iter().filter(|u| !asked.contains(u)) {
        if authors.contains(&u) || !can_be_asked(&st, ws, u).await? {
            return Err(ApiError::Domain(DbtHttpError::ReviewerNotAllowed));
        }
        checked.insert(u);
    }
    let (added, removed) = st
        .changes
        .set_review_requests(ws, &cr, &wanted, &checked, ctx.principal.user_id.0)
        .await?;
    if added + removed > 0 {
        st.audit.emit(egret_audit::mutation_for(
            &ctx.principal,
            Some(ws),
            "dbt_change_request:request_review",
            "dbt_change_request",
            Some(cr.id.to_string()),
            serde_json::json!({"number": n, "added": added, "removed": removed}),
        ));
    }
    answer(&st, &ctx, &cr).await
}

/// `?q=` of `GET .../reviewers/candidates`.
#[derive(serde::Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct DbtCrReviewerQuery {
    /// Part of the shown name. Email addresses are never searched.
    pub q: Option<String>,
}

#[derive(sqlx::FromRow)]
struct Candidate {
    id: Uuid,
    display_name: String,
    groups: Vec<Uuid>,
}

/// The longest name searched for.
const MAX_CANDIDATE_QUERY: usize = 100;

/// At most 10 people who may be asked, by name. Scans on until it has them or runs out, so a
/// person behind many who may not is not dropped.
async fn candidates(
    st: &DbtState,
    ws: Uuid,
    authors: &[Uuid],
    q: Option<&str>,
) -> DbtResult<Vec<DbtPlanningPerson>> {
    let needed = [DBT_READ, DBT_CR_READ, DBT_REVIEW];
    search(st, ws, authors, q, &needed, Unnamed::HostLogin).await
}

/// The people who may be mentioned in a pull request, by name: [`can_open`] for many.
pub(crate) async fn mention_candidates(
    st: &DbtState,
    ws: Uuid,
    q: Option<&str>,
) -> DbtResult<Vec<DbtPlanningPerson>> {
    search(st, ws, &[], q, &[DBT_READ, DBT_CR_READ], Unnamed::Hidden).await
}

/// How a person without a usable name is listed.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Unnamed {
    HostLogin,
    /// As their mention will read.
    Hidden,
}

async fn search(
    st: &DbtState,
    ws: Uuid,
    except: &[Uuid],
    q: Option<&str>,
    needed: &[&'static str],
    unnamed: Unnamed,
) -> DbtResult<Vec<DbtPlanningPerson>> {
    if q.is_some_and(|s| s.contains('\0') || s.chars().count() > MAX_CANDIDATE_QUERY) {
        return Err(
            Error::InvalidInput(format!("q takes up to {MAX_CANDIDATE_QUERY} characters")).into(),
        );
    }
    let pattern = q.map(str::trim).filter(|s| !s.is_empty()).map(|s| {
        s.replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_")
    });
    let resource = Resource::Workspace(WorkspaceId(ws));
    let mut found: Vec<(Uuid, String)> = Vec::new();
    let mut offset = 0i64;
    loop {
        // The name rule of `user_labels`; who holds what is decided by the PDP below.
        let batch: Vec<Candidate> = sqlx::query_as(concat!(
            "WITH people AS ( \
               SELECT u.id, \
                      COALESCE(CASE WHEN btrim(u.name) = '' OR u.name LIKE '%@%' THEN NULL \
                                    ELSE btrim(u.name) END, \
                               CASE WHEN $6 THEN i.login END, $7) AS display_name, \
                      COALESCE((SELECT array_agg(g.group_id) FROM user_groups g \
                                 WHERE g.user_id = u.id), '{}'::uuid[]) AS groups \
                 FROM users u \
                 LEFT JOIN LATERAL (SELECT h.login FROM dbt.host_identities h \
                        WHERE h.workspace_id = $1 AND h.user_id = u.id AND h.host_kind = 'github' \
                        ORDER BY h.confirmed_at LIMIT 1) i ON true \
                WHERE u.status = 'active' AND u.provider <> 'service' \
                  AND NOT u.id = ANY($3) \
                  AND NOT EXISTS (SELECT 1 FROM service_accounts sa WHERE sa.user_id = u.id) \
                  AND EXISTS ( \
                    SELECT 1 FROM access_grants ag LEFT JOIN roles r ON r.id = ag.role_id \
                     WHERE ((ag.scope_type = 'workspace' AND ag.scope_id = $1) \
                            OR (ag.scope_type = 'platform' AND r.name = 'platform_admin')) \
                       AND ",
            egret_auth::live_allow_grant!("ag"),
            " AND ((ag.principal_type = 'user' AND ag.principal_id = u.id) \
                            OR (ag.principal_type = 'group' AND ag.principal_id IN ( \
                                  SELECT ug.group_id FROM user_groups ug WHERE ug.user_id = u.id)))) \
             ) \
             SELECT id, display_name, groups FROM people \
             WHERE $2::text IS NULL OR display_name ILIKE '%' || $2 || '%' ESCAPE '\\' \
             ORDER BY lower(display_name), id \
             LIMIT $4 OFFSET $5"
        ))
        .bind(ws)
        .bind(&pattern)
        .bind(except)
        .bind(SCAN_BATCH)
        .bind(offset)
        .bind(unnamed == Unnamed::HostLogin)
        .bind(match unnamed {
            Unnamed::HostLogin => "Unknown user",
            Unnamed::Hidden => UNNAMED_USER,
        })
        .fetch_all(&st.planning.db.pool)
        .await
        .map_err(internal)?;
        let last = (batch.len() as i64) < SCAN_BATCH;
        let subjects: Vec<Subject> = batch
            .iter()
            .map(|r| Subject {
                user_id: UserId(r.id),
                group_ids: r.groups.iter().map(|g| GroupId(*g)).collect(),
                impersonator: None,
            })
            .collect();
        let mut allowed = vec![true; batch.len()];
        for &permission in needed {
            let decisions = st.pdp.probe_many(&subjects, permission, &resource).await?;
            for (a, d) in allowed.iter_mut().zip(decisions) {
                *a &= d.allow;
            }
        }
        found.extend(
            batch
                .into_iter()
                .zip(allowed)
                .filter(|(_, a)| *a)
                .map(|(r, _)| (r.id, r.display_name)),
        );
        if last || found.len() >= CANDIDATE_LIMIT {
            break;
        }
        offset += SCAN_BATCH;
    }
    found.truncate(CANDIDATE_LIMIT);
    Ok(people(found))
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/projects/{id}/change-requests/{n}/reviewers/candidates",
    operation_id = "list_cr_reviewer_candidates",
    summary = "Who can be asked to review",
    description = "At most 10 active members who can open the pull request and hold `dbt:review`, without its author. `q` matches the shown name only.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("id" = Uuid, Path, description = "Project id"),
        ("n" = i32, Path, description = "Pull request number (the number on the host)"),
        DbtCrReviewerQuery,
    ),
    responses(
        (status = 200, description = "OK", body = DbtCrReviewerCandidates),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read, dbt:cr:read or dbt:cr:create, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 404, description = "Pull request not found", body = ErrorBody),
        (status = 429, description = "More than 60 candidate searches a minute by this person", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn list_cr_reviewer_candidates(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    Path((_ws, id, n)): Path<(String, Uuid, i32)>,
    Query(q): Query<DbtCrReviewerQuery>,
) -> DbtResult<Json<DbtCrReviewerCandidates>> {
    need_to(&st, &ctx, DBT_CR_READ, "ask for reviews").await?;
    need_to(&st, &ctx, DBT_CR_CREATE, "ask for reviews").await?;
    let ws = ctx.workspace_id.0;
    if !st
        .planning
        .candidate_searches
        .admit(ws, ctx.principal.user_id.0)
    {
        return Err(Error::TooManyRequests.into());
    }
    let cr = cr_of(&st, ws, id, n).await?;
    let authors = crate::review_api::author_users(&st, ws, &cr).await?;
    Ok(Json(DbtCrReviewerCandidates {
        people: candidates(&st, ws, &authors, q.q.as_deref()).await?,
    }))
}

pub fn reviewer_router() -> Router<DbtState> {
    const P: &str = "/ws/{workspace}/dbt/projects/{id}/change-requests/{n}/reviewers";
    Router::new()
        .route(P, get(list_cr_reviewers).put(set_cr_reviewers))
        .route(&format!("{P}/candidates"), get(list_cr_reviewer_candidates))
}

#[derive(utoipa::OpenApi)]
#[openapi(
    paths(list_cr_reviewers, set_cr_reviewers, list_cr_reviewer_candidates),
    components(schemas(
        DbtCrReviewerState,
        DbtCrReviewer,
        DbtCrReviewers,
        DbtCrReviewerCandidates,
        DbtSetCrReviewersRequest,
    ))
)]
pub struct ReviewersApi;
