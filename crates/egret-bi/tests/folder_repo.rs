//! DB-gated FolderRepo tests. Self-skip without DATABASE_URL ONLY under `EGRET_ALLOW_DB_SKIP`, and otherwise FAIL.
use egret_metastore::Db;
use uuid::Uuid;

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

#[tokio::test]
async fn folder_crud_and_unique_conflict() {
    let Some((db, ws, uid)) = setup().await else {
        eprintln!("skip");
        return;
    };

    let repo = egret_bi::folder::FolderRepo::new(db.clone());
    let f = repo
        .create(ws, "chart", "Revenue", Some(uid))
        .await
        .unwrap();
    assert_eq!(f.name, "Revenue");
    let dup = repo.create(ws, "chart", "Revenue", Some(uid)).await;
    assert_eq!(dup.unwrap_err().code(), Some("folder_name_taken"));
    repo.create(ws, "dashboard", "Revenue", Some(uid))
        .await
        .unwrap(); // same name, other type OK
    let charts = repo.list(ws, "chart").await.unwrap();
    assert_eq!(charts.len(), 1);
    let meta = repo.meta(f.id).await.unwrap().unwrap();
    assert_eq!(meta, (ws, "chart".to_string()));
    repo.rename(f.id, "Revenue 2024").await.unwrap();
    assert_eq!(
        repo.list(ws, "chart").await.unwrap()[0].name,
        "Revenue 2024"
    );
    repo.delete(f.id).await.unwrap();
    assert!(repo.list(ws, "chart").await.unwrap().is_empty());
}

#[tokio::test]
async fn names_are_trimmed_and_blank_is_refused() {
    let Some((db, ws, uid)) = setup().await else {
        eprintln!("skip");
        return;
    };
    let repo = egret_bi::folder::FolderRepo::new(db.clone());
    for blank in ["", "   ", "\t\n "] {
        let err = repo
            .create(ws, "dashboard", blank, Some(uid))
            .await
            .unwrap_err();
        assert_eq!(err.code(), Some("folder_name_blank"), "{blank:?}: {err}");
        let resp = axum::response::IntoResponse::into_response(err);
        assert_eq!(resp.status(), axum::http::StatusCode::UNPROCESSABLE_ENTITY);
    }
    let f = repo
        .create(ws, "dashboard", "  Revenue  ", Some(uid))
        .await
        .unwrap();
    assert_eq!(f.name, "Revenue");
    let renamed = repo.rename(f.id, "\t Costs \n").await.unwrap().unwrap();
    assert_eq!(renamed.name, "Costs");
    let err = repo.rename(f.id, "  ").await.unwrap_err();
    assert_eq!(err.code(), Some("folder_name_blank"));
}

#[tokio::test]
async fn names_are_case_insensitively_unique_per_scope() {
    let Some((db, ws, uid)) = setup().await else {
        eprintln!("skip");
        return;
    };
    let other_ws: Uuid = sqlx::query_scalar(
        "INSERT INTO workspaces (slug,name,created_by) VALUES ($1,'t2',$2) RETURNING id",
    )
    .bind(format!("w-{}", Uuid::new_v4().simple()))
    .bind(uid)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    let repo = egret_bi::folder::FolderRepo::new(db.clone());
    repo.create(ws, "dashboard", "Finance", Some(uid))
        .await
        .unwrap();
    for taken in ["finance", "FINANCE", "  fInAnCe  "] {
        let err = repo
            .create(ws, "dashboard", taken, Some(uid))
            .await
            .unwrap_err();
        assert_eq!(err.code(), Some("folder_name_taken"), "{taken:?}: {err}");
        let resp = axum::response::IntoResponse::into_response(err);
        assert_eq!(resp.status(), axum::http::StatusCode::CONFLICT);
    }
    // Other entity types and workspaces are different scopes.
    repo.create(ws, "chart", "Finance", Some(uid))
        .await
        .unwrap();
    repo.create(other_ws, "dashboard", "Finance", Some(uid))
        .await
        .unwrap();

    // A rename into another folder's name, ignoring case, is refused the same way.
    let costs = repo
        .create(ws, "dashboard", "Costs", Some(uid))
        .await
        .unwrap();
    let err = repo.rename(costs.id, "FINANCE").await.unwrap_err();
    assert_eq!(err.code(), Some("folder_name_taken"));
}

