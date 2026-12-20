//! KI-186: a report with a dashboard target can only be png or pdf, enforced by
//! migration 0302 across `schedules` and `schedule_targets`.
use sqlx::PgPool;
use uuid::Uuid;

struct Fx {
    ws: Uuid,
    user: Uuid,
    dashboard: Uuid,
}

async fn fx(pool: &PgPool) -> Fx {
    let user: Uuid =
        sqlx::query_scalar("INSERT INTO users (email, provider) VALUES ($1,'local') RETURNING id")
            .bind(format!("u_{}@t.local", Uuid::new_v4().simple()))
            .fetch_one(pool)
            .await
            .unwrap();
    let ws: Uuid = sqlx::query_scalar(
        "INSERT INTO workspaces (slug,name,created_by) VALUES ($1,'t',$2) RETURNING id",
    )
    .bind(format!("w-{}", Uuid::new_v4().simple()))
    .bind(user)
    .fetch_one(pool)
    .await
    .unwrap();
    let dashboard: Uuid = sqlx::query_scalar(
        "INSERT INTO analytics.dashboards (workspace_id, name, created_by) \
         VALUES ($1,$2,$3) RETURNING id",
    )
    .bind(ws)
    .bind(format!("d-{}", Uuid::new_v4().simple()))
    .bind(user)
    .fetch_one(pool)
    .await
    .unwrap();
    Fx {
        ws,
        user,
        dashboard,
    }
}

/// Insert a report with a dashboard column target and the given format.
async fn report(pool: &PgPool, f: &Fx, format: &str) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        "INSERT INTO automation.schedules \
           (workspace_id, type, name, crontab, timezone, dashboard_id, report_format, created_by) \
         VALUES ($1,'report',$2,'0 9 * * *','UTC',$3,$4,$5) RETURNING id",
    )
    .bind(f.ws)
    .bind(format!("r-{}", Uuid::new_v4().simple()))
    .bind(f.dashboard)
    .bind(format)
    .bind(f.user)
    .fetch_one(pool)
    .await
}

#[sqlx::test(migrations = "../../migrations")]
async fn dashboard_plus_csv_or_text_is_refused_and_pdf_png_are_fine(pool: PgPool) {
    let f = fx(&pool).await;
    for bad in ["csv", "text"] {
        let err = report(&pool, &f, bad).await.unwrap_err();
        assert!(
            err.to_string()
                .contains("schedule_report_format_matches_target"),
            "{bad}: {err}"
        );
    }
    for good in ["png", "pdf"] {
        report(&pool, &f, good).await.unwrap();
    }
}

#[sqlx::test(migrations = "../../migrations")]
async fn updating_a_dashboard_report_to_csv_is_refused(pool: PgPool) {
    let f = fx(&pool).await;
    let id = report(&pool, &f, "pdf").await.unwrap();
    let err = sqlx::query("UPDATE automation.schedules SET report_format='csv' WHERE id=$1")
        .bind(id)
        .execute(&pool)
        .await
        .unwrap_err();
    assert!(err
        .to_string()
        .contains("schedule_report_format_matches_target"));
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_dashboard_target_row_on_a_csv_report_is_refused(pool: PgPool) {
    // The rule must span schedule_targets, not only the dashboard_id column.
    let f = fx(&pool).await;
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO automation.schedules \
           (workspace_id, type, name, crontab, timezone, report_format, created_by) \
         VALUES ($1,'report','multi','0 9 * * *','UTC','csv',$2) RETURNING id",
    )
    .bind(f.ws)
    .bind(f.user)
    .fetch_one(&pool)
    .await
    .unwrap();
    // a chart target is fine
    sqlx::query("INSERT INTO automation.schedule_targets (schedule_id, kind, object_id) VALUES ($1,'chart',$2)")
        .bind(id)
        .bind(Uuid::new_v4())
        .execute(&pool)
        .await
        .unwrap();
    let err = sqlx::query(
        "INSERT INTO automation.schedule_targets (schedule_id, kind, object_id) VALUES ($1,'dashboard',$2)",
    )
    .bind(id)
    .bind(f.dashboard)
    .execute(&pool)
    .await
    .unwrap_err();
    assert!(err
        .to_string()
        .contains("schedule_report_format_matches_target"));
}

#[sqlx::test(migrations = "../../migrations")]
async fn an_update_may_swap_dashboard_pdf_for_chart_csv_in_one_transaction(pool: PgPool) {
    // The repo writes the schedule row first and replaces its targets after;
    // the deferred trigger judges the final state, so this must commit.
    let f = fx(&pool).await;
    let id = report(&pool, &f, "pdf").await.unwrap();
    sqlx::query("INSERT INTO automation.schedule_targets (schedule_id, kind, object_id) VALUES ($1,'dashboard',$2)")
        .bind(id)
        .bind(f.dashboard)
        .execute(&pool)
        .await
        .unwrap();
    let mut tx = pool.begin().await.unwrap();
    sqlx::query(
        "UPDATE automation.schedules SET report_format='csv', dashboard_id=NULL WHERE id=$1",
    )
    .bind(id)
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query("DELETE FROM automation.schedule_targets WHERE schedule_id=$1")
        .bind(id)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("INSERT INTO automation.schedule_targets (schedule_id, kind, object_id) VALUES ($1,'chart',$2)")
        .bind(id)
        .bind(Uuid::new_v4())
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

#[sqlx::test(migrations = "../../migrations")]
async fn an_alert_with_a_dashboard_and_csv_is_untouched(pool: PgPool) {
    let f = fx(&pool).await;
    let db: Uuid = sqlx::query_scalar(
        "INSERT INTO query.databases (name, engine, host, port, workspace_id) \
         VALUES ($1,'trino','localhost',8080,$2) RETURNING id",
    )
    .bind(format!("db-{}", Uuid::new_v4().simple()))
    .bind(f.ws)
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO automation.schedules \
           (workspace_id, type, name, crontab, timezone, database_id, sql, validator_type, \
            dashboard_id, report_format, created_by) \
         VALUES ($1,'alert','a','0 9 * * *','UTC',$2,'select 1','not_null',$3,'csv',$4)",
    )
    .bind(f.ws)
    .bind(db)
    .bind(f.dashboard)
    .bind(f.user)
    .execute(&pool)
    .await
    .unwrap();
}

