//! Tenant isolation of the planning issue routes (slice A10, T2a-2): every route that has
//! landed is called with ids that exist only in another workspace and with unknown ids; the
//! status and body must be equal. Issue routes take a number and every workspace has a
//! number 1, so workspace B holds issues 4 to 30 that A does not have.

mod common;

use common::{sessions, Fixture, User};
use egret_auth::users::UserRepo;
use egret_core::{UserId, WorkspaceId};
use egret_workspace::members::MemberRepo;
use egret_workspace::workspaces::WorkspaceRepo;
use serde_json::{json, Value};
use uuid::Uuid;

struct Other {
    ws: Uuid,
    writer: User,
    issue_number: i32,
    label: Uuid,
    milestone: Uuid,
}

/// Workspace B in the same database, with its own writer, 30 issues, a label and a milestone.
async fn other_workspace(fx: &Fixture) -> Other {
    let owner = UserId(fx.owner.0);
    let slug = format!("iso{}", Uuid::new_v4().simple());
    let ws = WorkspaceRepo::new(fx.db.clone())
        .create(&slug, "Other", owner)
        .await
        .expect("other workspace")
        .id
        .0;
    let email = format!("iso-{}@egret.test", Uuid::new_v4().simple());
    let user_id = UserRepo::new(fx.db.clone())
        .insert_local(&email, "Other", "x")
        .await
        .expect("other user")
        .0;
    let token = sessions(&fx.db)
        .create(UserId(user_id), "test", "127.0.0.1")
        .await
        .expect("session")
        .token;
    MemberRepo::new(fx.db.clone())
        .add(
            WorkspaceId(ws),
            "user",
            user_id,
            "dbt_plan_writer",
            fx.owner,
        )
        .await
        .expect("other membership");
    let writer = User {
        token,
        id: user_id,
        email,
    };
    sqlx::query(
        "INSERT INTO dbt.plan_issues (workspace_id, number, title) \
         SELECT $1, g, 'B issue ' || g FROM generate_series(1, 30) g",
    )
    .bind(ws)
    .execute(&fx.db.pool)
    .await
    .expect("other issues");
    let label: Uuid = sqlx::query_scalar(
        "INSERT INTO dbt.plan_labels (workspace_id, name) VALUES ($1, 'other-label') RETURNING id",
    )
    .bind(ws)
    .fetch_one(&fx.db.pool)
    .await
    .unwrap();
    let milestone: Uuid = sqlx::query_scalar(
        "INSERT INTO dbt.plan_milestones (workspace_id, title) \
         VALUES ($1, 'other-milestone') RETURNING id",
    )
    .bind(ws)
    .fetch_one(&fx.db.pool)
    .await
    .unwrap();
    Other {
        ws,
        writer,
        issue_number: 4,
        label,
        milestone,
    }
}

async fn setup() -> Fixture {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    fx
}

