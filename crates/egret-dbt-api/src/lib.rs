//! `egret-dbt-api`: wire types of the dbt Studio HTTP API.
//!
//! Contract only (P1a step 1): these types are what `openapi.json` and the generated
//! frontend client are built from. The handlers live in `egret-dbt`.

pub mod changes;
pub mod deploy;
pub mod deploy_gate;
pub mod ports;
pub mod release;
pub mod review;
pub mod types;

pub use changes::*;
pub use deploy::*;
pub use deploy_gate::*;
pub use release::*;
pub use review::*;
pub use types::*;

/// Machine-readable `ErrorBody.code` values this API returns, beside the HTTP status.
pub mod codes {
    /// 409: the session pod is starting, or the personal-schema grant is being applied.
    pub const SESSION_NOT_READY: &str = "session_not_ready";
    /// 422: the action would commit or push on the protected default branch.
    pub const PROTECTED_BRANCH: &str = "protected_branch";
    /// 422: the project's engine cannot enforce a personal schema (not a Ranger-compiled profile).
    pub const PERSONAL_SCHEMA_UNSUPPORTED: &str = "personal_schema_unsupported";
    /// 422: the repository host is not allowed (loopback, private, link-local or metadata address).
    pub const REPO_HOST_BLOCKED: &str = "repo_host_blocked";
    pub const SUBDIRECTORY_NOT_FOUND: &str = "subdirectory_not_found";
    pub const DEFAULT_BRANCH_NOT_FOUND: &str = "default_branch_not_found";
    pub const GIT_CLONE_FAILED: &str = "git_clone_failed";
    /// 409: the file changed on disk since `base_sha256` (optimistic concurrency on save).
    pub const FILE_CHANGED: &str = "file_changed";
    /// 409: another dbt command is already running in this session.
    pub const SESSION_BUSY: &str = "session_busy";
    /// 403: attaching a git credential needs the bind right (`secret:use` in the workspace, or
    /// the Platform `secret:read`) and the caller has neither.
    pub const GIT_SECRET_BIND_FORBIDDEN: &str = "git_secret_bind_forbidden";
    /// 409: the git credential is still attached to a project, so it cannot be deleted.
    pub const SECRET_IN_USE: &str = "secret_in_use";
    /// 409: a secret with this name already exists in the workspace.
    pub const SECRET_NAME_TAKEN: &str = "secret_name_taken";
    /// 403: the move would send the attached credential to another host, port or transport, which
    /// needs the bind right again, and the caller has neither `secret:use` nor `secret:read`.
    pub const GIT_HOST_CHANGE_REQUIRES_BIND: &str = "git_host_change_requires_bind";
    /// 403: the caller has `dbt:deploy` but the environment's access list does not name them.
    pub const DEPLOY_NOT_ALLOWED_IN_ENV: &str = "deploy_not_allowed_in_env";
    /// 501: the route is declared but not implemented yet.
    pub const NOT_IMPLEMENTED: &str = "not_implemented";
    /// 409: deleting an environment that jobs still run in or defer to.
    pub const ENVIRONMENT_HAS_JOBS: &str = "environment_has_jobs";
    /// 409: the project already has a production environment.
    pub const PRODUCTION_ENVIRONMENT_EXISTS: &str = "production_environment_exists";
    /// 409: deleting a job that other jobs defer to.
    pub const JOB_IS_DEFERRED_TO: &str = "job_is_deferred_to";
    /// 409: a run was not started because the job already has an active run.
    pub const JOB_OVERLAP_SKIPPED: &str = "job_overlap_skipped";
    /// 409: the environment has no successful run to defer to.
    pub const NO_DEFERRAL_STATE: &str = "no_deferral_state";
    /// 422: the run-as principal is not one egret manages for this workspace.
    pub const RUN_AS_NOT_ALLOWED: &str = "run_as_not_allowed";
    /// 409: the environment already has a deployment that is `deploying`, `pending_approval` or
    /// `approved` and waiting (one at a time per environment).
    pub const DEPLOY_IN_PROGRESS: &str = "deploy_in_progress";
    pub const WAP_ADOPTION_REQUIRED: &str = "wap_adoption_required";
    pub const WAP_MACRO_CONFLICT: &str = "wap_macro_conflict";
    pub const WAP_CATALOG_MISMATCH: &str = "wap_catalog_mismatch";
    pub const RELEASE_DATA_GONE: &str = "release_data_gone";
    /// 423: the environment is inside a freeze window; a rollback is still allowed.
    pub const FREEZE_WINDOW: &str = "freeze_window";
    /// 403: the approver is the requester or an author of the release's commits.
    pub const SELF_APPROVAL: &str = "self_approval";
    /// 409: the commit already has a release.
    pub const RELEASE_EXISTS: &str = "release_exists";
    /// 409: the environment has no release pinned (jobs run on the branch head).
    pub const NOT_PINNED: &str = "not_pinned";
    /// 400: the request is well formed but a value is missing or out of range; the message says
    /// what to fix.
    pub const VALIDATION: &str = "validation";
    /// 422: the commit is not on the project's default branch, or the repository does not have it
    /// (a single-branch clone cannot tell the two apart).
    pub const COMMIT_NOT_ON_DEFAULT_BRANCH: &str = "commit_not_on_default_branch";
    /// 403: the environment's promotion policy does not allow this action.
    pub const POLICY_FORBIDS: &str = "policy_forbids";
    /// 409: the project has no git host connection.
    pub const GIT_HOST_NOT_CONNECTED: &str = "git_host_not_connected";
    /// 422: the git host rejected the token or the token lacks permissions.
    pub const GIT_HOST_UNAUTHORIZED: &str = "git_host_unauthorized";
    /// 502: the git host cannot be reached or egress blocks it.
    pub const GIT_HOST_UNREACHABLE: &str = "git_host_unreachable";
    /// 502: the git host answered with another error.
    pub const GIT_HOST_ERROR: &str = "git_host_error";
    /// 422: the branch is not on the remote.
    pub const BRANCH_NOT_ON_REMOTE: &str = "branch_not_on_remote";
    /// 422: base and head are the same branch.
    pub const BASE_EQUALS_HEAD: &str = "base_equals_head";
    /// 409: an open change request already exists for the head.
    pub const CHANGE_REQUEST_EXISTS: &str = "change_request_exists";
    /// 404: no such change request.
    pub const CHANGE_REQUEST_NOT_FOUND: &str = "change_request_not_found";
    /// 409: the change request is merged.
    pub const CHANGE_REQUEST_MERGED: &str = "change_request_merged";
    /// 409: the project has no CI environment.
    pub const CI_NOT_CONFIGURED: &str = "ci_not_configured";
    /// 409: a CI run is already active on this head.
    pub const CI_IN_PROGRESS: &str = "ci_in_progress";
    /// 409: CI has not finished on the current head.
    pub const CI_NOT_READY: &str = "ci_not_ready";
    /// 404: the impact check has not run yet.
    pub const PLAN_NOT_READY: &str = "plan_not_ready";
    /// 404: the model is not in the CI run's build.
    pub const MODEL_NOT_BUILT: &str = "model_not_built";
    /// 403: the caller may not read the model, or masking or a row filter could apply.
    pub const PREVIEW_FORBIDDEN: &str = "preview_forbidden";
    /// 504: the engine did not answer the preview in time.
    pub const PREVIEW_TIMEOUT: &str = "preview_timeout";
    /// 409: the engine refused or failed the preview read.
    pub const PREVIEW_FAILED: &str = "preview_failed";
    /// 409: the defer environment has no release.
    pub const NO_BASELINE_RELEASE: &str = "no_baseline_release";
    /// 409: the gate is not satisfied; the body is the gate's `requirements`.
    pub const GATE_NOT_SATISFIED: &str = "gate_not_satisfied";
    /// 409: the head changed since the caller looked, or the host says so.
    pub const MERGE_HEAD_CHANGED: &str = "merge_head_changed";
    /// 409: the host cannot merge it (conflicts).
    pub const MERGE_CONFLICT: &str = "merge_conflict";
    /// 409: branch protection or a ruleset on the host refused the merge.
    pub const MERGE_BLOCKED_BY_HOST: &str = "merge_blocked_by_host";
    /// 422: the method is outside the policy or the repository does not allow it.
    pub const MERGE_METHOD_NOT_ALLOWED: &str = "merge_method_not_allowed";
    /// 409: another merge of this change request is running.
    pub const MERGE_IN_PROGRESS: &str = "merge_in_progress";
    /// 409: the change request is merged or closed.
    pub const CHANGE_REQUEST_NOT_OPEN: &str = "change_request_not_open";
    /// 409: the review was sent for an older head.
    pub const REVIEW_HEAD_CHANGED: &str = "review_head_changed";
    /// 403: the author reviews their own change request.
    pub const SELF_REVIEW: &str = "self_review";
    /// 404: no such review.
    pub const REVIEW_NOT_FOUND: &str = "review_not_found";
    /// 403: the workspace floor does not allow override, or the caller lacks `dbt:gate:override`.
    pub const OVERRIDE_DISABLED: &str = "override_disabled";
    /// 403: the author overrides their own change request.
    pub const SELF_OVERRIDE: &str = "self_override";
    /// 400: an override needs a reason of at least 10 characters.
    pub const OVERRIDE_REASON_REQUIRED: &str = "override_reason_required";
    /// 422: `egret.yml` is invalid (on reload; the gate keeps using the last valid one).
    pub const POLICY_INVALID: &str = "policy_invalid";
    /// 422: a value is below the workspace floor.
    pub const POLICY_BELOW_FLOOR: &str = "policy_below_floor";
    /// 404: the path is not part of the change request.
    pub const FILE_NOT_IN_DIFF: &str = "file_not_in_diff";
    /// 422: a class cannot be lowered.
    pub const CLASSIFICATION_DOWNGRADE: &str = "classification_downgrade";
}
