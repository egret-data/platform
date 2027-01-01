//! The Postgres-backed signing key set: one key signs, every key whose tokens may
//! still be alive stays published, and the private keys are sealed with the
//! master key.

use crate::error::IdpError;
use crate::keys::{generate_rsa_key, KeyMaterial};
use crate::SigningKeyStore;
use egret_secrets::SecretStore;

/// How long a new key is published before it signs. Trino reads the key set
/// every 15 minutes and does not read it again for a `kid` it does not know.
pub const ENGINE_REFRESH_LEAD_SECS: i64 = 20 * 60;

/// How long a replaced key stays published after the new one starts signing: the
/// longest token lifetime egret accepts (`dbt.engine_token_ttl_s`, 4 h) plus a
/// margin.
pub const RETIRE_OVERLAP_SECS: i64 = 4 * 60 * 60 + 20 * 60;

/// Where a key is in its life.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyState {
    /// Signs new tokens.
    Signing,
    /// Published, and signs from `signs_from`.
    Pending,
    /// Published so that tokens it signed keep verifying.
    Published,
    /// No longer published.
    Retired,
}

/// A key without its material.
#[derive(Clone, Debug)]
pub struct SigningKeyInfo {
    pub kid: String,
    pub state: KeyState,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub signs_from: chrono::DateTime<chrono::Utc>,
    pub publish_until: Option<chrono::DateTime<chrono::Utc>>,
    pub retired_at: Option<chrono::DateTime<chrono::Utc>>,
}

