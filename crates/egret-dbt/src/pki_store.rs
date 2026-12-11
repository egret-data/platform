//! `dbt.internal_ca`: the internal CAs, key sealed under `secrets.master_key` (#961).
//!
//! There is no re-encrypt path for typed secrets when the master key changes, and the CA key
//! follows the same rule: a startup that cannot unseal the active CA key says so loudly and
//! does NOT generate another CA (that would silently orphan every pod still serving under the
//! old one). New sessions then fail with `session_tls_failed` until an administrator runs
//! `egret dbt rotate-ca`; sessions that are open must be opened again.

use std::sync::Arc;

use chrono::{DateTime, Utc};
use egret_metastore::Db;
use egret_secrets::Crypto;
use uuid::Uuid;

use crate::pki::{Ca, CaSet, LoadedCa, RETIRED_TRUST};

const LOCK: &str = "dbt-internal-ca";

#[derive(sqlx::FromRow)]
struct Row {
    id: Uuid,
    cert_pem: String,
    key_nonce: Vec<u8>,
    key_ciphertext: Vec<u8>,
    retired_at: Option<DateTime<Utc>>,
}

#[derive(Clone)]
pub struct CaStore {
    db: Db,
    crypto: Option<Crypto>,
}

const NO_KEY: &str =
    "secrets.master_key is not set: the internal CA key cannot be stored or unsealed";

impl CaStore {
    pub fn new(db: Db, crypto: Option<Crypto>) -> Self {
        Self { db, crypto }
    }

    fn unseal(&self, r: &Row) -> Result<Arc<Ca>, String> {
        let crypto = self.crypto.as_ref().ok_or(NO_KEY)?;
        let key_pem = crypto.open(&r.key_nonce, &r.key_ciphertext).map_err(|_| {
            "the internal CA key cannot be decrypted with the current secrets.master_key \
                 (was the key changed?)"
                .to_string()
        })?;
        Ca::load(r.id, &r.cert_pem, &key_pem).map(Arc::new)
    }

    async fn insert(
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        crypto: &Crypto,
    ) -> Result<Uuid, String> {
        let (ca, key_pem) = Ca::generate()?;
        let (nonce, ct) = crypto.seal(&key_pem).map_err(|e| e.to_string())?;
        sqlx::query(
            "INSERT INTO dbt.internal_ca (id, cert_pem, key_nonce, key_ciphertext) \
             VALUES ($1, $2, $3, $4)",
        )
        .bind(ca.id)
        .bind(&ca.cert_pem)
        .bind(nonce)
        .bind(ct)
        .execute(&mut **tx)
        .await
        .map_err(|e| e.to_string())?;
        Ok(ca.id)
    }

    async fn lock(tx: &mut sqlx::Transaction<'_, sqlx::Postgres>) -> Result<(), String> {
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(LOCK)
            .execute(&mut **tx)
            .await
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    /// First start: generate the CA. Later starts: leave it alone, and if its key cannot be
    /// unsealed say so, without generating another. Replicas starting together take the same
    /// advisory lock, so exactly one CA results.
    pub async fn ensure(&self) -> Result<(), String> {
        let Some(crypto) = &self.crypto else {
            tracing::warn!(
                "dbt mTLS: {NO_KEY}; new dbt sessions will fail with session_tls_failed"
            );
            return Ok(());
        };
        let mut tx = self.db.pool.begin().await.map_err(|e| e.to_string())?;
        Self::lock(&mut tx).await?;
        let active: Option<Row> = sqlx::query_as(
            "SELECT id, cert_pem, key_nonce, key_ciphertext, retired_at \
             FROM dbt.internal_ca WHERE retired_at IS NULL",
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
        match active {
            Some(r) => {
                if let Err(e) = self.unseal(&r) {
                    tracing::error!(
                        ca = %r.id,
                        error = %e,
                        "dbt mTLS: NOT generating a new internal CA. New dbt sessions will fail \
                         with session_tls_failed. Restore the previous secrets.master_key, or \
                         run `egret dbt rotate-ca` to create a new CA and open the sessions again"
                    );
                }
            }
            None => {
                let id = Self::insert(&mut tx, crypto).await?;
                tracing::info!(ca = %id, "dbt mTLS: generated the internal CA");
            }
        }
        tx.commit().await.map_err(|e| e.to_string())
    }

    /// `egret dbt rotate-ca`: retire the active CA (if any) and make a new one active. Works
    /// when the old key cannot be unsealed. Returns the new CA's id.
    pub async fn rotate(&self) -> Result<Uuid, String> {
        let crypto = self.crypto.as_ref().ok_or(NO_KEY)?;
        let mut tx = self.db.pool.begin().await.map_err(|e| e.to_string())?;
        Self::lock(&mut tx).await?;
        sqlx::query("UPDATE dbt.internal_ca SET retired_at = now() WHERE retired_at IS NULL")
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
        let id = Self::insert(&mut tx, crypto).await?;
        tx.commit().await.map_err(|e| e.to_string())?;
        Ok(id)
    }

    /// The CAs still trusted: the active one and those retired within [`RETIRED_TRUST`].
    pub async fn load(&self) -> Result<CaSet, String> {
        let cutoff = Utc::now() - chrono::Duration::from_std(RETIRED_TRUST).unwrap_or_default();
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT id, cert_pem, key_nonce, key_ciphertext, retired_at FROM dbt.internal_ca \
             WHERE retired_at IS NULL OR retired_at > $1 ORDER BY created_at",
        )
        .bind(cutoff)
        .fetch_all(&self.db.pool)
        .await
        .map_err(|e| e.to_string())?;
        let cas: Vec<LoadedCa> = rows
            .iter()
            .map(|r| LoadedCa {
                id: r.id,
                cert_pem: r.cert_pem.clone(),
                retired_at: r.retired_at,
                signer: self.unseal(r),
            })
            .collect();
        let unavailable = if self.crypto.is_none() {
            Some(NO_KEY.to_string())
        } else {
            match cas.iter().find(|c| c.retired_at.is_none()) {
                None => Some("there is no internal CA yet".to_string()),
                Some(c) => c.signer.as_ref().err().cloned(),
            }
        };
        Ok(CaSet { cas, unavailable })
    }
}
