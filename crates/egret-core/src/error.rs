//! Shared error and result types for all Egret crates.

use thiserror::Error;

/// The canonical error type returned across crate boundaries.
#[derive(Debug, Error)]
pub enum Error {
    #[error("not found: {0}")]
    NotFound(String),

    #[error("invalid input: {0}")]
    InvalidInput(String),

    /// A flow `check` with `BLOCK_EXECUTION` refused the start (KI-114). Kept
    /// apart from `InvalidInput` so the scheduler and Flow-trigger processor
    /// classify a block by variant rather than by reading the message.
    #[error("invalid input: blocked by flow check: {0}")]
    FlowCheckBlocked(String),

    #[error("unauthorized")]
    Unauthorized,

    #[error("forbidden")]
    Forbidden,

    /// The caller may not put things into, rename or delete this folder. One code
    /// and one sentence for every kind of folder.
    #[error("You need write access to this folder.")]
    FolderWriteRequired,

    /// The workspace this request targets does not have the module it belongs
    /// to switched on. Distinct from `Forbidden`, which is about the caller.
    #[error("feature disabled: {0}")]
    FeatureDisabled(&'static str),

    #[error("conflict: {0}")]
    Conflict(String),

    #[error("too many requests")]
    TooManyRequests,

    /// A named backing dependency cannot serve the request (for example, the
    /// object-store bucket is missing). Unlike `Internal`, the message is
    /// safe to show to the caller and is logged by the HTTP mapping.
    #[error("{0}")]
    DependencyUnavailable(String),

    #[error(transparent)]
    Internal(#[from] anyhow::Error),
}

/// Convenience alias used throughout the codebase.
pub type Result<T> = std::result::Result<T, Error>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_messages_are_stable() {
        assert_eq!(
            Error::NotFound("user".into()).to_string(),
            "not found: user"
        );
        assert_eq!(Error::Unauthorized.to_string(), "unauthorized");
        assert_eq!(Error::Forbidden.to_string(), "forbidden");
    }

    #[test]
    fn wraps_anyhow_via_from() {
        let e: Error = anyhow::anyhow!("boom").into();
        assert!(matches!(e, Error::Internal(_)));
    }
}
