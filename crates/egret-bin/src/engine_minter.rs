//! The machine-IdP engine-token minter: signs a per-user `aud:"engine"` JWT
//! with egret's own key (no Keycloak, no stored refresh token needed), so any
//! authenticated user — including local/password logins — can mint an engine
//! token. `engine_claims` builds the pure claim set; `MachineIdpEngineMinter`
//! wires it to the DB-backed username/group lookups + the machine-IdP signer.

/// Build the `aud:"engine"` claim set. Pure (no crypto/DB) so the claim contract
/// is unit-testable. `preferred_username` MUST equal `UserRepo::ensure_username`
/// so StarRocks/Trino `principal_field=preferred_username` + Ranger match.
pub(crate) fn engine_claims(
    username: &str,
    groups: &[String],
    issuer: &str,
    iat_ts: i64,
    ttl_secs: i64,
) -> serde_json::Value {
    serde_json::json!({
        "iss": issuer.trim_end_matches('/'),
        "sub": username,
        "preferred_username": username,
        "groups": groups,
        "aud": "engine",
        "iat": iat_ts,
        "exp": iat_ts + ttl_secs,
    })
}

/// A signing key that could not be read because the database is down is an internal failure like
/// the lookups beside it, and passes. Any other one is the key's own fault, and stays.
fn signing_error(e: egret_machine_idp::IdpError) -> egret_analytics_api::engine_token::BrokerError {
    use egret_analytics_api::engine_token::BrokerError;
    match e {
        egret_machine_idp::IdpError::Db(_) => {
            BrokerError::Other(egret_core::Error::Internal(anyhow::anyhow!("{e}")))
        }
        e => BrokerError::Idp(e.to_string()),
    }
}

/// Signs `aud:"engine"` JWTs with egret's own machine-IdP key. Unlike the
/// Keycloak `EngineTokenBroker`, this needs no stored refresh token — it works
/// for any user (local/password logins included), since egret is the sole
/// issuer.
pub struct MachineIdpEngineMinter {
    keys: egret_machine_idp::PgSigningKeyStore,
    users: egret_auth::users::UserRepo,
    groups: egret_auth::groups::GroupRepo,
    issuer: String,
    ttl_secs: i64,
}

impl MachineIdpEngineMinter {
    pub fn new(
        keys: egret_machine_idp::PgSigningKeyStore,
        users: egret_auth::users::UserRepo,
        groups: egret_auth::groups::GroupRepo,
        issuer: String,
        ttl_secs: i64,
    ) -> Self {
        Self {
            keys,
            users,
            groups,
            issuer,
            ttl_secs,
        }
    }
}

impl MachineIdpEngineMinter {
    /// Sign an engine JWT for `user_id` valid `ttl_secs`; returns the principal name too.
    async fn mint_ttl(
        &self,
        user_id: uuid::Uuid,
        ttl_secs: i64,
    ) -> Result<
        (String, egret_analytics_api::engine_token::EngineToken),
        egret_analytics_api::engine_token::BrokerError,
    > {
        use egret_analytics_api::engine_token::BrokerError;
        use egret_machine_idp::SigningKeyStore as _;

        let uid = egret_core::UserId(user_id);
        // DB lookups return `egret_core::Error`; `?` converts to
        // `BrokerError::Other` (via `#[from]`) — an internal DB failure, not an
        // "idp" failure. Only the machine-IdP signing path below is `Idp`.
        let username = self.users.ensure_username(uid).await?;
        let groups = self.groups.groups_of_user(uid).await?;
        let km = self.keys.active().await.map_err(signing_error)?;

        let iat = chrono::Utc::now().timestamp();
        let claims = engine_claims(&username, &groups, &self.issuer, iat, ttl_secs);
        let jwt = egret_machine_idp::sign_claims(&km, &claims).map_err(signing_error)?;
        let expires_at = chrono::DateTime::from_timestamp(iat + ttl_secs, 0)
            .ok_or_else(|| BrokerError::Idp("exp out of range".into()))?;

        Ok((
            username,
            egret_analytics_api::engine_token::EngineToken {
                access_token: jwt,
                expires_at,
            },
        ))
    }
}

#[async_trait::async_trait]
impl egret_analytics_api::engine_token::EngineTokenMinter for MachineIdpEngineMinter {
    async fn mint(
        &self,
        user_id: uuid::Uuid,
    ) -> Result<
        egret_analytics_api::engine_token::EngineToken,
        egret_analytics_api::engine_token::BrokerError,
    > {
        Ok(self.mint_ttl(user_id, self.ttl_secs).await?.1)
    }
}

