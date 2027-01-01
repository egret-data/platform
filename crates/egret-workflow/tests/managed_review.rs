//! The hidden schedule of a dbt job (review of #1029).
mod common;

use egret_dbt_api::ports::{JobFlowPort, JobFlowSpec};
use egret_workflow::managed::HiddenJobFlows;
use uuid::Uuid;

#[tokio::test]
async fn the_hidden_schedule_never_catches_up_missed_ticks() {
    let Some(db) = common::db().await else { return };
    let (ws, _) = common::seed_workspace(&db).await;
    HiddenJobFlows::new(db.clone())
        .sync(&JobFlowSpec {
            workspace: ws,
            job: Uuid::new_v4(),
            cron: "*/5 * * * *".into(),
            timezone: "UTC".into(),
            enabled: true,
            by: None,
        })
        .await
        .unwrap();
    let src: String = sqlx::query_scalar(
        "SELECT source FROM workflow.flows WHERE workspace_id = $1 AND managed_by = 'dbt'",
    )
    .bind(ws)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert!(
        src.contains("recoverMissedSchedules: NONE"),
        "a restart must not fire every tick it missed:\n{src}"
    );
}
