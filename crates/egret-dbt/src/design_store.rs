//! Designs (PR 22): rows, the one SELECT the list and the detail share, and the DTO mapping.
//! Every query joins `dbt.projects` on `workspace_id`, so a design of another workspace is not
//! there. The rules (state machine, people) live in `design_api`.

use std::collections::HashMap;

use chrono::{DateTime, NaiveDate, Utc};
use egret_core::Error;
use egret_dbt_api::*;
use sha2::{Digest, Sha256};
use sqlx::FromRow;
use uuid::Uuid;

use crate::change_store::CrRow;
use crate::error::{DbtApiError, DbtHttpError, DbtResult};
use crate::routes::DbtState;

pub(crate) const MAX_BODY: usize = 262_144;

pub(crate) fn internal(e: sqlx::Error) -> DbtApiError {
    Error::Internal(e.into()).into()
}

pub(crate) fn state_of(s: &str) -> DbtDesignState {
    match s {
        "in_review" => DbtDesignState::InReview,
        "approved" => DbtDesignState::Approved,
        "rejected" => DbtDesignState::Rejected,
        _ => DbtDesignState::Draft,
    }
}

pub(crate) fn event_of(s: &str) -> Option<DbtDesignEvent> {
    serde_json::from_value(serde_json::Value::String(s.to_string())).ok()
}

pub(crate) fn cr_status_of(s: &str) -> DbtChangeRequestStatus {
    match s {
        "merged" => DbtChangeRequestStatus::Merged,
        "closed" => DbtChangeRequestStatus::Closed,
        _ => DbtChangeRequestStatus::Open,
    }
}

/// `\r\n` becomes `\n`: the text the sha and the revisions are of.
pub(crate) fn normalize(body: &str) -> String {
    body.replace("\r\n", "\n")
}

pub(crate) fn sha_of(text: &str) -> String {
    hex::encode(Sha256::digest(text.as_bytes()))
}

pub(crate) fn user_ref(id: Option<Uuid>, name: Option<String>) -> Option<DbtUserRef> {
    id.map(|id| DbtUserRef {
        id,
        display_name: name.unwrap_or_default(),
    })
}

/// The design a change request links, from the columns `CR_SELECT` joins.
pub(crate) fn ref_of_cr(r: &CrRow) -> Option<DbtDesignRefDto> {
    r.design_id?;
    Some(DbtDesignRefDto {
        name: r.design_name.clone()?,
        title: r.design_title.clone().unwrap_or_default(),
        state: state_of(r.design_state.as_deref().unwrap_or("draft")),
        project_id: r.project_id,
        approved_revision: r.design_approved_revision,
        approved_by: user_ref(r.design_approved_by, r.design_approved_by_name.clone()),
        approved_at: r.design_approved_at,
    })
}

#[derive(Debug, Clone, FromRow)]
pub(crate) struct DesignRow {
    pub id: Uuid,
    pub project_id: Uuid,
    pub project_name: String,
    pub name: String,
    pub title: String,
    pub state: String,
    pub owners: Vec<Uuid>,
    pub deadline: Option<NaiveDate>,
    pub pipelines: Vec<String>,
    pub current_revision: i32,
    pub submitted_revision: Option<i32>,
    pub approved_revision: Option<i32>,
    pub submitted_by: Option<Uuid>,
    pub submitted_by_name: Option<String>,
    pub approved_by: Option<Uuid>,
    pub approved_by_name: Option<String>,
    pub approved_at: Option<DateTime<Utc>>,
    pub rejected_reason: Option<String>,
    pub rejected_by: Option<Uuid>,
    pub rejected_by_name: Option<String>,
    pub rejected_at: Option<DateTime<Utc>>,
    pub created_by: Option<Uuid>,
    pub author_name: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub cr_count: i32,
    pub lc_number: Option<i32>,
    pub lc_title: Option<String>,
    pub lc_status: Option<String>,
}

const NAME: &str = "COALESCE(NULLIF({a}.name, ''), {a}.id::text)";

fn name_of(alias: &str) -> String {
    NAME.replace("{a}", alias)
}

