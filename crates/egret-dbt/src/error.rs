//! Failures with a status or `code` that `egret_core::Error` has no variant for.

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use egret_core::http::{ApiError, ErrorBody};
use egret_dbt_api::codes;

#[derive(Debug)]
pub enum DbtHttpError {
    /// 501: the route is declared but its handler has not landed.
    NotImplemented,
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
}

impl DbtHttpError {
    pub fn status(&self) -> StatusCode {
        match self {
            Self::GitSecretBindForbidden | Self::GitHostChangeRequiresBind => StatusCode::FORBIDDEN,
            Self::NotImplemented => StatusCode::NOT_IMPLEMENTED,
            Self::SessionNotReady | Self::SessionBusy | Self::FileChanged => StatusCode::CONFLICT,
            Self::ProtectedBranch
            | Self::PersonalSchemaUnsupported
            | Self::RepoHostBlocked
            | Self::SubdirectoryNotFound
            | Self::DefaultBranchNotFound => StatusCode::UNPROCESSABLE_ENTITY,
        }
    }

    pub fn code(&self) -> &'static str {
        match self {
            Self::GitSecretBindForbidden => codes::GIT_SECRET_BIND_FORBIDDEN,
            Self::GitHostChangeRequiresBind => codes::GIT_HOST_CHANGE_REQUIRES_BIND,
            Self::NotImplemented => codes::NOT_IMPLEMENTED,
            Self::SessionNotReady => codes::SESSION_NOT_READY,
            Self::SessionBusy => codes::SESSION_BUSY,
            Self::FileChanged => codes::FILE_CHANGED,
            Self::ProtectedBranch => codes::PROTECTED_BRANCH,
            Self::PersonalSchemaUnsupported => codes::PERSONAL_SCHEMA_UNSUPPORTED,
            Self::RepoHostBlocked => codes::REPO_HOST_BLOCKED,
            Self::SubdirectoryNotFound => codes::SUBDIRECTORY_NOT_FOUND,
            Self::DefaultBranchNotFound => codes::DEFAULT_BRANCH_NOT_FOUND,
        }
    }

    pub fn message(&self) -> &'static str {
        match self {
            // The same message a refusal from the policy engine carries; only `code` is new.
            Self::GitSecretBindForbidden | Self::GitHostChangeRequiresBind => "forbidden",
            Self::NotImplemented => "not implemented yet",
            Self::SessionNotReady => "the dbt session is not ready yet",
            Self::SessionBusy => "another dbt command is running in this session",
            Self::FileChanged => "the file changed since it was read",
            Self::ProtectedBranch => "the current branch is protected; create a branch first",
            Self::RepoHostBlocked => "the repository host is not allowed",
            Self::SubdirectoryNotFound => "the project subdirectory is not in the repository",
            Self::DefaultBranchNotFound => "the project's default branch is not on the remote",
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
                error: self.message().to_string(),
                code: Some(self.code().to_string()),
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
        ];
        for (e, status, code) in all {
            assert_eq!(e.status().as_u16(), status);
            assert_eq!(e.code(), code);
        }
    }
}