#[tokio::test]
async fn rename_to_another_case_of_its_own_name_is_allowed() {
    let Some((db, ws, uid)) = setup().await else {
        eprintln!("skip");
        return;
    };
    let repo = egret_bi::folder::FolderRepo::new(db.clone());
    let f = repo
        .create(ws, "dashboard", "Sales", Some(uid))
        .await
        .unwrap();
    let r = repo.rename(f.id, "SALES").await.unwrap().unwrap();
    assert_eq!(r.name, "SALES");
    let r = repo.rename(f.id, " sales ").await.unwrap().unwrap();
    assert_eq!(r.name, "sales");
}

#[tokio::test]
async fn unicode_case_matches_the_databases_lower() {
    let Some((db, ws, uid)) = setup().await else {
        eprintln!("skip");
        return;
    };
    let (lower_upper, lower_lower): (String, String) =
        sqlx::query_as("SELECT lower('É'), lower('é')")
            .fetch_one(&db.pool)
            .await
            .unwrap();
    let repo = egret_bi::folder::FolderRepo::new(db.clone());
    repo.create(ws, "dashboard", "É", Some(uid)).await.unwrap();
    let second = repo.create(ws, "dashboard", "é", Some(uid)).await;
    if lower_upper == lower_lower {
        let err = second.expect_err("lower() folds É to é under this collation");
        assert_eq!(err.code(), Some("folder_name_taken"));
    } else {
        second.expect("lower() keeps them distinct under this collation");
    }
}

#[tokio::test]
async fn unicode_names_are_nfc_normalised_and_casefolded_for_uniqueness() {
    let Some((db, ws, uid)) = setup().await else {
        eprintln!("skip");
        return;
    };
    let repo = egret_bi::folder::FolderRepo::new(db.clone());
    // Precomposed vs decomposed `é`, ß vs `ss`, and Vietnamese Đ/đ are one name.
    for (first, second) in [
        ("Café", "Cafe\u{301}"),
        ("Straße", "STRASSE"),
        ("Đà Nẵng", "đà nẵng"),
    ] {
        repo.create(ws, "dashboard", first, Some(uid))
            .await
            .unwrap_or_else(|e| panic!("create {first:?}: {e}"));
        for other_type in ["chart", "dataset"] {
            // Same pair in a fresh scope proves each pair independently.
            repo.create(ws, other_type, first, Some(uid))
                .await
                .unwrap_or_else(|e| panic!("create {first:?} ({other_type}): {e}"));
            let err = repo
                .create(ws, other_type, second, Some(uid))
                .await
                .unwrap_err();
            assert_eq!(
                err.code(),
                Some("folder_name_taken"),
                "{first:?} vs {second:?}: {err}"
            );
        }
        let err = repo
            .create(ws, "dashboard", second, Some(uid))
            .await
            .unwrap_err();
        assert_eq!(
            err.code(),
            Some("folder_name_taken"),
            "{first:?} vs {second:?}: {err}"
        );
        // The stored name is NFC-normalised.
        let stored = repo
            .list(ws, "dashboard")
            .await
            .unwrap()
            .into_iter()
            .find(|f| f.name.starts_with(first.chars().next().unwrap()))
            .unwrap();
        assert_eq!(stored.name, first);
    }
}

#[tokio::test]
async fn folder_name_length_is_capped_at_255_characters() {
    let Some((db, ws, uid)) = setup().await else {
        eprintln!("skip");
        return;
    };
    let repo = egret_bi::folder::FolderRepo::new(db.clone());
    let max = "y".repeat(255);
    let f = repo
        .create(ws, "dashboard", &max, Some(uid))
        .await
        .unwrap_or_else(|e| panic!("255 characters must be accepted: {e}"));
    assert_eq!(f.name, max);
    let err = repo
        .create(ws, "chart", &"y".repeat(256), Some(uid))
        .await
        .unwrap_err();
    assert_eq!(err.code(), Some("folder_name_too_long"));
    let resp = axum::response::IntoResponse::into_response(err);
    assert_eq!(resp.status(), axum::http::StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn concurrent_create_of_the_same_name_is_one_ok_one_conflict() {
    let Some((db, ws, uid)) = setup().await else {
        eprintln!("skip");
        return;
    };
    let a = egret_bi::folder::FolderRepo::new(db.clone());
    let b = egret_bi::folder::FolderRepo::new(db.clone());
    let (ra, rb) = tokio::join!(
        a.create(ws, "dashboard", "Race", Some(uid)),
        b.create(ws, "dashboard", "race", Some(uid)),
    );
    let results = [ra, rb];
    let ok = results.iter().filter(|r| r.is_ok()).count();
    assert_eq!(ok, 1, "exactly one create wins: {results:?}");
    let err = results.iter().find_map(|r| r.as_ref().err()).unwrap();
    assert_eq!(err.code(), Some("folder_name_taken"));
}