/// dbt Studio: a command outlives the default 15-minute engine token, so its lifetime is the
/// operator's `dbt.engine_token_ttl_s`, passed per call.
#[async_trait::async_trait]
impl egret_dbt::DbtEngineTokens for MachineIdpEngineMinter {
    async fn mint(
        &self,
        user: uuid::Uuid,
        ttl_s: u64,
    ) -> Result<egret_dbt::EngineIdentity, String> {
        let (username, t) = self
            .mint_ttl(user, ttl_s as i64)
            .await
            .map_err(|e| e.to_string())?;
        Ok(egret_dbt::EngineIdentity {
            username,
            token: t.access_token,
        })
    }

    async fn mint_service(
        &self,
        name: &str,
        ttl_s: u64,
    ) -> Result<egret_dbt::EngineIdentity, String> {
        let token = self.mint_service_ttl(name, ttl_s as i64).await?;
        Ok(egret_dbt::EngineIdentity {
            username: name.to_string(),
            token,
        })
    }
}

impl MachineIdpEngineMinter {
    /// Sign an engine JWT for a dbt deployment service principal: no groups, same issuer and
    /// audience as a user's token. Only `svc_dbt_*` names are signed.
    async fn mint_service_ttl(&self, name: &str, ttl_secs: i64) -> Result<String, String> {
        use egret_machine_idp::SigningKeyStore as _;
        if !name.starts_with(egret_dbt::SERVICE_PRINCIPAL_PREFIX) || name.len() > 128 {
            return Err("not a dbt service principal name".into());
        }
        let km = self.keys.active().await.map_err(|e| e.to_string())?;
        let claims = engine_claims(
            name,
            &[],
            &self.issuer,
            chrono::Utc::now().timestamp(),
            ttl_secs,
        );
        egret_machine_idp::sign_claims(&km, &claims).map_err(|e| e.to_string())
    }
}

/// View governance B1 (spec R5): the engine JWT for `egret-lineage`, the
/// principal the lineage EXPLAIN runs as. Same signer, issuer, audience and
/// lifetime as a user's token, and no groups; the username is the constant, not
/// an argument, so this mints for that one principal only. Nothing is stored:
/// the credential is egret's signing key (`egret_query::execution::lineage`).
#[async_trait::async_trait]
impl egret_query::execution::lineage::LineageTokenMinter for MachineIdpEngineMinter {
    async fn mint_lineage_token(&self) -> Result<String, String> {
        use egret_machine_idp::SigningKeyStore as _;
        let km = self.keys.active().await.map_err(|e| e.to_string())?;
        let claims = lineage_claims(&self.issuer, chrono::Utc::now().timestamp(), self.ttl_secs);
        egret_machine_idp::sign_claims(&km, &claims).map_err(|e| e.to_string())
    }
}

/// The `egret-lineage` claim set (pure, for the test below).
pub(crate) fn lineage_claims(issuer: &str, iat_ts: i64, ttl_secs: i64) -> serde_json::Value {
    engine_claims(
        egret_core::engine_principals::LINEAGE_PRINCIPAL,
        &[],
        issuer,
        iat_ts,
        ttl_secs,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_that_cannot_sign_is_told_apart_from_a_database_that_is_down() {
        use egret_analytics_api::engine_token::BrokerError;
        let mut km = egret_machine_idp::generate_rsa_key("k").unwrap();
        km.private_pem = "not a key".into();
        let e = egret_machine_idp::sign_claims(&km, &serde_json::json!({})).unwrap_err();
        assert!(matches!(signing_error(e), BrokerError::Idp(_)));
        let down = egret_machine_idp::IdpError::from(sqlx::Error::PoolTimedOut);
        assert!(matches!(signing_error(down), BrokerError::Other(_)));
    }

    #[test]
    fn engine_claims_shape() {
        let c = engine_claims(
            "alice",
            &["data-team".into()],
            "https://egret.example/",
            1_000,
            900,
        );
        assert_eq!(c["iss"], "https://egret.example");
        assert_eq!(c["sub"], "alice");
        assert_eq!(c["preferred_username"], "alice");
        assert_eq!(c["aud"], "engine");
        assert_eq!(c["groups"], serde_json::json!(["data-team"]));
        assert_eq!(c["iat"], 1_000);
        assert_eq!(c["exp"], 1_900);
    }

    #[test]
    fn the_lineage_token_names_the_lineage_principal_and_no_group() {
        let c = lineage_claims("https://egret.example/", 1_000, 900);
        assert_eq!(c["sub"], "egret-lineage");
        assert_eq!(c["preferred_username"], "egret-lineage");
        assert_eq!(c["aud"], "engine");
        assert_eq!(c["groups"], serde_json::json!([]));
        assert_eq!(c["exp"], 1_900);
    }

    #[test]
    fn engine_claims_empty_groups_is_empty_array() {
        let c = engine_claims("bob", &[], "https://e/", 5, 10);
        assert_eq!(c["groups"], serde_json::json!([]));
    }

    #[test]
    fn engine_claims_issuer_without_trailing_slash_is_unchanged() {
        let c = engine_claims("x", &[], "https://e", 0, 1);
        assert_eq!(c["iss"], "https://e");
    }
}
