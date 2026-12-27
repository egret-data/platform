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

use egret_analytics_api::engine_token::BrokerError;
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

/// Resolve the per-user delegation credentials for `database_id`.
///
/// Returns `(database, session_user, bearer_token)`. For a delegated connection
/// in impersonate mode this is the caller's username and no JWT; in jwt mode it
/// is their username plus a freshly minted engine token; for a non-delegated
/// connection it is the caller's email and no token. A non-OIDC caller on a
/// delegated jwt connection is refused rather than silently falling back to
/// service credentials.
///
/// Extracted verbatim from the `submit` route so the route and
/// `QueryExecPort::describe_as` cannot drift — this logic decides *whose*
/// Ranger policy applies to a query. It returns `EngineApiError` rather than
/// the bare `EngineError` precisely because the route's original error mapping
/// went through `EngineApiError` (the mint's `NoRefreshToken` → 403, everything
/// else → 500); routing those through `EngineError` instead would silently
/// re-map both to 400.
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
    let (session_user, bearer) = if db.delegated {
        if db.options.impersonate == Some(true) {
            // Impersonate mode: egret authenticates as the service user (basic-auth
            // from db.secret_id) and runs AS the caller via X-Trino-User. No JWT.
            let username = st
                .users
                .ensure_username(principal)
                .await
                .map_err(EngineApiError::from)?;
            (Some(username), None)
        } else {
            // jwt mode: mint the caller's short-lived engine JWT (403 if non-OIDC).
            let token = st
                .engine_minter
                .mint(principal.0)
                .await
                .map_err(|e| EngineApiError::from(token_error(e)))?;
            let username = st
                .users
                .ensure_username(principal)
                .await
                .map_err(EngineApiError::from)?;
            (Some(username), Some(token.access_token))
        }
    } else {
        (Some(principal_email.to_string()), None)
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
