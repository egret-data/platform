//! R1.5 PR 7: the read-only port behind the dbt legacy flow report. It sees the flows people
//! wrote in one workspace and nothing else.
mod common;

use egret_dbt_api::ports::LegacyFlowPort;
use egret_workflow::managed::UserFlows;
use uuid::Uuid;

async fn put(
    db: &egret_metastore::Db,
    ws: Uuid,
    flow_id: &str,
    managed: Option<&str>,
    trashed: bool,
) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO workflow.flows (workspace_id, namespace, flow_id, source, plan, managed_by, deleted_at) \
         VALUES ($1, 'ops', $2, 'id: x', '{}', $3, CASE WHEN $4 THEN now() END) RETURNING id",
    )
    .bind(ws)
    .bind(flow_id)
    .bind(managed)
    .bind(trashed)
    .fetch_one(&db.pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn only_live_flows_a_person_wrote_in_this_workspace_are_read() {
    let Some(db) = common::db().await else { return };
    let (ws, _) = common::seed_workspace(&db).await;
    let (other, _) = common::seed_workspace(&db).await;
    let mine = put(&db, ws, "mine", None, false).await;
    let hidden = put(&db, ws, "hidden", Some("dbt"), false).await;
    let trashed = put(&db, ws, "trashed", None, true).await;
    let foreign = put(&db, other, "foreign", None, false).await;
    let port = UserFlows::new(db.clone());

    let (list, truncated) = port.list(ws, 10).await.unwrap();
    assert_eq!(list.iter().map(|f| f.id).collect::<Vec<_>>(), [mine]);
    assert!(!truncated);
    assert_eq!(list[0].source, "id: x");

    for id in [hidden, trashed, foreign] {
        let e = port.get(ws, id).await.unwrap_err();
        assert!(matches!(e, egret_core::Error::NotFound(_)), "{id}: {e:?}");
    }
    assert_eq!(port.get(ws, mine).await.unwrap().flow_id, "mine");

    // The limit is honest about what it cut.
    put(&db, ws, "second", None, false).await;
    let (list, truncated) = port.list(ws, 1).await.unwrap();
    assert_eq!(list.len(), 1);
    assert!(truncated);
}
