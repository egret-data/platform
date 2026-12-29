//! Async query engine: connectors (Trino/StarRocks), job manager, result store.
//! Folded in from the former `egret-engine` crate (E4b).

/// DG frontend redesign #1: a catalog level listed on Trino as `egret-lineage`.
pub mod catalog_listing;
pub mod connector;
mod error;
mod job;
/// KI-154/KI-081: the row limit appended to a query, not wrapped around it.
mod limit;
/// View governance B1: the `egret-lineage` EXPLAIN runner.
pub mod lineage;
pub mod model;
/// `QueryExecPort` over `EngineState` — the seam the Data API reaches execution
/// through. Private: consumers hold the trait from `egret-query-api`, never this.
mod port_impl;
mod tracked;
pub use tracked::TrackedEngine;
pub mod routes;
pub mod store;
/// Internal SQL-Lab parameter rendering. Public only so the integration test
/// `tests/connector_starrocks.rs` can call `render` against a live engine — it
/// is not API surface, hence `#[doc(hidden)]`.
#[doc(hidden)]
pub mod template;

pub use error::{EngineApiError, EngineError};
pub use job::{run_query, JobManager};
pub use limit::{strip_trailing_semicolons, unshift_error_lines};
pub use routes::{engine_router, rows_to_csv, EngineState, QueryExecutionApi};
pub use store::{Query, QueryStore};

use egret_analytics_api::engine_token::{BrokerError, EngineTokenMinter};
use egret_auth::users::UserRepo;
use egret_query_api::Database;
use uuid::Uuid;

/// Why there is no token for the person. A token that could not be signed is typed: it stays so
/// until an administrator changes something, so a caller with nobody waiting must not wait. The
/// reason goes to the log only.
fn token_error(e: BrokerError) -> egret_core::Error {
    match e {
        BrokerError::NoRefreshToken => egret_core::Error::Forbidden,
        BrokerError::Idp(why) => {
            tracing::error!(reason = %why, "the engine token could not be signed");
            egret_query_api::ExecFailure::new(
                egret_query_api::ExecFailureKind::TokenNotIssued,
                egret_query_api::TOKEN_NOT_ISSUED,
            )
            .into_error()
        }
        // egret's own database.
        BrokerError::Other(e) => egret_core::Error::Internal(anyhow::anyhow!(e.to_string())),
    }
}

/// Who the statements on a connection run as, for one person.
pub enum Delegation {
    /// The connection does not delegate. What the caller sends instead is its own choice.
    NotDelegated,
    /// Impersonate mode: the connector signs in as the service user (basic auth) and runs as
    /// `username`. There is no token.
    Impersonate { username: String },
    /// JWT mode: the person's own engine token, with the username it names.
    Token {
        username: String,
        access_token: String,
    },
}

/// Why nobody was chosen. A caller refuses: there is no other identity to run as.
#[derive(Debug)]
pub enum DelegationError {
    Token(BrokerError),
    Username(egret_core::Error),
}

/// Whether statements on `database` run as the person through impersonation, with no token.
pub fn impersonates(database: &Database) -> bool {
    database.delegated && database.options.impersonate == Some(true)
}

/// The one choice of identity on a delegated connection, for SQL Lab (and the Data API through
/// it), BI and automation. It decides whose policy applies to a statement, so every path asks
/// here rather than reading `delegated` itself.
pub async fn delegation_identity(
    database: &Database,
    principal: egret_core::UserId,
    users: &UserRepo,
    minter: &dyn EngineTokenMinter,
) -> Result<Delegation, DelegationError> {
    if !database.delegated {
        return Ok(Delegation::NotDelegated);
    }
    // JWT mode mints first: a person who can get no token is refused before anything else.
    let token = if impersonates(database) {
        None
    } else {
        Some(
            minter
                .mint(principal.0)
                .await
                .map_err(DelegationError::Token)?,
        )
    };
    let username = users
        .ensure_username(principal)
        .await
        .map_err(DelegationError::Username)?;
    Ok(match token {
        Some(token) => Delegation::Token {
            username,
            access_token: token.access_token,
        },
        None => Delegation::Impersonate { username },
    })
}

/// Resolve the per-user delegation credentials for `database_id`.
///
/// Returns `(database, session_user, bearer_token)`: [`delegation_identity`], and for a
/// non-delegated connection the caller's email and no token.
///
/// Shared by the `submit` route and `QueryExecPort::describe_as` so they cannot drift. It
/// returns `EngineApiError` rather than the bare `EngineError` because the mint's
/// `NoRefreshToken` is a 403 and everything else a 500; routing those through `EngineError`
/// would silently re-map both to 400.
pub(crate) async fn delegation_for(
    st: &EngineState,
    principal: egret_core::UserId,
    principal_email: &str,
    database_id: Uuid,
) -> Result<(Database, Option<String>, Option<String>), EngineApiError> {
    let db = st
        .databases
        .get(database_id)
        .await
        .map_err(|e| EngineApiError::from(EngineError::from(e)))?;
    let identity = delegation_identity(&db, principal, &st.users, &*st.engine_minter)
        .await
        .map_err(|e| match e {
            DelegationError::Token(e) => EngineApiError::from(token_error(e)),
            DelegationError::Username(e) => EngineApiError::from(e),
        })?;
    let (session_user, bearer) = match identity {
        Delegation::NotDelegated => (Some(principal_email.to_string()), None),
        Delegation::Impersonate { username } => (Some(username), None),
        Delegation::Token {
            username,
            access_token,
        } => (Some(username), Some(access_token)),
    };
    Ok((db, session_user, bearer))
}

#[cfg(test)]
mod tests {
    use super::{token_error, BrokerError};
    use egret_core::Error;
    use egret_query_api::{ExecFailure, ExecFailureKind};

    #[test]
    fn a_token_that_cannot_be_signed_is_typed_and_egrets_database_is_not() {
        let e = token_error(BrokerError::Idp("crypto error: InvalidKeyFormat".into()));
        assert_eq!(
            ExecFailure::kind_of(&e),
            Some(ExecFailureKind::TokenNotIssued)
        );
        assert!(!format!("{e:#}").contains("crypto"), "{e:#}");
        let e = token_error(BrokerError::Other(Error::Internal(anyhow::anyhow!(
            "db down"
        ))));
        assert!(matches!(e, Error::Internal(_)), "{e:?}");
        assert_eq!(ExecFailure::kind_of(&e), None);
        let e = token_error(BrokerError::NoRefreshToken);
        assert!(matches!(e, Error::Forbidden), "{e:?}");
    }
}