/// `SELECT … FROM dbt.designs d …`; callers add `WHERE`, `ORDER BY` and `LIMIT`.
pub(crate) fn select() -> String {
    format!(
        "SELECT d.id, d.project_id, p.name AS project_name, d.name, d.title, d.state, d.owners, \
         d.deadline, d.pipelines, d.current_revision, d.submitted_revision, d.approved_revision, \
         d.submitted_by, {sb} AS submitted_by_name, d.approved_by, {ab} AS approved_by_name, \
         d.approved_at, d.rejected_reason, d.rejected_by, {rb} AS rejected_by_name, d.rejected_at, \
         d.created_by, {au} AS author_name, d.created_at, d.updated_at, \
         cc.n AS cr_count, lc.number AS lc_number, lc.title AS lc_title, lc.status AS lc_status \
         FROM dbt.designs d JOIN dbt.projects p ON p.id = d.project_id \
         LEFT JOIN users au ON au.id = d.created_by \
         LEFT JOIN users sb ON sb.id = d.submitted_by \
         LEFT JOIN users ab ON ab.id = d.approved_by \
         LEFT JOIN users rb ON rb.id = d.rejected_by \
         LEFT JOIN LATERAL (SELECT count(*)::int AS n FROM dbt.change_requests c \
              WHERE c.design_id = d.id) cc ON true \
         LEFT JOIN LATERAL (SELECT c.number, c.title, c.status FROM dbt.change_requests c \
              WHERE c.design_id = d.id ORDER BY c.updated_at DESC, c.id DESC LIMIT 1) lc ON true",
        sb = name_of("sb"),
        ab = name_of("ab"),
        rb = name_of("rb"),
        au = name_of("au"),
    )
}

pub(crate) async fn find(
    st: &DbtState,
    ws: Uuid,
    project: Uuid,
    name: &str,
) -> DbtResult<Option<DesignRow>> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{} WHERE p.workspace_id = $1 AND d.project_id = $2 AND d.name = $3",
        select()
    )))
    .bind(ws)
    .bind(project)
    .bind(name)
    .fetch_optional(&st.projects.db().pool)
    .await
    .map_err(internal)
}

pub(crate) fn not_found(name: &str) -> DbtApiError {
    DbtApiError::Domain(DbtHttpError::design(
        axum::http::StatusCode::NOT_FOUND,
        codes::DESIGN_NOT_FOUND,
        "there is no such design",
        serde_json::json!({ "name": name }),
    ))
}

pub(crate) async fn get(
    st: &DbtState,
    ws: Uuid,
    project: Uuid,
    name: &str,
) -> DbtResult<DesignRow> {
    find(st, ws, project, name)
        .await?
        .ok_or_else(|| not_found(name))
}

/// Display names of users (a deleted user is simply not there).
pub(crate) async fn names(st: &DbtState, ids: &[Uuid]) -> DbtResult<HashMap<Uuid, String>> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT id, COALESCE(NULLIF(name, ''), id::text) FROM users WHERE id = ANY($1)",
    )
    .bind(ids)
    .fetch_all(&st.projects.db().pool)
    .await
    .map_err(internal)?;
    Ok(rows.into_iter().collect())
}

/// Whether the project's policy asks for an approved design (`design_gate.require: approved`).
pub(crate) async fn gate_asks(
    st: &DbtState,
    ws: Uuid,
    project: Uuid,
    cache: &mut HashMap<Uuid, bool>,
) -> DbtResult<bool> {
    if let Some(b) = cache.get(&project) {
        return Ok(*b);
    }
    // A policy that cannot be loaded is an error, never a quiet "not asked".
    let p = crate::gate_ops::policy_state(st, ws, project).await?;
    let b = p.effective.design_gate.enabled && p.effective.design_gate.require == "approved";
    cache.insert(project, b);
    Ok(b)
}

/// Who is asking, and what they hold.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Who {
    pub user: Uuid,
    pub manage: bool,
    pub write: bool,
    pub approve: bool,
    /// `dbt:cr:read`: without it the change requests that link a design stay out of the answer.
    pub cr_read: bool,
}

impl Who {
    pub fn is_author(&self, r: &DesignRow) -> bool {
        r.created_by == Some(self.user)
    }

    /// Author, owner or `dbt:manage`, and holding `dbt:design:write`.
    pub fn is_editor(&self, r: &DesignRow) -> bool {
        self.write && (self.is_author(r) || r.owners.contains(&self.user) || self.manage)
    }

    pub fn can_decide_now(&self, r: &DesignRow) -> bool {
        self.approve
            && r.state == "in_review"
            && r.created_by != Some(self.user)
            && r.submitted_by != Some(self.user)
    }
}

pub(crate) fn list_item(
    r: &DesignRow,
    who: &Who,
    owners: &HashMap<Uuid, String>,
    gate_asks: bool,
) -> DbtDesignListItemDto {
    DbtDesignListItemDto {
        project_id: r.project_id,
        project_name: r.project_name.clone(),
        name: r.name.clone(),
        title: r.title.clone(),
        state: state_of(&r.state),
        owners: r
            .owners
            .iter()
            .filter_map(|o| {
                owners.get(o).map(|n| DbtUserRef {
                    id: *o,
                    display_name: n.clone(),
                })
            })
            .collect(),
        author: user_ref(r.created_by, r.author_name.clone()),
        deadline: r.deadline,
        pipelines: r.pipelines.clone(),
        change_request_count: if who.cr_read { r.cr_count } else { 0 },
        latest_change_request: r.lc_number.filter(|_| who.cr_read).map(|n| DbtDesignCrRef {
            number: n,
            title: r.lc_title.clone().unwrap_or_default(),
            status: cr_status_of(r.lc_status.as_deref().unwrap_or("open")),
            gate_met: gate_asks.then_some(r.state == "approved"),
        }),
        current_revision: r.current_revision,
        approved_revision: r.approved_revision,
        needs_my_decision: who.can_decide_now(r),
        updated_at: r.updated_at,
        created_at: r.created_at,
    }
}

