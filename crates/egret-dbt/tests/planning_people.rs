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

/// A user row with one workspace grant role (no session, for search targets).
async fn person_row(fx: &Fixture, name: &str, email: &str, role: Option<&str>) -> Uuid {
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO users (provider, email, name) VALUES ('local', $1, $2) RETURNING id",
    )
    .bind(email)
    .bind(name)
    .fetch_one(&fx.db.pool)
    .await
    .expect("user row");
    if let Some(role) = role {
        grant(fx, id, role).await;
    }
    id
}

async fn grant(fx: &Fixture, user: Uuid, role: &str) {
    sqlx::query(
        "INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type, scope_id) \
         SELECT 'user', $1, r.id, 'workspace', $2 FROM roles r \
         WHERE r.scope = 'workspace' AND r.name = $3",
    )
    .bind(user)
    .bind(fx.ws.0)
    .bind(role)
    .execute(&fx.db.pool)
    .await
    .expect("grant");
}

async fn search_people(
    fx: &Fixture,
    who: &common::User,
    q: &str,
) -> (axum::http::StatusCode, Value) {
    let encoded: String = url::form_urlencoded::byte_serialize(q.as_bytes()).collect();
    fx.send("GET", &format!("/plan/people?q={encoded}"), Some(who), true)
        .await
}

