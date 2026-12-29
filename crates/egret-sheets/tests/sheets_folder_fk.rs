//! Migration 0317 on workbooks whose folder was deleted before the upgrade: a deny on that
//! folder goes on holding, a share does not come back, and the ids are cleared.
//! DB-gated on `egret_test`; builds a real `CedarPdp` after the migrations.

mod common;

use std::sync::Arc;

use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use common::{fixture, Fixture};
use egret_auth::pdp::CedarPdp;
use egret_events::EventBus;
use egret_sheets::sheets_app;
use uuid::Uuid;

const MIGRATION: &str = include_str!("../../../migrations/0317_sheets_folder_fk.sql");

type Grant = (String, Uuid, Uuid, String, String, Option<DateTime<Utc>>);

async fn grant<'e>(
    ex: impl sqlx::PgExecutor<'e>,
    principal: Uuid,
    object_type: &str,
    scope_id: Uuid,
    effect: &str,
    expires_at: Option<DateTime<Utc>>,
) {
    sqlx::query(
        "INSERT INTO access_grants \
           (principal_type, principal_id, role_id, scope_type, object_type, scope_id, \
            effect, expires_at) \
         SELECT 'user', $1, r.id, 'object', $2, $3, $4, $5 FROM roles r \
          WHERE r.scope = 'workspace' AND r.name = 'ws_editor'",
    )
    .bind(principal)
    .bind(object_type)
    .bind(scope_id)
    .bind(effect)
    .bind(expires_at)
    .execute(ex)
    .await
    .expect("grant");
}

async fn grants_on<'e>(ex: impl sqlx::PgExecutor<'e>, wb: Uuid) -> Vec<Grant> {
    sqlx::query_as(
        "SELECT principal_type, principal_id, role_id, object_type, effect, expires_at \
           FROM access_grants WHERE scope_type = 'object' AND scope_id = $1 \
          ORDER BY principal_id",
    )
    .bind(wb)
    .fetch_all(ex)
    .await
    .expect("read the grants of the workbook")
}

async fn read_status(f: &mut Fixture, wb: Uuid) -> StatusCode {
    let mut st = f.state.clone();
    st.pdp = Arc::new(
        CedarPdp::build(f.db.clone(), &EventBus::new())
            .await
            .expect("build CedarPdp"),
    );
    f.state = st.clone();
    f.app = sheets_app(st);
    let (s, _) = f.call("GET", &format!("/{wb}"), &f.owner_tok, None).await;
    s
}

#[tokio::test]
async fn a_deny_on_a_folder_that_is_gone_moves_to_its_workbooks() {
    let mut f = fixture().await;
    let wb = f.workbook(&[("t1", "orders")]).await;
    let beside = f.workbook(&[("t1", "orders")]).await;
    let (gone, shared) = (Uuid::new_v4(), Uuid::new_v4());
    let other = Uuid::new_v4();
    let soon = Utc::now() + chrono::Duration::hours(1);

    // The other tests use the same tables, so the state before the upgrade lives in a
    // transaction that is rolled back.
    let mut tx = f.db.pool.begin().await.expect("begin");
    sqlx::query("ALTER TABLE sheets.workbooks DROP CONSTRAINT workbooks_folder_id_fkey")
        .execute(&mut *tx)
        .await
        .expect("drop the constraint");
    for (id, folder) in [(wb, gone), (beside, shared)] {
        sqlx::query("UPDATE sheets.workbooks SET folder_id = $1 WHERE id = $2")
            .bind(folder)
            .bind(id)
            .execute(&mut *tx)
            .await
            .expect("point at a folder that is gone");
    }
    grant(&mut *tx, f.owner, "folder", gone, "deny", None).await;
    grant(&mut *tx, other, "folder", gone, "allow", None).await;
    grant(&mut *tx, other, "folder", shared, "allow", None).await;
    // A deny of the workbook's own that ends earlier must not shorten the one that is carried.
    grant(&mut *tx, f.owner, "sheet", wb, "deny", Some(soon)).await;

    for _ in 0..2 {
        sqlx::raw_sql(MIGRATION)
            .execute(&mut *tx)
            .await
            .expect("the migration runs, and runs again");
    }

    let carried = grants_on(&mut *tx, wb).await;
    assert_eq!(carried.len(), 1, "one deny, no share: {carried:?}");
    let (ptype, principal, role, object_type, effect, expires) = carried[0].clone();
    assert_eq!(
        (
            ptype.as_str(),
            principal,
            object_type.as_str(),
            effect.as_str(),
            expires
        ),
        ("user", f.owner, "sheet", "deny", None)
    );
    assert!(
        grants_on(&mut *tx, beside).await.is_empty(),
        "a share of a folder that is gone is not carried"
    );
    let left: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM sheets.workbooks WHERE id = ANY($1) AND folder_id IS NOT NULL",
    )
    .bind(vec![wb, beside])
    .fetch_one(&mut *tx)
    .await
    .expect("count");
    assert_eq!(left, 0, "the ids of missing folders are cleared");
    tx.rollback().await.expect("rollback");

    // What was carried blocks the person: 200 without it, 403 with it.
    assert_eq!(read_status(&mut f, wb).await, StatusCode::OK);
    sqlx::query(
        "INSERT INTO access_grants \
           (principal_type, principal_id, role_id, scope_type, object_type, scope_id, effect) \
         VALUES ($1, $2, $3, 'object', $4, $5, $6)",
    )
    .bind(ptype)
    .bind(principal)
    .bind(role)
    .bind(object_type)
    .bind(wb)
    .bind(effect)
    .execute(&f.db.pool)
    .await
    .expect("the carried grant");
    assert_eq!(read_status(&mut f, wb).await, StatusCode::FORBIDDEN);
}