#[derive(Debug, thiserror::Error)]
pub enum RotateError {
    /// A new key is already waiting to sign.
    #[error("a key rotation is already in progress")]
    InProgress,
    #[error(transparent)]
    Idp(#[from] IdpError),
}

impl From<sqlx::Error> for RotateError {
    fn from(e: sqlx::Error) -> Self {
        RotateError::Idp(e.into())
    }
}

/// Postgres-backed [`SigningKeyStore`] over the `oidc_signing_keys` table.
#[derive(Clone)]
pub struct PgSigningKeyStore {
    db: egret_metastore::Db,
    secrets: SecretStore,
}

impl PgSigningKeyStore {
    /// `secrets` seals the private keys. With no master key configured they are
    /// stored as they are.
    pub fn new(db: egret_metastore::Db, secrets: SecretStore) -> Self {
        Self { db, secrets }
    }
}

/// Serialises first-key creation and rotation across egret replicas and
/// concurrent tasks.
const SIGNING_KEY_CREATE_LOCK: i64 = 0x4547_5245_5453_4b31; // "EGRETSK1"

/// The condition under which a key is in the published set.
const PUBLISHED: &str = "retired_at IS NULL AND (publish_until IS NULL OR publish_until > now())";

type KeyRow = (
    String,
    Option<String>,
    Option<Vec<u8>>,
    Option<Vec<u8>>,
    String,
);

/// The key that signs: the newest published one whose `signs_from` has passed,
/// else the one about to start.
const SIGNING_ORDER: &str = "ORDER BY (signs_from <= now()) DESC, signs_from DESC, created_at DESC";

impl PgSigningKeyStore {
    /// The `kid` of the key that signs now, without opening it.
    async fn signing_kid(&self) -> Result<Option<String>, IdpError> {
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT kid FROM catalog.oidc_signing_keys WHERE {PUBLISHED} {SIGNING_ORDER} LIMIT 1"
        )))
        .fetch_optional(&self.db.pool)
        .await?)
    }

    /// The key that signs now, opened.
    async fn signing(
        &self,
        conn: &mut sqlx::PgConnection,
    ) -> Result<Option<KeyMaterial>, IdpError> {
        // jsonb is read as ::text to avoid needing sqlx's `json` feature.
        let row: Option<KeyRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT kid, private_pem, private_nonce, private_ciphertext, public_jwk::text \
             FROM catalog.oidc_signing_keys WHERE {PUBLISHED} {SIGNING_ORDER} LIMIT 1"
        )))
        .fetch_optional(conn)
        .await?;
        let Some((kid, pem, nonce, ciphertext, jwk_text)) = row else {
            return Ok(None);
        };
        let private_pem = match (pem, nonce, ciphertext) {
            (Some(pem), _, _) => pem,
            (None, Some(nonce), Some(ciphertext)) => self
                .secrets
                .open(&nonce, &ciphertext)
                .map_err(|e| IdpError::Crypto(format!("signing key {kid}: {e}")))?,
            _ => return Err(IdpError::NoKey),
        };
        let public_jwk =
            serde_json::from_str(&jwk_text).map_err(|e| IdpError::Crypto(e.to_string()))?;
        Ok(Some(KeyMaterial {
            kid,
            private_pem,
            public_jwk,
        }))
    }

    /// Generate a key and store it, signing from `lead_secs` from now.
    async fn insert_new(
        &self,
        conn: &mut sqlx::PgConnection,
        lead_secs: i64,
    ) -> Result<KeyMaterial, IdpError> {
        let kid = uuid::Uuid::new_v4().to_string();
        let km = generate_rsa_key(&kid)?;
        let jwk_text =
            serde_json::to_string(&km.public_jwk).map_err(|e| IdpError::Crypto(e.to_string()))?;
        let (pem, nonce, ciphertext) = if self.secrets.is_configured() {
            let (nonce, ciphertext) = self
                .secrets
                .seal(&km.private_pem)
                .map_err(|e| IdpError::Crypto(e.to_string()))?;
            (None, Some(nonce), Some(ciphertext))
        } else {
            (Some(km.private_pem.as_str()), None, None)
        };
        sqlx::query(
            "INSERT INTO catalog.oidc_signing_keys \
             (kid, algorithm, private_pem, private_nonce, private_ciphertext, public_jwk, \
              signs_from) \
             VALUES ($1, 'RS256', $2, $3, $4, $5::jsonb, now() + make_interval(secs => $6))",
        )
        .bind(&km.kid)
        .bind(pem)
        .bind(nonce)
        .bind(ciphertext)
        .bind(&jwk_text)
        .bind(lead_secs as f64)
        .execute(conn)
        .await?;
        Ok(km)
    }

    /// Seal every private key still stored unsealed, one transaction per key, so
    /// that it is safe with several servers starting together and when a server
    /// stops in between. Also drops the private part of keys that are no longer
    /// published. Returns how many keys this call sealed.
    pub async fn seal_stored_keys(&self) -> Result<u64, IdpError> {
        self.drop_retired_material().await?;
        if !self.secrets.is_configured() {
            return Ok(0);
        }
        let kids: Vec<String> = sqlx::query_scalar(
            "SELECT kid FROM catalog.oidc_signing_keys WHERE private_pem IS NOT NULL",
        )
        .fetch_all(&self.db.pool)
        .await?;
        let mut sealed = 0;
        for kid in kids {
            let mut tx = self.db.pool.begin().await?;
            // Another server may have sealed it since the list was read: the
            // row lock plus the predicate make that a no-op here.
            let pem: Option<String> = sqlx::query_scalar(
                "SELECT private_pem FROM catalog.oidc_signing_keys \
                 WHERE kid = $1 AND private_pem IS NOT NULL FOR UPDATE",
            )
            .bind(&kid)
            .fetch_optional(&mut *tx)
            .await?;
            let Some(pem) = pem else { continue };
            let (nonce, ciphertext) = self
                .secrets
                .seal(&pem)
                .map_err(|e| IdpError::Crypto(e.to_string()))?;
            sqlx::query(
                "UPDATE catalog.oidc_signing_keys \
                 SET private_pem = NULL, private_nonce = $2, private_ciphertext = $3 \
                 WHERE kid = $1",
            )
            .bind(&kid)
            .bind(nonce)
            .bind(ciphertext)
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
            sealed += 1;
        }
        Ok(sealed)
    }

    /// Open the key that signs now, without creating one: lets the server say
    /// at start that the master key does not open it.
    pub async fn check_signing_key(&self) -> Result<(), IdpError> {
        let mut conn = self.db.pool.acquire().await?;
        self.signing(&mut conn).await.map(|_| ())
    }

    async fn published_jwks(&self) -> Result<Vec<serde_json::Value>, IdpError> {
        let rows: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT public_jwk::text FROM catalog.oidc_signing_keys \
             WHERE {PUBLISHED} ORDER BY created_at DESC"
        )))
        .fetch_all(&self.db.pool)
        .await?;
        rows.iter()
            .map(|s| serde_json::from_str(s).map_err(|e| IdpError::Crypto(e.to_string())))
            .collect()
    }

    /// A key that left the key set never signs again.
    async fn drop_retired_material(&self) -> Result<(), IdpError> {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE catalog.oidc_signing_keys \
             SET private_pem = NULL, private_nonce = NULL, private_ciphertext = NULL \
             WHERE NOT ({PUBLISHED}) \
               AND (private_pem IS NOT NULL OR private_ciphertext IS NOT NULL)"
        )))
        .execute(&self.db.pool)
        .await?;
        Ok(())
    }

    /// Bring in a new key. It is published at once and signs after
    /// [`ENGINE_REFRESH_LEAD_SECS`]; the keys before it stay published for
    /// [`RETIRE_OVERLAP_SECS`] after that. With `immediate`, it signs at once and
    /// every other key is retired: tokens they signed stop verifying, and an
    /// engine rejects new tokens until it has read the key set again. It opens
    /// no stored key, so it also replaces keys the master key no longer opens.
    /// Returns the new `kid`.
    pub async fn rotate(&self, immediate: bool) -> Result<String, RotateError> {
        let mut tx = self.db.pool.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(SIGNING_KEY_CREATE_LOCK)
            .execute(&mut *tx)
            .await?;
        // A rotation that keeps the old key signing for a while needs it to open.
        let has_key = !immediate && self.signing(&mut tx).await?.is_some();
        if !immediate {
            let pending: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "SELECT EXISTS (SELECT 1 FROM catalog.oidc_signing_keys \
                 WHERE {PUBLISHED} AND signs_from > now())"
            )))
            .fetch_one(&mut *tx)
            .await?;
            if pending {
                return Err(RotateError::InProgress);
            }
        }
        // With no key yet there is nothing an engine could still be holding.
        let lead = if immediate || !has_key {
            0
        } else {
            ENGINE_REFRESH_LEAD_SECS
        };
        let new = self.insert_new(&mut tx, lead).await?;
        if immediate {
            sqlx::query(
                "UPDATE catalog.oidc_signing_keys SET retired_at = now() \
                 WHERE kid <> $1 AND retired_at IS NULL",
            )
            .bind(&new.kid)
            .execute(&mut *tx)
            .await?;
        } else {
            sqlx::query(
                "UPDATE catalog.oidc_signing_keys \
                 SET publish_until = now() + make_interval(secs => $2) \
                 WHERE kid <> $1 AND retired_at IS NULL AND publish_until IS NULL",
            )
            .bind(&new.kid)
            .bind((lead + RETIRE_OVERLAP_SECS) as f64)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        // The rotation has happened: a failed clean-up must not report it as not
        // done. The next start or rotation repeats it.
        if let Err(e) = self.drop_retired_material().await {
            tracing::warn!(error = %e, "removing the private part of retired signing keys failed");
        }
        Ok(new.kid)
    }

    /// Every key, newest first, without material.
    pub async fn list(&self) -> Result<Vec<SigningKeyInfo>, IdpError> {
        type Row = (
            String,
            chrono::DateTime<chrono::Utc>,
            chrono::DateTime<chrono::Utc>,
            Option<chrono::DateTime<chrono::Utc>>,
            Option<chrono::DateTime<chrono::Utc>>,
            bool,
            bool,
        );
        let signing = match self.signing_kid().await? {
            Some(kid) => kid,
            // No key yet: create the first one.
            None => self.active().await?.kid,
        };
        let rows: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT kid, created_at, signs_from, publish_until, retired_at, \
                    ({PUBLISHED}), signs_from > now() \
             FROM catalog.oidc_signing_keys ORDER BY created_at DESC"
        )))
        .fetch_all(&self.db.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(
                |(kid, created_at, signs_from, publish_until, retired_at, published, future)| {
                    let state = if !published {
                        KeyState::Retired
                    } else if kid == signing {
                        KeyState::Signing
                    } else if future {
                        KeyState::Pending
                    } else {
                        KeyState::Published
                    };
                    SigningKeyInfo {
                        kid,
                        state,
                        created_at,
                        signs_from,
                        publish_until,
                        retired_at,
                    }
                },
            )
            .collect())
    }
}

