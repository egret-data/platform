//! Failures with a status or `code` that `egret_core::Error` has no variant for.

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use egret_core::http::{ApiError, ErrorBody};
use egret_dbt_api::codes;

/// Why a new repository address could not be shown to be the project's repository under a new
/// name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenameUnchecked {
    NotConnected,
    /// The host's id of the current repository is not known yet.
    NotLearned,
    /// The connection's token does not read the new name.
    CannotRead,
    NoAnswer,
    /// The host only forwards this name.
    OldName,
}

impl RenameUnchecked {
    fn message(self) -> &'static str {
        match self {
            Self::NotConnected => {
                "This project already has pull requests, and without a Git host connection a rename cannot be told from another repository. Connect the Git host, then save again. For another repository, create a new dbt project."
            }
            Self::NotLearned => {
                "This project already has pull requests, and Egret has not learned the Git host's id of its repository yet, so it cannot tell a rename from another repository. Egret learns it within 5 minutes while the connection works; then save again. For another repository, create a new dbt project."
            }
            Self::CannotRead => {
                "This project already has pull requests, and the connection's token cannot read the new name, so a rename cannot be checked. Check the spelling, give the token access to the repository, then save again. For another repository, create a new dbt project."
            }
            Self::NoAnswer => {
                "This project already has pull requests, and the Git host did not answer, so a rename cannot be checked. Try again in a few minutes. For another repository, create a new dbt project."
            }
            Self::OldName => {
                "This project already has pull requests, and the Git host only forwards this name to another one. Use the repository's current name."
            }
        }
    }
}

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
    BranchWithoutCommits,
    /// 409: an open change request already exists for the head.
    ChangeRequestExists,
    ProjectRepositoryInUse,
    /// 409, same code: the move may be a rename, and this is why that could not be checked.
    ProjectRenameUnchecked(RenameUnchecked),
    /// 404: no such change request.
    ChangeRequestNotFound,
    /// 409: the change request is merged.
    ChangeRequestMerged,
    /// Designs (PR 22): the status, `code`, text and `details` are chosen where the rule is
    /// checked; the codes are listed in `egret_dbt_api::codes`.
    Design {
        status: StatusCode,
        code: &'static str,
        message: String,
        details: Option<serde_json::Value>,
    },
    /// Planning (slice A10): the status, `code`, text and `details` are chosen where the rule
    /// is checked; the codes are listed in `egret_dbt_api::codes`.
    Plan {
        status: StatusCode,
        code: &'static str,
        message: String,
        details: Option<serde_json::Value>,
    },
    /// A refusal of an Airflow deployment, DAG check or try; the codes are listed in
    /// `egret_dbt_api::codes`.
    Airflow {
        status: StatusCode,
        code: &'static str,
        message: String,
        details: Option<serde_json::Value>,
    },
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
    /// 409: a Studio preview needs upstream models that are not built in the personal schema;
    /// the names are in `details.missing`.
    UpstreamNotBuilt(Vec<String>),
    /// 409: the defer environment has no release.
    NoBaselineRelease,
    /// 501: the route is declared but its handler has not landed.
    NotImplemented,
    /// 503: dbt Studio is not enabled on this server (no session launcher / job executor).
    NotConfigured,
    /// 409: the stored dbt version has no image configured on this server. The message names the
    /// version and the config key.
    DbtVersionUnavailable(String),
    /// 404: no such pipeline at this ref, or not in this workspace.
    PipelineNotFound,
    /// 409: the environment has no release that contains this pipeline.
    PipelineNotDeployed,
    /// 409: the pipeline in the release does not validate, so it cannot run.
    PipelineInvalid,
    /// 409: the pipeline is already running and `on_overlap` is `skip`.
    PipelineOverlapSkipped,
    /// 422: the pipeline is partitioned: say which partition.
    PartitionRequired,
    /// 422: the pipeline has no partition, so none can be given.
    PartitionNotSupported,
    /// 422: the partition key is malformed, before `start` or in the future.
    PartitionInvalid,
    /// 422: a backfill's `select_override` is not a selector the runner accepts (empty, over 500
    /// characters, a character outside the allowed set, or a token starting with `-`).
    SelectOverrideInvalid,
    /// 409: the partition already has an active run.
    PartitionRunning,
    /// 422: a production full refresh or backfill needs `confirm` to equal the pipeline name.
    ConfirmationRequired,
    /// 422: `vars` names a key the pipeline does not declare in `inputs`, or is over 16 KB.
    InvalidVars,
    /// 409: `from=failed` is not possible (another release, or no `run_results.json`); rerun from the start instead.
    RetryUnavailable,
    /// 409: the run is still queued or running.
    RunNotFinished,
    /// 409: a CI run, or a successful run with `from=failed`, cannot be rerun.
    RunNotRerunnable,
    /// 422: more than 366 partitions in a backfill, or more than 400 keys in a listing.
    RangeTooLarge,
    /// 422: every partition of the range is skipped or blocked, so a backfill would be empty.
    NothingToBuild,
    /// 422: the plan token is not valid for this caller or pipeline.
    PlanTokenInvalid,
    /// 422: the request differs from the plan the token was issued for.
    PlanMismatch,
    /// 409: the plan token is older than 15 minutes.
    PlanExpired,
    /// 409: the release or a partition changed since the plan; preview again.
    PlanStale,
    /// 409: this plan token already started a backfill; plan again.
    PlanTokenUsed,
    /// The pipeline has a step kind that only the engine runtime can run, and the environment
    /// has the engine runtime off.
    EngineRuntimeRequired,
    /// 422: `max_parallel` is above the slots of the pool for this environment type.
    MaxParallelExceedsPool,
    /// 409: an active backfill of the same pipeline and environment covers part of this range.
    BackfillOverlap,
    /// 409: the backfill has finished or was cancelled.
    BackfillNotActive,
    /// 409: the environment moved to another release since the backfill was planned: its days
    /// are not rerun against a release nobody confirmed.
    BackfillReleaseChanged,
    /// 409: the backfill waits for approval; only cancel or reject apply.
    BackfillAwaitingApproval,
    /// 409: approve or reject on a backfill that is not waiting for approval.
    BackfillNotAwaitingApproval,
    /// 422: the pipeline names a pool the workspace does not have.
    PoolUnknown,
    /// 409: a pool with this name already exists in the workspace.
    PoolExists,
    /// 409: pipelines still reference the pool, so it cannot be deleted.
    PoolInUse,
    /// 404: no such pool in the workspace.
    PoolNotFound,
    /// 422: slots must be integers of at least 1.
    SlotsInvalid,
    /// 400: the cursor is not one this endpoint issued.
    InvalidCursor,
    /// 400: `kind=adhoc` is not available yet.
    KindNotSupported,
    /// 409: no manifest exists for this ref yet (CI `parse` has not run).
    ManifestUnavailable,
    /// 422: the YAML of a pipeline does not parse.
    YamlSyntax(String),
    /// 422: the selector is not valid, or is one the preview does not count.
    SelectorInvalid(String),
    /// 404: the node is not in the release and has no history.
    NodeNotFound,
    /// 422: `day` is in the future or not `YYYY-MM-DD`.
    DayInvalid,
    /// 422: `days` is outside 1 to 180.
    DaysOutOfRange,
    /// 409: a node chosen for a freshness check has no policy.
    FreshnessNotConfigured,
    /// 409: a freshness check is already running in the environment.
    FreshnessCheckRunning,
    /// 404: the change request has no data diff result yet.
    DataDiffNotFound,
    /// 409: the data diff is still running.
    DataDiffRunning,
    /// 422: the person cannot be asked to review. The same answer as for an unknown id.
    ReviewerNotAllowed,
    /// 422: more reviewers than a pull request takes.
    ReviewersTooMany,
    /// 409: the title or description changed on the host since the caller read it.
    ChangeRequestTextStale {
        title: String,
        description: String,
    },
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
    /// 503: the TLS handshake with the session pod failed; the session was failed.
    SessionTlsFailed,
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
    /// 422: the project's subdirectory is not in the repository on the configured branch
    /// (checked at save when the remote is reachable, and while cloning).
    SubdirectoryNotFound {
        subdirectory: String,
        branch: String,
    },
    /// 422: the project's default branch does not exist on the remote.
    DefaultBranchNotFound,
    /// 409: the environment still has jobs that run in it or defer to it.
    EnvironmentHasJobs,
    /// 409: an environment that would change or go uses an Airflow instance.
    AirflowEnvironmentMapped,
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
    /// 409: the environment does not have write-audit-publish turned on.
    WapNotEnabled,
    /// 409: the environment has no release pinned to rerun.
    WapNoCurrentRelease,
    /// 409: a job run or pipeline step that builds models in a write-audit-publish environment.
    WapBuildRefused,
    /// 409: turning write-audit-publish on while a run that builds models is running.
    WapBuildRunning,
    /// 409: the repository defines its own `generate_schema_name`, which write-audit-publish
    /// needs to own.
    WapMacroConflict,
    /// 422: the environment's catalog is not attached to the engine under that name.
    WapCatalogMismatch,
    /// 422: the project's engine cannot publish through write-audit-publish (StarRocks cannot
    /// rename a table into another database).
    WapUnsupportedEngine,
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
    CommitNotOnDefaultBranch {
        sha7: String,
        branch: String,
    },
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
            Self::Design { status, .. } => *status,
            Self::Plan { status, .. } => *status,
            Self::Airflow { status, .. } => *status,
            Self::FreezeWindow => StatusCode::LOCKED,
            Self::NotImplemented => StatusCode::NOT_IMPLEMENTED,
            Self::NotConfigured | Self::SessionTlsFailed => StatusCode::SERVICE_UNAVAILABLE,
            Self::PipelineNotFound
            | Self::PoolNotFound
            | Self::NodeNotFound
            | Self::DataDiffNotFound => StatusCode::NOT_FOUND,
            Self::PipelineNotDeployed
            | Self::PipelineInvalid
            | Self::PipelineOverlapSkipped
            | Self::PartitionRunning
            | Self::RetryUnavailable
            | Self::RunNotFinished
            | Self::RunNotRerunnable
            | Self::PlanExpired
            | Self::PlanStale
            | Self::PlanTokenUsed
            | Self::EngineRuntimeRequired
            | Self::BackfillOverlap
            | Self::BackfillNotActive
            | Self::BackfillReleaseChanged
            | Self::BackfillAwaitingApproval
            | Self::BackfillNotAwaitingApproval
            | Self::PoolExists
            | Self::PoolInUse
            | Self::ManifestUnavailable
            | Self::FreshnessNotConfigured
            | Self::FreshnessCheckRunning
            | Self::DataDiffRunning => StatusCode::CONFLICT,
            Self::PartitionRequired
            | Self::PartitionNotSupported
            | Self::PartitionInvalid
            | Self::SelectOverrideInvalid
            | Self::ConfirmationRequired
            | Self::InvalidVars
            | Self::RangeTooLarge
            | Self::NothingToBuild
            | Self::PlanTokenInvalid
            | Self::PlanMismatch
            | Self::MaxParallelExceedsPool
            | Self::PoolUnknown
            | Self::YamlSyntax(_)
            | Self::SelectorInvalid(_)
            | Self::SlotsInvalid
            | Self::DayInvalid
            | Self::DaysOutOfRange => StatusCode::UNPROCESSABLE_ENTITY,
            Self::InvalidCursor | Self::KindNotSupported => StatusCode::BAD_REQUEST,
            Self::ReviewerNotAllowed | Self::ReviewersTooMany => StatusCode::UNPROCESSABLE_ENTITY,
            Self::ChangeRequestTextStale { .. } => StatusCode::CONFLICT,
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
            | Self::DbtVersionUnavailable(_)
            | Self::ChangeRequestExists
            | Self::ProjectRepositoryInUse
            | Self::ProjectRenameUnchecked(_)
            | Self::ChangeRequestMerged
            | Self::CiNotConfigured
            | Self::CiInProgress
            | Self::CiNotReady
            | Self::PreviewFailed
            | Self::UpstreamNotBuilt(_)
            | Self::NoBaselineRelease
            | Self::SessionNotReady
            | Self::SessionBusy
            | Self::FileChanged
            | Self::EnvironmentHasJobs
            | Self::ProductionEnvironmentExists
            | Self::AirflowEnvironmentMapped
            | Self::JobIsDeferredTo
            | Self::JobOverlapSkipped
            | Self::NoDeferralState
            | Self::DeployInProgress
            | Self::WapAdoptionRequired
            | Self::WapNotEnabled
            | Self::WapNoCurrentRelease
            | Self::WapBuildRefused
            | Self::WapBuildRunning
            | Self::ReleaseDataGone
            | Self::DeployWaiting(_)
            | Self::ReleaseExists
            | Self::NotPinned
            | Self::SecretInUse
            | Self::SecretNameTaken
            | Self::WapMacroConflict => StatusCode::CONFLICT,
            Self::WapCatalogMismatch
            | Self::WapUnsupportedEngine
            | Self::GitHostUnauthorized
            | Self::BranchNotOnRemote
            | Self::BaseEqualsHead
            | Self::BranchWithoutCommits
            | Self::ProtectedBranch
            | Self::PersonalSchemaUnsupported
            | Self::RepoHostBlocked
            | Self::SubdirectoryNotFound { .. }
            | Self::DefaultBranchNotFound
            | Self::CommitNotOnDefaultBranch { .. }
            | Self::RunAsNotAllowed
            | Self::CloneFailed(_) => StatusCode::UNPROCESSABLE_ENTITY,
        }
    }

    pub fn code(&self) -> &'static str {
        match self {
            Self::Design { code, .. } => code,
            Self::Plan { code, .. } => code,
            Self::Airflow { code, .. } => code,
            Self::GitSecretBindForbidden => codes::GIT_SECRET_BIND_FORBIDDEN,
            Self::GitHostChangeRequiresBind => codes::GIT_HOST_CHANGE_REQUIRES_BIND,
            Self::NotImplemented => codes::NOT_IMPLEMENTED,
            Self::NotConfigured => codes::DBT_NOT_CONFIGURED,
            Self::DbtVersionUnavailable(_) => codes::DBT_VERSION_UNAVAILABLE,
            Self::PipelineNotFound => codes::PIPELINE_NOT_FOUND,
            Self::PipelineNotDeployed => codes::PIPELINE_NOT_DEPLOYED,
            Self::PipelineInvalid => codes::PIPELINE_INVALID,
            Self::PipelineOverlapSkipped => codes::PIPELINE_OVERLAP_SKIPPED,
            Self::PartitionRequired => codes::PARTITION_REQUIRED,
            Self::PartitionNotSupported => codes::PARTITION_NOT_SUPPORTED,
            Self::PartitionInvalid => codes::PARTITION_INVALID,
            Self::SelectOverrideInvalid => codes::SELECT_OVERRIDE_INVALID,
            Self::PartitionRunning => codes::PARTITION_RUNNING,
            Self::ConfirmationRequired => codes::CONFIRMATION_REQUIRED,
            Self::InvalidVars => codes::INVALID_VARS,
            Self::RetryUnavailable => codes::RETRY_UNAVAILABLE,
            Self::RunNotFinished => codes::RUN_NOT_FINISHED,
            Self::RunNotRerunnable => codes::RUN_NOT_RERUNNABLE,
            Self::RangeTooLarge => codes::RANGE_TOO_LARGE,
            Self::NothingToBuild => codes::NOTHING_TO_BUILD,
            Self::PlanTokenInvalid => codes::PLAN_TOKEN_INVALID,
            Self::PlanMismatch => codes::PLAN_MISMATCH,
            Self::PlanExpired => codes::PLAN_EXPIRED,
            Self::PlanStale => codes::PLAN_STALE,
            Self::PlanTokenUsed => codes::PLAN_TOKEN_USED,
            Self::EngineRuntimeRequired => codes::ENGINE_RUNTIME_REQUIRED,
            Self::MaxParallelExceedsPool => codes::MAX_PARALLEL_EXCEEDS_POOL,
            Self::BackfillOverlap => codes::BACKFILL_OVERLAP,
            Self::BackfillNotActive => codes::BACKFILL_NOT_ACTIVE,
            Self::BackfillReleaseChanged => codes::BACKFILL_RELEASE_CHANGED,
            Self::BackfillAwaitingApproval => codes::BACKFILL_AWAITING_APPROVAL,
            Self::BackfillNotAwaitingApproval => codes::BACKFILL_NOT_AWAITING_APPROVAL,
            Self::PoolUnknown => codes::POOL_UNKNOWN,
            Self::PoolExists => codes::POOL_EXISTS,
            Self::PoolInUse => codes::POOL_IN_USE,
            Self::PoolNotFound => codes::POOL_NOT_FOUND,
            Self::SlotsInvalid => codes::SLOTS_INVALID,
            Self::InvalidCursor => codes::INVALID_CURSOR,
            Self::KindNotSupported => codes::KIND_NOT_SUPPORTED,
            Self::ManifestUnavailable => codes::MANIFEST_UNAVAILABLE,
            Self::YamlSyntax(_) => codes::YAML_SYNTAX,
            Self::SelectorInvalid(_) => codes::SELECTOR_INVALID,
            Self::NodeNotFound => codes::NODE_NOT_FOUND,
            Self::DayInvalid => codes::DAY_INVALID,
            Self::DaysOutOfRange => codes::DAYS_OUT_OF_RANGE,
            Self::FreshnessNotConfigured => codes::FRESHNESS_NOT_CONFIGURED,
            Self::FreshnessCheckRunning => codes::FRESHNESS_CHECK_RUNNING,
            Self::DataDiffNotFound => codes::DATA_DIFF_NOT_FOUND,
            Self::DataDiffRunning => codes::DATA_DIFF_RUNNING,
            Self::ReviewerNotAllowed => codes::PLAN_PERSON_NOT_ALLOWED,
            Self::ReviewersTooMany => codes::PLAN_TOO_MANY,
            Self::ChangeRequestTextStale { .. } => codes::CHANGE_REQUEST_TEXT_STALE,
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
            Self::BranchWithoutCommits => codes::BRANCH_WITHOUT_COMMITS,
            Self::ChangeRequestExists => codes::CHANGE_REQUEST_EXISTS,
            Self::ProjectRepositoryInUse | Self::ProjectRenameUnchecked(_) => {
                codes::PROJECT_REPOSITORY_IN_USE
            }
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
            Self::UpstreamNotBuilt(_) => codes::UPSTREAM_NOT_BUILT,
            Self::NoBaselineRelease => codes::NO_BASELINE_RELEASE,
            Self::SessionNotReady => codes::SESSION_NOT_READY,
            Self::SessionTlsFailed => codes::SESSION_TLS_FAILED,
            Self::SessionBusy => codes::SESSION_BUSY,
            Self::FileChanged => codes::FILE_CHANGED,
            Self::SecretInUse => codes::SECRET_IN_USE,
            Self::SecretNameTaken => codes::SECRET_NAME_TAKEN,
            Self::ProtectedBranch => codes::PROTECTED_BRANCH,
            Self::PersonalSchemaUnsupported => codes::PERSONAL_SCHEMA_UNSUPPORTED,
            Self::RepoHostBlocked => codes::REPO_HOST_BLOCKED,
            Self::SubdirectoryNotFound { .. } => codes::SUBDIRECTORY_NOT_FOUND,
            Self::DefaultBranchNotFound => codes::DEFAULT_BRANCH_NOT_FOUND,
            Self::EnvironmentHasJobs => codes::ENVIRONMENT_HAS_JOBS,
            Self::ProductionEnvironmentExists => codes::PRODUCTION_ENVIRONMENT_EXISTS,
            Self::AirflowEnvironmentMapped => codes::AIRFLOW_ENVIRONMENT_MAPPED,
            Self::JobIsDeferredTo => codes::JOB_IS_DEFERRED_TO,
            Self::JobOverlapSkipped => codes::JOB_OVERLAP_SKIPPED,
            Self::NoDeferralState => codes::NO_DEFERRAL_STATE,
            Self::RunAsNotAllowed => codes::RUN_AS_NOT_ALLOWED,
            Self::DeployInProgress | Self::DeployWaiting(_) => codes::DEPLOY_IN_PROGRESS,
            Self::WapAdoptionRequired => codes::WAP_ADOPTION_REQUIRED,
            Self::WapNotEnabled => codes::WAP_NOT_ENABLED,
            Self::WapNoCurrentRelease => codes::WAP_NO_CURRENT_RELEASE,
            Self::WapBuildRefused => codes::WAP_BUILD_REFUSED,
            Self::WapBuildRunning => codes::WAP_BUILD_RUNNING,
            Self::WapMacroConflict => codes::WAP_MACRO_CONFLICT,
            Self::WapCatalogMismatch => codes::WAP_CATALOG_MISMATCH,
            Self::WapUnsupportedEngine => codes::WAP_UNSUPPORTED_ENGINE,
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
            Self::YamlSyntax(m) | Self::SelectorInvalid(m) => m.clone(),
            Self::UpstreamNotBuilt(m) => format!(
                "upstream models are not built in your personal schema: {}. Build them first \
                 (Build upstream), or defer the session to an environment",
                m.join(", ")
            ),
            Self::DeployWaiting(at) => format!(
                "A deployment to this environment is approved and activates at {}; \
                 cancel it before deploying another release",
                at.format("%Y-%m-%d %H:%M UTC")
            ),
            Self::CommitNotOnDefaultBranch { sha7, branch } => {
                format!("Commit {sha7} is not on the default branch {branch}")
            }
            Self::Validation(why) | Self::CloneFailed(why) => (*why).to_string(),
            Self::SubdirectoryNotFound {
                subdirectory,
                branch,
            } => format!(
                "the project subdirectory is not in the repository (subdirectory '{subdirectory}', branch '{branch}')"
            ),
            Self::MissingPermission(msg) => msg.clone(),
            Self::DbtVersionUnavailable(v) => egret_config::DbtPodConfig::unavailable_message(v),
            Self::Design { message, .. } => message.clone(),
            Self::Plan { message, .. } => message.clone(),
            Self::Airflow { message, .. } => message.clone(),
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
            Self::NotConfigured => {
                "dbt Studio is not enabled on this server; an administrator must configure it (dbt.launcher for sessions, dbt.job_executor for runs)"
            }
            Self::YamlSyntax(_) => "the yaml does not parse",
            Self::SelectorInvalid(_) => "the selector is not valid",
            Self::PipelineNotFound => "there is no such pipeline",
            Self::PipelineNotDeployed => "the environment has no release that contains this pipeline",
            Self::PipelineInvalid => "the pipeline in the release does not validate, so it cannot run",
            Self::PipelineOverlapSkipped => "the pipeline is already running and on_overlap is skip",
            Self::PartitionRequired => "the pipeline is partitioned: say which partition",
            Self::PartitionNotSupported => "the pipeline has no partition, so none can be given",
            Self::PartitionInvalid => "the partition key is malformed, before the pipeline start or in the future",
            Self::SelectOverrideInvalid => "select_override: letters, digits and _ . : + @ * / , - and spaces only (at most 500), none starting with -",
            Self::PartitionRunning => "the partition already has an active run",
            Self::ConfirmationRequired => "type the pipeline name to confirm this action on production",
            Self::InvalidVars => "vars names an input the pipeline does not declare, or is too large",
            Self::RetryUnavailable => "the failed steps cannot be retried; rerun the whole pipeline instead",
            Self::RunNotFinished => "the run has not finished",
            Self::RunNotRerunnable => "this run cannot be rerun that way",
            Self::RangeTooLarge => "the range has too many partitions",
            Self::NothingToBuild => "every partition of the range is already built or blocked: nothing to build",
            Self::PlanTokenInvalid => "the plan token is not valid",
            Self::PlanMismatch => "the request differs from the plan; preview again",
            Self::PlanExpired => "the plan has expired; preview again",
            Self::PlanStale => "something changed since the plan; preview again",
            Self::PlanTokenUsed => "this plan already started a backfill; preview again",
            Self::EngineRuntimeRequired => "this pipeline needs the engine runtime, which is off in this environment",
            Self::MaxParallelExceedsPool => "max_parallel is above the slots of the pool",
            Self::BackfillOverlap => "an active backfill already covers part of this range",
            Self::BackfillNotActive => "the backfill is not active",
            Self::BackfillReleaseChanged => "the environment moved to another release since this backfill was planned: plan a new one",
            Self::BackfillAwaitingApproval => "the backfill waits for approval",
            Self::BackfillNotAwaitingApproval => "the backfill is not waiting for approval",
            Self::PoolUnknown => "the pipeline names a pool that does not exist",
            Self::PoolExists => "a pool with this name already exists",
            Self::PoolInUse => "pipelines still use this pool",
            Self::PoolNotFound => "there is no such pool",
            Self::SlotsInvalid => "slots must be whole numbers of at least 1",
            Self::InvalidCursor => "invalid cursor",
            Self::KindNotSupported => "this kind of run is not available yet",
            Self::ManifestUnavailable => "no manifest exists for this ref yet",
            Self::NodeNotFound => "there is no such node in this release or its history",
            Self::DayInvalid => "day must be a date, today or earlier",
            Self::DaysOutOfRange => "days must be between 1 and 180",
            Self::FreshnessNotConfigured => "a chosen node has no freshness policy",
            Self::FreshnessCheckRunning => "a freshness check is already running here",
            Self::DataDiffNotFound => "the pull request has no data diff result yet",
            Self::DataDiffRunning => "the data diff is still running",
            Self::ReviewerNotAllowed => "this person cannot be asked to review",
            Self::ReviewersTooMany => "at most 10 people can be asked",
            Self::ChangeRequestTextStale { .. } => {
                "the pull request title or description changed since you opened it"
            }
            Self::GateNotSatisfied => "the merge gate is not satisfied",
            Self::MergeHeadChanged => "the pull request has a newer commit than the one you saw; reload it",
            Self::MergeConflict => "the host cannot merge this pull request (conflicts)",
            Self::MergeBlockedByHost => "the git host's branch protection refused the merge",
            Self::MergeMethodNotAllowed => "this merge method is not allowed by the policy or the repository",
            Self::MergeInProgress => "a merge of this pull request is already running",
            Self::ChangeRequestNotOpen => "the pull request is merged or closed",
            Self::ReviewHeadChanged => "the pull request has a newer commit than the one you reviewed",
            Self::SelfReview => "you cannot approve or request changes on your own pull request",
            Self::ReviewNotFound => "review not found",
            Self::OverrideDisabled => "override is off for this workspace, or you lack dbt:gate:override",
            Self::SelfOverride => "you cannot override the gate of your own pull request",
            Self::OverrideReasonRequired => "an override needs a reason of at least 10 characters",
            Self::PolicyInvalid => "egret.yml is not valid; the last valid policy stays in force",
            Self::PolicyBelowFloor => "a value is below the workspace floor",
            Self::FileNotInDiff => "the file is not part of this pull request",
            Self::ClassificationDowngrade => "a change class can be raised, not lowered",
            Self::GitHostNotConnected => "the project has no git host connection",
            Self::GitHostUnauthorized => "the git host rejected the token or it lacks permissions",
            Self::GitHostUnreachable => "the git host cannot be reached",
            Self::GitHostError => "the git host returned an error",
            Self::BranchNotOnRemote => "the branch is not on the remote; push it first",
            Self::BaseEqualsHead => "the base and head branches are the same",
            Self::BranchWithoutCommits => {
                "Push a commit to this branch first, then create the pull request."
            }
            Self::ChangeRequestExists => "an open pull request already exists for this branch",
            Self::ProjectRepositoryInUse => {
                "This project already has pull requests. Create a new dbt project for another repository."
            }
            Self::ProjectRenameUnchecked(why) => why.message(),
            Self::ChangeRequestNotFound => "pull request not found",
            Self::ChangeRequestMerged => "the pull request is already merged",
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
            Self::UpstreamNotBuilt(_) => unreachable!("see message()"),
            Self::NoBaselineRelease => "the defer environment has no release yet",
            Self::SessionNotReady => "the dbt session is not ready yet",
            Self::SessionTlsFailed => {
                "the dbt session could not be reached securely; reopen the session"
            }
            Self::SessionBusy => "another dbt command is running in this session",
            Self::FileChanged => "the file changed since it was read",
            Self::SecretInUse => "the credential is attached to a project; detach it first",
            Self::SecretNameTaken => "a secret with this name already exists",
            Self::ProtectedBranch => "the current branch is protected; create a branch first",
            Self::RepoHostBlocked => "the repository host is not allowed",
            Self::DefaultBranchNotFound => "the project's default branch is not on the remote",
            Self::EnvironmentHasJobs => {
                "the environment still has jobs; delete them or move them first"
            }
            Self::ProductionEnvironmentExists => "the project already has a production environment",
            Self::AirflowEnvironmentMapped => {
                "the environment uses an Airflow instance; unmap it first"
            }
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
            Self::WapNotEnabled => {
                "this environment does not use write-audit-publish; there is nothing to audit"
            }
            Self::WapNoCurrentRelease => {
                "the environment has no current release to run again"
            }
            Self::WapBuildRefused => crate::wap::BUILD_REFUSED_SENTENCE,
            Self::WapBuildRunning => {
                "a job or pipeline that builds models is still running in this environment; \
                 turn safe publish on when it has finished"
            }
            Self::WapCatalogMismatch => {
                "the environment's catalog is not attached to the engine under that name; \
                 write-audit-publish needs the same Iceberg catalog name on every engine"
            }
            Self::WapUnsupportedEngine => {
                "write-audit-publish is not available on this project's engine: it cannot rename a \
                 table into another schema"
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
            | Self::SubdirectoryNotFound { .. }
            | Self::Validation(_)
            | Self::MissingPermission(_)
            | Self::Design { .. }
            | Self::Plan { .. }
            | Self::Airflow { .. }
            | Self::DeployNotAllowedInEnv(_)
            | Self::DbtVersionUnavailable(_)
            | Self::CloneFailed(_) => unreachable!("see message()"),
            Self::PersonalSchemaUnsupported => {
                "this engine cannot enforce a personal schema; dbt sessions need a Ranger-compiled profile"
            }
        }
    }
}