#[tokio::test]
async fn other_workspace_equals_unknown() {
    let fx = setup().await;
    let writer = fx.member("dbt_plan_writer").await;
    let other = other_workspace(&fx).await;

    // Workspace A has only issues 1 to 3; B has 4 to 30. Sanity-check the setup.
    for n in 1..=3 {
        let (status, body) = fx
            .send_json(
                "POST",
                "/plan/issues",
                Some(&writer),
                true,
                &json!({"title": format!("A {n}")}).to_string(),
            )
            .await;
        assert_eq!(status, 201, "{body}");
    }
    let b_rows: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM dbt.plan_issues WHERE workspace_id = $1 AND deleted_at IS NULL",
    )
    .bind(other.ws)
    .fetch_one(&fx.db.pool)
    .await
    .unwrap();
    assert_eq!(b_rows, 30);

    // Every issue route called with a number only B has answers like an unknown number.
    // Several writers share the calls so the 60-writes-a-minute limit does not trip.
    let writers: Vec<User> = futures_util::future::join_all(
        (0..4).map(|_| async { fx.member("dbt_plan_writer").await }),
    )
    .await;
    let mut next = 0usize;
    let unknown_number = 999;
    for n in 4..=30 {
        for (method, body) in [
            ("GET", "{}"),
            ("PATCH", r#"{"status":"in_progress"}"#),
            ("DELETE", "{}"),
        ] {
            let caller = &writers[next % writers.len()];
            next += 1;
            let elsewhere = fx
                .send_json(
                    method,
                    &format!("/plan/issues/{n}"),
                    Some(caller),
                    true,
                    body,
                )
                .await;
            let unknown = fx
                .send_json(
                    method,
                    &format!("/plan/issues/{unknown_number}"),
                    Some(caller),
                    true,
                    body,
                )
                .await;
            assert_eq!(
                elsewhere, unknown,
                "{method} {n} differs from unknown {unknown_number}"
            );
            assert_eq!(elsewhere.0, 404, "{method} {n}: {}", elsewhere.1);
        }
    }

    // References in a create body: a parent number, label, milestone or person of B answers
    // like an unknown one.
    let body_with = |extra: &Value, title: bool| {
        let mut body = json!({});
        if title {
            body["title"] = json!("References");
        }
        body.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        body.to_string()
    };
    let cases: Vec<(&str, Value, Value)> = vec![
        (
            "parent",
            json!({"parent": other.issue_number}),
            json!({"parent": unknown_number}),
        ),
        (
            "label",
            json!({"labels": [other.label]}),
            json!({"labels": [Uuid::new_v4()]}),
        ),
        (
            "milestone",
            json!({"milestone": other.milestone}),
            json!({"milestone": Uuid::new_v4()}),
        ),
        (
            "assignee",
            json!({"assignees": [other.writer.id]}),
            json!({"assignees": [Uuid::new_v4()]}),
        ),
    ];
    for (what, elsewhere_ref, unknown_ref) in &cases {
        let caller = &writers[next % writers.len()];
        next += 1;
        let elsewhere = fx
            .send_json(
                "POST",
                "/plan/issues",
                Some(caller),
                true,
                &body_with(elsewhere_ref, true),
            )
            .await;
        let unknown = fx
            .send_json(
                "POST",
                "/plan/issues",
                Some(caller),
                true,
                &body_with(unknown_ref, true),
            )
            .await;
        assert_eq!(
            elsewhere, unknown,
            "{what}: another workspace must answer like unknown"
        );
        assert_eq!(elsewhere.0, 422, "{what}: {}", elsewhere.1);
    }

    // The same references in a PATCH body of an issue of A.
    for (what, elsewhere_ref, unknown_ref) in &cases {
        let caller = &writers[next % writers.len()];
        next += 1;
        let elsewhere = fx
            .send_json(
                "PATCH",
                "/plan/issues/1",
                Some(caller),
                true,
                &body_with(elsewhere_ref, false),
            )
            .await;
        let unknown = fx
            .send_json(
                "PATCH",
                "/plan/issues/1",
                Some(caller),
                true,
                &body_with(unknown_ref, false),
            )
            .await;
        assert_eq!(
            elsewhere, unknown,
            "PATCH {what}: another workspace must answer like unknown"
        );
        assert_eq!(elsewhere.0, 422, "PATCH {what}: {}", elsewhere.1);
    }

    // Nothing was created in A by those refused writes, and B is untouched.
    let a_rows: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM dbt.plan_issues WHERE workspace_id = $1 AND deleted_at IS NULL",
    )
    .bind(fx.ws.0)
    .fetch_one(&fx.db.pool)
    .await
    .unwrap();
    assert_eq!(a_rows, 3);
    let b_untouched: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM dbt.plan_issues WHERE workspace_id = $1 AND status = 'todo'",
    )
    .bind(other.ws)
    .fetch_one(&fx.db.pool)
    .await
    .unwrap();
    assert_eq!(b_untouched, 30, "workspace B was not changed");
}

/// The same check driven by the OpenAPI document: every planning operation that has landed is
/// called with ids of workspace B and with unknown ids.
#[tokio::test]
async fn every_live_operation_answers_another_workspace_like_unknown() {
    let fx = setup().await;
    let writer = fx.member("dbt_plan_writer").await;
    let other = other_workspace(&fx).await;
    for n in 1..=3 {
        fx.send_json(
            "POST",
            "/plan/issues",
            Some(&writer),
            true,
            &json!({"title": format!("A {n}")}).to_string(),
        )
        .await;
    }

    let doc = serde_json::to_value(egret_dbt::openapi()).unwrap();
    let prefix = "/api/ws/{workspace}/dbt";
    let unknown_number = 999;
    let mut checked = 0;
    for (path, item) in doc["paths"].as_object().unwrap() {
        let Some(rest) = path.strip_prefix(prefix) else {
            continue;
        };
        let is_create = rest == "/plan/issues";
        let is_item = rest == "/plan/issues/{n}";
        if !is_create && !is_item {
            continue;
        }
        for method in item.as_object().unwrap().keys() {
            let method = method.to_uppercase();
            let live = (is_create && method == "POST")
                || (is_item && matches!(method.as_str(), "GET" | "PATCH" | "DELETE"));
            if !live {
                continue;
            }
            let with = |number: i32, uid: Uuid| {
                let rest = rest.replace("{n}", &number.to_string());
                let body = if method == "POST" {
                    json!({
                        "title": "Refs",
                        "parent": number,
                        "labels": [uid],
                        "milestone": uid,
                        "assignees": [other.writer.id],
                    })
                    .to_string()
                } else if method == "PATCH" {
                    json!({"status": "in_progress"}).to_string()
                } else {
                    "{}".to_string()
                };
                (rest, body)
            };
            let (rest_b, body_b) = with(other.issue_number, other.label);
            let (rest_u, body_u) = with(unknown_number, Uuid::new_v4());
            let b = fx
                .send_json(&method, &rest_b, Some(&writer), true, &body_b)
                .await;
            let u = fx
                .send_json(&method, &rest_u, Some(&writer), true, &body_u)
                .await;
            assert_eq!(b, u, "{method} {rest}: workspace B differs from unknown");
            checked += 1;
        }
    }
    assert_eq!(checked, 4, "create, get, patch and delete are live");
}