#[async_trait::async_trait]
impl SigningKeyStore for PgSigningKeyStore {
    async fn active(&self) -> Result<KeyMaterial, IdpError> {
        let mut conn = self.db.pool.acquire().await?;
        if let Some(km) = self.signing(&mut conn).await? {
            return Ok(km);
        }
        // No key — create one under an advisory lock, re-checking inside it so
        // the loser of a race adopts the winner's key.
        let mut tx = sqlx::Connection::begin(&mut *conn).await?;
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(SIGNING_KEY_CREATE_LOCK)
            .execute(&mut *tx)
            .await?;
        if let Some(km) = self.signing(&mut tx).await? {
            return Ok(km);
        }
        let km = self.insert_new(&mut tx, 0).await?;
        tx.commit().await?;
        Ok(km)
    }

    /// Every verifier reads this on each request, so it does not open a private
    /// key unless there is no key at all yet.
    async fn all_public_jwks(&self) -> Result<Vec<serde_json::Value>, IdpError> {
        let mut jwks = self.published_jwks().await?;
        // Never publish an empty set: an engine that reads it first would cache
        // it and reject every delegated query until its TTL. `active()` creates
        // and persists the key when none exists, so reuse that path.
        if jwks.is_empty() {
            self.active().await?;
            jwks = self.published_jwks().await?;
        }
        Ok(jwks)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{sign_claims, verify_issued};
    use sqlx::PgPool;

    fn store(pool: &PgPool) -> PgSigningKeyStore {
        let db = egret_metastore::Db { pool: pool.clone() };
        let crypto = egret_secrets::Crypto::new(&[7u8; 32]).unwrap();
        PgSigningKeyStore::new(db.clone(), SecretStore::new(db, Some(crypto)))
    }

    fn unsealed(pool: &PgPool) -> PgSigningKeyStore {
        let db = egret_metastore::Db { pool: pool.clone() };
        PgSigningKeyStore::new(db.clone(), SecretStore::new(db, None))
    }

    /// A store whose master key is not the one `store` seals with.
    fn other_master_key(pool: &PgPool) -> PgSigningKeyStore {
        let db = egret_metastore::Db { pool: pool.clone() };
        let crypto = egret_secrets::Crypto::new(&[8u8; 32]).unwrap();
        PgSigningKeyStore::new(db.clone(), SecretStore::new(db, Some(crypto)))
    }

    async fn readable_keys(pool: &PgPool) -> i64 {
        sqlx::query_scalar(
            "SELECT count(*) FROM catalog.oidc_signing_keys WHERE private_pem IS NOT NULL",
        )
        .fetch_one(pool)
        .await
        .unwrap()
    }

    fn token(km: &KeyMaterial) -> String {
        sign_claims(
            km,
            &serde_json::json!({"iss":"i","sub":"s","exp":9_999_999_999u64}),
        )
        .unwrap()
    }

    /// Move every timestamp of the key set `secs` into the past.
    async fn pass(pool: &PgPool, secs: i64) {
        sqlx::query(
            "UPDATE catalog.oidc_signing_keys SET \
             signs_from = signs_from - make_interval(secs => $1), \
             publish_until = publish_until - make_interval(secs => $1)",
        )
        .bind(secs as f64)
        .execute(pool)
        .await
        .unwrap();
    }

    async fn kids(store: &PgSigningKeyStore) -> Vec<String> {
        let mut k: Vec<String> = store
            .all_public_jwks()
            .await
            .unwrap()
            .iter()
            .map(|k| k["kid"].as_str().unwrap().to_string())
            .collect();
        k.sort();
        k
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_new_key_is_stored_sealed_and_still_signs(pool: PgPool) {
        let s = store(&pool);
        let km = s.active().await.unwrap();
        assert_eq!(readable_keys(&pool).await, 0);
        let again = store(&pool).active().await.unwrap();
        assert_eq!(again.private_pem, km.private_pem);
        verify_issued(&token(&again), &s.all_public_jwks().await.unwrap(), "i").unwrap();
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn stored_keys_are_sealed_once_and_keep_signing(pool: PgPool) {
        let before = unsealed(&pool).active().await.unwrap();
        assert_eq!(readable_keys(&pool).await, 1);
        let (a, b) = (store(&pool), store(&pool));
        let (x, y) = tokio::join!(a.seal_stored_keys(), b.seal_stored_keys());
        assert_eq!(x.unwrap() + y.unwrap(), 1, "two servers, one sealing");
        assert_eq!(readable_keys(&pool).await, 0);
        assert_eq!(a.seal_stored_keys().await.unwrap(), 0);
        let after = a.active().await.unwrap();
        assert_eq!(after.kid, before.kid);
        assert_eq!(after.private_pem, before.private_pem);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_sealed_key_is_not_replaced_when_it_cannot_be_opened(pool: PgPool) {
        store(&pool).active().await.unwrap();
        assert!(unsealed(&pool).active().await.is_err());
        // Verifying needs no private key.
        assert_eq!(kids(&unsealed(&pool)).await.len(), 1);
        let wrong = other_master_key(&pool);
        assert!(wrong.active().await.is_err());
        let n: i64 = sqlx::query_scalar("SELECT count(*) FROM catalog.oidc_signing_keys")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(n, 1);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn rotation_publishes_first_signs_later_and_retires_last(pool: PgPool) {
        let s = store(&pool);
        let old = s.active().await.unwrap();
        let old_token = token(&old);

        s.rotate(false).await.unwrap();
        assert_eq!(kids(&s).await.len(), 2, "the new key is published at once");
        assert_eq!(s.active().await.unwrap().kid, old.kid, "not signing yet");
        assert!(matches!(
            s.rotate(false).await,
            Err(RotateError::InProgress)
        ));
        let states: Vec<KeyState> = s.list().await.unwrap().iter().map(|k| k.state).collect();
        assert_eq!(states, [KeyState::Pending, KeyState::Signing]);

        pass(&pool, ENGINE_REFRESH_LEAD_SECS + 1).await;
        let new = s.active().await.unwrap();
        assert_ne!(new.kid, old.kid);
        verify_issued(&old_token, &s.all_public_jwks().await.unwrap(), "i").unwrap();

        pass(&pool, RETIRE_OVERLAP_SECS).await;
        assert_eq!(kids(&s).await, std::slice::from_ref(&new.kid));
        let states: Vec<KeyState> = s.list().await.unwrap().iter().map(|k| k.state).collect();
        assert_eq!(states, [KeyState::Signing, KeyState::Retired]);
        s.seal_stored_keys().await.unwrap();
        let material: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM catalog.oidc_signing_keys \
             WHERE private_pem IS NOT NULL OR private_ciphertext IS NOT NULL",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(material, 1, "a retired key keeps no private part");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn immediate_rotation_replaces_the_key_set(pool: PgPool) {
        let s = store(&pool);
        let old = s.active().await.unwrap();
        s.rotate(false).await.unwrap();
        s.rotate(true).await.unwrap();
        // Read before `active()`, which would create a key if none were signing.
        let states: Vec<KeyState> = s.list().await.unwrap().iter().map(|k| k.state).collect();
        assert_eq!(
            states,
            [KeyState::Signing, KeyState::Retired, KeyState::Retired],
            "the new key signs at once"
        );
        let signs_from = s.list().await.unwrap()[0].signs_from;
        assert!(
            signs_from <= chrono::Utc::now() + chrono::Duration::minutes(1),
            "the new key signs at once, not after the publishing lead"
        );
        let new = s.active().await.unwrap();
        assert_ne!(new.kid, old.kid);
        assert_eq!(kids(&s).await, [new.kid]);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_new_master_key_lists_and_rotates_at_once(pool: PgPool) {
        let old = store(&pool).active().await.unwrap();
        let s = other_master_key(&pool);
        let listed = s.list().await.unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].state, KeyState::Signing);

        s.rotate(true).await.unwrap();
        let states: Vec<KeyState> = s.list().await.unwrap().iter().map(|k| k.state).collect();
        assert_eq!(states, [KeyState::Signing, KeyState::Retired]);
        let new = s.active().await.unwrap();
        assert_ne!(new.kid, old.kid);
        verify_issued(&token(&new), &s.all_public_jwks().await.unwrap(), "i").unwrap();
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn the_start_check_reports_a_key_it_cannot_open(pool: PgPool) {
        // No key yet: nothing to report, and none is created.
        store(&pool).check_signing_key().await.unwrap();
        assert!(store(&pool).list_kids().await.is_empty());
        store(&pool).active().await.unwrap();
        store(&pool).check_signing_key().await.unwrap();
        assert!(other_master_key(&pool).check_signing_key().await.is_err());
    }

    impl PgSigningKeyStore {
        async fn list_kids(&self) -> Vec<String> {
            sqlx::query_scalar("SELECT kid FROM catalog.oidc_signing_keys")
                .fetch_all(&self.db.pool)
                .await
                .unwrap()
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_key_retired_by_time_loses_its_private_part_at_the_next_rotation(pool: PgPool) {
        let s = store(&pool);
        let old = s.active().await.unwrap();
        s.rotate(false).await.unwrap();
        pass(&pool, ENGINE_REFRESH_LEAD_SECS + RETIRE_OVERLAP_SECS + 1).await;
        let kept = "SELECT private_ciphertext IS NOT NULL FROM catalog.oidc_signing_keys \
                    WHERE kid = $1";
        let before: bool = sqlx::query_scalar(kept)
            .bind(&old.kid)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert!(before, "retiring by time changes no row");
        s.rotate(false).await.unwrap();
        let after: bool = sqlx::query_scalar(kept)
            .bind(&old.kid)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert!(!after);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn concurrent_rotations_add_one_key(pool: PgPool) {
        let s = store(&pool);
        s.active().await.unwrap();
        let (a, b) = tokio::join!(s.rotate(false), s.rotate(false));
        assert!(a.is_ok() != b.is_ok());
        assert_eq!(kids(&s).await.len(), 2);
    }
}
