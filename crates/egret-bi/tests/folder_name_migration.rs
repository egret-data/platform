//! Migration 0299: folder names are unique ignoring case within a workspace + entity
//! type; existing case-duplicates are renamed with ` (2)`, ` (3)`, ….
//!
//! The migration body is re-run against seeded pre-migration data. `sqlx::migrate!`
//! has already applied 0299 to the test database, so each test first undoes its DDL
//! (index dropped, the old case-sensitive `folder_name_uniq` constraint restored) to
//! reach the state the migration is written for. That DDL is database-wide, so the
//! three tests serialize on one process-wide lock.
//!
//! DB-gated; self-skips only under `EGRET_ALLOW_DB_SKIP`, and otherwise FAILS.

use egret_metastore::Db;
use uuid::Uuid;

const MIGRATION: &str =
    include_str!("../../../migrations/0299_folders_name_case_insensitive_unique.sql");

/// The revert statements documented in the migration's `-- DOWN:` block.
fn down_sql() -> String {
    MIGRATION
        .lines()
        .filter_map(|l| l.strip_prefix("-- DOWN: "))
        .collect::<Vec<_>>()
        .join("\n")
}

static DDL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn setup() -> Option<(Db, Uuid, Uuid)> {
    let url = egret_test_db::url().await?;
    let db = Db::connect(&url, 5).await.expect("connect");
    db.migrate().await.expect("migrate");
    let uid: Uuid =
        sqlx::query_scalar("INSERT INTO users (email, provider) VALUES ($1,'local') RETURNING id")
            .bind(format!("u_{}@t.local", Uuid::new_v4().simple()))
            .fetch_one(&db.pool)
            .await
            .unwrap();
    let wid: Uuid = sqlx::query_scalar(
        "INSERT INTO workspaces (slug,name,created_by) VALUES ($1,'t',$2) RETURNING id",
    )
    .bind(format!("w-{}", Uuid::new_v4().simple()))
    .bind(uid)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    Some((db, wid, uid))
}

/// Undo 0299's DDL to reach the schema it runs against.
async fn restore_pre_migration_ddl(db: &Db) {
    sqlx::raw_sql(
        "DROP INDEX IF EXISTS analytics.folders_ws_type_name_lower_key; \
         ALTER TABLE analytics.folders DROP CONSTRAINT IF EXISTS folder_name_uniq; \
         ALTER TABLE analytics.folders ADD CONSTRAINT folder_name_uniq \
             UNIQUE (workspace_id, entity_type, name);",
    )
    .execute(&db.pool)
    .await
    .expect("pre-migration DDL");
}

async fn insert_folder(db: &Db, ws: Uuid, entity_type: &str, name: &str, age_minutes: i32) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO analytics.folders (workspace_id, entity_type, name, created_at) \
         VALUES ($1, $2, $3, now() - make_interval(mins => $4)) RETURNING id",
    )
    .bind(ws)
    .bind(entity_type)
    .bind(name)
    .bind(age_minutes)
    .fetch_one(&db.pool)
    .await
    .expect("insert folder")
}

async fn name_of(db: &Db, id: Uuid) -> String {
    sqlx::query_scalar("SELECT name FROM analytics.folders WHERE id = $1")
        .bind(id)
        .fetch_one(&db.pool)
        .await
        .expect("folder name")
}

async fn index_present(db: &Db) -> bool {
    let found: Option<String> =
        sqlx::query_scalar("SELECT to_regclass('analytics.folders_ws_type_name_lower_key')::text")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    found.is_some()
}

