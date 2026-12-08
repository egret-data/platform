//! `egret-dbt-api`: wire types of the dbt Studio HTTP API.
//!
//! Contract only (P1a step 1): these types are what `openapi.json` and the generated
//! frontend client are built from. The handlers live in `egret-dbt`.

pub mod deploy;
pub mod ports;
pub mod release;
pub mod types;

pub use deploy::*;
pub use release::*;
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
}
