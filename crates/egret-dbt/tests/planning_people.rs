//! People of the planning screens (slice A10, T2a-2): display names and who may be an
//! assignee — an active person of the workspace who may read plans, directly or through a
//! group. Service accounts, disabled users and people of another workspace are refused with
//! the same answer as an unknown id.

mod common;

use common::Fixture;
use egret_core::{UserId, WorkspaceId};
use egret_dbt::planning::people::display_name;
use egret_workspace::members::MemberRepo;
use serde_json::{json, Value};
use uuid::Uuid;

#[test]
fn display_names() {
    assert_eq!(display_name("Minh"), "Minh");
    assert_eq!(display_name("  Lan  "), "Lan");
    assert_eq!(display_name("Tính doanh thu"), "Tính doanh thu");
    for unnamed in ["", "   ", "minh@egret.test", "  a@b.c"] {
        assert_eq!(display_name(unnamed), "Unnamed user", "{unnamed:?}");
    }
}

async fn setup() -> Fixture {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    fx
}

async fn create_with_assignee(
    fx: &Fixture,
    who: &common::User,
    assignee: Uuid,
) -> (axum::http::StatusCode, Value) {
    fx.send_json(
        "POST",
        "/plan/issues",
        Some(who),
        true,
        &json!({"title": "Assigned", "assignees": [assignee]}).to_string(),
    )
    .await
}

#[tokio::test]
async fn only_people_who_may_read_plans_can_be_assigned() {
    let fx = setup().await;
    let writer = fx.member("dbt_plan_writer").await;

    // A direct plan reader and a writer are accepted.
    let reader = fx.member("dbt_plan_reader").await;
    let (status, body) = create_with_assignee(&fx, &writer, reader.id).await;
    assert_eq!(status, 201, "{body}");
    assert_eq!(body["assignees"].as_array().unwrap().len(), 1);
    assert_eq!(body["assignees"][0]["id"], reader.id.to_string());

    // A member through a group is accepted.
    let grouped = fx.member("dbt_plan_reader").await;
    sqlx::query(
        "DELETE FROM access_grants WHERE principal_type = 'user' AND principal_id = $1 \
           AND scope_type = 'workspace' AND scope_id = $2",
    )
    .bind(grouped.id)
    .bind(fx.ws.0)
    .execute(&fx.db.pool)
    .await
    .unwrap();
    let group: Uuid = sqlx::query_scalar("INSERT INTO groups (name) VALUES ($1) RETURNING id")
        .bind(format!("plan-{}", Uuid::new_v4().simple()))
        .fetch_one(&fx.db.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO user_groups (user_id, group_id) VALUES ($1, $2)")
        .bind(grouped.id)
        .bind(group)
        .execute(&fx.db.pool)
        .await
        .unwrap();
    MemberRepo::new(fx.db.clone())
        .add(fx.ws, "group", group, "dbt_plan_writer", fx.owner)
        .await
        .expect("group grant");
    let (status, body) = create_with_assignee(&fx, &writer, grouped.id).await;
    assert_eq!(status, 201, "group member: {body}");

    // Someone holding dbt:plan:read but not dbt:read cannot read plans.
    let plan_only = fx.member("dbt_plan_reader").await;
    let role_id: Uuid = sqlx::query_scalar(
        "INSERT INTO roles (scope, name, description) \
         VALUES ('workspace', $1, 'test') RETURNING id",
    )
    .bind(format!("plan-only-{}", Uuid::new_v4().simple()))
    .fetch_one(&fx.db.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO role_permissions (role_id, permission) VALUES ($1, 'dbt:plan:read')")
        .bind(role_id)
        .execute(&fx.db.pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE access_grants SET role_id = $1 \
         WHERE principal_type = 'user' AND principal_id = $2 \
           AND scope_type = 'workspace' AND scope_id = $3",
    )
    .bind(role_id)
    .bind(plan_only.id)
    .bind(fx.ws.0)
    .execute(&fx.db.pool)
    .await
    .unwrap();

    // Refused: dbt:read without plan read, disabled, service account, unknown, another workspace.
    let read_only = fx.member("dbt_d_none").await;
    let disabled = fx.member("dbt_plan_reader").await;
    sqlx::query("UPDATE users SET status = 'disabled' WHERE id = $1")
        .bind(disabled.id)
        .execute(&fx.db.pool)
        .await
        .unwrap();
    let service = fx.member("dbt_plan_reader").await;
    sqlx::query(
        "INSERT INTO service_accounts (user_id, scope, workspace_id, name) \
         VALUES ($1, 'workspace', $2, $3)",
    )
    .bind(service.id)
    .bind(fx.ws.0)
    .bind(format!("sa-{}", Uuid::new_v4().simple()))
    .execute(&fx.db.pool)
    .await
    .unwrap();
    let other = setup().await;
    let elsewhere = other.member("dbt_plan_writer").await;
    let unknown = Uuid::new_v4();

    let mut refused: Vec<(&str, axum::http::StatusCode, Value)> = Vec::new();
    let cases: Vec<(&str, Uuid)> = vec![
        ("read only", read_only.id),
        ("plan read without dbt:read", plan_only.id),
        ("disabled", disabled.id),
        ("service account", service.id),
        ("elsewhere", elsewhere.id),
        ("unknown", unknown),
    ];
    for (what, id) in cases {
        let (status, body) = create_with_assignee(&fx, &writer, id).await;
        assert_eq!(status, 422, "{what}: {body}");
        assert_eq!(body["code"], "plan_person_not_allowed", "{what}: {body}");
        refused.push((what, status, body));
    }
    let (_, first_status, first_body) = &refused[0];
    for (what, status, body) in &refused {
        assert_eq!(
            (status, body),
            (first_status, first_body),
            "{what}: unknown and elsewhere give the same answer"
        );
    }
}

#[tokio::test]
async fn a_refused_assignee_changes_nothing() {
    let fx = setup().await;
    let writer = fx.member("dbt_plan_writer").await;
    let (_, issue) = fx
        .send_json(
            "POST",
            "/plan/issues",
            Some(&writer),
            true,
            r#"{"title":"Plain"}"#,
        )
        .await;
    let n = issue["number"].as_i64().unwrap() as i32;
    let base = fx.member("dbt_plan_reader").await;
    fx.send_json(
        "PATCH",
        &format!("/plan/issues/{n}"),
        Some(&writer),
        true,
        &json!({"assignees": [base.id]}).to_string(),
    )
    .await;

    let unknown = Uuid::new_v4();
    let (status, body) = fx
        .send_json(
            "PATCH",
            &format!("/plan/issues/{n}"),
            Some(&writer),
            true,
            &json!({"assignees": [base.id, unknown]}).to_string(),
        )
        .await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(body["code"], "plan_person_not_allowed");

    let (_, now) = fx
        .send("GET", &format!("/plan/issues/{n}"), Some(&writer), true)
        .await;
    assert_eq!(
        now["assignees"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["id"].as_str().unwrap().to_string())
            .collect::<Vec<_>>(),
        vec![base.id.to_string()],
        "the refused write left the assignees unchanged"
    );
    let _ = (UserId(writer.id), WorkspaceId(fx.ws.0));
}
