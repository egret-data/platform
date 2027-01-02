//! The keys Egret makes: those of an instance, and Egret's own key for the Airflow API.
//!
//! The material is sealed in Egret's secret store. It is opened only where it is used: Egret's
//! key where a token is signed, an instance's keys where they are handed to the instance.
//!
//! Egret's key is P-256 (the token of the image's package is ES256) and is not the key engines
//! trust. Its `kid` is the public point itself, so the key file is written without opening
//! anything, also after the master key changed.
//!
//! Rotation, in steps because an instance reads its key file at start:
//! 1. [`KeyStore::publish_next`]: the new key joins the key file and does not sign yet.
//! 2. Restart the API servers, so that each reads the file.
//! 3. [`KeyStore::activate_next`], only once every running instance has the new key: it signs,
//!    and the old key is retired. Its private part is dropped at once; it stays in the key file
//!    for as long as a token it signed can live, then leaves it.
//!
//! After a changed master key or a leaked key, [`KeyStore::replace_own_key`] brings in a key
//! that signs at once and withdraws all others. It opens nothing. Instances refuse Egret's
//! tokens until they have been restarted. An instance's Fernet key that can no longer be
//! opened is replaced only by [`KeyStore::replace_unreadable_fernet_key`].

use std::fmt;

use base64::engine::general_purpose::{STANDARD, URL_SAFE, URL_SAFE_NO_PAD};
use base64::Engine as _;
use egret_metastore::Db;
use egret_secrets::SecretStore;
use jsonwebtoken::{Algorithm, EncodingKey, Header};
use rand::RngCore as _;
use serde::Serialize;
use sqlx::PgConnection;
use uuid::Uuid;

/// How long a token is valid. The image's package allows 120 s and 30 s of clock difference.
const TOKEN_LIFETIME_S: i64 = 60;
/// `iat` and `nbf` lie this far back, so that an instance whose clock is 30 s behind accepts
/// a new token with some room to spare.
const BACKDATE_S: i64 = 5;
/// How long a retired key stays in the key file: longer than a token it signed can be accepted.
const RETIRED_PUBLISHED_S: i64 = 5 * 60;
const SECRET_KIND: &str = "airflow_key";

const EXEC_SIGNING: &str = "exec_signing";
const FERNET: &str = "fernet";
const API_SECRET: &str = "api_secret";
const AIRFLOW_API: &str = "airflow_api";
const INSTANCE_PURPOSES: [&str; 3] = [EXEC_SIGNING, FERNET, API_SECRET];

/// What goes wrong with keys. No variant holds material.
#[derive(Debug, thiserror::Error)]
pub enum KeyError {
    #[error("no master key is configured, so keys cannot be stored")]
    NotConfigured,
    #[error("there is no such key yet")]
    NoKey,
    #[error("the {purpose} key {kid} cannot be opened with the master key")]
    Unreadable { purpose: &'static str, kid: String },
    #[error("the key can be opened, so it is not replaced")]
    Readable,
    #[error("this key is not the one waiting to sign")]
    NotNext,
    #[error("a key could not be made or used")]
    Crypto,
    #[error("the key store cannot be reached")]
    Database(#[from] sqlx::Error),
    #[error("the secret store failed")]
    Secrets(#[source] egret_secrets::SecretsError),
}

impl From<egret_secrets::SecretsError> for KeyError {
    fn from(e: egret_secrets::SecretsError) -> Self {
        match e {
            egret_secrets::SecretsError::NotConfigured => Self::NotConfigured,
            other => Self::Secrets(other),
        }
    }
}

/// The signing key of an instance's own tokens: Ed25519, PKCS#8 PEM.
pub struct SigningKey {
    pub kid: String,
    pub private_pem: String,
}

/// What an instance is configured with. `Debug` shows no value.
pub struct InstanceKeys {
    pub exec_signing: SigningKey,
    pub fernet: String,
    pub api_secret: String,
}

impl fmt::Debug for InstanceKeys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("InstanceKeys(redacted)")
    }
}

impl fmt::Debug for SigningKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SigningKey")
            .field("kid", &self.kid)
            .finish_non_exhaustive()
    }
}

/// A token for one instance's API. `Debug` does not show it.
pub struct ApiToken(String);

impl ApiToken {
    pub fn expose(&self) -> &str {
        &self.0
    }

    #[cfg(test)]
    pub(crate) fn for_test(token: &str) -> Self {
        Self(token.into())
    }
}

