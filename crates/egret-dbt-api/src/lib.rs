//! `egret-dbt-api`: wire types of the dbt Studio HTTP API.
//!
//! Contract only (P1a step 1): these types are what `openapi.json` and the generated
//! frontend client are built from. The handlers live in `egret-dbt`.

pub mod types;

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
    /// 409: the file changed on disk since `base_sha256` (optimistic concurrency on save).
    pub const FILE_CHANGED: &str = "file_changed";
    /// 409: another dbt command is already running in this session.
    pub const SESSION_BUSY: &str = "session_busy";
    /// 501: the route is declared but not implemented yet.
    pub const NOT_IMPLEMENTED: &str = "not_implemented";
}
