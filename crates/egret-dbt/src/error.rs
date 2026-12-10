//! Failures with a status or `code` that `egret_core::Error` has no variant for.

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use egret_core::http::{ApiError, ErrorBody};
use egret_dbt_api::codes;

#[derive(Debug)]
pub enum DbtHttpError {
    /// 409: the project has no git host connection.
    GitHostNotConnected,
    /// 422: the git host rejected the token or the token lacks permissions.
    GitHostUnauthorized,
    /// 502: the git host cannot be reached or egress blocks it.
    GitHostUnreachable,
    /// 502: the git host answered with another error.
    GitHostError,
    /// 422: the branch is not on the remote.
    BranchNotOnRemote,
    /// 422: base and head are the same branch.
    BaseEqualsHead,
    /// 409: an open change request already exists for the head.
    ChangeRequestExists,
    /// 404: no such change request.
    ChangeRequestNotFound,
    /// 409: the change request is merged.
    ChangeRequestMerged,
    /// 409: the project has no CI environment.
    CiNotConfigured,
    /// 409: a CI run is already active on this head.
    CiInProgress,
    /// 409: CI has not finished on the current head.
    CiNotReady,
    /// 404: the impact check has not run yet.
    PlanNotReady,
    /// 404: the model is not in the CI run's build.
    ModelNotBuilt,
    /// 403: the caller may not read the model, or masking or a row filter could apply.
    PreviewForbidden,
    /// 504: the engine did not answer the preview in time.
    PreviewTimeout,
    /// 409: the engine refused or failed the preview read.
    PreviewFailed,
    /// 409: the defer environment has no release.
    NoBaselineRelease,
    /// 501: the route is declared but its handler has not landed.
    NotImplemented,
    /// 409: the merge gate is not satisfied.
    GateNotSatisfied,
    /// 409: the change request has a newer commit than the one you saw; reload it.
    MergeHeadChanged,
    /// 409: the host cannot merge this change request (conflicts).
    MergeConflict,
    /// 409: the git host's branch protection refused the merge.
    MergeBlockedByHost,
    /// 422: this merge method is not allowed by the policy or the repository.
    MergeMethodNotAllowed,
    /// 409: a merge of this change request is already running.
    MergeInProgress,
    /// 409: the change request is merged or closed.
    ChangeRequestNotOpen,
    /// 409: the change request has a newer commit than the one you reviewed.
    ReviewHeadChanged,
    /// 403: you cannot approve or request changes on your own change request.
    SelfReview,
    /// 404: review not found.
    ReviewNotFound,
    /// 403: override is off for this workspace, or you lack dbt:gate:override.
    OverrideDisabled,
    /// 403: you cannot override the gate of your own change request.
    SelfOverride,
    /// 400: an override needs a reason of at least 10 characters.
    OverrideReasonRequired,
    /// 422: egret.yml is not valid; the last valid policy stays in force.
    PolicyInvalid,
    /// 422: a value is below the workspace floor.
    PolicyBelowFloor,
    /// 404: the file is not part of this change request.
    FileNotInDiff,
    /// 422: a change class can be raised, not lowered.
    ClassificationDowngrade,
    /// 409: the pod is starting or the personal-schema grant is being applied.
    SessionNotReady,
    /// 409: another dbt command is already running in this session.
    SessionBusy,
    /// 409: the file changed since the caller read it.
    FileChanged,
    /// 403: the caller lacks the bind right to attach a git credential.
    GitSecretBindForbidden,
    /// 403: the caller lacks the bind right to move a credentialed project to another remote.
    GitHostChangeRequiresBind,
    /// 409: the git credential is still attached to a project.
    SecretInUse,
    /// 409: a secret with this name already exists.
    SecretNameTaken,
    /// 422: commit or push on the project's default branch.
    ProtectedBranch,
    /// 422: the engine profile cannot enforce a personal schema.
    PersonalSchemaUnsupported,
    /// 422: the repository host resolves to a blocked (internal) address.
    RepoHostBlocked,
    /// 422: the project's subdirectory is not in the repository (found while cloning).
    SubdirectoryNotFound,
    /// 422: the project's default branch does not exist on the remote.
    DefaultBranchNotFound,
    /// 409: the environment still has jobs that run in it or defer to it.
    EnvironmentHasJobs,
    /// 409: the project already has a production environment.
    ProductionEnvironmentExists,
    /// 409: other jobs defer to this job.
    JobIsDeferredTo,
    /// 409: the job already has an active run and `on_overlap` is `skip`.
    JobOverlapSkipped,
    /// 409: the environment has no successful run to defer to.
    NoDeferralState,
    /// 422: the run-as principal is not one egret manages for this workspace.
    RunAsNotAllowed,
    /// 409: the environment already has an open deployment.
    DeployInProgress,
    /// 409: the first deployment of a WAP environment needs `confirm_adopt: true`.
    WapAdoptionRequired,
    /// 409: the repository defines its own `generate_schema_name`, which write-audit-publish
    /// needs to own.
    WapMacroConflict,
    /// 422: the environment's catalog is not attached to the engine under that name.
    WapCatalogMismatch,
    /// 409: the release schema a rollback needs was already garbage-collected.
    ReleaseDataGone,
    /// 409: the open deployment is `approved` and activates by itself at this time.
    DeployWaiting(chrono::DateTime<chrono::Utc>),
    /// 423: the environment is in a freeze window.
    FreezeWindow,
    /// 403: the environment lists who may deploy and the caller is not on it for this action.
    DeployNotAllowedInEnv(String),
    /// 403: the approver requested the deployment.
    SelfApproval,
    /// 403: the approver authored a commit of the release.
    SelfApprovalAuthor,
    /// 400: a value is missing or out of range; the text says what to fix.
    Validation(&'static str),
    /// 403: the caller lacks a permission; the message names it. Like a plain policy refusal it
    /// carries no `code` in the body.
    MissingPermission(String),
    /// 409: the commit already has a release.
    ReleaseExists,
    /// 409: the environment has no release pinned.
    NotPinned,
    /// 403: the promotion policy forbids the action.
    PolicyForbids,
    /// 422: the commit is not on the project's default branch, or not in the repository (a
    /// single-branch clone cannot tell the two apart).
    CommitNotOnDefaultBranch { sha7: String, branch: String },
    /// 422: the first clone (or fetch) failed. Carries a fixed, redacted reason; the raw git
    /// message (host, user, path, sometimes a credential) is never shown.
    CloneFailed(&'static str),
}

impl DbtHttpError {
    pub fn status(&self) -> StatusCode {
        match self {
            Self::GitSecretBindForbidden
            | Self::GitHostChangeRequiresBind
            | Self::SelfApproval
            | Self::SelfApprovalAuthor
            | Self::DeployNotAllowedInEnv(_)
            | Self::PolicyForbids
            | Self::MissingPermission(_) => StatusCode::FORBIDDEN,
            Self::Validation(_) => StatusCode::BAD_REQUEST,
            Self::FreezeWindow => StatusCode::LOCKED,
            Self::NotImplemented => StatusCode::NOT_IMPLEMENTED,
            Self::GateNotSatisfied
            | Self::MergeHeadChanged
            | Self::MergeConflict
            | Self::MergeBlockedByHost
            | Self::MergeInProgress
            | Self::ChangeRequestNotOpen
            | Self::ReviewHeadChanged => StatusCode::CONFLICT,
            Self::MergeMethodNotAllowed
            | Self::PolicyInvalid
            | Self::PolicyBelowFloor
            | Self::ClassificationDowngrade => StatusCode::UNPROCESSABLE_ENTITY,
            Self::SelfReview | Self::OverrideDisabled | Self::SelfOverride => StatusCode::FORBIDDEN,
            Self::ReviewNotFound | Self::FileNotInDiff => StatusCode::NOT_FOUND,
            Self::OverrideReasonRequired => StatusCode::BAD_REQUEST,
            Self::GitHostUnreachable | Self::GitHostError => StatusCode::BAD_GATEWAY,
            Self::ChangeRequestNotFound | Self::PlanNotReady | Self::ModelNotBuilt => {
                StatusCode::NOT_FOUND
            }
            Self::PreviewForbidden => StatusCode::FORBIDDEN,
            Self::PreviewTimeout => StatusCode::GATEWAY_TIMEOUT,
            Self::GitHostNotConnected
            | Self::ChangeRequestExists
            | Self::ChangeRequestMerged
            | Self::CiNotConfigured
            | Self::CiInProgress
            | Self::CiNotReady
            | Self::PreviewFailed
            | Self::NoBaselineRelease
            | Self::SessionNotReady
            | Self::SessionBusy
            | Self::FileChanged
            | Self::EnvironmentHasJobs
            | Self::ProductionEnvironmentExists
            | Self::JobIsDeferredTo
            | Self::JobOverlapSkipped
            | Self::NoDeferralState
            | Self::DeployInProgress
            | Self::WapAdoptionRequired
            | Self::ReleaseDataGone
            | Self::DeployWaiting(_)
            | Self::ReleaseExists
            | Self::NotPinned
            | Self::SecretInUse
            | Self::SecretNameTaken
            | Self::WapMacroConflict => StatusCode::CONFLICT,
            Self::WapCatalogMismatch
            | Self::GitHostUnauthorized
            | Self::BranchNotOnRemote
            | Self::BaseEqualsHead
            | Self::ProtectedBranch
            | Self::PersonalSchemaUnsupported
            | Self::RepoHostBlocked
            | Self::SubdirectoryNotFound
            | Self::DefaultBranchNotFound
            | Self::CommitNotOnDefaultBranch { .. }
            | Self::RunAsNotAllowed
            | Self::CloneFailed(_) => StatusCode::UNPROCESSABLE_ENTITY,
        }
    }

    pub fn code(&self) -> &'static str {
        match self {
            Self::GitSecretBindForbidden => codes::GIT_SECRET_BIND_FORBIDDEN,
            Self::GitHostChangeRequiresBind => codes::GIT_HOST_CHANGE_REQUIRES_BIND,
            Self::NotImplemented => codes::NOT_IMPLEMENTED,
            Self::GateNotSatisfied => codes::GATE_NOT_SATISFIED,
            Self::MergeHeadChanged => codes::MERGE_HEAD_CHANGED,
            Self::MergeConflict => codes::MERGE_CONFLICT,
            Self::MergeBlockedByHost => codes::MERGE_BLOCKED_BY_HOST,
            Self::MergeMethodNotAllowed => codes::MERGE_METHOD_NOT_ALLOWED,
            Self::MergeInProgress => codes::MERGE_IN_PROGRESS,
            Self::ChangeRequestNotOpen => codes::CHANGE_REQUEST_NOT_OPEN,
            Self::ReviewHeadChanged => codes::REVIEW_HEAD_CHANGED,
            Self::SelfReview => codes::SELF_REVIEW,
            Self::ReviewNotFound => codes::REVIEW_NOT_FOUND,
            Self::OverrideDisabled => codes::OVERRIDE_DISABLED,
            Self::SelfOverride => codes::SELF_OVERRIDE,
            Self::OverrideReasonRequired => codes::OVERRIDE_REASON_REQUIRED,
            Self::PolicyInvalid => codes::POLICY_INVALID,
            Self::PolicyBelowFloor => codes::POLICY_BELOW_FLOOR,
            Self::FileNotInDiff => codes::FILE_NOT_IN_DIFF,
            Self::ClassificationDowngrade => codes::CLASSIFICATION_DOWNGRADE,
            Self::GitHostNotConnected => codes::GIT_HOST_NOT_CONNECTED,
            Self::GitHostUnauthorized => codes::GIT_HOST_UNAUTHORIZED,
            Self::GitHostUnreachable => codes::GIT_HOST_UNREACHABLE,
            Self::GitHostError => codes::GIT_HOST_ERROR,
            Self::BranchNotOnRemote => codes::BRANCH_NOT_ON_REMOTE,
            Self::BaseEqualsHead => codes::BASE_EQUALS_HEAD,
            Self::ChangeRequestExists => codes::CHANGE_REQUEST_EXISTS,
            Self::ChangeRequestNotFound => codes::CHANGE_REQUEST_NOT_FOUND,
            Self::ChangeRequestMerged => codes::CHANGE_REQUEST_MERGED,
            Self::CiNotConfigured => codes::CI_NOT_CONFIGURED,
            Self::CiInProgress => codes::CI_IN_PROGRESS,
            Self::CiNotReady => codes::CI_NOT_READY,
            Self::PlanNotReady => codes::PLAN_NOT_READY,
            Self::ModelNotBuilt => codes::MODEL_NOT_BUILT,
            Self::PreviewForbidden => codes::PREVIEW_FORBIDDEN,
            Self::PreviewTimeout => codes::PREVIEW_TIMEOUT,
            Self::PreviewFailed => codes::PREVIEW_FAILED,
            Self::NoBaselineRelease => codes::NO_BASELINE_RELEASE,
            Self::SessionNotReady => codes::SESSION_NOT_READY,
            Self::SessionBusy => codes::SESSION_BUSY,
            Self::FileChanged => codes::FILE_CHANGED,
            Self::SecretInUse => codes::SECRET_IN_USE,
            Self::SecretNameTaken => codes::SECRET_NAME_TAKEN,
            Self::ProtectedBranch => codes::PROTECTED_BRANCH,
            Self::PersonalSchemaUnsupported => codes::PERSONAL_SCHEMA_UNSUPPORTED,
            Self::RepoHostBlocked => codes::REPO_HOST_BLOCKED,
            Self::SubdirectoryNotFound => codes::SUBDIRECTORY_NOT_FOUND,
            Self::DefaultBranchNotFound => codes::DEFAULT_BRANCH_NOT_FOUND,
            Self::EnvironmentHasJobs => codes::ENVIRONMENT_HAS_JOBS,
            Self::ProductionEnvironmentExists => codes::PRODUCTION_ENVIRONMENT_EXISTS,
            Self::JobIsDeferredTo => codes::JOB_IS_DEFERRED_TO,
            Self::JobOverlapSkipped => codes::JOB_OVERLAP_SKIPPED,
            Self::NoDeferralState => codes::NO_DEFERRAL_STATE,
            Self::RunAsNotAllowed => codes::RUN_AS_NOT_ALLOWED,
            Self::DeployInProgress | Self::DeployWaiting(_) => codes::DEPLOY_IN_PROGRESS,
            Self::WapAdoptionRequired => codes::WAP_ADOPTION_REQUIRED,
            Self::WapMacroConflict => codes::WAP_MACRO_CONFLICT,
            Self::WapCatalogMismatch => codes::WAP_CATALOG_MISMATCH,
            Self::ReleaseDataGone => codes::RELEASE_DATA_GONE,
            Self::FreezeWindow => codes::FREEZE_WINDOW,
            Self::SelfApproval | Self::SelfApprovalAuthor => codes::SELF_APPROVAL,
            Self::DeployNotAllowedInEnv(_) => codes::DEPLOY_NOT_ALLOWED_IN_ENV,
            Self::Validation(_) => codes::VALIDATION,
            // Not sent: see `body_code`.
            Self::MissingPermission(_) => "forbidden",
            Self::ReleaseExists => codes::RELEASE_EXISTS,
            Self::NotPinned => codes::NOT_PINNED,
            Self::PolicyForbids => codes::POLICY_FORBIDS,
            Self::CommitNotOnDefaultBranch { .. } => codes::COMMIT_NOT_ON_DEFAULT_BRANCH,
            Self::CloneFailed(_) => codes::GIT_CLONE_FAILED,
        }
    }

    pub fn message(&self) -> String {
        match self {
            Self::DeployWaiting(at) => format!(
                "A deployment to this environment is approved and activates at {}; \
                 cancel it before deploying another release",
                at.format("%Y-%m-%d %H:%M UTC")
            ),
            Self::CommitNotOnDefaultBranch { sha7, branch } => {
                format!("Commit {sha7} is not on the default branch {branch}")
            }
            Self::Validation(why) | Self::CloneFailed(why) => (*why).to_string(),
            Self::MissingPermission(msg) => msg.clone(),
            Self::DeployNotAllowedInEnv(env) => format!("You need deploy access to {env}"),
            other => other.fixed_message().to_string(),
        }
    }

    /// The `code` the body carries: none for a missing permission, as for any policy refusal.
    fn body_code(&self) -> Option<&'static str> {
        match self {
            Self::MissingPermission(_) => None,
            other => Some(other.code()),
        }
    }

