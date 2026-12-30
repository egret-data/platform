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
    comment: Uuid,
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
    let comment: Uuid = sqlx::query_scalar(
        "INSERT INTO dbt.plan_timeline (issue_id, workspace_id, kind, actor, body_md) \
         SELECT id, $1, 'comment', $2, 'a comment of workspace B' \
         FROM dbt.plan_issues WHERE workspace_id = $1 AND number = 4 \
         RETURNING id",
    )
    .bind(ws)
    .bind(writer.id)
    .fetch_one(&fx.db.pool)
    .await
    .expect("other workspace comment");
    Other {
        ws,
        writer,
        issue_number: 4,
        label,
        milestone,
        comment,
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

/// A comment or timeline on an issue of another workspace, of a deleted issue, or of an
/// unknown number: one and the same answer. Comment ids are global, so their lookups carry
/// workspace_id too.
#[tokio::test]
async fn comments_and_timeline_answer_other_workspace_and_deleted_alike() {
    let fx = setup().await;
    let writer = fx.member("dbt_plan_writer").await;
    let other = other_workspace(&fx).await;

    // Workspace A has issue 1 (deleted below) and a live issue 2.
    let (_, issue1) = fx
        .send_json(
            "POST",
            "/plan/issues",
            Some(&writer),
            true,
            r#"{"title":"Deleted issue"}"#,
        )
        .await;
    let n1 = issue1["number"].as_i64().unwrap() as i32;
    let (_, issue2) = fx
        .send_json(
            "POST",
            "/plan/issues",
            Some(&writer),
            true,
            r#"{"title":"Live issue"}"#,
        )
        .await;
    let n2 = issue2["number"].as_i64().unwrap() as i32;
    let (status, comment) = fx
        .send_json(
            "POST",
            &format!("/plan/issues/{n2}/comments"),
            Some(&writer),
            true,
            r#"{"body_md":"comment in A"}"#,
        )
        .await;
    assert_eq!(status, 201, "{comment}");
    let a_comment = comment["id"].as_str().unwrap().to_string();
    let (status, _) = fx
        .send("DELETE", &format!("/plan/issues/{n1}"), Some(&writer), true)
        .await;
    assert_eq!(status, 204);

    let unknown = 999;
    // Timeline and comment create: B's number 4, the deleted number and an unknown number.
    for (method, suffix, body) in [
        ("GET", "/timeline", "{}"),
        ("POST", "/comments", r#"{"body_md":"hello"}"#),
    ] {
        let call = |n: i32| {
            let rest = format!("/plan/issues/{n}{suffix}");
            let fx = &fx;
            let writer = &writer;
            let body = body.to_string();
            async move { fx.send_json(method, &rest, Some(writer), true, &body).await }
        };
        let b = call(other.issue_number).await;
        let deleted = call(n1).await;
        let unknown_answer = call(unknown).await;
        assert_eq!(
            b, unknown_answer,
            "{method} {suffix}: B differs from unknown"
        );
        assert_eq!(
            deleted, unknown_answer,
            "{method} {suffix}: deleted issue differs from unknown"
        );
        assert_eq!(b.0, 404, "{method} {suffix}: {}", b.1);
    }

    // Comment edit and delete: B's comment id, a comment of a deleted issue, and a random id.
    let deleted_comment: Uuid = sqlx::query_scalar(
        "INSERT INTO dbt.plan_timeline (issue_id, workspace_id, kind, actor, body_md) \
         SELECT id, $1, 'comment', $2, 'on deleted' FROM dbt.plan_issues \
         WHERE workspace_id = $1 AND number = $3 RETURNING id",
    )
    .bind(fx.ws.0)
    .bind(writer.id)
    .bind(n1)
    .fetch_one(&fx.db.pool)
    .await
    .unwrap();
    for (method, body) in [("PATCH", r#"{"body_md":"edited"}"#), ("DELETE", "{}")] {
        let call = |id: Uuid| {
            let rest = format!("/plan/comments/{id}");
            let fx = &fx;
            let writer = &writer;
            let body = body.to_string();
            async move { fx.send_json(method, &rest, Some(writer), true, &body).await }
        };
        let b = call(other.comment).await;
        let deleted = call(deleted_comment).await;
        let unknown_answer = call(Uuid::new_v4()).await;
        assert_eq!(
            b, unknown_answer,
            "{method}: B's comment differs from unknown"
        );
        assert_eq!(
            deleted, unknown_answer,
            "{method}: a comment of a deleted issue differs from unknown"
        );
        assert_eq!(b.0, 404, "{method}: {}", b.1);
    }

    // A's own comment still works.
    let (status, body) = fx
        .send_json(
            "PATCH",
            &format!("/plan/comments/{a_comment}"),
            Some(&writer),
            true,
            r#"{"body_md":"mine"}"#,
        )
        .await;
    assert_eq!(status, 200, "{body}");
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
        let known = rest == "/plan/issues"
            || rest == "/plan/issues/{n}"
            || rest == "/plan/issues/{n}/timeline"
            || rest == "/plan/issues/{n}/comments"
            || rest == "/plan/comments/{comment}"
            || rest == "/plan/people";
        if !known {
            continue;
        }
        for method in item.as_object().unwrap().keys() {
            let method = method.to_uppercase();
            let live = (rest == "/plan/issues" && method == "POST")
                || (rest == "/plan/issues/{n}"
                    && matches!(method.as_str(), "GET" | "PATCH" | "DELETE"))
                || (rest == "/plan/issues/{n}/timeline" && method == "GET")
                || (rest == "/plan/issues/{n}/comments" && method == "POST")
                || (rest == "/plan/comments/{comment}"
                    && matches!(method.as_str(), "PATCH" | "DELETE"))
                || (rest == "/plan/people" && method == "GET");
            if !live {
                continue;
            }
            let with = |number: i32, uid: Uuid| {
                let rest = rest
                    .replace("{n}", &number.to_string())
                    .replace("{comment}", &uid.to_string());
                let body = if method == "POST" && rest.ends_with("/comments") {
                    json!({"body_md": "hi"}).to_string()
                } else if method == "POST" && rest == "/plan/issues" {
                    json!({
                        "title": "Refs",
                        "parent": number,
                        "labels": [uid],
                        "milestone": uid,
                        "assignees": [other.writer.id],
                    })
                    .to_string()
                } else if method == "PATCH" && rest.starts_with("/plan/issues/") {
                    json!({"status": "in_progress"}).to_string()
                } else if method == "PATCH" {
                    json!({"body_md": "edited"}).to_string()
                } else {
                    "{}".to_string()
                };
                (rest, body)
            };
            if rest == "/plan/people" {
                let (status, body) = fx
                    .send("GET", "/plan/people?q=Minh", Some(&writer), true)
                    .await;
                assert_eq!(status, 200, "people: {body}");
                checked += 1;
                continue;
            }
            let (rest_b, body_b) = with(other.issue_number, other.comment);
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
    assert_eq!(
        checked, 9,
        "create, get, patch, delete, timeline, comments, comment edit/delete and people are live"
    );
}
