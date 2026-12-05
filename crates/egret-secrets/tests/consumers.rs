//! What references a named secret: `WorkspaceSecretStore::consumers` lists each reference
//! (kind, id, name) and must agree with the `used_by` count. DB-gated.
use egret_metastore::Db;
use egret_secrets::{ConsumerKind, Crypto, SecretStore, SecretsError, WorkspaceSecretStore};
use uuid::Uuid;

struct Ctx {
    db: Db,
    store: WorkspaceSecretStore,
}

async fn ctx() -> Ctx {
    let url = egret_test_db::url().await.expect("DATABASE_URL");
    let db = Db::connect(&url, 5).await.expect("connect");
    db.migrate().await.expect("migrate");
    let crypto = Crypto::new(b"0123456789abcdef0123456789abcdef").unwrap();
    let store = WorkspaceSecretStore::new(db.clone(), SecretStore::new(db.clone(), Some(crypto)));
    Ctx { db, store }
}

fn tag() -> String {
    Uuid::new_v4().simple().to_string()
}

async fn workspace(db: &Db) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query("INSERT INTO workspaces (id, slug, name) VALUES ($1, $2, $2)")
        .bind(id)
        .bind(format!("ws-{}", id.simple()))
        .execute(&db.pool)
        .await
        .unwrap();
    id
}

async fn database(db: &Db, ws: Uuid, secret: Option<Uuid>) -> (Uuid, String) {
    let name = format!("db-{}", tag());
    let id = sqlx::query_scalar(
        "INSERT INTO query.databases (workspace_id, name, engine, host, port, secret_id) \
         VALUES ($1, $2, 'trino', 'localhost', 8080, $3) RETURNING id",
    )
    .bind(ws)
    .bind(&name)
    .bind(secret)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    (id, name)
}

async fn dbt_project(db: &Db, ws: Uuid, secret: Uuid) -> (Uuid, String) {
    let (engine, _) = database(db, ws, None).await;
    let name = format!("proj-{}", tag());
    let id = sqlx::query_scalar(
        "INSERT INTO dbt.projects (workspace_id, name, repo_url, git_secret_id, \
         engine_database_id, dev_catalog) \
         VALUES ($1, $2, 'https://example.com/r.git', $3, $4, 'dev') RETURNING id",
    )
    .bind(ws)
    .bind(&name)
    .bind(secret)
    .bind(engine)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    (id, name)
}

async fn catalog(db: &Db) -> (Uuid, String) {
    let name = format!("cat_{}", &tag()[..12]);
    let id = sqlx::query_scalar(
        "INSERT INTO registry.catalogs (name, kind, config) VALUES ($1, 'tpch', '{}'::jsonb) \
         RETURNING id",
    )
    .bind(&name)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    (id, name)
}

#[tokio::test]
async fn every_kind_of_reference_is_listed_with_its_id_and_name() {
    let c = ctx().await;
    let ws = workspace(&c.db).await;
    let s = c
        .store
        .create(None, &format!("g-{}", tag()), None, "v")
        .await
        .unwrap();

    let storage_name = format!("storage-{}", tag());
    let storage: Uuid = sqlx::query_scalar(
        "INSERT INTO storage.storage_connections (name, region, bucket, access_key, secret_ref) \
         VALUES ($1,'us-east-1','b','AKIA',$2) RETURNING id",
    )
    .bind(&storage_name)
    .bind(s)
    .fetch_one(&c.db.pool)
    .await
    .unwrap();
    let (db_id, db_name) = database(&c.db, ws, Some(s)).await;
    let (cat_ref, cat_ref_name) = catalog(&c.db).await;
    sqlx::query("INSERT INTO registry.catalog_secret_refs (catalog_id, secret_id) VALUES ($1,$2)")
        .bind(cat_ref)
        .bind(s)
        .execute(&c.db.pool)
        .await
        .unwrap();
    let (cat_att, cat_att_name) = catalog(&c.db).await;
    let engine_name = format!("eng-{}", tag());
    let engine: Uuid = sqlx::query_scalar(
        "INSERT INTO engine_mgmt.engines (name, type, namespace, spec) \
         VALUES ($1,'trino','egret','{}'::jsonb) RETURNING id",
    )
    .bind(&engine_name)
    .fetch_one(&c.db.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO registry.engine_catalog_attachments (engine_id, catalog_id, credential_secret_id) \
         VALUES ($1,$2,$3)",
    )
    .bind(engine)
    .bind(cat_att)
    .bind(s)
    .execute(&c.db.pool)
    .await
    .unwrap();

    let got = c.store.consumers(None, s).await.unwrap();
    let find = |k: ConsumerKind| got.iter().filter(|x| x.kind == k).collect::<Vec<_>>();
    assert_eq!(got.len(), 4, "{got:?}");
    let x = find(ConsumerKind::StorageConnection);
    assert_eq!(
        (x[0].id, x[0].name.as_str()),
        (storage, storage_name.as_str())
    );
    let x = find(ConsumerKind::QueryDatabase);
    assert_eq!((x[0].id, x[0].name.as_str()), (db_id, db_name.as_str()));
    let x = find(ConsumerKind::CatalogSecretRef);
    assert_eq!(
        (x[0].id, x[0].name.as_str()),
        (cat_ref, cat_ref_name.as_str())
    );
    let x = find(ConsumerKind::EngineCatalogAttachment);
    assert_eq!(x[0].id, engine);
    assert_eq!(x[0].name, format!("{engine_name} / {cat_att_name}"));
    // The list and the count never disagree.
    assert_eq!(
        c.store.get_meta(None, s).await.unwrap().used_by,
        got.len() as i64
    );
}

