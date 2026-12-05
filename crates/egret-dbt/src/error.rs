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
    /// 422: commit or push on the project's default branch.
    ProtectedBranch,
    /// 422: the engine profile cannot enforce a personal schema.
    PersonalSchemaUnsupported,
    /// 422: the repository host resolves to a blocked (internal) address.
    RepoHostBlocked,
    /// 422: the project's subdirectory is not in the repository (found while cloning).
    SubdirectoryNotFound,
    /// 409: the default branch changed but the working copy has uncommitted changes.
    WorkingCopyDirty,
}

impl DbtHttpError {
    pub fn status(&self) -> StatusCode {
        match self {
            Self::NotImplemented => StatusCode::NOT_IMPLEMENTED,
            Self::SessionNotReady
            | Self::SessionBusy
            | Self::FileChanged
            | Self::WorkingCopyDirty => StatusCode::CONFLICT,
            Self::ProtectedBranch
            | Self::PersonalSchemaUnsupported
            | Self::RepoHostBlocked
            | Self::SubdirectoryNotFound => StatusCode::UNPROCESSABLE_ENTITY,
        }
    }

    pub fn code(&self) -> &'static str {
        match self {
            Self::NotImplemented => codes::NOT_IMPLEMENTED,
            Self::SessionNotReady => codes::SESSION_NOT_READY,
            Self::SessionBusy => codes::SESSION_BUSY,
            Self::FileChanged => codes::FILE_CHANGED,
            Self::ProtectedBranch => codes::PROTECTED_BRANCH,
            Self::PersonalSchemaUnsupported => codes::PERSONAL_SCHEMA_UNSUPPORTED,
            Self::RepoHostBlocked => codes::REPO_HOST_BLOCKED,
            Self::SubdirectoryNotFound => codes::SUBDIRECTORY_NOT_FOUND,
            Self::WorkingCopyDirty => codes::WORKING_COPY_DIRTY,
        }
    }

    pub fn message(&self) -> &'static str {
        match self {
            Self::NotImplemented => "not implemented yet",
            Self::SessionNotReady => "the dbt session is not ready yet",
            Self::SessionBusy => "another dbt command is running in this session",
            Self::FileChanged => "the file changed since it was read",
            Self::ProtectedBranch => "the current branch is protected; create a branch first",
            Self::RepoHostBlocked => "the repository host is not allowed",
            Self::SubdirectoryNotFound => "the project subdirectory is not in the repository",
            Self::WorkingCopyDirty => {
                "uncommitted changes in the working copy; commit or revert them before the default branch can change"
            }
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
            (DbtHttpError::FileChanged, 409, "file_changed"),
            (DbtHttpError::ProtectedBranch, 422, "protected_branch"),
            (DbtHttpError::RepoHostBlocked, 422, "repo_host_blocked"),
            (
                DbtHttpError::SubdirectoryNotFound,
                422,
                "subdirectory_not_found",
            ),
            (DbtHttpError::WorkingCopyDirty, 409, "working_copy_dirty"),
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
