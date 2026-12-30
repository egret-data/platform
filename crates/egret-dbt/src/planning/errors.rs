//! Planning errors: one [`PlanError`] value per `code` of spec section 9.4, and its HTTP
//! mapping. `From<PlanError> for DbtApiError` is what handlers and the store return.

use axum::http::StatusCode;
use egret_dbt_api::codes;

use crate::error::{DbtApiError, DbtHttpError};

#[derive(Debug, Clone, PartialEq)]
pub enum PlanError {
    /// 400 `invalid_input`: malformed body, path or query.
    Invalid(String),
    /// 400 `plan_search_invalid`: `details.term` names the bad term.
    Search { term: String },
    /// 400 `plan_search_invalid`: more than 20 different words and terms.
    SearchTooMany { term: String },
    /// 503 `plan_search_timeout`: the search took longer than 5 s.
    SearchTimeout,
    /// 409 `plan_issue_stale`: `details.current` has title, description and version.
    Stale { current: serde_json::Value },
    /// 409 `plan_parent_cycle`: the new parent is the issue or one of its descendants.
    ParentCycle,
    /// 409 `plan_depth_limit`: the tree would be deeper than 8 levels.
    DepthLimit,
    /// 409 `plan_children_limit`: the parent would have more than 100 sub-issues.
    ChildrenLimit,
    /// 409 `plan_label_exists`: a label with this name (any case) exists.
    LabelExists,
    /// 409 `plan_milestone_exists`: a milestone with this title (any case) exists.
    MilestoneExists,
    /// 409 `plan_branch_exists`: a branch with this name exists, on the host or for an issue.
    BranchExists,
    /// 409 `plan_limit_reached`: a count limit of the slice was reached.
    LimitReached,
    /// 409 `plan_link_from_description`: only the description can remove that link.
    LinkFromDescription,
    /// 403 `plan_not_author`: another person's comment, or a delete without the right.
    NotAuthor,
    /// 422 `plan_parent_not_found`: unknown, deleted or in another workspace.
    ParentNotFound,
    /// 422 `plan_label_not_found`: unknown, deleted or in another workspace.
    LabelNotFound,
    /// 422 `plan_milestone_not_found`: unknown, deleted or in another workspace.
    MilestoneNotFound,
    /// 422 `plan_person_not_allowed`: unknown or cannot read plans.
    PersonNotAllowed,
    /// 422 `plan_no_git_host`: the dbt project has no GitHub connection.
    NoGitHost,
    /// 422 `plan_text_too_long`: `details.field` and `details.max`.
    TextTooLong { field: &'static str, max: u32 },
    /// 422 `plan_too_many`: `details.field` and `details.max`.
    TooMany { field: &'static str, max: u32 },
    /// A `git_host_*` answer to creating a branch, in our own words.
    Host {
        status: StatusCode,
        code: &'static str,
        message: &'static str,
    },
}

impl PlanError {
    pub fn status(&self) -> StatusCode {
        match self {
            Self::Host { status, .. } => *status,
            Self::Invalid(_) | Self::Search { .. } | Self::SearchTooMany { .. } => {
                StatusCode::BAD_REQUEST
            }
            Self::SearchTimeout => StatusCode::SERVICE_UNAVAILABLE,
            Self::NotAuthor => StatusCode::FORBIDDEN,
            Self::Stale { .. }
            | Self::ParentCycle
            | Self::DepthLimit
            | Self::ChildrenLimit
            | Self::LabelExists
            | Self::MilestoneExists
            | Self::BranchExists
            | Self::LimitReached
            | Self::LinkFromDescription => StatusCode::CONFLICT,
            Self::ParentNotFound
            | Self::LabelNotFound
            | Self::MilestoneNotFound
            | Self::PersonNotAllowed
            | Self::NoGitHost
            | Self::TextTooLong { .. }
            | Self::TooMany { .. } => StatusCode::UNPROCESSABLE_ENTITY,
        }
    }

    pub fn code(&self) -> &'static str {
        match self {
            Self::Host { code, .. } => code,
            Self::Invalid(_) => codes::INVALID_INPUT,
            Self::Search { .. } | Self::SearchTooMany { .. } => codes::PLAN_SEARCH_INVALID,
            Self::SearchTimeout => codes::PLAN_SEARCH_TIMEOUT,
            Self::Stale { .. } => codes::PLAN_ISSUE_STALE,
            Self::ParentCycle => codes::PLAN_PARENT_CYCLE,
            Self::DepthLimit => codes::PLAN_DEPTH_LIMIT,
            Self::ChildrenLimit => codes::PLAN_CHILDREN_LIMIT,
            Self::LabelExists => codes::PLAN_LABEL_EXISTS,
            Self::MilestoneExists => codes::PLAN_MILESTONE_EXISTS,
            Self::BranchExists => codes::PLAN_BRANCH_EXISTS,
            Self::LimitReached => codes::PLAN_LIMIT_REACHED,
            Self::LinkFromDescription => codes::PLAN_LINK_FROM_DESCRIPTION,
            Self::NotAuthor => codes::PLAN_NOT_AUTHOR,
            Self::ParentNotFound => codes::PLAN_PARENT_NOT_FOUND,
            Self::LabelNotFound => codes::PLAN_LABEL_NOT_FOUND,
            Self::MilestoneNotFound => codes::PLAN_MILESTONE_NOT_FOUND,
            Self::PersonNotAllowed => codes::PLAN_PERSON_NOT_ALLOWED,
            Self::NoGitHost => codes::PLAN_NO_GIT_HOST,
            Self::TextTooLong { .. } => codes::PLAN_TEXT_TOO_LONG,
            Self::TooMany { .. } => codes::PLAN_TOO_MANY,
        }
    }

    pub fn message(&self) -> String {
        match self {
            Self::Host { message, .. } => (*message).into(),
            Self::Invalid(msg) => msg.clone(),
            Self::Search { term } => format!("the search term '{term}' is not valid"),
            Self::SearchTooMany { .. } => {
                "a search can have at most 20 different words and terms".into()
            }
            Self::SearchTimeout => "the search took too long; narrow it and try again".into(),
            Self::Stale { .. } => {
                "the issue changed since you edited it; reload it and try again".into()
            }
            Self::ParentCycle => {
                "an issue cannot become a sub-issue of itself or one of its own sub-issues".into()
            }
            Self::DepthLimit => "sub-issues can be nested at most 8 levels deep".into(),
            Self::ChildrenLimit => "an issue can have at most 100 sub-issues".into(),
            Self::LabelExists => "a label with this name already exists in this workspace".into(),
            Self::MilestoneExists => {
                "a milestone with this title already exists in this workspace".into()
            }
            Self::BranchExists => "a branch with this name already exists".into(),
            Self::LimitReached => {
                "a limit of issues, comments, labels, milestones or links was reached".into()
            }
            Self::LinkFromDescription => {
                "this link comes from the pull request's description; edit the description to remove it".into()
            }
            Self::NotAuthor => {
                "only the author of this comment or issue, or someone with dbt:manage, can do that"
                    .into()
            }
            Self::ParentNotFound => "the parent issue was not found".into(),
            Self::LabelNotFound => "the label was not found".into(),
            Self::MilestoneNotFound => "the milestone was not found".into(),
            Self::PersonNotAllowed => {
                "that person cannot be assigned or mentioned: they do not exist or cannot read plans".into()
            }
            Self::NoGitHost => {
                "this dbt project has no GitHub connection, so no branch can be created".into()
            }
            Self::TextTooLong { field, max } => {
                format!("{field} is longer than {max} characters")
            }
            Self::TooMany { field, max } => format!("at most {max} {field} are allowed"),
        }
    }

    /// Facts a client needs to act on `code` (`ErrorBody.details`); `None` when there are none.
    pub fn details(&self) -> Option<serde_json::Value> {
        match self {
            Self::Search { term } | Self::SearchTooMany { term } => {
                Some(serde_json::json!({ "term": term }))
            }
            Self::Stale { current } => Some(serde_json::json!({ "current": current })),
            Self::TextTooLong { field, max } | Self::TooMany { field, max } => {
                Some(serde_json::json!({ "field": field, "max": max }))
            }
            _ => None,
        }
    }
}

impl From<PlanError> for DbtApiError {
    fn from(e: PlanError) -> Self {
        DbtApiError::Domain(DbtHttpError::Plan {
            status: e.status(),
            code: e.code(),
            message: e.message(),
            details: e.details(),
        })
    }
}

/// Errors of the planning store and tree: a [`PlanError`], a missing live issue (the same 404
/// for unknown, deleted and another workspace), or a database error.
#[derive(Debug)]
pub enum StoreError {
    Plan(PlanError),
    NotFound,
    Db(sqlx::Error),
    /// A lookup that failed while checking a person: an error, never "not allowed".
    Core(egret_core::Error),
}

impl From<PlanError> for StoreError {
    fn from(e: PlanError) -> Self {
        StoreError::Plan(e)
    }
}

impl From<sqlx::Error> for StoreError {
    fn from(e: sqlx::Error) -> Self {
        StoreError::Db(e)
    }
}

impl From<StoreError> for DbtApiError {
    fn from(e: StoreError) -> Self {
        match e {
            StoreError::Plan(p) => p.into(),
            StoreError::NotFound => egret_core::Error::NotFound("planning issue".into()).into(),
            StoreError::Db(err) => egret_core::Error::Internal(err.into()).into(),
            StoreError::Core(err) => err.into(),
        }
    }
}
