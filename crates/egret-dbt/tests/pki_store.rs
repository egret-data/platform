//! The internal CA in the database (#961): one CA however many replicas start together, a CA
//! key that cannot be unsealed is never replaced silently, `rotate-ca` keeps the old CA trusted.

use std::sync::Arc;

use egret_dbt::pki::Ca;
use egret_dbt::{CaStore, Pki};
use egret_metastore::Db;
use egret_secrets::Crypto;

static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn crypto(byte: u8) -> Crypto {
    Crypto::new(&[byte; 32]).unwrap()
}

async fn db() -> Db {
    let url = egret_test_db::url().await.expect("test database");
    let db = Db::connect(&url, 8).await.expect("connect");
    sqlx::query("DELETE FROM dbt.internal_ca")
        .execute(&db.pool)
        .await
        .unwrap();
    db
}

async fn rows(db: &Db) -> (i64, i64) {
    sqlx::query_as(
        "SELECT count(*), count(*) FILTER (WHERE retired_at IS NULL) FROM dbt.internal_ca",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn replicas_starting_together_make_exactly_one_ca_and_seal_its_key() {
    let _g = ONE_AT_A_TIME.lock().await;
    let db = db().await;
    let mut joins = vec![];
    for _ in 0..6 {
        let store = CaStore::new(db.clone(), Some(crypto(1)));
        joins.push(tokio::spawn(async move { store.ensure().await }));
    }
    for j in joins {
        j.await.unwrap().unwrap();
    }
    assert_eq!(rows(&db).await, (1, 1));
    let (cert, ct): (String, Vec<u8>) =
        sqlx::query_as("SELECT cert_pem, key_ciphertext FROM dbt.internal_ca")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert!(cert.contains("BEGIN CERTIFICATE"));
    assert!(
        !String::from_utf8_lossy(&ct).contains("PRIVATE KEY"),
        "the key is sealed"
    );
    // A later start leaves it alone and can sign with it.
    let again = CaStore::new(db.clone(), Some(crypto(1)));
    again.ensure().await.unwrap();
    assert_eq!(rows(&db).await, (1, 1));
    again.load().await.unwrap().active().unwrap();
}

#[tokio::test]
async fn a_ca_key_that_cannot_be_unsealed_is_not_replaced_and_no_session_can_be_signed() {
    let _g = ONE_AT_A_TIME.lock().await;
    let db = db().await;
    CaStore::new(db.clone(), Some(crypto(1)))
        .ensure()
        .await
        .unwrap();
    let (before,): (uuid::Uuid,) = sqlx::query_as("SELECT id FROM dbt.internal_ca")
        .fetch_one(&db.pool)
        .await
        .unwrap();

    // The master key changed. Startup logs and goes on; it does NOT make a second CA.
    let changed = CaStore::new(db.clone(), Some(crypto(2)));
    changed.ensure().await.unwrap();
    assert_eq!(rows(&db).await, (1, 1));
    let (after,): (uuid::Uuid,) = sqlx::query_as("SELECT id FROM dbt.internal_ca")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(before, after);

    let set = changed.load().await.unwrap();
    let why = set.active().map(|_| ()).unwrap_err();
    assert!(why.contains("cannot be decrypted"), "{why}");
    assert!(set.unavailable.is_some());

    // rotate-ca repairs it: a new active CA under the new key; the old one is retired.
    let new = changed.rotate().await.unwrap();
    assert_ne!(new, before);
    assert_eq!(rows(&db).await, (2, 1));
    let set = changed.load().await.unwrap();
    assert_eq!(set.active().unwrap().id, new);
    // The old CA's certificate is still known (so a pod under it is recognised), but it cannot sign.
    assert!(set.signer(before).is_err());
}

#[tokio::test]
async fn without_a_master_key_nothing_is_generated_and_sessions_cannot_be_signed() {
    let _g = ONE_AT_A_TIME.lock().await;
    let db = db().await;
    let store = CaStore::new(db.clone(), None);
    store.ensure().await.unwrap();
    assert_eq!(rows(&db).await, (0, 0));
    assert!(store.load().await.unwrap().active().is_err());
    assert!(store.rotate().await.is_err());
}

#[tokio::test]
async fn rotate_ca_retires_the_old_ca_but_keeps_trusting_it_for_a_day() {
    let _g = ONE_AT_A_TIME.lock().await;
    let db = db().await;
    let store = CaStore::new(db.clone(), Some(crypto(1)));
    store.ensure().await.unwrap();
    let old = store.load().await.unwrap().active().unwrap();
    let new_id = store.rotate().await.unwrap();

    let set = store.load().await.unwrap();
    assert_eq!(set.active().unwrap().id, new_id);
    assert_eq!(
        set.matching(&old.cert_pem),
        Some(old.id),
        "retired, still trusted"
    );
    // And it still signs for the sessions that are open under it.
    let leaf = set
        .signer(old.id)
        .unwrap()
        .issue_client(std::time::Duration::from_secs(60));
    assert!(leaf.is_ok());

    // Past the trust window it is gone from the set.
    sqlx::query(
        "UPDATE dbt.internal_ca SET retired_at = now() - interval '26 hours' WHERE id = $1",
    )
    .bind(old.id)
    .execute(&db.pool)
    .await
    .unwrap();
    let set = store.load().await.unwrap();
    assert_eq!(set.matching(&old.cert_pem), None);
    assert!(set.signer(old.id).is_err());
    assert_eq!(set.active().unwrap().id, new_id);
}

#[tokio::test]
async fn one_client_per_ca_serves_sessions_signed_before_and_after_a_rotation() {
    let _g = ONE_AT_A_TIME.lock().await;
    let db = db().await;
    let store = CaStore::new(db.clone(), Some(crypto(1)));
    let pki = Pki::new(store.clone());
    pki.init().await;
    let old: Arc<Ca> = pki.refresh(true).await.active().unwrap();
    store.rotate().await.unwrap();
    let set = pki.refresh(true).await;
    let new = set.active().unwrap();
    assert_ne!(old.id, new.id);
    pki.client_for(old.id).await.unwrap();
    pki.client_for(new.id).await.unwrap();
    assert!(pki.client_for(uuid::Uuid::new_v4()).await.is_err());
}