pub(crate) fn viewer(r: &DesignRow, who: &Who) -> DbtDesignViewer {
    let editor = who.is_editor(r);
    let editable = matches!(r.state.as_str(), "draft" | "rejected");
    let why_not_edit = if !editor {
        Some("Only the author, an owner or a project manager can edit this design.".to_string())
    } else if !editable {
        Some(if r.state == "in_review" {
            "A design in review cannot be edited. Withdraw it first.".to_string()
        } else {
            "An approved design cannot be edited. Reopen it first.".to_string()
        })
    } else {
        None
    };
    let why_not_decide = if r.state != "in_review" {
        Some("This design is not waiting for a decision.".to_string())
    } else if r.created_by == Some(who.user) {
        Some("You wrote this design, so you cannot approve it.".to_string())
    } else if r.submitted_by == Some(who.user) {
        Some("You submitted this design, so you cannot approve it.".to_string())
    } else if !who.approve {
        Some("You need permission to approve designs.".to_string())
    } else {
        None
    };
    DbtDesignViewer {
        can_edit: editor && editable,
        can_submit: editor && editable,
        can_withdraw: editor && r.state == "in_review",
        can_decide: who.can_decide_now(r),
        can_reopen: editor && r.state == "approved",
        can_delete: editor && editable && r.cr_count == 0,
        can_comment: who.write,
        why_not_edit,
        why_not_decide,
    }
}

pub(crate) fn path_of(name: &str) -> String {
    format!("docs/designs/{name}.md")
}

/// For each pipeline a design of the project names: the design that wins (`approved` before
/// `in_review` before `draft` before `rejected`, then the newest).
pub(crate) async fn by_pipeline(
    st: &DbtState,
    project: Uuid,
) -> DbtResult<HashMap<String, DbtDesignRefDto>> {
    #[derive(FromRow)]
    struct PipeRow {
        pipeline: String,
        name: String,
        title: String,
        state: String,
        project_id: Uuid,
        approved_revision: Option<i32>,
        approved_by: Option<Uuid>,
        approved_by_name: Option<String>,
        approved_at: Option<DateTime<Utc>>,
    }
    let rows: Vec<PipeRow> = sqlx::query_as(
        "SELECT DISTINCT ON (pl) pl AS pipeline, d.name, d.title, d.state, d.project_id,                 d.approved_revision, d.approved_by,                 COALESCE(NULLIF(u.name, ''), u.id::text) AS approved_by_name, d.approved_at          FROM dbt.designs d CROSS JOIN LATERAL unnest(d.pipelines) AS pl          LEFT JOIN users u ON u.id = d.approved_by          WHERE d.project_id = $1          ORDER BY pl, CASE d.state WHEN 'approved' THEN 0 WHEN 'in_review' THEN 1                                    WHEN 'draft' THEN 2 ELSE 3 END, d.updated_at DESC, d.id DESC",
    )
    .bind(project)
    .fetch_all(&st.projects.db().pool)
    .await
    .map_err(internal)?;
    Ok(rows
        .into_iter()
        .map(|r| {
            (
                r.pipeline,
                DbtDesignRefDto {
                    name: r.name,
                    title: r.title,
                    state: state_of(&r.state),
                    project_id: r.project_id,
                    approved_revision: r.approved_revision,
                    approved_by: user_ref(r.approved_by, r.approved_by_name),
                    approved_at: r.approved_at,
                },
            )
        })
        .collect())
}

/// The stage a pipeline is at, from its status and the design that names it.
pub(crate) fn stage_of(
    status: DbtPipelineStatus,
    has_env: bool,
    released: bool,
    design: Option<&DbtDesignRefDto>,
) -> Option<DbtPipelineStage> {
    if has_env && status == DbtPipelineStatus::Failing {
        return Some(DbtPipelineStage::Failing);
    }
    if released
        && matches!(
            status,
            DbtPipelineStatus::Ok | DbtPipelineStatus::Running | DbtPipelineStatus::Paused
        )
    {
        return Some(DbtPipelineStage::Deployed);
    }
    match design?.state {
        DbtDesignState::InReview => Some(DbtPipelineStage::InReview),
        DbtDesignState::Approved | DbtDesignState::Draft => Some(DbtPipelineStage::Designing),
        DbtDesignState::Rejected => Some(DbtPipelineStage::Designing),
    }
}