impl fmt::Debug for ApiToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ApiToken(redacted)")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Operation {
    Read,
    Operate,
}

/// What a read sees only when the token says so.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReadExtra {
    Xcom,
    Rendered,
    Source,
    Logs,
}

/// Who the token is for, and what it may do.
#[derive(Debug, Clone, Copy)]
pub struct TokenRequest<'a> {
    pub instance: Uuid,
    pub workspace: Uuid,
    pub sub: &'a str,
    pub op: Operation,
    pub read_extra: &'a [ReadExtra],
}

#[derive(Serialize)]
struct Claims<'a> {
    iss: &'static str,
    aud: Uuid,
    workspace: Uuid,
    sub: &'a str,
    op: Operation,
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    read_extra: &'a [ReadExtra],
    jti: Uuid,
    iat: i64,
    nbf: i64,
    exp: i64,
}

#[derive(Clone)]
pub struct KeyStore {
    db: Db,
    secrets: SecretStore,
}

impl KeyStore {
    pub fn new(db: Db, secrets: SecretStore) -> Self {
        Self { db, secrets }
    }

    /// Makes the keys of an instance that it does not have yet. Opens nothing.
    pub async fn ensure_instance_keys(&self, instance: Uuid) -> Result<(), KeyError> {
        let mut tx = self.db.pool.begin().await?;
        lock(&mut tx, Some(instance)).await?;
        let have: Vec<String> = sqlx::query_scalar(
            "SELECT purpose FROM airflow.instance_keys \
             WHERE instance_id = $1 AND state = 'active'",
        )
        .bind(instance)
        .fetch_all(&mut *tx)
        .await?;
        for purpose in INSTANCE_PURPOSES {
            if have.iter().any(|p| p == purpose) {
                continue;
            }
            let value = match purpose {
                EXEC_SIGNING => new_ed25519_pem(),
                FERNET => new_fernet_key(),
                _ => URL_SAFE_NO_PAD.encode(random::<48>()),
            };
            let kid = Uuid::new_v4().to_string();
            self.insert(&mut tx, Some(instance), purpose, &kid, &value, "active")
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// The keys of an instance, opened, to configure it with.
    pub async fn instance_keys(&self, instance: Uuid) -> Result<InstanceKeys, KeyError> {
        let (kid, private_pem) = self.open(Some(instance), EXEC_SIGNING).await?;
        Ok(InstanceKeys {
            exec_signing: SigningKey { kid, private_pem },
            fernet: self.open(Some(instance), FERNET).await?.1,
            api_secret: self.open(Some(instance), API_SECRET).await?.1,
        })
    }

    /// Removes every key of a deleted instance but the Fernet key.
    pub async fn delete_instance_keys(&self, instance: Uuid) -> Result<(), KeyError> {
        let mut tx = self.db.pool.begin().await?;
        lock(&mut tx, Some(instance)).await?;
        let secrets: Vec<Uuid> = sqlx::query_scalar(
            "DELETE FROM airflow.instance_keys \
             WHERE instance_id = $1 AND purpose <> 'fernet' RETURNING secret_id",
        )
        .bind(instance)
        .fetch_all(&mut *tx)
        .await?;
        sqlx::query("DELETE FROM secrets WHERE id = ANY($1)")
            .bind(secrets)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Gives an instance a new Fernet key in place of one the master key cannot open, which
    /// nothing else replaces. Call it only once the old master key is given up.
    ///
    /// What the instance encrypted in its database with the old key (the secrets of its
    /// connections, its variables) cannot be read with the new one and has to be entered
    /// again. The old key is kept, sealed, so that it is not lost should the old master key
    /// turn up. The instance reads its keys at start: restart it afterwards.
    ///
    /// A key that can be opened is left as it is: [`KeyError::Readable`].
    pub async fn replace_unreadable_fernet_key(&self, instance: Uuid) -> Result<(), KeyError> {
        let mut tx = self.db.pool.begin().await?;
        lock(&mut tx, Some(instance)).await?;
        match self.open(Some(instance), FERNET).await {
            Err(KeyError::Unreadable { .. }) => {}
            Ok(_) => return Err(KeyError::Readable),
            Err(e) => return Err(e),
        }
        sqlx::query(
            "UPDATE airflow.instance_keys SET state = 'retired', retired_at = now() \
             WHERE instance_id = $1 AND purpose = 'fernet' AND state = 'active'",
        )
        .bind(instance)
        .execute(&mut *tx)
        .await?;
        let kid = Uuid::new_v4().to_string();
        let value = new_fernet_key();
        self.insert(&mut tx, Some(instance), FERNET, &kid, &value, "active")
            .await?;
        tx.commit().await?;
        Ok(())
    }

    /// The `kid` of Egret's signing key, which is made if there is none. Opens nothing.
    pub async fn ensure_own_key(&self) -> Result<String, KeyError> {
        let mut tx = self.db.pool.begin().await?;
        lock(&mut tx, None).await?;
        let kid = match own_kid(&mut tx, "active").await? {
            Some(kid) => kid,
            None => self.insert_own(&mut tx, "active").await?,
        };
        tx.commit().await?;
        Ok(kid)
    }

    /// Step 1 of a rotation. Returns the `kid` that waits to sign; repeating gives the same.
    /// With no key yet there is nothing to rotate: [`KeyError::NoKey`].
    pub async fn publish_next(&self) -> Result<String, KeyError> {
        let mut tx = self.db.pool.begin().await?;
        lock(&mut tx, None).await?;
        if own_kid(&mut tx, "active").await?.is_none() {
            return Err(KeyError::NoKey);
        }
        let kid = match own_kid(&mut tx, "next").await? {
            Some(kid) => kid,
            None => self.insert_own(&mut tx, "next").await?,
        };
        tx.commit().await?;
        Ok(kid)
    }

    /// Step 3 of a rotation: the waiting key `kid` signs and the old one is retired. Call it
    /// only when every running instance has read a key file with `kid` in it.
    pub async fn activate_next(&self, kid: &str) -> Result<(), KeyError> {
        let mut tx = self.db.pool.begin().await?;
        lock(&mut tx, None).await?;
        if own_kid(&mut tx, "active").await?.as_deref() == Some(kid) {
            return Ok(());
        }
        if own_kid(&mut tx, "next").await?.as_deref() != Some(kid) {
            return Err(KeyError::NotNext);
        }
        // The old key's private part goes with it, so the new one has to open first.
        self.open_in(None, AIRFLOW_API, "next").await?;
        retire(&mut tx, "active").await?;
        sqlx::query(
            "UPDATE airflow.instance_keys SET state = 'active', activated_at = now() \
             WHERE instance_id IS NULL AND purpose = 'airflow_api' AND kid = $1",
        )
        .bind(kid)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// A new key that signs at once; every other key leaves the key file. Opens nothing.
    pub async fn replace_own_key(&self) -> Result<String, KeyError> {
        let mut tx = self.db.pool.begin().await?;
        lock(&mut tx, None).await?;
        retire(&mut tx, "active").await?;
        retire(&mut tx, "next").await?;
        // A key without `activated_at` is not published: this withdraws the retired ones.
        sqlx::query(
            "UPDATE airflow.instance_keys SET activated_at = NULL \
             WHERE instance_id IS NULL AND purpose = 'airflow_api' AND state = 'retired'",
        )
        .execute(&mut *tx)
        .await?;
        let kid = self.insert_own(&mut tx, "active").await?;
        tx.commit().await?;
        Ok(kid)
    }

    /// The public keys an instance is given, as a JWKS: those that sign or may come to sign,
    /// and a retired one while a token it signed can still be accepted.
    pub async fn jwks(&self) -> Result<serde_json::Value, KeyError> {
        let kids: Vec<String> = sqlx::query_scalar(
            "SELECT kid FROM airflow.instance_keys \
             WHERE instance_id IS NULL AND purpose = 'airflow_api' \
               AND (state IN ('active', 'next') \
                    OR (activated_at IS NOT NULL \
                        AND retired_at > now() - make_interval(secs => $1))) \
             ORDER BY created_at, kid",
        )
        .bind(RETIRED_PUBLISHED_S as f64)
        .fetch_all(&self.db.pool)
        .await?;
        // The image refuses an empty key file.
        if kids.is_empty() {
            return Err(KeyError::NoKey);
        }
        let keys = kids
            .iter()
            .map(|kid| public_jwk(kid))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(serde_json::json!({ "keys": keys }))
    }

    /// Signs a token with Egret's active key.
    pub async fn api_token(&self, request: TokenRequest<'_>) -> Result<ApiToken, KeyError> {
        let (kid, pem) = self.open(None, AIRFLOW_API).await?;
        let key = EncodingKey::from_ec_pem(pem.as_bytes()).map_err(|_| KeyError::Crypto)?;
        let iat = chrono::Utc::now().timestamp() - BACKDATE_S;
        let claims = Claims {
            iss: "egret",
            aud: request.instance,
            workspace: request.workspace,
            sub: request.sub,
            op: request.op,
            read_extra: request.read_extra,
            jti: Uuid::new_v4(),
            iat,
            nbf: iat,
            exp: iat + BACKDATE_S + TOKEN_LIFETIME_S,
        };
        let mut header = Header::new(Algorithm::ES256);
        header.kid = Some(kid);
        jsonwebtoken::encode(&header, &claims, &key)
            .map(ApiToken)
            .map_err(|_| KeyError::Crypto)
    }

    /// The active key of `purpose`, opened.
    async fn open(
        &self,
        instance: Option<Uuid>,
        purpose: &'static str,
    ) -> Result<(String, String), KeyError> {
        self.open_in(instance, purpose, "active").await
    }

    /// The key of `purpose` in `state`, opened.
    async fn open_in(
        &self,
        instance: Option<Uuid>,
        purpose: &'static str,
        state: &'static str,
    ) -> Result<(String, String), KeyError> {
        let (kid, secret): (String, Uuid) = sqlx::query_as(
            "SELECT kid, secret_id FROM airflow.instance_keys \
             WHERE instance_id IS NOT DISTINCT FROM $1 AND purpose = $2 AND state = $3",
        )
        .bind(instance)
        .bind(purpose)
        .bind(state)
        .fetch_optional(&self.db.pool)
        .await?
        .ok_or(KeyError::NoKey)?;
        match self.secrets.get(secret).await {
            Ok(value) => Ok((kid, value)),
            Err(egret_secrets::SecretsError::NotConfigured) => Err(KeyError::NotConfigured),
            Err(egret_secrets::SecretsError::Crypto(_)) => {
                Err(KeyError::Unreadable { purpose, kid })
            }
            Err(e) => Err(e.into()),
        }
    }

    /// Seals `value` and names it in one row, both on `conn`.
    async fn insert(
        &self,
        conn: &mut PgConnection,
        instance: Option<Uuid>,
        purpose: &str,
        kid: &str,
        value: &str,
        state: &str,
    ) -> Result<(), KeyError> {
        let secret = self.secrets.put_on(&mut *conn, SECRET_KIND, value).await?;
        sqlx::query(
            "INSERT INTO airflow.instance_keys \
             (instance_id, purpose, kid, secret_id, state, activated_at) \
             VALUES ($1, $2, $3, $4, $5, CASE WHEN $5 = 'active' THEN now() END)",
        )
        .bind(instance)
        .bind(purpose)
        .bind(kid)
        .bind(secret)
        .bind(state)
        .execute(conn)
        .await?;
        Ok(())
    }

    /// A new P-256 key of Egret's own. Its `kid` is its public point.
    async fn insert_own(&self, conn: &mut PgConnection, state: &str) -> Result<String, KeyError> {
        let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256)
            .map_err(|_| KeyError::Crypto)?;
        // `04 || x || y`.
        let point = key.public_key_raw();
        let kid = URL_SAFE_NO_PAD.encode(point.get(1..).ok_or(KeyError::Crypto)?);
        self.insert(conn, None, AIRFLOW_API, &kid, &key.serialize_pem(), state)
            .await?;
        Ok(kid)
    }
}

/// One maker of keys at a time, per instance and for Egret's own, until the transaction ends.
async fn lock(conn: &mut PgConnection, instance: Option<Uuid>) -> Result<(), KeyError> {
    let name = instance.map(|id| id.to_string()).unwrap_or_default();
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('egret.airflow.keys:' || $1, 0))")
        .bind(name)
        .execute(conn)
        .await?;
    Ok(())
}

/// The `kid` of Egret's key in `state`.
async fn own_kid(conn: &mut PgConnection, state: &str) -> Result<Option<String>, KeyError> {
    Ok(sqlx::query_scalar(
        "SELECT kid FROM airflow.instance_keys \
         WHERE instance_id IS NULL AND purpose = 'airflow_api' AND state = $1",
    )
    .bind(state)
    .fetch_optional(conn)
    .await?)
}

/// Retires Egret's key in `state` and drops its private part: it never signs again.
async fn retire(conn: &mut PgConnection, state: &str) -> Result<(), KeyError> {
    let secret: Option<Uuid> = sqlx::query_scalar(
        "UPDATE airflow.instance_keys SET state = 'retired', retired_at = now() \
         WHERE instance_id IS NULL AND purpose = 'airflow_api' AND state = $1 \
         RETURNING secret_id",
    )
    .bind(state)
    .fetch_optional(&mut *conn)
    .await?;
    sqlx::query("DELETE FROM secret_data WHERE secret_id = $1")
        .bind(secret)
        .execute(conn)
        .await?;
    Ok(())
}

fn public_jwk(kid: &str) -> Result<serde_json::Value, KeyError> {
    let point = URL_SAFE_NO_PAD.decode(kid).map_err(|_| KeyError::Crypto)?;
    if point.len() != 64 {
        return Err(KeyError::Crypto);
    }
    let (x, y) = point.split_at(32);
    Ok(serde_json::json!({
        "kty": "EC",
        "crv": "P-256",
        "use": "sig",
        "alg": "ES256",
        "kid": kid,
        "x": URL_SAFE_NO_PAD.encode(x),
        "y": URL_SAFE_NO_PAD.encode(y),
    }))
}

fn new_fernet_key() -> String {
    URL_SAFE.encode(random::<32>())
}

fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0u8; N];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    bytes
}