/// The migration on a bad row: rows written between 0115 and 0302 (dashboard +
/// csv/text) are moved to pdf instead of blocking the guard; good rows stay.
#[sqlx::test(migrations = "../../migrations")]
async fn the_migration_moves_existing_bad_rows_to_pdf_and_leaves_good_ones(pool: PgPool) {
    let f = fx(&pool).await;
    // Reproduce the pre-0302 state: drop the guard, insert bad rows.
    sqlx::raw_sql(
        "DROP TRIGGER schedule_report_format_matches_target ON automation.schedules; \
         DROP TRIGGER schedule_target_format_matches_target ON automation.schedule_targets;",
    )
    .execute(&pool)
    .await
    .unwrap();
    let bad_col = report(&pool, &f, "csv").await.unwrap();
    let bad_text = report(&pool, &f, "text").await.unwrap();
    let good_png = report(&pool, &f, "png").await.unwrap();
    let bad_target: Uuid = sqlx::query_scalar(
        "INSERT INTO automation.schedules \
           (workspace_id, type, name, crontab, timezone, report_format, created_by) \
         VALUES ($1,'report','tgt','0 9 * * *','UTC','csv',$2) RETURNING id",
    )
    .bind(f.ws)
    .bind(f.user)
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO automation.schedule_targets (schedule_id, kind, object_id) VALUES ($1,'dashboard',$2)")
        .bind(bad_target)
        .bind(f.dashboard)
        .execute(&pool)
        .await
        .unwrap();
    let good_chart: Uuid = sqlx::query_scalar(
        "INSERT INTO automation.schedules \
           (workspace_id, type, name, crontab, timezone, report_format, created_by) \
         VALUES ($1,'report','chartcsv','0 9 * * *','UTC','csv',$2) RETURNING id",
    )
    .bind(f.ws)
    .bind(f.user)
    .fetch_one(&pool)
    .await
    .unwrap();

    // Re-run the migration file (idempotent) as the deploy would.
    sqlx::raw_sql(include_str!(
        "../../../migrations/0302_report_dashboard_format_guard.sql"
    ))
    .execute(&pool)
    .await
    .unwrap();

    let fmt = |id: Uuid| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, String>(
                "SELECT report_format FROM automation.schedules WHERE id=$1",
            )
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };
    let active = |id: Uuid| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, bool>("SELECT active FROM automation.schedules WHERE id=$1")
                .bind(id)
                .fetch_one(&pool)
                .await
                .unwrap()
        }
    };
    assert_eq!(fmt(bad_col).await, "pdf");
    assert_eq!(fmt(bad_text).await, "pdf");
    assert_eq!(fmt(bad_target).await, "pdf");
    assert_eq!(fmt(good_png).await, "png");
    assert_eq!(fmt(good_chart).await, "csv");
    // Moved rows that used to fail every run are paused, so they do not
    // suddenly start mailing PDFs; good rows keep their active flag.
    assert!(
        !active(bad_col).await,
        "a moved dashboard csv report is paused"
    );
    assert!(
        !active(bad_text).await,
        "a moved dashboard text report is paused"
    );
    assert!(
        !active(bad_target).await,
        "a moved report with a dashboard target is paused"
    );
    assert!(
        active(good_png).await,
        "a good dashboard png report keeps active"
    );
    assert!(active(good_chart).await, "a chart csv report keeps active");
    // and the guard is back on
    assert!(report(&pool, &f, "csv").await.is_err());
}

/// One bad row (dashboard + csv): the migration must both move it to pdf and
/// pause it, so a previously failing schedule does not begin mailing PDFs.
#[sqlx::test(migrations = "../../migrations")]
async fn the_migration_pauses_a_single_bad_row_it_moves_to_pdf(pool: PgPool) {
    let f = fx(&pool).await;
    sqlx::raw_sql(
        "DROP TRIGGER schedule_report_format_matches_target ON automation.schedules; \
         DROP TRIGGER schedule_target_format_matches_target ON automation.schedule_targets;",
    )
    .execute(&pool)
    .await
    .unwrap();
    let bad = report(&pool, &f, "csv").await.unwrap();

    sqlx::raw_sql(include_str!(
        "../../../migrations/0302_report_dashboard_format_guard.sql"
    ))
    .execute(&pool)
    .await
    .unwrap();

    let (format, active): (String, bool) =
        sqlx::query_as("SELECT report_format, active FROM automation.schedules WHERE id=$1")
            .bind(bad)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(format, "pdf");
    assert!(!active, "the moved schedule must be paused");
}

/// `#[sqlx::test]` resolves `DATABASE_URL` through dotenvy, so an unexported
/// variable does not skip these tests — it silently points them at the database
/// `.env` names, which is the DEV one. See
/// `egret_test_db::assert_database_url_is_exported`.
#[test]
fn database_url_is_exported_rather_than_read_from_dotenv() {
    egret_test_db::assert_database_url_is_exported();
}