#[tokio::test]
async fn a_dbt_project_is_listed_and_counted() {
    let c = ctx().await;
    let ws = workspace(&c.db).await;
    let s = c
        .store
        .create(Some(ws), &format!("git-{}", tag()), None, "v")
        .await
        .unwrap();
    let (id, name) = dbt_project(&c.db, ws, s).await;
    let got = c.store.consumers(Some(ws), s).await.unwrap();
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(got[0].kind, ConsumerKind::DbtProject);
    assert_eq!((got[0].id, got[0].name.as_str()), (id, name.as_str()));
    assert_eq!(c.store.get_meta(Some(ws), s).await.unwrap().used_by, 1);
}

#[tokio::test]
async fn another_workspaces_reference_is_not_listed() {
    let c = ctx().await;
    let (ws, other) = (workspace(&c.db).await, workspace(&c.db).await);
    let s = c
        .store
        .create(Some(ws), &format!("git-{}", tag()), None, "v")
        .await
        .unwrap();
    let (mine, _) = dbt_project(&c.db, ws, s).await;
    // A row in another workspace that points at this secret must not show up (or leak a name).
    let (_theirs, their_name) = dbt_project(&c.db, other, s).await;
    let got = c.store.consumers(Some(ws), s).await.unwrap();
    assert_eq!(got.iter().map(|x| x.id).collect::<Vec<_>>(), vec![mine]);
    assert!(got.iter().all(|x| x.name != their_name));
}

#[tokio::test]
async fn an_unused_secret_lists_nothing_and_a_foreign_scope_is_not_found() {
    let c = ctx().await;
    let ws = workspace(&c.db).await;
    let s = c
        .store
        .create(Some(ws), &format!("n-{}", tag()), None, "v")
        .await
        .unwrap();
    assert!(c.store.consumers(Some(ws), s).await.unwrap().is_empty());
    let other = workspace(&c.db).await;
    assert!(matches!(
        c.store.consumers(Some(other), s).await,
        Err(SecretsError::NotFound)
    ));
    assert!(matches!(
        c.store.consumers(None, s).await,
        Err(SecretsError::NotFound)
    ));
    assert!(matches!(
        c.store.consumers(Some(ws), Uuid::new_v4()).await,
        Err(SecretsError::NotFound)
    ));
}

#[tokio::test]
async fn the_in_use_message_does_not_call_every_reference_a_connection() {
    let c = ctx().await;
    let ws = workspace(&c.db).await;
    let s = c
        .store
        .create(Some(ws), &format!("git-{}", tag()), None, "v")
        .await
        .unwrap();
    dbt_project(&c.db, ws, s).await;
    let err = c.store.delete(Some(ws), s).await.unwrap_err();
    assert_eq!(err.to_string(), "secret is in use by 1 reference(s)");
}

/// A project being created while the secret is deleted: the delete must see it (or the project's
/// insert must fail), never silently null the project's credential.
#[tokio::test]
async fn a_project_created_while_the_secret_is_deleted_is_not_left_without_its_credential() {
    let c = ctx().await;
    let ws = workspace(&c.db).await;
    let s = c
        .store
        .create(Some(ws), &format!("git-{}", tag()), None, "v")
        .await
        .unwrap();
    let (engine, _) = database(&c.db, ws, None).await;

    // The project insert is in flight (uncommitted) when the delete starts.
    let mut tx = c.db.pool.begin().await.unwrap();
    let pid: Uuid = sqlx::query_scalar(
        "INSERT INTO dbt.projects (workspace_id, name, repo_url, git_secret_id, \
         engine_database_id, dev_catalog) \
         VALUES ($1, $2, 'https://example.com/r.git', $3, $4, 'dev') RETURNING id",
    )
    .bind(ws)
    .bind(format!("race-{}", tag()))
    .bind(s)
    .bind(engine)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    let store = c.store.clone();
    let del = tokio::spawn(async move { store.delete(Some(ws), s).await });
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    tx.commit().await.unwrap();

    let res = del.await.unwrap();
    assert!(matches!(res, Err(SecretsError::InUse(1))), "got {res:?}");
    let kept: Option<Uuid> =
        sqlx::query_scalar("SELECT git_secret_id FROM dbt.projects WHERE id = $1")
            .bind(pid)
            .fetch_one(&c.db.pool)
            .await
            .unwrap();
    assert_eq!(kept, Some(s), "the project keeps its credential");
}
