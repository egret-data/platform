//! Deleting a project removes the working copies of every user; a failure never blocks the
//! delete and the orphan reaper cleans up later.

mod common;
use axum::http::StatusCode;
use common::rig::*;
use egret_audit::AuditEvent;
use serde_json::Value;
use std::sync::atomic::Ordering as O;
use uuid::Uuid;

fn mutation(events: Vec<AuditEvent>, action: &str) -> Option<Value> {
    events.into_iter().find_map(|e| match e {
        AuditEvent::Mutation {
            action: a, detail, ..
        } if a == action => Some(detail),
        _ => None,
    })
}

async fn delete_project(r: &Rig) -> StatusCode {
    let admin = r.fx.member("dbt_secret_manager").await;
    r.fx.send(
        "DELETE",
        &format!("/projects/{}", r.project),
        Some(&admin),
        true,
    )
    .await
    .0
}

#[tokio::test]
async fn project_delete_removes_every_users_working_copy_and_audits_the_count() {
    let r = rig().await;
    let (ws, other) = (r.fx.ws.0, Uuid::new_v4());
    *r.launcher.volumes.lock().unwrap() = vec![(ws, r.project), (ws, r.project), (ws, other)];
    r.start(&r.dev).await;
    r.settle(&r.dev).await;
    r.fx.drain_audit().await;

    assert_eq!(delete_project(&r).await, StatusCode::NO_CONTENT);

    assert_eq!(
        *r.launcher.volume_deletes.lock().unwrap(),
        vec![(ws, r.project)]
    );
    assert_eq!(
        *r.launcher.volumes.lock().unwrap(),
        vec![(ws, other)],
        "other project untouched"
    );
    assert_eq!(
        r.launcher.stops.lock().unwrap().len(),
        1,
        "the pod is stopped first"
    );
    let d = mutation(r.fx.drain_audit().await, "dbt_project:delete").expect("audited");
    assert_eq!(d["volumes_removed"], 2);
    assert_eq!(d["volumes_failed"], 0);
}

#[tokio::test]
async fn a_failed_cleanup_does_not_block_the_delete_and_is_audited() {
    let r = rig().await;
    let ws = r.fx.ws.0;
    *r.launcher.volumes.lock().unwrap() = vec![(ws, r.project)];
    r.launcher.volume_delete_fails.store(true, O::SeqCst);
    r.fx.drain_audit().await;

    assert_eq!(delete_project(&r).await, StatusCode::NO_CONTENT);

    let d = mutation(r.fx.drain_audit().await, "dbt_project:delete").expect("audited");
    assert_eq!(d["volumes_removed"], 0);
    assert_eq!(d["volumes_failed"], 1);
    assert_eq!(
        r.launcher.volumes.lock().unwrap().len(),
        1,
        "left for the reaper"
    );

    // Storage is back: the reaper removes what the delete could not.
    r.launcher.volume_delete_fails.store(false, O::SeqCst);
    let mgr = r.fx.studio.clone().unwrap();
    assert_eq!(mgr.reap_orphan_volumes().await.unwrap(), 1);
    assert!(r.launcher.volumes.lock().unwrap().is_empty());
    let d = mutation(r.fx.drain_audit().await, "dbt_project:volumes_reaped").expect("audited");
    assert_eq!(d["volumes_removed"], 1);
    assert_eq!(d["actor"], "system");
}

#[tokio::test]
async fn the_reaper_keeps_working_copies_of_projects_that_exist() {
    let r = rig().await;
    let ws = r.fx.ws.0;
    let gone = Uuid::new_v4();
    *r.launcher.volumes.lock().unwrap() = vec![(ws, r.project), (ws, gone)];
    let mgr = r.fx.studio.clone().unwrap();

    assert_eq!(mgr.reap_orphan_volumes().await.unwrap(), 1);

    assert_eq!(*r.launcher.volumes.lock().unwrap(), vec![(ws, r.project)]);
    assert_eq!(mgr.reap_orphan_volumes().await.unwrap(), 0, "idempotent");
}

#[tokio::test]
async fn a_refused_delete_of_a_mapped_project_stops_nothing() {
    let r = rig().await;
    r.start(&r.dev).await;
    r.settle(&r.dev).await;
    let environment: Uuid = sqlx::query_scalar(
        "INSERT INTO dbt.environments (project_id, name, deployment_type, target_catalog, \
         target_schema, dbt_version, run_as_principal) \
         VALUES ($1, 'ci', 'staging', 'c', 's', '1.10', 'svc') RETURNING id",
    )
    .bind(r.project)
    .fetch_one(&r.fx.db.pool)
    .await
    .unwrap();
    let instance: Uuid = sqlx::query_scalar(
        "INSERT INTO airflow.instances (name, namespace, workspace_id, workspace_name, tier, \
         max_task_pods) VALUES ('air', 'air', $1, 'w', 'non_production', 5) RETURNING id",
    )
    .bind(r.fx.ws.0)
    .fetch_one(&r.fx.db.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO airflow.environment_instances (environment_id, instance_id, project_id) \
         VALUES ($1, $2, $3)",
    )
    .bind(environment)
    .bind(instance)
    .bind(r.project)
    .execute(&r.fx.db.pool)
    .await
    .unwrap();

    assert_eq!(delete_project(&r).await, StatusCode::CONFLICT);

    assert!(
        r.launcher.stops.lock().unwrap().is_empty(),
        "no pod stopped"
    );
    assert!(r.launcher.volume_deletes.lock().unwrap().is_empty());
}