#[tokio::test]
async fn up_dedupes_case_duplicates_per_scope_then_indexes_lower_name() {
    let Some((db, ws1, uid)) = setup().await else {
        eprintln!("skip: DATABASE_URL not set");
        return;
    };
    let _guard = DDL.lock().await;
    restore_pre_migration_ddl(&db).await;

    let ws2: Uuid = sqlx::query_scalar(
        "INSERT INTO workspaces (slug,name,created_by) VALUES ($1,'t2',$2) RETURNING id",
    )
    .bind(format!("w-{}", Uuid::new_v4().simple()))
    .bind(uid)
    .fetch_one(&db.pool)
    .await
    .unwrap();

    // 3-way duplicates under (ws1, dashboard): oldest `Sales` keeps its name.
    let sales = insert_folder(&db, ws1, "dashboard", "Sales", 30).await;
    let sales_lower = insert_folder(&db, ws1, "dashboard", "sales", 20).await;
    let sales_upper = insert_folder(&db, ws1, "dashboard", "SALES", 10).await;
    // Same name in another entity type and another workspace: untouched.
    let other_kind = insert_folder(&db, ws1, "chart", "Sales", 30).await;
    let other_ws = insert_folder(&db, ws2, "dashboard", "Sales", 30).await;
    // 2-way duplicates in a third scope.
    let finance = insert_folder(&db, ws1, "dataset", "Finance", 2).await;
    let finance_lower = insert_folder(&db, ws1, "dataset", "finance", 1).await;

    sqlx::raw_sql(MIGRATION)
        .execute(&db.pool)
        .await
        .expect("migration 0299 must apply over seeded duplicates");

    assert_eq!(name_of(&db, sales).await, "Sales");
    assert_eq!(name_of(&db, sales_lower).await, "sales (2)");
    assert_eq!(name_of(&db, sales_upper).await, "SALES (3)");
    assert_eq!(name_of(&db, other_kind).await, "Sales");
    assert_eq!(name_of(&db, other_ws).await, "Sales");
    assert_eq!(name_of(&db, finance).await, "Finance");
    assert_eq!(name_of(&db, finance_lower).await, "finance (2)");
    assert!(
        index_present(&db).await,
        "lower(name) unique index must exist"
    );

    let refused = sqlx::query(
        "INSERT INTO analytics.folders (workspace_id, entity_type, name) \
         VALUES ($1, 'dashboard', $2)",
    )
    .bind(ws1)
    .bind("sAlEs")
    .execute(&db.pool)
    .await
    .expect_err("the index refuses a case-insensitive duplicate");
    assert!(
        refused
            .as_database_error()
            .is_some_and(|e| e.constraint() == Some("folders_ws_type_name_lower_key")),
        "{refused:?}"
    );
}

#[tokio::test]
async fn down_drops_index_and_up_applies_again() {
    let Some((db, ws, _uid)) = setup().await else {
        eprintln!("skip: DATABASE_URL not set");
        return;
    };
    let _guard = DDL.lock().await;
    restore_pre_migration_ddl(&db).await;
    let folder = insert_folder(&db, ws, "dashboard", "Reports", 1).await;
    sqlx::raw_sql(MIGRATION)
        .execute(&db.pool)
        .await
        .expect("first up");
    assert!(index_present(&db).await);

    sqlx::raw_sql(sqlx::AssertSqlSafe(down_sql()))
        .execute(&db.pool)
        .await
        .expect("down must apply cleanly");
    assert!(!index_present(&db).await, "down drops the index");
    assert_eq!(
        name_of(&db, folder).await,
        "Reports",
        "data stays readable after down; renames are not reverted"
    );
    let old_constraint: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM pg_constraint \
                        WHERE conname = 'folder_name_uniq')",
    )
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert!(old_constraint, "down restores the pre-migration constraint");

    sqlx::raw_sql(MIGRATION)
        .execute(&db.pool)
        .await
        .expect("up again must apply cleanly after down");
    assert!(index_present(&db).await);
    assert_eq!(name_of(&db, folder).await, "Reports");
}

#[tokio::test]
async fn suffix_skips_a_name_that_already_exists() {
    let Some((db, ws, _uid)) = setup().await else {
        eprintln!("skip: DATABASE_URL not set");
        return;
    };
    let _guard = DDL.lock().await;
    restore_pre_migration_ddl(&db).await;

    let squatter = insert_folder(&db, ws, "dashboard", "sales (2)", 50).await;
    let keeper = insert_folder(&db, ws, "dashboard", "Sales", 40).await;
    let dup = insert_folder(&db, ws, "dashboard", "sales", 30).await;

    sqlx::raw_sql(MIGRATION)
        .execute(&db.pool)
        .await
        .expect("migration must skip the taken suffix");

    assert_eq!(name_of(&db, squatter).await, "sales (2)");
    assert_eq!(name_of(&db, keeper).await, "Sales");
    assert_eq!(
        name_of(&db, dup).await,
        "sales (3)",
        "the first free suffix is chosen, not one that collides"
    );
    assert!(index_present(&db).await);
}