impl DbtHttpError {
    /// A design refusal (PR 22): `details` is `{}` when there is nothing to say.
    pub fn design(
        status: StatusCode,
        code: &'static str,
        message: impl Into<String>,
        details: serde_json::Value,
    ) -> Self {
        Self::Design {
            status,
            code,
            message: message.into(),
            details: Some(details),
        }
    }

    /// Facts a client needs to act on the code (`ErrorBody.details`).
    fn details(&self) -> Option<serde_json::Value> {
        match self {
            Self::UpstreamNotBuilt(m) => Some(serde_json::json!({
                "missing": m,
                "build_select": build_select(m),
            })),
            Self::ChangeRequestTextStale { title, description } => {
                Some(serde_json::json!({"title": title, "description": description}))
            }
            Self::Design { details, .. } => details.clone(),
            Self::Plan { details, .. } => details.clone(),
            Self::Airflow { details, .. } => details.clone(),
            _ => None,
        }
    }
}

/// The selector that builds each model and everything above it: `+a +b`.
pub fn build_select(models: &[String]) -> String {
    models
        .iter()
        .map(|m| format!("+{m}"))
        .collect::<Vec<_>>()
        .join(" ")
}

impl IntoResponse for DbtHttpError {
    fn into_response(self) -> Response {
        (
            self.status(),
            Json(ErrorBody {
                error: self.message(),
                code: self.body_code().map(str::to_string),
                details: self.details(),
            }),
        )
            .into_response()
    }
}