/// A new Ed25519 private key, which Airflow signs its task tokens with (`EdDSA`). The bytes
/// are the PKCS#8 version 1 form, which every library reads.
fn new_ed25519_pem() -> String {
    const PREFIX: [u8; 16] = [
        0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04,
        0x20,
    ];
    let der = [PREFIX.as_slice(), &random::<32>()].concat();
    format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
        STANDARD.encode(der)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use egret_secrets::Crypto;
    use sqlx::Row as _;

    /// A database of the test's own: Egret's key is one per database. Keep the guard.
    async fn database() -> (egret_test_db::TestDatabase, Db) {
        let own = egret_test_db::fresh()
            .await
            .expect("test database (DATABASE_URL)");
        let db = Db::connect(own.url(), 8).await.expect("connect");
        (own, db)
    }

    fn store(db: &Db, master: u8) -> KeyStore {
        let crypto = Crypto::new(&[master; 32]).unwrap();
        KeyStore::new(db.clone(), SecretStore::new(db.clone(), Some(crypto)))
    }

    async fn instance(db: &Db, name: &str) -> Uuid {
        let owner: Uuid =
            sqlx::query_scalar("INSERT INTO workspaces (slug, name) VALUES ($1, $1) RETURNING id")
                .bind(name)
                .fetch_one(&db.pool)
                .await
                .expect("workspace");
        sqlx::query_scalar(
            "INSERT INTO airflow.instances \
             (name, workspace_id, workspace_name, tier, namespace, max_task_pods) \
             VALUES ($1, $2, $1, 'production', $1, 1) RETURNING id",
        )
        .bind(name)
        .bind(owner)
        .fetch_one(&db.pool)
        .await
        .expect("instance")
    }

    async fn count(db: &Db, sql: &'static str) -> i64 {
        sqlx::query_scalar(sql).fetch_one(&db.pool).await.unwrap()
    }

    async fn secrets(db: &Db) -> i64 {
        count(
            db,
            "SELECT count(*) FROM secrets WHERE kind = 'airflow_key'",
        )
        .await
    }

    fn request<'a>(instance: Uuid, workspace: Uuid) -> TokenRequest<'a> {
        TokenRequest {
            instance,
            workspace,
            sub: "user-1",
            op: Operation::Read,
            read_extra: &[],
        }
    }

    /// The claims, checked with the published key of the token's `kid`.
    fn verified(token: &ApiToken, jwks: &serde_json::Value) -> Option<serde_json::Value> {
        let kid = jsonwebtoken::decode_header(token.expose()).ok()?.kid?;
        let jwk = jwks["keys"]
            .as_array()?
            .iter()
            .find(|k| k["kid"] == kid.as_str())?;
        let key =
            jsonwebtoken::DecodingKey::from_ec_components(jwk["x"].as_str()?, jwk["y"].as_str()?)
                .ok()?;
        let mut rules = jsonwebtoken::Validation::new(jsonwebtoken::Algorithm::ES256);
        rules.validate_aud = false;
        jsonwebtoken::decode(token.expose(), &key, &rules)
            .ok()
            .map(|t| t.claims)
    }

    fn kids(jwks: &serde_json::Value) -> Vec<String> {
        let mut kids: Vec<String> = jwks["keys"]
            .as_array()
            .unwrap()
            .iter()
            .map(|k| k["kid"].as_str().unwrap().to_string())
            .collect();
        kids.sort();
        kids
    }

    fn sorted(mut v: Vec<String>) -> Vec<String> {
        v.sort();
        v
    }

    #[tokio::test]
    async fn instance_keys_are_made_once_sealed_and_of_the_right_form() {
        let (_own, db) = database().await;
        let s = store(&db, 7);
        let id = instance(&db, "one").await;
        s.ensure_instance_keys(id).await.unwrap();
        let first = s.instance_keys(id).await.unwrap();
        s.ensure_instance_keys(id).await.unwrap();
        let again = s.instance_keys(id).await.unwrap();
        assert_eq!(first.exec_signing.kid, again.exec_signing.kid);
        assert_eq!(
            first.exec_signing.private_pem,
            again.exec_signing.private_pem
        );
        assert_eq!(first.fernet, again.fernet);
        assert_eq!(first.api_secret, again.api_secret);
        assert_eq!(secrets(&db).await, 3);
        assert_eq!(URL_SAFE.decode(&first.fernet).unwrap().len(), 32);
        assert_eq!(URL_SAFE_NO_PAD.decode(&first.api_secret).unwrap().len(), 48);
        jsonwebtoken::EncodingKey::from_ed_pem(first.exec_signing.private_pem.as_bytes())
            .expect("an Ed25519 key");
        // Nothing of the material is readable in the database, and none of it in Debug.
        let stored: Vec<Vec<u8>> = sqlx::query("SELECT ciphertext FROM secret_data")
            .fetch_all(&db.pool)
            .await
            .unwrap()
            .iter()
            .map(|r| r.get(0))
            .collect();
        for value in [
            &first.fernet,
            &first.api_secret,
            &first.exec_signing.private_pem,
        ] {
            assert!(!stored
                .iter()
                .any(|c| c.windows(16).any(|w| w == &value.as_bytes()[..16])));
            let shown = format!("{first:?} {:?}", first.exec_signing);
            assert!(!shown.contains(value.as_str()) && !shown.contains("PRIVATE"));
        }
    }

    #[tokio::test]
    async fn two_servers_make_one_set_of_keys() {
        let (_own, db) = database().await;
        let (a, b) = (store(&db, 7), store(&db, 7));
        let id = instance(&db, "race").await;
        let (x, y) = tokio::join!(a.ensure_instance_keys(id), b.ensure_instance_keys(id));
        x.unwrap();
        y.unwrap();
        assert_eq!(secrets(&db).await, 3);
        let (x, y) = tokio::join!(a.ensure_own_key(), b.ensure_own_key());
        assert_eq!(x.unwrap(), y.unwrap());
        assert_eq!(secrets(&db).await, 4);
        let (x, y) = tokio::join!(a.publish_next(), b.publish_next());
        assert_eq!(x.unwrap(), y.unwrap());
        assert_eq!(secrets(&db).await, 5);
    }

    #[tokio::test]
    async fn without_a_master_key_nothing_is_stored() {
        let (_own, db) = database().await;
        let s = KeyStore::new(db.clone(), SecretStore::new(db.clone(), None));
        let id = instance(&db, "plain").await;
        assert!(matches!(
            s.ensure_instance_keys(id).await,
            Err(KeyError::NotConfigured)
        ));
        assert!(matches!(
            s.ensure_own_key().await,
            Err(KeyError::NotConfigured)
        ));
        assert_eq!(
            count(&db, "SELECT count(*) FROM airflow.instance_keys").await,
            0
        );
    }

    #[tokio::test]
    async fn a_changed_master_key_replaces_no_key_by_itself() {
        let (_own, db) = database().await;
        let old = store(&db, 7);
        let id = instance(&db, "moved").await;
        old.ensure_instance_keys(id).await.unwrap();
        let kid = old.ensure_own_key().await.unwrap();

        let new = store(&db, 8);
        new.ensure_instance_keys(id).await.unwrap();
        assert_eq!(new.ensure_own_key().await.unwrap(), kid);
        assert_eq!(
            kids(&new.jwks().await.unwrap()),
            std::slice::from_ref(&kid),
            "public, opens nothing"
        );
        assert_eq!(secrets(&db).await, 4);
        let error = new.instance_keys(id).await.unwrap_err();
        assert!(matches!(error, KeyError::Unreadable { .. }), "{error}");
        let error = new.api_token(request(id, id)).await.unwrap_err();
        assert!(matches!(error, KeyError::Unreadable { .. }), "{error}");

        let replaced = new.replace_own_key().await.unwrap();
        let jwks = new.jwks().await.unwrap();
        assert_eq!(kids(&jwks), [replaced], "the old key is withdrawn");
        let token = new.api_token(request(id, id)).await.unwrap();
        verified(&token, &jwks).expect("signed with the new key");
        // The instance's keys are still the old ones, for the old master key.
        old.instance_keys(id).await.unwrap();
    }

    #[tokio::test]
    async fn delete_keeps_the_fernet_key_only() {
        let (_own, db) = database().await;
        let s = store(&db, 7);
        let id = instance(&db, "gone").await;
        let other = instance(&db, "stays").await;
        s.ensure_instance_keys(id).await.unwrap();
        s.ensure_instance_keys(other).await.unwrap();
        s.ensure_own_key().await.unwrap();
        let fernet = s.instance_keys(id).await.unwrap().fernet;
        s.delete_instance_keys(id).await.unwrap();
        s.delete_instance_keys(id).await.unwrap();
        assert_eq!(secrets(&db).await, 5);
        let left: Vec<String> =
            sqlx::query_scalar("SELECT purpose FROM airflow.instance_keys WHERE instance_id = $1")
                .bind(id)
                .fetch_all(&db.pool)
                .await
                .unwrap();
        assert_eq!(left, ["fernet"]);
        s.instance_keys(other).await.unwrap();
        // Made again, the instance has the Fernet key it had.
        s.ensure_instance_keys(id).await.unwrap();
        assert_eq!(s.instance_keys(id).await.unwrap().fernet, fernet);
    }

    #[tokio::test]
    async fn the_token_has_the_form_the_package_expects() {
        let (_own, db) = database().await;
        let s = store(&db, 7);
        assert!(matches!(
            s.api_token(request(Uuid::new_v4(), Uuid::new_v4())).await,
            Err(KeyError::NoKey)
        ));
        assert!(matches!(s.jwks().await, Err(KeyError::NoKey)));
        let kid = s.ensure_own_key().await.unwrap();
        let (instance, workspace) = (Uuid::new_v4(), Uuid::new_v4());
        let before = chrono::Utc::now().timestamp();
        let token = s.api_token(request(instance, workspace)).await.unwrap();
        let jwks = s.jwks().await.unwrap();
        let key = &jwks["keys"][0];
        assert_eq!(
            (&key["kty"], &key["crv"], &key["alg"], &key["kid"]),
            (
                &"EC".into(),
                &"P-256".into(),
                &"ES256".into(),
                &kid.as_str().into()
            )
        );
        assert!(key.get("d").is_none(), "no private part");
        assert_eq!(
            URL_SAFE_NO_PAD
                .decode(key["x"].as_str().unwrap())
                .unwrap()
                .len(),
            32
        );
        assert!(token.expose().len() <= 4096);
        assert_eq!(format!("{token:?}"), "ApiToken(redacted)");

        let claims = verified(&token, &jwks).expect("verifies");
        assert_eq!(claims["iss"], "egret");
        assert_eq!(claims["aud"], instance.to_string());
        assert_eq!(claims["workspace"], workspace.to_string());
        assert_eq!(
            (&claims["sub"], &claims["op"]),
            (&"user-1".into(), &"read".into())
        );
        assert!(claims.get("read_extra").is_none());
        let time = |name: &str| claims[name].as_i64().unwrap();
        assert_eq!(time("iat"), time("nbf"));
        assert!(time("exp") - time("iat") <= 120);
        // An instance 30 s behind accepts it (it allows 30 s), and one 30 s ahead too.
        assert!(time("iat") <= before + 5);
        assert!(time("exp") >= before + 30 + 20);

        let more = TokenRequest {
            op: Operation::Operate,
            read_extra: &[ReadExtra::Xcom, ReadExtra::Logs],
            ..request(instance, workspace)
        };
        let second = verified(&s.api_token(more).await.unwrap(), &jwks).unwrap();
        assert_eq!(second["op"], "operate");
        assert_eq!(second["read_extra"], serde_json::json!(["xcom", "logs"]));
        assert_ne!(second["jti"], claims["jti"]);
    }

    #[tokio::test]
    async fn rotation_publishes_first_signs_later_and_retires_last() {
        let (_own, db) = database().await;
        let s = store(&db, 7);
        let old = s.ensure_own_key().await.unwrap();
        let old_token = s
            .api_token(request(Uuid::new_v4(), Uuid::new_v4()))
            .await
            .unwrap();
        let next = s.publish_next().await.unwrap();
        assert_ne!(next, old);
        assert_eq!(
            kids(&s.jwks().await.unwrap()),
            sorted(vec![old.clone(), next.clone()])
        );
        assert_eq!(s.ensure_own_key().await.unwrap(), old, "not signing yet");
        assert!(matches!(
            s.activate_next("another").await,
            Err(KeyError::NotNext)
        ));

        s.activate_next(&next).await.unwrap();
        s.activate_next(&next).await.unwrap();
        assert_eq!(s.ensure_own_key().await.unwrap(), next);
        let jwks = s.jwks().await.unwrap();
        assert_eq!(
            jwks["keys"].as_array().unwrap().len(),
            2,
            "the retired key is still there"
        );
        verified(&old_token, &jwks).expect("a token signed before the change");
        let kept = count(
            &db,
            "SELECT count(*) FROM airflow.instance_keys k JOIN secret_data d \
             ON d.secret_id = k.secret_id WHERE k.state = 'retired'",
        )
        .await;
        assert_eq!(kept, 0, "a retired key keeps no private part");

        sqlx::query("UPDATE airflow.instance_keys SET retired_at = now() - interval '6 minutes' WHERE state = 'retired'")
            .execute(&db.pool)
            .await
            .unwrap();
        assert_eq!(kids(&s.jwks().await.unwrap()), [next]);
    }

    #[tokio::test]
    async fn a_next_key_that_cannot_be_opened_does_not_retire_the_old_one() {
        let (_own, db) = database().await;
        let s = store(&db, 7);
        let old = s.ensure_own_key().await.unwrap();
        let next = store(&db, 8).publish_next().await.unwrap();
        let error = s.activate_next(&next).await.unwrap_err();
        assert!(matches!(error, KeyError::Unreadable { .. }), "{error}");
        assert_eq!(s.ensure_own_key().await.unwrap(), old);
        s.api_token(request(Uuid::new_v4(), Uuid::new_v4()))
            .await
            .expect("the old key still signs");
    }

    #[tokio::test]
    async fn an_unreadable_fernet_key_is_replaced_only_when_asked() {
        let (_own, db) = database().await;
        let (old, new) = (store(&db, 7), store(&db, 8));
        let id = instance(&db, "lost").await;
        assert!(matches!(
            new.replace_unreadable_fernet_key(id).await,
            Err(KeyError::NoKey)
        ));
        old.ensure_instance_keys(id).await.unwrap();
        let first = old.instance_keys(id).await.unwrap().fernet;
        assert!(matches!(
            old.replace_unreadable_fernet_key(id).await,
            Err(KeyError::Readable)
        ));
        assert_eq!(old.instance_keys(id).await.unwrap().fernet, first);

        new.replace_unreadable_fernet_key(id).await.unwrap();
        // The other keys of the instance are made again the usual way.
        new.delete_instance_keys(id).await.unwrap();
        new.ensure_instance_keys(id).await.unwrap();
        let now = new.instance_keys(id).await.unwrap().fernet;
        assert_ne!(now, first);
        // The replaced key is kept, sealed: the old master key could still open it.
        let kept: Uuid = sqlx::query_scalar(
            "SELECT secret_id FROM airflow.instance_keys \
             WHERE instance_id = $1 AND purpose = 'fernet' AND state = 'retired'",
        )
        .bind(id)
        .fetch_one(&db.pool)
        .await
        .unwrap();
        assert_eq!(old.secrets.get(kept).await.unwrap(), first);
    }

    #[tokio::test]
    async fn a_withdrawn_key_that_never_signed_keeps_no_private_part() {
        let (_own, db) = database().await;
        let s = store(&db, 7);
        s.ensure_own_key().await.unwrap();
        s.publish_next().await.unwrap();
        s.replace_own_key().await.unwrap();
        let kept = count(
            &db,
            "SELECT count(*) FROM airflow.instance_keys k JOIN secret_data d \
             ON d.secret_id = k.secret_id WHERE k.state = 'retired'",
        )
        .await;
        assert_eq!(kept, 0);
    }

    #[tokio::test]
    async fn a_key_that_never_signed_is_not_published_after_a_replacement() {
        let (_own, db) = database().await;
        let s = store(&db, 7);
        s.ensure_own_key().await.unwrap();
        s.publish_next().await.unwrap();
        let only = s.replace_own_key().await.unwrap();
        assert_eq!(kids(&s.jwks().await.unwrap()), [only]);
    }
}
