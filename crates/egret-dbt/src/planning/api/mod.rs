//! Planning routes (slice A10): the 23 operations of spec section 9.1.
//!
//! One file per later owner (`issues`, `list`, `timeline`, `labels`, `milestones`, `links`),
//! so two tasks never edit one file. Every handler checks its permissions before it reads the
//! path, the query or the body, and answers 501 until its task lands the real handler.

pub mod issues;
pub mod labels;
pub mod links;
pub mod list;
pub mod milestones;
pub mod timeline;

use axum::extract::rejection::JsonRejection;
use axum::extract::RawQuery;
use axum::{Json, Router};
use egret_dbt_api::*;
use serde::de::DeserializeOwned;
use utoipa::OpenApi;
use uuid::Uuid;

use crate::error::{DbtApiError, DbtHttpError, DbtResult};
use crate::planning::errors::PlanError;
use crate::routes::DbtState;

pub(crate) const DEFAULT_LIMIT: i64 = 25;
pub(crate) const MAX_LIMIT: i64 = 100;

/// The route is declared but its handler has not landed yet (501 `not_implemented`).
pub(crate) fn not_yet<T>() -> DbtResult<T> {
    Err(DbtApiError::Domain(DbtHttpError::NotImplemented))
}

/// Reads a body AFTER the permission check: `Result<Json<T>, JsonRejection>` keeps the
/// rejection instead of refusing before the handler runs.
pub(crate) fn body<T: DeserializeOwned>(r: Result<Json<T>, JsonRejection>) -> DbtResult<T> {
    match r {
        Ok(Json(v)) => Ok(v),
        Err(e) => {
            Err(PlanError::Invalid(format!("invalid request body: {}", e.body_text())).into())
        }
    }
}

/// The `?a=1&b=2` pairs of a query string, read AFTER the permission check.
pub(crate) fn pairs(raw: Option<String>) -> Vec<(String, String)> {
    url::form_urlencoded::parse(raw.unwrap_or_default().as_bytes())
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect()
}

/// The last value of `key`: a single-value parameter given twice takes the last one.
pub(crate) fn value(pairs: &[(String, String)], key: &str) -> Option<String> {
    pairs
        .iter()
        .rev()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.clone())
}

/// The `limit` parameter: 1 to 100, default 25.
pub(crate) fn limit(pairs: &[(String, String)]) -> DbtResult<i64> {
    match value(pairs, "limit") {
        None => Ok(DEFAULT_LIMIT),
        Some(raw) => {
            let n: i64 = raw
                .parse()
                .map_err(|_| PlanError::Invalid("limit must be a number".into()))?;
            if !(1..=MAX_LIMIT).contains(&n) {
                return Err(
                    PlanError::Invalid(format!("limit must be between 1 and {MAX_LIMIT}")).into(),
                );
            }
            Ok(n)
        }
    }
}

pub(crate) fn number(raw: &str, what: &str) -> DbtResult<i32> {
    let n: i32 = raw
        .parse()
        .map_err(|_| PlanError::Invalid(format!("{what} must be a number")))?;
    if n < 1 {
        return Err(PlanError::Invalid(format!("{what} must be positive")).into());
    }
    Ok(n)
}

pub(crate) fn uuid(raw: &str, what: &str) -> DbtResult<Uuid> {
    Uuid::parse_str(raw).map_err(|_| PlanError::Invalid(format!("{what} must be a uuid")).into())
}

/// `state=open|closed|all` of the milestone list; default `open`.
pub(crate) fn milestone_state(raw: Option<String>) -> DbtResult<DbtPlanningMilestoneState> {
    let p = pairs(raw);
    match value(&p, "state").as_deref() {
        None | Some("open") => Ok(DbtPlanningMilestoneState::Open),
        Some("closed") => Ok(DbtPlanningMilestoneState::Closed),
        Some("all") => Ok(DbtPlanningMilestoneState::All),
        Some(other) => Err(PlanError::Invalid(format!(
            "state must be open, closed or all (got '{other}')"
        ))
        .into()),
    }
}

pub fn planning_router() -> Router<DbtState> {
    issues::router()
        .merge(list::router())
        .merge(timeline::router())
        .merge(labels::router())
        .merge(milestones::router())
        .merge(links::router())
}

#[derive(OpenApi)]
#[openapi(
    paths(
        issues::create_issue,
        issues::get_issue,
        issues::update_issue,
        issues::delete_issue,
        list::list_issues,
        list::get_board,
        list::update_board,
        timeline::issue_timeline,
        timeline::create_comment,
        timeline::update_comment,
        timeline::delete_comment,
        timeline::list_people,
        labels::list_labels,
        labels::create_label,
        labels::update_label,
        labels::delete_label,
        milestones::list_milestones,
        milestones::create_milestone,
        milestones::update_milestone,
        milestones::delete_milestone,
        links::link_pull_request,
        links::unlink_pull_request,
        links::issues_of_pull_request,
    ),
    components(schemas(
        DbtPlanningIssueType,
        DbtPlanningStatus,
        DbtPlanningCloseReason,
        DbtPlanningIssueState,
        DbtPlanningLabelColor,
        DbtPlanningPullState,
        DbtPlanningDelivery,
        DbtPlanningTimelineKind,
        DbtPlanningTimelineEvent,
        DbtPlanningEventBranch,
        DbtPlanningEventData,
        DbtPlanningMilestoneState,
        DbtPlanningPerson,
        DbtPlanningLabel,
        DbtPlanningLabelList,
        DbtPlanningPersonList,
        DbtPlanningProjectRef,
        DbtPlanningSubIssueCounts,
        DbtPlanningMilestoneRef,
        DbtPlanningPullRef,
        DbtPlanningBranch,
        DbtPlanningIssueRef,
        DbtPlanningIssueBase,
        DbtPlanningIssue,
        DbtPlanningParentRef,
        DbtPlanningViewer,
        DbtPlanningIssueDetail,
        DbtPlanningIssuePage,
        DbtPlanningBoardColumn,
        DbtPlanningBoard,
        DbtPlanningBoardName,
        DbtPlanningMilestone,
        DbtPlanningMilestoneList,
        DbtPlanningTimelineEntry,
        DbtPlanningTimelinePage,
        DbtPlanningIssueLink,
        DbtPlanningIssueLinkList,
        DbtPlanningCreateIssue,
        DbtPlanningUpdateIssue,
        DbtPlanningCreateComment,
        DbtPlanningUpdateComment,
        DbtPlanningUpdateBoard,
        DbtPlanningCreateLabel,
        DbtPlanningUpdateLabel,
        DbtPlanningCreateMilestone,
        DbtPlanningUpdateMilestone,
        egret_core::http::ErrorBody,
    )),
    tags((name = "dbt", description = "dbt Studio: projects, per-user sessions, files, git, preview, runs, lineage")),
)]
pub struct PlanningApi;

pub fn openapi() -> utoipa::openapi::OpenApi {
    PlanningApi::openapi()
}

pub(crate) fn parse_query(raw: RawQuery) -> Vec<(String, String)> {
    pairs(raw.0)
}