pub type DbtApiError = ApiError<DbtHttpError>;
pub type DbtResult<T> = Result<T, DbtApiError>;

/// Whether a failed call was refused because it builds models in a write-audit-publish
/// environment.
pub(crate) fn is_wap_build_refused(e: &DbtApiError) -> bool {
    matches!(e, ApiError::Domain(DbtHttpError::WapBuildRefused))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statuses_and_codes_are_stable() {
        let all = [
            (DbtHttpError::NotImplemented, 501, "not_implemented"),
            (DbtHttpError::NotConfigured, 503, "dbt_not_configured"),
            (
                DbtHttpError::DbtVersionUnavailable("1.12".into()),
                409,
                "dbt_version_unavailable",
            ),
            (DbtHttpError::PipelineNotFound, 404, "pipeline_not_found"),
            (
                DbtHttpError::PipelineNotDeployed,
                409,
                "pipeline_not_deployed",
            ),
            (DbtHttpError::PipelineInvalid, 409, "pipeline_invalid"),
            (
                DbtHttpError::PipelineOverlapSkipped,
                409,
                "pipeline_overlap_skipped",
            ),
            (DbtHttpError::PartitionRequired, 422, "partition_required"),
            (
                DbtHttpError::PartitionNotSupported,
                422,
                "partition_not_supported",
            ),
            (DbtHttpError::PartitionInvalid, 422, "partition_invalid"),
            (
                DbtHttpError::SelectOverrideInvalid,
                422,
                "select_override_invalid",
            ),
            (DbtHttpError::PartitionRunning, 409, "partition_running"),
            (
                DbtHttpError::ConfirmationRequired,
                422,
                "confirmation_required",
            ),
            (DbtHttpError::InvalidVars, 422, "invalid_vars"),
            (DbtHttpError::RetryUnavailable, 409, "retry_unavailable"),
            (DbtHttpError::RunNotFinished, 409, "run_not_finished"),
            (DbtHttpError::RunNotRerunnable, 409, "run_not_rerunnable"),
            (DbtHttpError::RangeTooLarge, 422, "range_too_large"),
            (DbtHttpError::NothingToBuild, 422, "nothing_to_build"),
            (DbtHttpError::PlanTokenInvalid, 422, "plan_token_invalid"),
            (DbtHttpError::PlanMismatch, 422, "plan_mismatch"),
            (DbtHttpError::PlanExpired, 409, "plan_expired"),
            (DbtHttpError::PlanStale, 409, "plan_stale"),
            (DbtHttpError::PlanTokenUsed, 409, "plan_token_used"),
            (
                DbtHttpError::EngineRuntimeRequired,
                409,
                "engine_runtime_required",
            ),
            (
                DbtHttpError::MaxParallelExceedsPool,
                422,
                "max_parallel_exceeds_pool",
            ),
            (DbtHttpError::BackfillOverlap, 409, "backfill_overlap"),
            (DbtHttpError::BackfillNotActive, 409, "backfill_not_active"),
            (
                DbtHttpError::BackfillReleaseChanged,
                409,
                "backfill_release_changed",
            ),
            (
                DbtHttpError::BackfillAwaitingApproval,
                409,
                "backfill_awaiting_approval",
            ),
            (
                DbtHttpError::BackfillNotAwaitingApproval,
                409,
                "backfill_not_awaiting_approval",
            ),
            (DbtHttpError::PoolUnknown, 422, "pool_unknown"),
            (DbtHttpError::PoolExists, 409, "pool_exists"),
            (DbtHttpError::PoolInUse, 409, "pool_in_use"),
            (DbtHttpError::PoolNotFound, 404, "pool_not_found"),
            (DbtHttpError::SlotsInvalid, 422, "slots_invalid"),
            (DbtHttpError::InvalidCursor, 400, "invalid_cursor"),
            (DbtHttpError::KindNotSupported, 400, "kind_not_supported"),
            (DbtHttpError::YamlSyntax("x".into()), 422, "yaml_syntax"),
            (
                DbtHttpError::SelectorInvalid("x".into()),
                422,
                "selector_invalid",
            ),
            (
                DbtHttpError::ManifestUnavailable,
                409,
                "manifest_unavailable",
            ),
            (DbtHttpError::NodeNotFound, 404, "node_not_found"),
            (DbtHttpError::DayInvalid, 422, "day_invalid"),
            (DbtHttpError::DaysOutOfRange, 422, "days_out_of_range"),
            (
                DbtHttpError::FreshnessNotConfigured,
                409,
                "freshness_not_configured",
            ),
            (
                DbtHttpError::FreshnessCheckRunning,
                409,
                "freshness_check_running",
            ),
            (DbtHttpError::DataDiffNotFound, 404, "data_diff_not_found"),
            (DbtHttpError::DataDiffRunning, 409, "data_diff_running"),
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
            (
                DbtHttpError::ReviewerNotAllowed,
                422,
                "plan_person_not_allowed",
            ),
            (DbtHttpError::ReviewersTooMany, 422, "plan_too_many"),
            (
                DbtHttpError::ChangeRequestTextStale {
                    title: String::new(),
                    description: String::new(),
                },
                409,
                "change_request_text_stale",
            ),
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
                DbtHttpError::BranchWithoutCommits,
                422,
                "branch_without_commits",
            ),
            (
                DbtHttpError::ChangeRequestExists,
                409,
                "change_request_exists",
            ),
            (
                DbtHttpError::ProjectRepositoryInUse,
                409,
                "project_repository_in_use",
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
            (
                DbtHttpError::UpstreamNotBuilt(vec!["stg".into()]),
                409,
                "upstream_not_built",
            ),
            (DbtHttpError::NoBaselineRelease, 409, "no_baseline_release"),
            (DbtHttpError::SessionNotReady, 409, "session_not_ready"),
            (DbtHttpError::SessionTlsFailed, 503, "session_tls_failed"),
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
                DbtHttpError::SubdirectoryNotFound {
                    subdirectory: "x".into(),
                    branch: "main".into(),
                },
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
                DbtHttpError::AirflowEnvironmentMapped,
                409,
                "airflow_environment_mapped",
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
            (DbtHttpError::WapNotEnabled, 409, "wap_not_enabled"),
            (
                DbtHttpError::WapNoCurrentRelease,
                409,
                "wap_no_current_release",
            ),
            (DbtHttpError::WapBuildRefused, 409, "wap_build_refused"),
            (DbtHttpError::WapBuildRunning, 409, "wap_build_running"),
            (DbtHttpError::WapMacroConflict, 409, "wap_macro_conflict"),
            (
                DbtHttpError::WapCatalogMismatch,
                422,
                "wap_catalog_mismatch",
            ),
            (
                DbtHttpError::WapUnsupportedEngine,
                422,
                "wap_unsupported_engine",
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
            (
                DbtHttpError::design(
                    StatusCode::NOT_FOUND,
                    egret_dbt_api::codes::DESIGN_NOT_FOUND,
                    "no such design",
                    serde_json::json!({}),
                ),
                404,
                "design_not_found",
            ),
            (
                DbtHttpError::design(
                    StatusCode::CONFLICT,
                    egret_dbt_api::codes::DESIGN_STALE,
                    "stale",
                    serde_json::json!({ "current_revision": 2 }),
                ),
                409,
                "design_stale",
            ),
            (
                DbtHttpError::design(
                    StatusCode::FORBIDDEN,
                    egret_dbt_api::codes::DESIGN_SELF_APPROVAL,
                    "no",
                    serde_json::json!({}),
                ),
                403,
                "design_self_approval",
            ),
            (
                DbtHttpError::design(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    egret_dbt_api::codes::DESIGN_DEADLINE_INVALID,
                    "bad date",
                    serde_json::json!({ "field": "deadline" }),
                ),
                422,
                "design_deadline_invalid",
            ),
            (
                DbtHttpError::Airflow {
                    status: StatusCode::UNPROCESSABLE_ENTITY,
                    code: egret_dbt_api::codes::AIRFLOW_NOT_READY,
                    message: "this environment has no running Airflow instance".into(),
                    details: Some(serde_json::json!({ "why": "not_mapped" })),
                },
                422,
                "airflow_not_ready",
            ),
            (
                DbtHttpError::Plan {
                    status: StatusCode::CONFLICT,
                    code: egret_dbt_api::codes::PLAN_ISSUE_STALE,
                    message: "stale".into(),
                    details: Some(serde_json::json!({ "current": {} })),
                },
                409,
                "plan_issue_stale",
            ),
        ];
        for (e, status, code) in all {
            assert_eq!(e.status().as_u16(), status);
            assert_eq!(e.code(), code);
        }
    }

    #[test]
    fn pull_request_messages_say_pull_request() {
        for e in [
            DbtHttpError::DataDiffNotFound,
            DbtHttpError::MergeHeadChanged,
            DbtHttpError::MergeConflict,
            DbtHttpError::MergeInProgress,
            DbtHttpError::ChangeRequestNotOpen,
            DbtHttpError::ReviewHeadChanged,
            DbtHttpError::SelfReview,
            DbtHttpError::SelfOverride,
            DbtHttpError::FileNotInDiff,
            DbtHttpError::ChangeRequestExists,
            DbtHttpError::ProjectRepositoryInUse,
            DbtHttpError::ProjectRenameUnchecked(RenameUnchecked::NotConnected),
            DbtHttpError::ProjectRenameUnchecked(RenameUnchecked::NotLearned),
            DbtHttpError::ProjectRenameUnchecked(RenameUnchecked::CannotRead),
            DbtHttpError::ProjectRenameUnchecked(RenameUnchecked::NoAnswer),
            DbtHttpError::ProjectRenameUnchecked(RenameUnchecked::OldName),
            DbtHttpError::ChangeRequestNotFound,
            DbtHttpError::ChangeRequestMerged,
        ] {
            let message = e.message();
            assert!(message.contains("pull request"), "{message}");
            assert!(!message.contains("change request"), "{message}");
        }
    }
}