    /// The variants whose text does not depend on what they carry.
    fn fixed_message(&self) -> &'static str {
        match self {
            // The same message a refusal from the policy engine carries; only `code` is new.
            Self::GitSecretBindForbidden | Self::GitHostChangeRequiresBind => "forbidden",
            Self::NotImplemented => "not implemented yet",
            Self::GateNotSatisfied => "the merge gate is not satisfied",
            Self::MergeHeadChanged => "the change request has a newer commit than the one you saw; reload it",
            Self::MergeConflict => "the host cannot merge this change request (conflicts)",
            Self::MergeBlockedByHost => "the git host's branch protection refused the merge",
            Self::MergeMethodNotAllowed => "this merge method is not allowed by the policy or the repository",
            Self::MergeInProgress => "a merge of this change request is already running",
            Self::ChangeRequestNotOpen => "the change request is merged or closed",
            Self::ReviewHeadChanged => "the change request has a newer commit than the one you reviewed",
            Self::SelfReview => "you cannot approve or request changes on your own change request",
            Self::ReviewNotFound => "review not found",
            Self::OverrideDisabled => "override is off for this workspace, or you lack dbt:gate:override",
            Self::SelfOverride => "you cannot override the gate of your own change request",
            Self::OverrideReasonRequired => "an override needs a reason of at least 10 characters",
            Self::PolicyInvalid => "egret.yml is not valid; the last valid policy stays in force",
            Self::PolicyBelowFloor => "a value is below the workspace floor",
            Self::FileNotInDiff => "the file is not part of this change request",
            Self::ClassificationDowngrade => "a change class can be raised, not lowered",
            Self::GitHostNotConnected => "the project has no git host connection",
            Self::GitHostUnauthorized => "the git host rejected the token or it lacks permissions",
            Self::GitHostUnreachable => "the git host cannot be reached",
            Self::GitHostError => "the git host returned an error",
            Self::BranchNotOnRemote => "the branch is not on the remote; push it first",
            Self::BaseEqualsHead => "the base and head branches are the same",
            Self::ChangeRequestExists => "an open change request already exists for this branch",
            Self::ChangeRequestNotFound => "change request not found",
            Self::ChangeRequestMerged => "the change request is already merged",
            Self::CiNotConfigured => "the project has no CI environment",
            Self::CiInProgress => "a CI run is already queued or running on this commit",
            Self::CiNotReady => "CI has not passed on the current head yet",
            Self::PlanNotReady => "the plan is not ready: the impact check has not run",
            Self::ModelNotBuilt => "the model was not built by this CI run",
            Self::PreviewForbidden => {
                "you cannot read this model, or masks or row filters could apply; no preview"
            }
            Self::PreviewTimeout => "the engine did not answer the preview in time",
            Self::PreviewFailed => "the engine could not read the model's preview",
            Self::NoBaselineRelease => "the defer environment has no release yet",
            Self::SessionNotReady => "the dbt session is not ready yet",
            Self::SessionBusy => "another dbt command is running in this session",
            Self::FileChanged => "the file changed since it was read",
            Self::SecretInUse => "the credential is attached to a project; detach it first",
            Self::SecretNameTaken => "a secret with this name already exists",
            Self::ProtectedBranch => "the current branch is protected; create a branch first",
            Self::RepoHostBlocked => "the repository host is not allowed",
            Self::SubdirectoryNotFound => "the project subdirectory is not in the repository",
            Self::DefaultBranchNotFound => "the project's default branch is not on the remote",
            Self::EnvironmentHasJobs => {
                "the environment still has jobs; delete them or move them first"
            }
            Self::ProductionEnvironmentExists => "the project already has a production environment",
            Self::JobIsDeferredTo => "other jobs defer to this job; change them first",
            Self::JobOverlapSkipped => "the job already has an active run",
            Self::NoDeferralState => "the environment has no successful run to defer to",
            Self::RunAsNotAllowed => {
                "run_as must be a principal egret manages for this workspace"
            }
            Self::DeployInProgress | Self::DeployWaiting(_) => {
                "the environment already has a deployment in progress"
            }
            Self::WapAdoptionRequired => {
                "this environment publishes through write-audit-publish and its tables are not \
                 adopted yet: send confirm_adopt: true to rename them into the release schema"
            }
            Self::WapMacroConflict => {
                "the repository defines its own generate_schema_name macro; write-audit-publish \
                 supplies it, so remove yours"
            }
            Self::WapCatalogMismatch => {
                "the environment's catalog is not attached to the engine under that name; \
                 write-audit-publish needs the same Iceberg catalog name on every engine"
            }
            Self::ReleaseDataGone => {
                "the data of this release was already removed (only the active release and the \
                 two before it are kept)"
            }
            Self::FreezeWindow => "the environment is in a freeze window",
            Self::SelfApproval => "you cannot approve your own deployment",
            Self::SelfApprovalAuthor => {
                "You authored a commit in this release, so you cannot approve it"
            }
            Self::ReleaseExists => "this commit already has a release",
            Self::NotPinned => "the environment has no release pinned",
            Self::PolicyForbids => "the environment's promotion policy does not allow this",
            Self::CommitNotOnDefaultBranch { .. }
            | Self::Validation(_)
            | Self::MissingPermission(_)
            | Self::DeployNotAllowedInEnv(_)
            | Self::CloneFailed(_) => unreachable!("see message()"),
            Self::PersonalSchemaUnsupported => {
                "this engine cannot enforce a personal schema; dbt sessions need a Ranger-compiled profile"
            }
        }
    }
}

