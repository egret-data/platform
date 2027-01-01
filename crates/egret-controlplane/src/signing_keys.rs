//! The keys egret signs its tokens with: list them and rotate them. Platform
//! administrators only (`signing_key:rotate` is an admin-graph action).

use axum::extract::State;
use axum::routing::{get, post};
use axum::{Json, Router};
use egret_auth::principal::Auth;
use egret_core::http::ErrorBody;
use egret_machine_idp::{KeyState, PgSigningKeyStore, RotateError, SigningKeyStore};
use serde::{Deserialize, Serialize};

use crate::{CpError, CpState};

const ROTATE: &str = egret_audit::platform::action::SIGNING_KEY_ROTATE;

pub(crate) fn router() -> Router<CpState> {
    Router::new()
        .route("/signing-keys", get(list))
        .route("/signing-keys/rotate", post(rotate))
}

#[derive(Serialize, utoipa::ToSchema)]
struct SigningKeyDto {
    kid: String,
    /// `signing`, `pending` (published, not signing yet), `published` (kept so
    /// that its tokens keep verifying) or `retired`.
    state: String,
    created_at: chrono::DateTime<chrono::Utc>,
    signs_from: chrono::DateTime<chrono::Utc>,
    /// When a replaced key leaves the published key set.
    publish_until: Option<chrono::DateTime<chrono::Utc>>,
    retired_at: Option<chrono::DateTime<chrono::Utc>>,
}

#[derive(Serialize, utoipa::ToSchema)]
struct SigningKeyList {
    /// Newest first.
    keys: Vec<SigningKeyDto>,
}

#[derive(Deserialize, utoipa::ToSchema)]
struct RotateSigningKey {
    /// Sign with the new key at once and retire every other key. Tokens already
    /// issued stop verifying, and an engine rejects new ones until it has read
    /// the key set again.
    #[serde(default)]
    immediate: bool,
}

fn store(st: &CpState) -> PgSigningKeyStore {
    PgSigningKeyStore::new(st.db.clone(), st.secrets.secret_store().clone())
}

fn internal(e: egret_machine_idp::IdpError) -> CpError {
    tracing::error!(error = %e, "signing key store failed");
    CpError::Internal
}

async fn listing(store: &PgSigningKeyStore) -> Result<SigningKeyList, CpError> {
    let keys = store.list().await.map_err(internal)?;
    Ok(SigningKeyList {
        keys: keys
            .into_iter()
            .map(|k| SigningKeyDto {
                kid: k.kid,
                state: match k.state {
                    KeyState::Signing => "signing",
                    KeyState::Pending => "pending",
                    KeyState::Published => "published",
                    KeyState::Retired => "retired",
                }
                .to_string(),
                created_at: k.created_at,
                signs_from: k.signs_from,
                publish_until: k.publish_until,
                retired_at: k.retired_at,
            })
            .collect(),
    })
}

#[utoipa::path(
    get,
    path = "/api/control-plane/signing-keys",
    summary = "List token signing keys",
    tag = "control-plane-signing-keys",
    responses(
        (status = 200, description = "Every signing key, newest first, without key material", body = SigningKeyList),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Requires platform_admin", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn list(State(st): State<CpState>, Auth(p): Auth) -> Result<Json<SigningKeyList>, CpError> {
    egret_core::authz::require(&*st.pdp, &p, ROTATE).await?;
    Ok(Json(listing(&store(&st)).await?))
}

#[utoipa::path(
    post,
    path = "/api/control-plane/signing-keys/rotate",
    summary = "Rotate the token signing key",
    tag = "control-plane-signing-keys",
    request_body = RotateSigningKey,
    responses(
        (status = 200, description = "A new key is published; the keys after the rotation", body = SigningKeyList),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Requires platform_admin", body = ErrorBody),
        (status = 409, description = "A new key is already waiting to sign", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
    ),
)]
async fn rotate(
    State(st): State<CpState>,
    Auth(p): Auth,
    Json(input): Json<RotateSigningKey>,
) -> Result<Json<SigningKeyList>, CpError> {
    egret_core::authz::require(&*st.pdp, &p, ROTATE).await?;
    let store = store(&st);
    // The first key, on an installation that has not needed one yet. An immediate
    // rotation makes one itself and must not need the old one to open.
    if !input.immediate {
        store.active().await.map_err(internal)?;
    }
    let kid = store.rotate(input.immediate).await.map_err(|e| match e {
        RotateError::InProgress => CpError::Conflict(e.to_string()),
        RotateError::Idp(e) => internal(e),
    })?;
    // Before anything else can fail: the rotation is committed.
    st.audit.emit(egret_audit::mutation_for(
        &p,
        None,
        ROTATE,
        egret_audit::platform::resource::SIGNING_KEY,
        Some(kid),
        serde_json::json!({ "immediate": input.immediate }),
    ));
    Ok(Json(listing(&store).await?))
}

#[derive(utoipa::OpenApi)]
#[openapi(
    paths(list, rotate),
    components(schemas(SigningKeyList, SigningKeyDto, RotateSigningKey, ErrorBody)),
    tags((name = "control-plane-signing-keys", description = "Token signing keys (platform control plane)")),
)]
pub struct ControlPlaneSigningKeysApi;
