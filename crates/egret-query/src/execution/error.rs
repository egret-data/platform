//! Engine error + HTTP mapping.

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use egret_core::ApiError;

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("not found: {0}")]
    NotFound(String),
    #[error("forbidden")]
    Forbidden,
    /// The engine answered 401: it could not authenticate the identity egret
    /// presented (bad/expired JWT, an empty or unreachable JWKS). Distinct from
    /// [`EngineError::Forbidden`], which is an authenticated caller being denied.
    /// The payload is the engine's own reason, logged and never sent to a client.
    #[error("engine authentication failed")]
    AuthFailed(String),
    /// The engine refused to switch the connection's service login to the caller
    /// (StarRocks `EXECUTE AS`): a missing IMPERSONATE right or an unknown user.
    /// A setup fault, never the caller's missing grant, although StarRocks answers
    /// both with the same code. The payload is the engine's own reason, logged by
    /// the connector and never sent to a client.
    #[error(
        "the connection could not switch to the signed-in user. An administrator must check \
         that the user exists in the engine and that the connection's login may impersonate them"
    )]
    Impersonation(String),
    #[error("bad request: {0}")]
    BadRequest(String),
    #[error("connect: {0}")]
    Connect(String),
    #[error("engine: {0}")]
    Engine(String),
    /// Engine rejected the statement with a machine-readable error name/code
    /// (Trino `errorName`, e.g. `TABLE_NOT_FOUND`; StarRocks' MySQL error number,
    /// e.g. `5502`). Display matches `Engine`.
    #[error("engine: {message}")]
    EngineCode { code: String, message: String },
    #[error("timeout")]
    Timeout,
    #[error("cancelled")]
    Cancelled,
    #[error("limit: {0}")]
    Limit(String),
    #[error(transparent)]
    Storage(#[from] egret_storage::StorageError),
    #[error(transparent)]
    Db(#[from] sqlx::Error),
}

impl EngineError {
    /// The engine's own message for a statement it rejected (code variant or
    /// plain), used by callers that unshift/classify engine wording.
    pub fn engine_message(&self) -> Option<&str> {
        match self {
            EngineError::Engine(m) => Some(m),
            EngineError::EngineCode { message, .. } => Some(message),
            _ => None,
        }
    }
}

impl From<crate::registry::DatabaseError> for EngineError {
    fn from(e: crate::registry::DatabaseError) -> Self {
        match e {
            crate::registry::DatabaseError::NotFound(s) => EngineError::NotFound(s),
            other => EngineError::Engine(other.to_string()),
        }
    }
}

/// Domain arm only — the shared `Auth` arm is in `egret_core::ApiError`.
impl IntoResponse for EngineError {
    fn into_response(self) -> Response {
        // A missing object-store bucket is named on the wire and logged at
        // ERROR, exactly as the core error mapping does for the other routes.
        if let EngineError::Storage(e) = self {
            return egret_core::Error::from(e).into_response();
        }
        let (status, msg) = match &self {
            EngineError::NotFound(_) => (StatusCode::NOT_FOUND, self.to_string()),
            EngineError::Forbidden => (StatusCode::FORBIDDEN, "forbidden".to_string()),
            EngineError::AuthFailed(_) | EngineError::Impersonation(_) => {
                (StatusCode::BAD_GATEWAY, self.to_string())
            }
            EngineError::BadRequest(_) | EngineError::Limit(_) => {
                (StatusCode::BAD_REQUEST, self.to_string())
            }
            EngineError::Db(_) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal error".to_string(),
            ),
            _ => (StatusCode::BAD_REQUEST, self.to_string()),
        };
        (status, Json(serde_json::json!({ "error": msg }))).into_response()
    }
}

pub type EngineApiError = ApiError<EngineError>;

impl From<EngineError> for EngineApiError {
    fn from(e: EngineError) -> Self {
        ApiError::Domain(e)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engine_401_and_403_read_differently_on_the_wire() {
        let auth = EngineError::AuthFailed("jwks empty".into()).into_response();
        let denied = EngineError::Forbidden.into_response();
        assert_eq!(auth.status(), StatusCode::BAD_GATEWAY);
        assert_eq!(denied.status(), StatusCode::FORBIDDEN);
        assert_eq!(
            EngineError::AuthFailed("secret detail".into()).to_string(),
            "engine authentication failed",
            "the engine's reason is for the log, not the message"
        );
    }

    /// #1365: a login that may not impersonate is a 502 that names the setup, and never the
    /// 403 of a reader without a grant; the engine's words stay out.
    #[tokio::test]
    async fn a_failed_identity_switch_is_a_setup_fault_on_the_wire() {
        let resp = EngineError::Impersonation("ERROR 5203: on USER ann".into()).into_response();
        assert_eq!(resp.status(), StatusCode::BAD_GATEWAY);
        let body = body_json(resp).await.to_string();
        assert!(body.contains("administrator"), "{body}");
        assert!(!body.contains("5203") && !body.contains("ann"), "{body}");
    }

    async fn body_json(resp: Response) -> serde_json::Value {
        use http_body_util::BodyExt;
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn a_missing_bucket_is_named_on_the_query_wire() {
        let resp = EngineError::Storage(egret_storage::StorageError::BucketNotFound(
            "warehouse".into(),
        ))
        .into_response();
        assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(
            body_json(resp).await["error"],
            "object store bucket 'warehouse' does not exist"
        );
    }

    #[tokio::test]
    async fn another_storage_error_stays_the_generic_internal_error() {
        let resp = EngineError::Storage(egret_storage::StorageError::S3(
            "service error: AccessDenied".into(),
        ))
        .into_response();
        assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let body = body_json(resp).await;
        assert_eq!(body["error"], "internal error");
        assert!(!body.to_string().contains("AccessDenied"));
    }
}