fn ids_of(body: &Value) -> Vec<String> {
    body["people"]
        .as_array()
        .expect("people list")
        .iter()
        .map(|p| p["id"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn people_search_only_plan_readers_and_hints() {
    let fx = setup().await;
    let caller = fx.member("dbt_plan_writer").await;
    let reader_caller = fx.member("dbt_plan_reader").await;

    // Eligible people: two sharing a name, one named through a group, and one named through
    // a group only (no direct grant).
    let a1 = person_row(&fx, "Minh", "a1@egret.test", Some("dbt_plan_reader")).await;
    let a2 = person_row(&fx, "Minh", "a2@egret.test", Some("dbt_plan_reader")).await;
    let lan = person_row(&fx, "Lan", "lan@egret.test", Some("dbt_plan_reader")).await;
    // A member through a group.
    let grouped = person_row(&fx, "Grouped", "grp@egret.test", None).await;
    let group: Uuid = sqlx::query_scalar("INSERT INTO groups (name) VALUES ($1) RETURNING id")
        .bind(format!("plan-{}", Uuid::new_v4().simple()))
        .fetch_one(&fx.db.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO user_groups (user_id, group_id) VALUES ($1, $2)")
        .bind(grouped)
        .bind(group)
        .execute(&fx.db.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type, scope_id) \
         SELECT 'group', $1, r.id, 'workspace', $2 FROM roles r \
         WHERE r.scope = 'workspace' AND r.name = 'dbt_plan_reader'",
    )
    .bind(group)
    .bind(fx.ws.0)
    .execute(&fx.db.pool)
    .await
    .unwrap();

    // Refused: dbt:read only; dbt:plan:read without dbt:read; disabled; service account;
    // blank name; email-like name; another workspace.
    let read_only = person_row(
        &fx,
        "Excluded ReadOnly",
        "ro@egret.test",
        Some("dbt_d_none"),
    )
    .await;
    let plan_only = person_row(&fx, "Excluded PlanOnly", "po@egret.test", None).await;
    let plan_role: Uuid = sqlx::query_scalar(
        "INSERT INTO roles (scope, name, description) \
         VALUES ('workspace', $1, 'test') RETURNING id",
    )
    .bind(format!("plan-only-{}", Uuid::new_v4().simple()))
    .fetch_one(&fx.db.pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO role_permissions (role_id, permission) VALUES ($1, 'dbt:plan:read')")
        .bind(plan_role)
        .execute(&fx.db.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type, scope_id) \
         VALUES ('user', $1, $2, 'workspace', $3)",
    )
    .bind(plan_only)
    .bind(plan_role)
    .bind(fx.ws.0)
    .execute(&fx.db.pool)
    .await
    .unwrap();
    let disabled = person_row(
        &fx,
        "Excluded Disabled",
        "dis@egret.test",
        Some("dbt_plan_reader"),
    )
    .await;
    sqlx::query("UPDATE users SET status = 'disabled' WHERE id = $1")
        .bind(disabled)
        .execute(&fx.db.pool)
        .await
        .unwrap();
    let service = person_row(
        &fx,
        "Excluded Service",
        "svc@egret.test",
        Some("dbt_plan_reader"),
    )
    .await;
    sqlx::query(
        "INSERT INTO service_accounts (user_id, scope, workspace_id, name) \
         VALUES ($1, 'workspace', $2, $3)",
    )
    .bind(service)
    .bind(fx.ws.0)
    .bind(format!("sa-{}", Uuid::new_v4().simple()))
    .execute(&fx.db.pool)
    .await
    .unwrap();
    let blank = person_row(&fx, "   ", "blank@egret.test", Some("dbt_plan_reader")).await;
    let email_named = person_row(
        &fx,
        "hidden@egret.test",
        "secret2@egret.test",
        Some("dbt_plan_reader"),
    )
    .await;
    let real_person = person_row(
        &fx,
        "Real Person",
        "hidden-email@egret.test",
        Some("dbt_plan_reader"),
    )
    .await;
    let other = setup().await;
    let elsewhere = person_row(&other, "Minh", "other@egret.test", Some("dbt_plan_reader")).await;
    let only_b = person_row(&other, "OnlyB", "onlyb@egret.test", Some("dbt_plan_reader")).await;

    // A reader (not a writer) may search; a shared name gets distinct hints that never carry
    // the email or a part of it.
    let (status, body) = search_people(&fx, &reader_caller, "Minh").await;
    assert_eq!(status, 200, "{body}");
    let ids = ids_of(&body);
    assert_eq!(ids.len(), 2, "{body}");
    assert!(ids.contains(&a1.to_string()) && ids.contains(&a2.to_string()));
    assert!(!ids.contains(&elsewhere.to_string()));
    let mut hints = Vec::new();
    for person in body["people"].as_array().unwrap() {
        let hint = person["hint"].as_str().expect("a shared name has a hint");
        assert!(!hint.contains('@'), "hint has no email: {hint}");
        assert!(
            !hint.contains("a1@egret.test") && !hint.contains("a2@egret.test"),
            "hint is not the email: {hint}"
        );
        hints.push(hint.to_string());
    }
    hints.sort();
    hints.dedup();
    assert_eq!(hints.len(), 2, "hints tell equal names apart");

    // A unique name has no hint.
    let (status, body) = search_people(&fx, &caller, "Lan").await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(ids_of(&body), vec![lan.to_string()]);
    assert_eq!(body["people"][0]["hint"], Value::Null);
    assert_eq!(body["people"][0]["display_name"], "Lan");

    // A member through a group is found.
    let (status, body) = search_people(&fx, &caller, "Grouped").await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(ids_of(&body), vec![grouped.to_string()]);

    // Refused people never appear, whatever their name.
    for q in ["Excluded", "ReadOnly", "PlanOnly", "Disabled", "Service"] {
        let (status, body) = search_people(&fx, &caller, q).await;
        assert_eq!(status, 200, "{q}: {body}");
        assert!(ids_of(&body).is_empty(), "{q} must find nobody: {body}");
    }
    let _ = (read_only, plan_only);

    // Blank and email-like names show as "Unnamed user", with hints that tell them apart.
    let (status, body) = search_people(&fx, &caller, "Unnamed").await;
    assert_eq!(status, 200, "{body}");
    let people = body["people"].as_array().unwrap();
    assert_eq!(people.len(), 2, "{body}");
    let found: Vec<String> = ids_of(&body);
    assert!(found.contains(&blank.to_string()) && found.contains(&email_named.to_string()));
    for p in people {
        assert_eq!(p["display_name"], "Unnamed user");
        let hint = p["hint"].as_str().expect("two unnamed users have hints");
        assert!(!hint.contains('@'));
    }

    // Searching never finds a person by their email or by part of it (the name is not the email).
    for q in [
        "hidden-email@egret.test",
        "hidden-email",
        "hidden-email@",
        "a1@egret.test",
        "secret2",
    ] {
        let (status, body) = search_people(&fx, &caller, q).await;
        assert_eq!(status, 200, "{q}: {body}");
        assert!(
            ids_of(&body).is_empty(),
            "email search {q} must find nobody: {body}"
        );
    }
    // The person is still found by their name.
    let (status, body) = search_people(&fx, &caller, "Real Person").await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(ids_of(&body), vec![real_person.to_string()]);

    // People of another workspace are never found.
    let (status, body) = search_people(&fx, &caller, "OnlyB").await;
    assert_eq!(status, 200, "{body}");
    assert!(
        ids_of(&body).is_empty(),
        "another workspace's person must not be found: {body}"
    );
    let _ = only_b;

    // At most 10 people, even when 12 match; equal names among them get hints.
    for i in 0..12 {
        person_row(
            &fx,
            "Many",
            &format!("many-{i}-{}@egret.test", Uuid::new_v4().simple()),
            Some("dbt_plan_reader"),
        )
        .await;
    }
    let (status, body) = search_people(&fx, &caller, "Many").await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(ids_of(&body).len(), 10, "at most 10 people");
    for p in body["people"].as_array().unwrap() {
        assert_eq!(p["display_name"], "Many");
        assert!(p["hint"].is_string(), "equal names get a hint");
    }

    // q over 100 characters is 400.
    let (status, body) = search_people(&fx, &caller, &"x".repeat(101)).await;
    assert_eq!(status, 400, "{body}");
    assert_eq!(body["code"], "invalid_input");
}

#[tokio::test]
async fn nul_in_a_people_search_is_refused_not_a_server_error() {
    let fx = setup().await;
    let caller = fx.member("dbt_plan_writer").await;
    for q in ["\0", "Minh\0", "\0x"] {
        let (status, body) = search_people(&fx, &caller, q).await;
        assert_eq!(status, 400, "{q:?}: {body}");
        assert_eq!(body["code"], "invalid_input", "{q:?}: {body}");
    }
}

#[tokio::test]
async fn people_offered_follow_the_same_rule_as_people_accepted() {
    let fx = setup().await;
    let writer = fx.member("dbt_plan_writer").await;

    // A person with both the allow and a deny of the same role is refused as an assignee and
    // must not be offered in the picker either.
    let denied = person_row(
        &fx,
        "Denied Person",
        "denied@egret.test",
        Some("dbt_plan_reader"),
    )
    .await;
    sqlx::query(
        "INSERT INTO access_grants \
           (principal_type, principal_id, role_id, scope_type, scope_id, effect) \
         SELECT 'user', $1, r.id, 'workspace', $2, 'deny' FROM roles r \
         WHERE r.scope = 'workspace' AND r.name = 'dbt_plan_reader'",
    )
    .bind(denied)
    .bind(fx.ws.0)
    .execute(&fx.db.pool)
    .await
    .expect("deny grant");
    let (status, body) = create_with_assignee(&fx, &writer, denied).await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(body["code"], "plan_person_not_allowed", "{body}");
    let (status, body) = search_people(&fx, &writer, "Denied Person").await;
    assert_eq!(status, 200, "{body}");
    assert!(
        ids_of(&body).is_empty(),
        "a denied person must not be offered: {body}"
    );

    // A platform admin may read plans through the seeded platform role (not a workspace
    // permission row): accepted as an assignee and must be offered too.
    let privileged = person_row(&fx, "Other Way Person", "otherway@egret.test", None).await;
    sqlx::query(
        "INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type, scope_id) \
         SELECT 'user', $1, id, 'platform', NULL FROM roles \
         WHERE scope = 'platform' AND name = 'platform_admin'",
    )
    .bind(privileged)
    .execute(&fx.db.pool)
    .await
    .unwrap();
    let (status, body) = create_with_assignee(&fx, &writer, privileged).await;
    assert_eq!(status, 201, "{body}");
    let (status, body) = search_people(&fx, &writer, "Other Way Person").await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(ids_of(&body), vec![privileged.to_string()], "{body}");
}

#[tokio::test]
async fn a_person_after_a_thousand_matching_candidates_is_still_found() {
    let fx = setup().await;
    let caller = fx.member("dbt_plan_writer").await;
    let tag = Uuid::new_v4().simple().to_string();
    sqlx::query(
        "INSERT INTO users (provider, email, name) \
         SELECT 'local', $1::text || '-' || g::text || '@egret.test', \
                'Maaa' || lpad(g::text, 4, '0') \
           FROM generate_series(1, 1000) g",
    )
    .bind(&tag)
    .execute(&fx.db.pool)
    .await
    .expect("ineligible candidates");
    sqlx::query(
        "INSERT INTO access_grants (principal_type, principal_id, role_id, scope_type, scope_id) \
         SELECT 'user', u.id, r.id, 'workspace', $2 FROM users u \
           JOIN roles r ON r.scope = 'workspace' AND r.name = 'dbt_d_none' \
          WHERE u.email LIKE $1::text || '-%'",
    )
    .bind(&tag)
    .bind(fx.ws.0)
    .execute(&fx.db.pool)
    .await
    .expect("candidate grants");
    let target = person_row(
        &fx,
        "Maaa9999",
        &format!("target-{tag}@egret.test"),
        Some("dbt_plan_reader"),
    )
    .await;

    let (status, body) = search_people(&fx, &caller, "Maaa").await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        ids_of(&body),
        vec![target.to_string()],
        "the person after a thousand ineligible candidates is found: {body}"
    );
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