impl IntoResponse for DbtHttpError {
    fn into_response(self) -> Response {
        (
            self.status(),
            Json(ErrorBody {
                error: self.message(),
                code: self.body_code().map(str::to_string),
            }),
        )
            .into_response()
    }
}

pub type DbtApiError = ApiError<DbtHttpError>;
pub type DbtResult<T> = Result<T, DbtApiError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statuses_and_codes_are_stable() {
        let all = [
            (DbtHttpError::NotImplemented, 501, "not_implemented"),
            (DbtHttpError::GateNotSatisfied, 409, "gate_not_satisfied"),
            (DbtHttpError::MergeHeadChanged, 409, "merge_head_changed"),
            (DbtHttpError::MergeConflict, 409, "merge_conflict"),
            (
                DbtHttpError::MergeBlockedByHost,
                409,
                "merge_blocked_by_host",
            ),
            (
                DbtHttpError::MergeMethodNotAllowed,
                422,
                "merge_method_not_allowed",
            ),
            (DbtHttpError::MergeInProgress, 409, "merge_in_progress"),
            (
                DbtHttpError::ChangeRequestNotOpen,
                409,
                "change_request_not_open",
            ),
            (DbtHttpError::ReviewHeadChanged, 409, "review_head_changed"),
            (DbtHttpError::SelfReview, 403, "self_review"),
            (DbtHttpError::ReviewNotFound, 404, "review_not_found"),
            (DbtHttpError::OverrideDisabled, 403, "override_disabled"),
            (DbtHttpError::SelfOverride, 403, "self_override"),
            (
                DbtHttpError::OverrideReasonRequired,
                400,
                "override_reason_required",
            ),
            (DbtHttpError::PolicyInvalid, 422, "policy_invalid"),
            (DbtHttpError::PolicyBelowFloor, 422, "policy_below_floor"),
            (DbtHttpError::FileNotInDiff, 404, "file_not_in_diff"),
            (
                DbtHttpError::ClassificationDowngrade,
                422,
                "classification_downgrade",
            ),
            (
                DbtHttpError::GitHostNotConnected,
                409,
                "git_host_not_connected",
            ),
            (
                DbtHttpError::GitHostUnauthorized,
                422,
                "git_host_unauthorized",
            ),
            (
                DbtHttpError::GitHostUnreachable,
                502,
                "git_host_unreachable",
            ),
            (DbtHttpError::GitHostError, 502, "git_host_error"),
            (DbtHttpError::BranchNotOnRemote, 422, "branch_not_on_remote"),
            (DbtHttpError::BaseEqualsHead, 422, "base_equals_head"),
            (
                DbtHttpError::ChangeRequestExists,
                409,
                "change_request_exists",
            ),
            (
                DbtHttpError::ChangeRequestNotFound,
                404,
                "change_request_not_found",
            ),
            (
                DbtHttpError::ChangeRequestMerged,
                409,
                "change_request_merged",
            ),
            (DbtHttpError::CiNotConfigured, 409, "ci_not_configured"),
            (DbtHttpError::CiInProgress, 409, "ci_in_progress"),
            (DbtHttpError::CiNotReady, 409, "ci_not_ready"),
            (DbtHttpError::PlanNotReady, 404, "plan_not_ready"),
            (DbtHttpError::ModelNotBuilt, 404, "model_not_built"),
            (DbtHttpError::PreviewForbidden, 403, "preview_forbidden"),
            (DbtHttpError::PreviewTimeout, 504, "preview_timeout"),
            (DbtHttpError::PreviewFailed, 409, "preview_failed"),
            (DbtHttpError::NoBaselineRelease, 409, "no_baseline_release"),
            (DbtHttpError::SessionNotReady, 409, "session_not_ready"),
            (DbtHttpError::SessionBusy, 409, "session_busy"),
            (
                DbtHttpError::GitSecretBindForbidden,
                403,
                "git_secret_bind_forbidden",
            ),
            (
                DbtHttpError::GitHostChangeRequiresBind,
                403,
                "git_host_change_requires_bind",
            ),
            (DbtHttpError::FileChanged, 409, "file_changed"),
            (DbtHttpError::SecretInUse, 409, "secret_in_use"),
            (DbtHttpError::SecretNameTaken, 409, "secret_name_taken"),
            (DbtHttpError::ProtectedBranch, 422, "protected_branch"),
            (DbtHttpError::RepoHostBlocked, 422, "repo_host_blocked"),
            (
                DbtHttpError::SubdirectoryNotFound,
                422,
                "subdirectory_not_found",
            ),
            (
                DbtHttpError::DefaultBranchNotFound,
                422,
                "default_branch_not_found",
            ),
            (
                DbtHttpError::PersonalSchemaUnsupported,
                422,
                "personal_schema_unsupported",
            ),
            (
                DbtHttpError::EnvironmentHasJobs,
                409,
                "environment_has_jobs",
            ),
            (
                DbtHttpError::ProductionEnvironmentExists,
                409,
                "production_environment_exists",
            ),
            (DbtHttpError::JobIsDeferredTo, 409, "job_is_deferred_to"),
            (DbtHttpError::JobOverlapSkipped, 409, "job_overlap_skipped"),
            (DbtHttpError::NoDeferralState, 409, "no_deferral_state"),
            (DbtHttpError::RunAsNotAllowed, 422, "run_as_not_allowed"),
            (DbtHttpError::DeployInProgress, 409, "deploy_in_progress"),
            (
                DbtHttpError::WapAdoptionRequired,
                409,
                "wap_adoption_required",
            ),
            (DbtHttpError::WapMacroConflict, 409, "wap_macro_conflict"),
            (
                DbtHttpError::WapCatalogMismatch,
                422,
                "wap_catalog_mismatch",
            ),
            (DbtHttpError::ReleaseDataGone, 409, "release_data_gone"),
            (DbtHttpError::FreezeWindow, 423, "freeze_window"),
            (
                DbtHttpError::DeployNotAllowedInEnv("prod".into()),
                403,
                "deploy_not_allowed_in_env",
            ),
            (DbtHttpError::SelfApproval, 403, "self_approval"),
            (DbtHttpError::SelfApprovalAuthor, 403, "self_approval"),
            (DbtHttpError::Validation("x"), 400, "validation"),
            (
                DbtHttpError::MissingPermission("x".into()),
                403,
                "forbidden",
            ),
            (
                DbtHttpError::DeployWaiting(chrono::Utc::now()),
                409,
                "deploy_in_progress",
            ),
            (
                DbtHttpError::CommitNotOnDefaultBranch {
                    sha7: "abc1234".into(),
                    branch: "main".into(),
                },
                422,
                "commit_not_on_default_branch",
            ),
            (DbtHttpError::ReleaseExists, 409, "release_exists"),
            (DbtHttpError::NotPinned, 409, "not_pinned"),
            (DbtHttpError::PolicyForbids, 403, "policy_forbids"),
            (
                DbtHttpError::CloneFailed("git clone failed"),
                422,
                "git_clone_failed",
            ),
        ];
        for (e, status, code) in all {
            assert_eq!(e.status().as_u16(), status);
            assert_eq!(e.code(), code);
        }
    }
}
