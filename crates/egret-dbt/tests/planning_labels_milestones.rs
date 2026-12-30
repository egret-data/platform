//! Labels and milestones of the planning API (slice A10, T2c): spec 9.1 operations 12 to 19,
//! the shapes of 9.2 and the errors of 9.4, plus the lock order, the 200 limits, the name rules
//! and the `can_link` flag that needs a GitHub connection.

mod common;

use axum::http::StatusCode;
use common::{Fixture, User};
use egret_metastore::Db;
use serde_json::{json, Value};
use uuid::Uuid;

async fn setup() -> Fixture {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    fx
}

// ── HTTP helpers ─────────────────────────────────────────────────────────────

async fn list_labels(fx: &Fixture, who: &User) -> (StatusCode, Value) {
    fx.send("GET", "/plan/labels", Some(who), true).await
}

async fn create_label(fx: &Fixture, who: &User, body: Value) -> (StatusCode, Value) {
    fx.send_json("POST", "/plan/labels", Some(who), true, &body.to_string())
        .await
}

async fn patch_label(fx: &Fixture, who: &User, id: Uuid, body: Value) -> (StatusCode, Value) {
    fx.send_json(
        "PATCH",
        &format!("/plan/labels/{id}"),
        Some(who),
        true,
        &body.to_string(),
    )
    .await
}

async fn delete_label(fx: &Fixture, who: &User, id: Uuid) -> (StatusCode, Value) {
    fx.send("DELETE", &format!("/plan/labels/{id}"), Some(who), true)
        .await
}

async fn list_milestones(fx: &Fixture, who: &User, state: Option<&str>) -> (StatusCode, Value) {
    let path = match state {
        Some(s) => format!("/plan/milestones?state={s}"),
        None => "/plan/milestones".to_string(),
    };
    fx.send("GET", &path, Some(who), true).await
}

async fn create_milestone(fx: &Fixture, who: &User, body: Value) -> (StatusCode, Value) {
    fx.send_json(
        "POST",
        "/plan/milestones",
        Some(who),
        true,
        &body.to_string(),
    )
    .await
}

async fn patch_milestone(fx: &Fixture, who: &User, id: Uuid, body: Value) -> (StatusCode, Value) {
    fx.send_json(
        "PATCH",
        &format!("/plan/milestones/{id}"),
        Some(who),
        true,
        &body.to_string(),
    )
    .await
}

async fn delete_milestone(fx: &Fixture, who: &User, id: Uuid) -> (StatusCode, Value) {
    fx.send("DELETE", &format!("/plan/milestones/{id}"), Some(who), true)
        .await
}

async fn create_issue(fx: &Fixture, who: &User, body: Value) -> (StatusCode, Value) {
    fx.send_json("POST", "/plan/issues", Some(who), true, &body.to_string())
        .await
}

async fn patch_issue(fx: &Fixture, who: &User, n: i32, body: Value) -> (StatusCode, Value) {
    fx.send_json(
        "PATCH",
        &format!("/plan/issues/{n}"),
        Some(who),
        true,
        &body.to_string(),
    )
    .await
}

async fn get_issue(fx: &Fixture, who: &User, n: i32) -> (StatusCode, Value) {
    fx.send("GET", &format!("/plan/issues/{n}"), Some(who), true)
        .await
}

async fn issue_id(fx: &Fixture, number: i32) -> Uuid {
    sqlx::query_scalar("SELECT id FROM dbt.plan_issues WHERE workspace_id = $1 AND number = $2")
        .bind(fx.ws.0)
        .bind(number)
        .fetch_one(&fx.db.pool)
        .await
        .expect("issue id")
}

async fn events(fx: &Fixture, issue_id: Uuid) -> Vec<(String, Value)> {
    sqlx::query_as(
        "SELECT event, data FROM dbt.plan_timeline \
         WHERE workspace_id = $1 AND issue_id = $2 AND kind = 'event' \
         ORDER BY created_at, id",
    )
    .bind(fx.ws.0)
    .bind(issue_id)
    .fetch_all(&fx.db.pool)
    .await
    .expect("issue events")
}

fn id_of(body: &Value) -> Uuid {
    Uuid::parse_str(
        body["id"]
            .as_str()
            .unwrap_or_else(|| panic!("no id: {body}")),
    )
    .unwrap()
}

// ── Lock and concurrency helpers ─────────────────────────────────────────────

/// Holds the workspace's `plan_workspaces` row in its own transaction, so every writer that
/// starts now blocks at `lock_tree`.
async fn hold_tree_lock(db: &Db, ws: Uuid) -> sqlx::Transaction<'_, sqlx::Postgres> {
    let mut tx = db.pool.begin().await.unwrap();
    sqlx::query(
        "INSERT INTO dbt.plan_workspaces (workspace_id) VALUES ($1) \
         ON CONFLICT (workspace_id) DO NOTHING",
    )
    .bind(ws)
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query("SELECT workspace_id FROM dbt.plan_workspaces WHERE workspace_id = $1 FOR UPDATE")
        .bind(ws)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx
}

/// Waits until `n` other backends of this database wait on a lock while their current query
/// names `plan_workspaces`.
async fn wait_for_waiters(db: &Db, n: i64) {
    for _ in 0..600 {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(DISTINCT b.pid) FROM pg_locks b \
               JOIN pg_stat_activity a ON a.pid = b.pid \
              WHERE NOT b.granted \
                AND a.datname = current_database() \
                AND b.pid <> pg_backend_pid() \
                AND b.locktype IN ('transactionid', 'tuple') \
                AND a.query ILIKE '%plan_workspaces%'",
        )
        .fetch_one(&db.pool)
        .await
        .unwrap();
        if waiting >= n {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("timed out waiting for {n} writer(s) blocked on plan_workspaces");
}

/// Waits until one other backend of this database waits on a lock while its current query
/// names the label tables.
async fn wait_for_label_waiter(db: &Db) {
    for _ in 0..600 {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(DISTINCT b.pid) FROM pg_locks b \
               JOIN pg_stat_activity a ON a.pid = b.pid \
              WHERE NOT b.granted \
                AND a.datname = current_database() \
                AND b.pid <> pg_backend_pid() \
                AND b.locktype IN ('transactionid', 'tuple') \
                AND (a.query ILIKE '%dbt.plan_labels%' \
                     OR a.query ILIKE '%plan_issue_labels%')",
        )
        .fetch_one(&db.pool)
        .await
        .unwrap();
        if waiting >= 1 {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("timed out waiting for a writer blocked on the label row");
}

fn spawn_post(
    router: axum::Router,
    slug: String,
    token: String,
    path: &'static str,
    body: Value,
) -> tokio::task::JoinHandle<(StatusCode, Value)> {
    tokio::spawn(async move {
        let req = axum::http::Request::builder()
            .method("POST")
            .uri(format!("/api/ws/{slug}/dbt{path}"))
            .header("Cookie", format!("egret_session={token}; egret_csrf=c1"))
            .header("x-egret-csrf", "c1")
            .header("Content-Type", "application/json")
            .body(axum::body::Body::from(body.to_string()))
            .unwrap();
        let resp = tower::ServiceExt::oneshot(router, req).await.unwrap();
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    })
}

fn spawn_patch_issue(
    router: axum::Router,
    slug: String,
    token: String,
    n: i32,
    body: Value,
) -> tokio::task::JoinHandle<(StatusCode, Value)> {
    tokio::spawn(async move {
        let req = axum::http::Request::builder()
            .method("PATCH")
            .uri(format!("/api/ws/{slug}/dbt/plan/issues/{n}"))
            .header("Cookie", format!("egret_session={token}; egret_csrf=c1"))
            .header("x-egret-csrf", "c1")
            .header("Content-Type", "application/json")
            .body(axum::body::Body::from(body.to_string()))
            .unwrap();
        let resp = tower::ServiceExt::oneshot(router, req).await.unwrap();
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    })
}

// ── Seeding helpers ──────────────────────────────────────────────────────────

async fn seed_labels(fx: &Fixture, n: i32) {
    sqlx::query(
        "INSERT INTO dbt.plan_labels (workspace_id, name) \
         SELECT $1, 'seed-' || g FROM generate_series(1, $2) g",
    )
    .bind(fx.ws.0)
    .bind(n)
    .execute(&fx.db.pool)
    .await
    .unwrap();
}

async fn seed_milestones(fx: &Fixture, n: i32) {
    sqlx::query(
        "INSERT INTO dbt.plan_milestones (workspace_id, title) \
         SELECT $1, 'seed-' || g FROM generate_series(1, $2) g",
    )
    .bind(fx.ws.0)
    .bind(n)
    .execute(&fx.db.pool)
    .await
    .unwrap();
}

/// A dbt project of the workspace with a GitHub connection.
async fn connect_github(fx: &Fixture) -> Uuid {
    let db_id: Uuid = sqlx::query_scalar(
        "INSERT INTO query.databases (name, engine, host, port, workspace_id) \
         VALUES ($1, 'trino', '127.0.0.1', 1, $2) RETURNING id",
    )
    .bind(format!("db-{}", Uuid::new_v4().simple()))
    .bind(fx.ws.0)
    .fetch_one(&fx.db.pool)
    .await
    .unwrap();
    let project: Uuid = sqlx::query_scalar(
        "INSERT INTO dbt.projects (workspace_id, name, repo_url, engine_database_id, dev_catalog) \
         VALUES ($1, $2, 'https://git.example.test/acme/shop.git', $3, 'dev') RETURNING id",
    )
    .bind(fx.ws.0)
    .bind(format!("shop-{}", Uuid::new_v4().simple()))
    .bind(db_id)
    .fetch_one(&fx.db.pool)
    .await
    .unwrap();
    let token: Uuid = fx
        .secrets
        .create_typed(
            Some(fx.ws.0),
            &format!("gh-{}", Uuid::new_v4().simple()),
            None,
            "kubernetes.io/basic-auth",
            &[("username", "bot"), ("password", "tok")]
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .into(),
        )
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO dbt.git_hosts (project_id, kind, token_secret_id) \
         VALUES ($1, 'github', $2)",
    )
    .bind(project)
    .bind(token)
    .execute(&fx.db.pool)
    .await
    .unwrap();
    project
}

// ── Labels ───────────────────────────────────────────────────────────────────

#[tokio::test]
async fn labels_are_listed_by_name_with_gray_default() {
    let fx = setup().await;
    let writer = fx.member("dbt_plan_writer").await;
    let reader = fx.member("dbt_plan_reader").await;

    let (status, empty) = list_labels(&fx, &reader).await;
    assert_eq!(status, StatusCode::OK, "{empty}");
    assert_eq!(empty["items"], json!([]));

    let (status, b) = create_label(&fx, &writer, json!({"name": "beta"})).await;
    assert_eq!(status, StatusCode::CREATED, "{b}");
    assert_eq!(b["name"], "beta");
    assert_eq!(b["color"], "gray", "default colour: {b}");
    let (status, a) = create_label(&fx, &writer, json!({"name": "Alpha", "color": "blue"})).await;
    assert_eq!(status, StatusCode::CREATED, "{a}");
    assert_eq!(a["color"], "blue");
    let (status, spaced) = create_label(&fx, &writer, json!({"name": "  spaced  "})).await;
    assert_eq!(status, StatusCode::CREATED, "{spaced}");
    assert_eq!(spaced["name"], "spaced", "names are trimmed: {spaced}");

    let (status, list) = list_labels(&fx, &reader).await;
    assert_eq!(status, StatusCode::OK, "{list}");
    let names: Vec<&str> = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["Alpha", "beta", "spaced"], "by name: {list}");
    for item in list["items"].as_array().unwrap() {
        let keys = item.as_object().unwrap();
        assert_eq!(keys.len(), 3, "Label shape: {item}");
        assert!(keys.contains_key("id") && keys.contains_key("name") && keys.contains_key("color"));
    }
}

#[tokio::test]
async fn label_names_are_unique_in_any_case_and_rename_passes_on_its_own_name() {
    let fx = setup().await;
    let writer = fx.member("dbt_plan_writer").await;

    let (status, bug) = create_label(&fx, &writer, json!({"name": "bug"})).await;
    assert_eq!(status, StatusCode::CREATED, "{bug}");
    let bug_id = id_of(&bug);

    let (status, dup) = create_label(&fx, &writer, json!({"name": "BUG"})).await;
    assert_eq!(status, StatusCode::CONFLICT, "{dup}");
    assert_eq!(dup["code"], "plan_label_exists");

    // A word that is not reserved passes.
    let (status, epic) = create_label(&fx, &writer, json!({"name": "epic"})).await;
    assert_eq!(status, StatusCode::CREATED, "{epic}");
    let epic_id = id_of(&epic);

    // Its own name in another case passes on rename.
    let (status, renamed) = patch_label(&fx, &writer, bug_id, json!({"name": "BUG"})).await;
    assert_eq!(status, StatusCode::OK, "{renamed}");
    assert_eq!(renamed["name"], "BUG");
    assert_eq!(renamed["color"], "gray");

    // Another label's name in another case is 409.
    let (status, conflict) = patch_label(&fx, &writer, bug_id, json!({"name": "EPIC"})).await;
    assert_eq!(status, StatusCode::CONFLICT, "{conflict}");
    assert_eq!(conflict["code"], "plan_label_exists");
    let (status, still) = list_labels(&fx, &writer).await;
    assert_eq!(status, StatusCode::OK);
    let names: Vec<&str> = still["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["BUG", "epic"]);

    // Recolouring alone keeps the name; its own name in another case passes too.
    let (status, red) = patch_label(&fx, &writer, bug_id, json!({"color": "red"})).await;
    assert_eq!(status, StatusCode::OK, "{red}");
    assert_eq!(
        (red["name"].as_str(), red["color"].as_str()),
        (Some("BUG"), Some("red"))
    );
    let (status, own) = patch_label(&fx, &writer, epic_id, json!({"name": "Epic"})).await;
    assert_eq!(status, StatusCode::OK, "{own}");
    assert_eq!(own["name"], "Epic");

    // A rename to the same name is a no-op answer, not a conflict.
    let (status, same) = patch_label(&fx, &writer, bug_id, json!({"name": "BUG"})).await;
    assert_eq!(status, StatusCode::OK, "{same}");
    assert_eq!(same["name"], "BUG");

    // Another workspace may use the same name.
    let other = setup().await;
    let other_writer = other.member("dbt_plan_writer").await;
    let (status, ok) = create_label(&other, &other_writer, json!({"name": "bug"})).await;
    assert_eq!(status, StatusCode::CREATED, "{ok}");
}

#[tokio::test]
async fn label_names_refuse_commas_quotes_and_hidden_characters() {
    let fx = setup().await;
    let writer = fx.member("dbt_plan_writer").await;

    let bad = [
        "a,b",
        "a\"b",
        "a\0b",
        "\0leading",
        "trailing\0",
        "a\u{200B}b",
        "a\u{202E}b",
        "a\u{2066}b",
        "\u{FEFF}bom",
        "soft\u{00AD}hyphen",
        "zero\u{200D}width",
    ];
    for name in bad {
        let (status, body) = create_label(&fx, &writer, json!({"name": name})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{name:?}: {body}");
        assert_eq!(body["code"], "invalid_input", "{name:?}: {body}");
        let message = body["error"].as_str().unwrap_or_default();
        assert!(!message.is_empty(), "{name:?} must give a sentence: {body}");
    }
    for (name, word) in [("a,b", "comma"), ("a\"b", "quote")] {
        let (status, body) = create_label(&fx, &writer, json!({"name": name})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert!(
            body["error"].as_str().unwrap().contains(word),
            "plain sentence names the character ({word}): {body}"
        );
    }

    let (status, ok) = create_label(&fx, &writer, json!({"name": "good"})).await;
    assert_eq!(status, StatusCode::CREATED, "{ok}");
    let id = id_of(&ok);
    for name in bad {
        let (status, body) = patch_label(&fx, &writer, id, json!({"name": name})).await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "rename to {name:?}: {body}"
        );
        assert_eq!(body["code"], "invalid_input", "{name:?}: {body}");
    }
    let (status, list) = list_labels(&fx, &writer).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list["items"][0]["name"], "good", "the name stayed: {list}");

    // Empty and blank names.
    for name in ["", "   "] {
        let (status, body) = create_label(&fx, &writer, json!({"name": name})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{name:?}: {body}");
        assert_eq!(body["code"], "invalid_input");
    }

    // Length: 50 passes, 51 is plan_text_too_long with details.
    let (status, fifty) = create_label(&fx, &writer, json!({"name": "a".repeat(50)})).await;
    assert_eq!(status, StatusCode::CREATED, "{fifty}");
    let (status, long) = create_label(&fx, &writer, json!({"name": "a".repeat(51)})).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{long}");
    assert_eq!(long["code"], "plan_text_too_long");
    assert_eq!(long["details"], json!({"field": "name", "max": 50}));

    // Unknown colour: 400 invalid_input on create and rename.
    let (status, body) =
        create_label(&fx, &writer, json!({"name": "pinkish", "color": "pink"})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "invalid_input");
    let (status, body) = patch_label(&fx, &writer, id, json!({"color": "pink"})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "invalid_input");
}

#[tokio::test]
async fn label_201_is_refused() {
    let fx = setup().await;
    let writer = fx.member("dbt_plan_writer").await;
    seed_labels(&fx, 199).await;
    let (status, last) = create_label(&fx, &writer, json!({"name": "last"})).await;
    assert_eq!(status, StatusCode::CREATED, "{last}");
    let (status, over) = create_label(&fx, &writer, json!({"name": "one-too-many"})).await;
    assert_eq!(status, StatusCode::CONFLICT, "{over}");
    assert_eq!(over["code"], "plan_limit_reached");
    // Renaming an existing label still works at the limit.
    let id = id_of(&last);
    let (status, renamed) = patch_label(&fx, &writer, id, json!({"name": "renamed"})).await;
    assert_eq!(status, StatusCode::OK, "{renamed}");
}

#[tokio::test]
async fn delete_label_removes_it_from_issues_with_one_event_each() {
    let fx = setup().await;
    let writer = fx.member("dbt_plan_writer").await;

    let (status, label) = create_label(&fx, &writer, json!({"name": "urgent"})).await;
    assert_eq!(status, StatusCode::CREATED, "{label}");
    let label_id = id_of(&label);
    for i in 1..=2 {
        let (status, made) =
            create_issue(&fx, &writer, json!({"title": format!("Issue {i}")})).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let (status, tagged) = patch_issue(&fx, &writer, i, json!({"labels": [label_id]})).await;
        assert_eq!(status, StatusCode::OK, "{tagged}");
        assert_eq!(tagged["labels"][0]["id"], label_id.to_string());
    }
    let (status, made) = create_issue(&fx, &writer, json!({"title": "Untagged"})).await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    fx.drain_audit().await;

    let (status, body) = delete_label(&fx, &writer, label_id).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    for i in 1..=2 {
        let (status, issue) = get_issue(&fx, &writer, i).await;
        assert_eq!(status, StatusCode::OK, "{issue}");
        assert_eq!(issue["labels"], json!([]), "removed from issue {i}");
        let ev = events(&fx, issue_id(&fx, i).await).await;
        let unlabeled: Vec<&Value> = ev
            .iter()
            .filter(|(name, _)| name == "unlabeled")
            .map(|(_, data)| data)
            .collect();
        assert_eq!(unlabeled.len(), 1, "one event on issue {i}: {ev:?}");
        assert_eq!(unlabeled[0]["label_id"], label_id.to_string());
    }
    let (status, _untagged) = get_issue(&fx, &writer, 3).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        events(&fx, issue_id(&fx, 3).await).await.is_empty(),
        "an untagged issue gets no event"
    );
    let rows: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM dbt.plan_issue_labels WHERE workspace_id = $1 AND label_id = $2",
    )
    .bind(fx.ws.0)
    .bind(label_id)
    .fetch_one(&fx.db.pool)
    .await
    .unwrap();
    assert_eq!(rows, 0, "no dangling link");
    let audit = format!("{:?}", fx.drain_audit().await);
    assert!(audit.contains("dbt_plan_label:delete"), "{audit}");
    assert!(!audit.contains("urgent"), "audit holds no name: {audit}");

    let (status, again) = delete_label(&fx, &writer, label_id).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{again}");
}

// ── Milestones ───────────────────────────────────────────────────────────────

#[tokio::test]
async fn milestone_shapes_defaults_dates_and_state_filter() {
    let fx = setup().await;
    let writer = fx.member("dbt_plan_writer").await;
    let reader = fx.member("dbt_plan_reader").await;

    let (status, empty) = list_milestones(&fx, &reader, None).await;
    assert_eq!(status, StatusCode::OK, "{empty}");
    assert_eq!(
        empty,
        json!({"items": [], "open": 0, "closed": 0}),
        "empty list"
    );

    let (status, made) = create_milestone(&fx, &writer, json!({"title": "Sprint 1"})).await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    assert_eq!(made["title"], "Sprint 1");
    assert_eq!(made["description"], "");
    assert_eq!(made["due_date"], Value::Null);
    assert_eq!(made["closed"], false);
    assert_eq!(made["open_issues"], 0);
    assert_eq!(made["closed_issues"], 0);
    let id = id_of(&made);
    assert_eq!(
        made.as_object().unwrap().len(),
        7,
        "Milestone shape: {made}"
    );

    let (status, open) = list_milestones(&fx, &reader, None).await;
    assert_eq!(status, StatusCode::OK, "{open}");
    assert_eq!(
        (open["open"].as_i64(), open["closed"].as_i64()),
        (Some(1), Some(0))
    );
    assert_eq!(open["items"].as_array().unwrap().len(), 1);
    let (status, same) = list_milestones(&fx, &reader, Some("open")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(same["items"].as_array().unwrap().len(), 1);
    let (status, none) = list_milestones(&fx, &reader, Some("closed")).await;
    assert_eq!(status, StatusCode::OK, "{none}");
    assert_eq!(none["items"], json!([]));
    assert_eq!(
        (none["open"].as_i64(), none["closed"].as_i64()),
        (Some(1), Some(0))
    );

    // A due date in the past passes; description and due date change; null clears it.
    let (status, dated) = patch_milestone(
        &fx,
        &writer,
        id,
        json!({"description": "Plan", "due_date": "2020-01-01"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{dated}");
    assert_eq!(dated["description"], "Plan");
    assert_eq!(dated["due_date"], "2020-01-01");
    assert_eq!(dated["closed"], false);
    let (status, cleared) = patch_milestone(&fx, &writer, id, json!({"due_date": null})).await;
    assert_eq!(status, StatusCode::OK, "{cleared}");
    assert_eq!(cleared["due_date"], Value::Null);
    assert_eq!(cleared["description"], "Plan", "absent stays unchanged");
    let (status, kept) = patch_milestone(&fx, &writer, id, json!({"description": "Plan 2"})).await;
    assert_eq!(status, StatusCode::OK, "{kept}");
    assert_eq!(kept["description"], "Plan 2");

    // Closing takes it out of the open list and keeps its issues; reopening puts it back.
    let (status, issue) = create_issue(
        &fx,
        &writer,
        json!({"title": "Under a milestone", "milestone": id}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{issue}");
    let (status, closed) = patch_milestone(&fx, &writer, id, json!({"closed": true})).await;
    assert_eq!(status, StatusCode::OK, "{closed}");
    assert_eq!(closed["closed"], true);
    let (status, open) = list_milestones(&fx, &reader, Some("open")).await;
    assert_eq!(status, StatusCode::OK, "{open}");
    assert_eq!(open["items"], json!([]), "closed leaves state=open");
    assert_eq!(
        (open["open"].as_i64(), open["closed"].as_i64()),
        (Some(0), Some(1))
    );
    let (status, closed_list) = list_milestones(&fx, &reader, Some("closed")).await;
    assert_eq!(status, StatusCode::OK, "{closed_list}");
    assert_eq!(closed_list["items"].as_array().unwrap().len(), 1);
    let (status, all) = list_milestones(&fx, &reader, Some("all")).await;
    assert_eq!(status, StatusCode::OK, "{all}");
    assert_eq!(all["items"].as_array().unwrap().len(), 1);
    let (status, issue) = get_issue(&fx, &writer, 1).await;
    assert_eq!(status, StatusCode::OK, "{issue}");
    assert_eq!(issue["milestone"]["id"], id.to_string(), "issue keeps it");
    let (status, reopened) = patch_milestone(&fx, &writer, id, json!({"closed": false})).await;
    assert_eq!(status, StatusCode::OK, "{reopened}");
    assert_eq!(reopened["closed"], false);

    // Bad state, bad id.
    let (status, body) = list_milestones(&fx, &reader, Some("bogus")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "invalid_input");
    let random = Uuid::new_v4();
    let (status, body) = patch_milestone(&fx, &writer, random, json!({"title": "x"})).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    let (status, body) = delete_milestone(&fx, &writer, random).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
}

#[tokio::test]
async fn milestone_titles_follow_the_label_name_rules() {
    let fx = setup().await;
    let writer = fx.member("dbt_plan_writer").await;

    let (status, sprint) = create_milestone(&fx, &writer, json!({"title": "Sprint"})).await;
    assert_eq!(status, StatusCode::CREATED, "{sprint}");
    let id = id_of(&sprint);
    let (status, dup) = create_milestone(&fx, &writer, json!({"title": "SPRINT"})).await;
    assert_eq!(status, StatusCode::CONFLICT, "{dup}");
    assert_eq!(dup["code"], "plan_milestone_exists");

    let (status, other) = create_milestone(&fx, &writer, json!({"title": "Next"})).await;
    assert_eq!(status, StatusCode::CREATED, "{other}");
    let other_id = id_of(&other);
    let (status, own) = patch_milestone(&fx, &writer, id, json!({"title": "SPRINT"})).await;
    assert_eq!(status, StatusCode::OK, "{own}");
    assert_eq!(own["title"], "SPRINT");
    let (status, clash) = patch_milestone(&fx, &writer, other_id, json!({"title": "sprint"})).await;
    assert_eq!(status, StatusCode::CONFLICT, "{clash}");
    assert_eq!(clash["code"], "plan_milestone_exists");

    let bad = [
        "a,b",
        "a\"b",
        "a\0b",
        "\0leading",
        "a\u{200B}b",
        "a\u{202E}b",
        "trailing\u{2066}",
    ];
    for title in bad {
        let (status, body) = create_milestone(&fx, &writer, json!({"title": title})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{title:?}: {body}");
        assert_eq!(body["code"], "invalid_input", "{title:?}: {body}");
        let (status, body) = patch_milestone(&fx, &writer, id, json!({"title": title})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "rename {title:?}: {body}");
        assert_eq!(body["code"], "invalid_input");
    }
    for (title, word) in [("a,b", "comma"), ("a\"b", "quote")] {
        let (status, body) = create_milestone(&fx, &writer, json!({"title": title})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert!(
            body["error"].as_str().unwrap().contains(word),
            "plain sentence names the character ({word}): {body}"
        );
    }
    for title in ["", "   "] {
        let (status, body) = create_milestone(&fx, &writer, json!({"title": title})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{title:?}: {body}");
        assert_eq!(body["code"], "invalid_input");
    }

    // Lengths and description.
    let (status, hundred) = create_milestone(&fx, &writer, json!({"title": "t".repeat(100)})).await;
    assert_eq!(status, StatusCode::CREATED, "{hundred}");
    let (status, long) = create_milestone(&fx, &writer, json!({"title": "t".repeat(101)})).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{long}");
    assert_eq!(long["code"], "plan_text_too_long");
    assert_eq!(long["details"], json!({"field": "title", "max": 100}));

    let (status, desc) =
        patch_milestone(&fx, &writer, id, json!({"description": "d".repeat(5001)})).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{desc}");
    assert_eq!(desc["code"], "plan_text_too_long");
    assert_eq!(
        desc["details"],
        json!({"field": "description", "max": 5000})
    );
    let (status, nul) = patch_milestone(&fx, &writer, id, json!({"description": "a\0b"})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{nul}");
    assert_eq!(nul["code"], "invalid_input");
}

#[tokio::test]
async fn milestone_counts_use_every_close_reason_and_skip_deleted_issues() {
    let fx = setup().await;
    let writer = fx.member("dbt_plan_writer").await;
    let (status, made) = create_milestone(&fx, &writer, json!({"title": "Counts"})).await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    let ms = id_of(&made);

    let mut nums = Vec::new();
    for i in 1..=5 {
        let (status, issue) =
            create_issue(&fx, &writer, json!({"title": format!("Issue {i}")})).await;
        assert_eq!(status, StatusCode::CREATED, "{issue}");
        nums.push(issue["number"].as_i64().unwrap() as i32);
        let (status, body) = patch_issue(&fx, &writer, i, json!({"milestone": ms})).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    for (n, reason) in [(1, "completed"), (2, "not_planned"), (3, "duplicate")] {
        let (status, body) = patch_issue(
            &fx,
            &writer,
            n,
            json!({"status": "done", "close_reason": reason}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    // Issue 5 is deleted: not counted.
    let (status, body) = fx
        .send("DELETE", "/plan/issues/5", Some(&writer), true)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");

    let (status, list) = list_milestones(&fx, &writer, Some("all")).await;
    assert_eq!(status, StatusCode::OK, "{list}");
    let item = &list["items"][0];
    assert_eq!(item["open_issues"], 1, "one open live issue: {item}");
    assert_eq!(
        item["closed_issues"], 3,
        "completed, not_planned and duplicate all count as closed: {item}"
    );
}

#[tokio::test]
async fn delete_milestone_leaves_issues_with_an_event() {
    let fx = setup().await;
    let writer = fx.member("dbt_plan_writer").await;
    let (status, made) = create_milestone(&fx, &writer, json!({"title": "Gone soon"})).await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    let ms = id_of(&made);
    for i in 1..=2 {
        let (status, issue) =
            create_issue(&fx, &writer, json!({"title": format!("Issue {i}")})).await;
        assert_eq!(status, StatusCode::CREATED, "{issue}");
        let (status, body) = patch_issue(&fx, &writer, i, json!({"milestone": ms})).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    let (status, body) = delete_milestone(&fx, &writer, ms).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    for i in 1..=2 {
        let (status, issue) = get_issue(&fx, &writer, i).await;
        assert_eq!(status, StatusCode::OK, "the issue stays: {issue}");
        assert_eq!(issue["milestone"], Value::Null);
        let ev = events(&fx, issue_id(&fx, i).await).await;
        let changed: Vec<&Value> = ev
            .iter()
            .filter(|(name, data)| name == "milestone_changed" && data["to"].is_null())
            .map(|(_, data)| data)
            .collect();
        assert_eq!(changed.len(), 1, "one event on issue {i}: {ev:?}");
        assert_eq!(changed[0]["from"], ms.to_string());
        assert_eq!(changed[0]["to"], Value::Null);
    }
    let (status, list) = list_milestones(&fx, &writer, Some("all")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list["items"], json!([]));
    let (status, again) = delete_milestone(&fx, &writer, ms).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{again}");
}

#[tokio::test]
async fn milestones_are_ordered_by_due_date_without_one_last_then_title() {
    let fx = setup().await;
    let writer = fx.member("dbt_plan_writer").await;
    for body in [
        json!({"title": "beta", "due_date": "2026-02-01"}),
        json!({"title": "NoDue"}),
        json!({"title": "alpha", "due_date": "2026-02-01"}),
        json!({"title": "Early", "due_date": "2026-01-01"}),
    ] {
        let (status, made) = create_milestone(&fx, &writer, body).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
    }
    let (status, list) = list_milestones(&fx, &writer, Some("all")).await;
    assert_eq!(status, StatusCode::OK, "{list}");
    let titles: Vec<&str> = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["title"].as_str().unwrap())
        .collect();
    assert_eq!(titles, vec!["Early", "alpha", "beta", "NoDue"]);
}

// ── Both, and the shared rules ───────────────────────────────────────────────

#[tokio::test]
async fn two_creates_at_once_one_wins_the_other_is_409() {
    let fx = setup().await;
    let writer = fx.member("dbt_plan_writer").await;

    for (path, body, code) in [
        ("/plan/labels", json!({"name": "race"}), "plan_label_exists"),
        (
            "/plan/milestones",
            json!({"title": "Race"}),
            "plan_milestone_exists",
        ),
    ] {
        let hold = hold_tree_lock(&fx.db, fx.ws.0).await;
        let a = spawn_post(
            fx.router.clone(),
            fx.slug.clone(),
            writer.token.clone(),
            path,
            body.clone(),
        );
        let b = spawn_post(
            fx.router.clone(),
            fx.slug.clone(),
            writer.token.clone(),
            path,
            body.clone(),
        );
        wait_for_waiters(&fx.db, 2).await;
        hold.rollback().await.unwrap();
        let (sa, ba) = a.await.unwrap();
        let (sb, bb) = b.await.unwrap();
        let mut out = vec![(sa, ba), (sb, bb)];
        out.sort_by_key(|(s, _)| s.as_u16());
        assert_eq!(out[0].0, StatusCode::CREATED, "{path}: {out:?}");
        assert_eq!(out[1].0, StatusCode::CONFLICT, "{path}: {out:?}");
        assert_eq!(out[1].1["code"], code, "{path}: {out:?}");
    }
}

#[tokio::test]
async fn two_creates_at_199_one_passes_and_one_is_plan_limit_reached() {
    for kind in 0..2 {
        let fx = setup().await;
        let writer = fx.member("dbt_plan_writer").await;
        let (path, count_sql, body): (&str, &str, fn(&str) -> Value) = if kind == 0 {
            seed_labels(&fx, 199).await;
            (
                "/plan/labels",
                "SELECT count(*) FROM dbt.plan_labels WHERE workspace_id = $1",
                |name| json!({"name": name}),
            )
        } else {
            seed_milestones(&fx, 199).await;
            (
                "/plan/milestones",
                "SELECT count(*) FROM dbt.plan_milestones WHERE workspace_id = $1",
                |name| json!({"title": name}),
            )
        };
        let hold = hold_tree_lock(&fx.db, fx.ws.0).await;
        let a = spawn_post(
            fx.router.clone(),
            fx.slug.clone(),
            writer.token.clone(),
            path,
            body("Candidate A"),
        );
        let b = spawn_post(
            fx.router.clone(),
            fx.slug.clone(),
            writer.token.clone(),
            path,
            body("Candidate B"),
        );
        wait_for_waiters(&fx.db, 2).await;
        hold.rollback().await.unwrap();
        let (sa, ba) = a.await.unwrap();
        let (sb, bb) = b.await.unwrap();
        let mut out = vec![(sa, ba), (sb, bb)];
        out.sort_by_key(|(s, _)| s.as_u16());
        assert_eq!(out[0].0, StatusCode::CREATED, "{path}: {out:?}");
        assert_eq!(out[1].0, StatusCode::CONFLICT, "{path}: {out:?}");
        assert_eq!(out[1].1["code"], "plan_limit_reached", "{path}: {out:?}");
        let count: i64 = sqlx::query_scalar(count_sql)
            .bind(fx.ws.0)
            .fetch_one(&fx.db.pool)
            .await
            .unwrap();
        assert_eq!(count, 200, "{path}: exactly 200 rows");
    }
}

#[tokio::test]
async fn milestone_201_is_refused() {
    let fx = setup().await;
    let writer = fx.member("dbt_plan_writer").await;
    seed_milestones(&fx, 200).await;
    let (status, over) = create_milestone(&fx, &writer, json!({"title": "one-too-many"})).await;
    assert_eq!(status, StatusCode::CONFLICT, "{over}");
    assert_eq!(over["code"], "plan_limit_reached");
}

#[tokio::test]
async fn reader_is_refused_writes_with_dbt_plan_write() {
    let fx = setup().await;
    let reader = fx.member("dbt_plan_reader").await;
    let writer = fx.member("dbt_plan_writer").await;

    let (status, label) = create_label(&fx, &writer, json!({"name": "existing"})).await;
    assert_eq!(status, StatusCode::CREATED, "{label}");
    let label_id = id_of(&label);
    let (status, ms) = create_milestone(&fx, &writer, json!({"title": "Existing"})).await;
    assert_eq!(status, StatusCode::CREATED, "{ms}");
    let ms_id = id_of(&ms);

    let (status, body) = list_labels(&fx, &reader).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = list_milestones(&fx, &reader, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let calls: Vec<(&str, String, Value)> = vec![
        ("POST", "/plan/labels".into(), json!({"name": "nope"})),
        (
            "PATCH",
            format!("/plan/labels/{label_id}"),
            json!({"name": "nope"}),
        ),
        ("DELETE", format!("/plan/labels/{label_id}"), json!({})),
        ("POST", "/plan/milestones".into(), json!({"title": "nope"})),
        (
            "PATCH",
            format!("/plan/milestones/{ms_id}"),
            json!({"title": "nope"}),
        ),
        ("DELETE", format!("/plan/milestones/{ms_id}"), json!({})),
    ];
    for (method, path, body) in calls {
        let (status, resp) = fx
            .send_json(method, &path, Some(&reader), true, &body.to_string())
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}: {resp}");
        assert!(
            resp["error"]
                .as_str()
                .unwrap_or_default()
                .contains("dbt:plan:write"),
            "{method} {path}: {resp}"
        );
    }
}

#[tokio::test]
async fn another_workspace_answers_like_unknown_for_labels_and_milestones() {
    let fx = setup().await;
    let writer = fx.member("dbt_plan_writer").await;
    let (status, label) = create_label(&fx, &writer, json!({"name": "mine"})).await;
    assert_eq!(status, StatusCode::CREATED, "{label}");
    let label_id = id_of(&label);
    let (status, ms) = create_milestone(&fx, &writer, json!({"title": "Mine"})).await;
    assert_eq!(status, StatusCode::CREATED, "{ms}");
    let ms_id = id_of(&ms);

    let other = setup().await;
    let other_writer = other.member("dbt_plan_writer").await;
    let (status, labels) = list_labels(&other, &other_writer).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(labels["items"], json!([]));
    let (status, list) = list_milestones(&other, &other_writer, Some("all")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list["items"], json!([]));

    let random = Uuid::new_v4();
    for (a, b) in [
        (
            patch_label(&other, &other_writer, label_id, json!({"name": "x"})).await,
            patch_label(&other, &other_writer, random, json!({"name": "x"})).await,
        ),
        (
            delete_label(&other, &other_writer, label_id).await,
            delete_label(&other, &other_writer, random).await,
        ),
        (
            patch_milestone(&other, &other_writer, ms_id, json!({"title": "x"})).await,
            patch_milestone(&other, &other_writer, random, json!({"title": "x"})).await,
        ),
        (
            delete_milestone(&other, &other_writer, ms_id).await,
            delete_milestone(&other, &other_writer, random).await,
        ),
    ] {
        assert_eq!(a.0, StatusCode::NOT_FOUND, "{a:?}");
        assert_eq!(a, b, "another workspace differs from unknown");
    }
}

#[tokio::test]
async fn audit_never_holds_label_names_or_milestone_titles() {
    let fx = setup().await;
    let writer = fx.member("dbt_plan_writer").await;
    fx.drain_audit().await;

    let (status, label) = create_label(&fx, &writer, json!({"name": "SecretLabelName"})).await;
    assert_eq!(status, StatusCode::CREATED, "{label}");
    let label_id = id_of(&label);
    let (status, body) = patch_label(
        &fx,
        &writer,
        label_id,
        json!({"name": "SecretLabelName2", "color": "red"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = delete_label(&fx, &writer, label_id).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");

    let (status, ms) = create_milestone(
        &fx,
        &writer,
        json!({"title": "SecretMilestoneTitle", "description": "SecretMilestoneDesc"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{ms}");
    let ms_id = id_of(&ms);
    let (status, body) = patch_milestone(
        &fx,
        &writer,
        ms_id,
        json!({"title": "SecretMilestoneTitle2"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = delete_milestone(&fx, &writer, ms_id).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");

    let audit = format!("{:?}", fx.drain_audit().await);
    for action in [
        "dbt_plan_label:create",
        "dbt_plan_label:update",
        "dbt_plan_label:delete",
        "dbt_plan_milestone:create",
        "dbt_plan_milestone:update",
        "dbt_plan_milestone:delete",
    ] {
        assert!(audit.contains(action), "{action} missing in {audit}");
    }
    for secret in [
        "SecretLabelName",
        "SecretLabelName2",
        "SecretMilestoneTitle",
        "SecretMilestoneTitle2",
        "SecretMilestoneDesc",
    ] {
        assert!(!audit.contains(secret), "audit holds {secret}: {audit}");
    }
}

/// A label deleted while an issue write sets it answers 422 `plan_label_not_found`, never 500
/// and never a dangling link.
#[tokio::test]
async fn a_label_deleted_under_the_write_is_not_found() {
    let fx = setup().await;
    let writer = fx.member("dbt_plan_writer").await;
    let (status, issue) = create_issue(&fx, &writer, json!({"title": "Takes a label"})).await;
    assert_eq!(status, StatusCode::CREATED, "{issue}");
    let n = issue["number"].as_i64().unwrap() as i32;
    let label: Uuid = sqlx::query_scalar(
        "INSERT INTO dbt.plan_labels (workspace_id, name) VALUES ($1, 'Race') RETURNING id",
    )
    .bind(fx.ws.0)
    .fetch_one(&fx.db.pool)
    .await
    .unwrap();

    let mut hold = fx.db.pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM dbt.plan_labels WHERE workspace_id = $1 AND id = $2 FOR UPDATE")
        .bind(fx.ws.0)
        .bind(label)
        .execute(&mut *hold)
        .await
        .unwrap();
    let task = spawn_patch_issue(
        fx.router.clone(),
        fx.slug.clone(),
        writer.token.clone(),
        n,
        json!({"labels": [label]}),
    );
    wait_for_label_waiter(&fx.db).await;
    sqlx::query("DELETE FROM dbt.plan_labels WHERE workspace_id = $1 AND id = $2")
        .bind(fx.ws.0)
        .bind(label)
        .execute(&mut *hold)
        .await
        .unwrap();
    hold.commit().await.unwrap();

    let (status, body) = task.await.unwrap();
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["code"], "plan_label_not_found");
    let (status, now) = get_issue(&fx, &writer, n).await;
    assert_eq!(status, StatusCode::OK, "{now}");
    assert_eq!(now["labels"], json!([]), "no dangling link");
    let links: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM dbt.plan_issue_labels WHERE workspace_id = $1 AND label_id = $2",
    )
    .bind(fx.ws.0)
    .bind(label)
    .fetch_one(&fx.db.pool)
    .await
    .unwrap();
    assert_eq!(links, 0);
}

/// Sixteen writers work through a pool of five: a handler that took a second connection while
/// its transaction is open would deadlock the pool.
#[tokio::test]
async fn sixteen_concurrent_writes_finish_on_a_pool_of_five() {
    let fx = setup().await;
    let writer = fx.member("dbt_plan_writer").await;

    for (path, make) in [
        (
            "/plan/labels",
            (|i: i32| json!({"name": format!("L{i}")})) as fn(i32) -> Value,
        ),
        (
            "/plan/milestones",
            (|i: i32| json!({"title": format!("M{i}")})) as fn(i32) -> Value,
        ),
    ] {
        let batch = async {
            let handles: Vec<_> = (0..16)
                .map(|i| {
                    spawn_post(
                        fx.router.clone(),
                        fx.slug.clone(),
                        writer.token.clone(),
                        path,
                        make(i),
                    )
                })
                .collect();
            let mut out = Vec::new();
            for handle in handles {
                out.push(handle.await.expect("writer task"));
            }
            out
        };
        let results = tokio::time::timeout(std::time::Duration::from_secs(20), batch)
            .await
            .unwrap_or_else(|_| panic!("{path}: 16 writers deadlocked on a pool of five"));
        for (i, (status, body)) in results.iter().enumerate() {
            assert_eq!(*status, StatusCode::CREATED, "{path} writer {i}: {body}");
        }
        let count: i64 = if path.ends_with("labels") {
            sqlx::query_scalar("SELECT count(*) FROM dbt.plan_labels WHERE workspace_id = $1")
                .bind(fx.ws.0)
                .fetch_one(&fx.db.pool)
                .await
                .unwrap()
        } else {
            sqlx::query_scalar("SELECT count(*) FROM dbt.plan_milestones WHERE workspace_id = $1")
                .bind(fx.ws.0)
                .fetch_one(&fx.db.pool)
                .await
                .unwrap()
        };
        assert_eq!(count, 16, "{path}: every create landed");
    }
}

/// `viewer.can_link` is `write && cr:read && a dbt project of the workspace has a GitHub
/// connection`. All four permission combinations, with and without the connection.
#[tokio::test]
async fn can_link_needs_write_cr_read_and_a_github_connection() {
    let fx = setup().await;
    let reader = fx.member("dbt_plan_reader").await;
    let reader_cr = fx.member("dbt_plan_reader_cr").await;
    let writer_nocr = fx.member("dbt_plan_writer_nocr").await;
    let writer = fx.member("dbt_plan_writer").await;

    let (status, issue) = create_issue(&fx, &writer, json!({"title": "Link flag"})).await;
    assert_eq!(status, StatusCode::CREATED, "{issue}");
    let n = issue["number"].as_i64().unwrap() as i32;

    let flags = |v: &Value| {
        (
            v["viewer"]["can_edit"].as_bool().unwrap(),
            v["viewer"]["can_link"].as_bool().unwrap(),
        )
    };
    let cases: [(&User, bool, bool); 4] = [
        (&reader, false, false),
        (&reader_cr, false, false),
        (&writer_nocr, true, false),
        (&writer, true, true),
    ];

    // No dbt project with a GitHub connection: can_link is false even with write and cr:read.
    for (who, can_edit, _) in &cases {
        let (status, v) = get_issue(&fx, who, n).await;
        assert_eq!(status, StatusCode::OK, "{v}");
        assert_eq!(flags(&v), (*can_edit, false), "without a GitHub connection");
    }

    connect_github(&fx).await;
    for (who, can_edit, can_link) in &cases {
        let (status, v) = get_issue(&fx, who, n).await;
        assert_eq!(status, StatusCode::OK, "{v}");
        assert_eq!(
            flags(&v),
            (*can_edit, *can_link),
            "with a GitHub connection"
        );
    }

    // Another workspace has a GitHub connection; it does not count in this one.
    let other = setup().await;
    connect_github(&other).await;
    let other_writer = other.member("dbt_plan_writer").await;
    let (_, other_issue) = create_issue(&other, &other_writer, json!({"title": "Other"})).await;
    let m = other_issue["number"].as_i64().unwrap() as i32;
    let (_, v) = get_issue(&other, &other_writer, m).await;
    assert_eq!(flags(&v), (true, true));

    let fx2 = setup().await;
    let writer2 = fx2.member("dbt_plan_writer").await;
    let (_, issue2) = create_issue(&fx2, &writer2, json!({"title": "No host here"})).await;
    let n2 = issue2["number"].as_i64().unwrap() as i32;
    let (_, v2) = get_issue(&fx2, &writer2, n2).await;
    assert_eq!(
        flags(&v2),
        (true, false),
        "a connection in another workspace does not count"
    );
}

#[tokio::test]
async fn names_normalise_unicode_and_refuse_blank_or_misplaced_characters() {
    let fx = setup().await;
    let writer = fx.member("dbt_plan_writer").await;
    let nfd = "lo\u{0302}\u{0303}i";
    let nfc = "lỗi";

    // Unicode spaces collapse to one plain space; NFC and NFD are the same name.
    let (s, name) = create_label(&fx, &writer, json!({"name": "a\u{00A0}b"})).await;
    assert_eq!(s, StatusCode::CREATED, "{name}");
    assert_eq!(name["name"], "a b");
    let (s, dup) = create_label(&fx, &writer, json!({"name": "a b"})).await;
    assert_eq!(s, StatusCode::CONFLICT, "{dup}");
    assert_eq!(dup["code"], "plan_label_exists");
    let (s, dup) = create_label(&fx, &writer, json!({"name": "a\u{2002}\u{2003}b"})).await;
    assert_eq!(s, StatusCode::CONFLICT, "{dup}");
    assert_eq!(dup["code"], "plan_label_exists");
    let (s, name) = create_label(&fx, &writer, json!({"name": nfd})).await;
    assert_eq!(s, StatusCode::CREATED, "{name}");
    assert_eq!(name["name"], nfc, "stored as NFC");
    let (s, dup) = create_label(&fx, &writer, json!({"name": nfc})).await;
    assert_eq!(s, StatusCode::CONFLICT, "{dup}");
    assert_eq!(dup["code"], "plan_label_exists");

    // U+FE0F needs a visible character before it; emoji keep it.
    for bad in ["\u{FE0F}", "\u{FE0F}bug"] {
        let (s, b) = create_label(&fx, &writer, json!({"name": bad})).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{bad:?}: {b}");
        assert_eq!(b["code"], "invalid_input");
    }
    let (s, emoji) = create_label(&fx, &writer, json!({"name": "⚠️"})).await;
    assert_eq!(s, StatusCode::CREATED, "{emoji}");
    assert_eq!(emoji["name"], "⚠️");

    // The newly refused invisible characters, anywhere in a label name.
    for bad in [
        "a\u{2028}b",
        "a\u{2029}b",
        "a\u{2800}b",
        "\u{2800}",
        "a\u{180B}b",
        "a\u{180C}b",
        "a\u{180D}b",
        "a\u{180F}b",
        "a\u{E0100}b",
        "a\u{E01EF}b",
    ] {
        let (s, b) = create_label(&fx, &writer, json!({"name": bad})).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{bad:?}: {b}");
        assert_eq!(b["code"], "invalid_input", "{bad:?}: {b}");
    }

    // Milestone titles follow the same rules.
    let (s, ms) = create_milestone(&fx, &writer, json!({"title": "a\u{00A0}b"})).await;
    assert_eq!(s, StatusCode::CREATED, "{ms}");
    assert_eq!(ms["title"], "a b");
    let (s, dup) = create_milestone(&fx, &writer, json!({"title": "a b"})).await;
    assert_eq!(s, StatusCode::CONFLICT, "{dup}");
    assert_eq!(dup["code"], "plan_milestone_exists");
    let (s, ms) = create_milestone(&fx, &writer, json!({"title": nfd})).await;
    assert_eq!(s, StatusCode::CREATED, "{ms}");
    assert_eq!(ms["title"], nfc);
    let (s, dup) = create_milestone(&fx, &writer, json!({"title": nfc})).await;
    assert_eq!(s, StatusCode::CONFLICT, "{dup}");
    assert_eq!(dup["code"], "plan_milestone_exists");
    for bad in [
        "\u{FE0F}",
        "\u{FE0F}title",
        "a\u{2028}b",
        "a\u{2029}b",
        "\u{2800}",
        "a\u{180B}b",
        "a\u{E0100}b",
    ] {
        let (s, b) = create_milestone(&fx, &writer, json!({"title": bad})).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{bad:?}: {b}");
        assert_eq!(b["code"], "invalid_input", "{bad:?}: {b}");
    }
}

#[tokio::test]
async fn labels_and_milestones_refuse_fe00_to_fe0e_and_ignore_fe0f_after_a_letter() {
    let fx = setup().await;
    let writer = fx.member("dbt_plan_writer").await;
    let (s, bug) = create_label(&fx, &writer, json!({"name": "bug"})).await;
    assert_eq!(s, StatusCode::CREATED, "{bug}");
    let (s, ms) = create_milestone(&fx, &writer, json!({"title": "v1"})).await;
    assert_eq!(s, StatusCode::CREATED, "{ms}");
    for code in 0xFE00u32..=0xFE0E {
        let c = char::from_u32(code).expect("scalar value");
        let label = format!("bug{c}");
        let (s, b) = create_label(&fx, &writer, json!({"name": label})).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{code:04X}: {b}");
        assert_eq!(b["code"], "invalid_input", "{code:04X}: {b}");
        let milestone = format!("v1{c}");
        let (s, b) = create_milestone(&fx, &writer, json!({"title": milestone})).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{code:04X}: {b}");
        assert_eq!(b["code"], "invalid_input", "{code:04X}: {b}");
    }
    // U+FE0F after a letter or digit is the same name as without it.
    let (s, dup) = create_label(&fx, &writer, json!({"name": "bug\u{FE0F}"})).await;
    assert_eq!(s, StatusCode::CONFLICT, "{dup}");
    assert_eq!(dup["code"], "plan_label_exists");
    let (s, dup) = create_milestone(&fx, &writer, json!({"title": "v1\u{FE0F}"})).await;
    assert_eq!(s, StatusCode::CONFLICT, "{dup}");
    assert_eq!(dup["code"], "plan_milestone_exists");
    let (s, one) = create_label(&fx, &writer, json!({"name": "1"})).await;
    assert_eq!(s, StatusCode::CREATED, "{one}");
    let (s, dup) = create_label(&fx, &writer, json!({"name": "1\u{FE0F}"})).await;
    assert_eq!(s, StatusCode::CONFLICT, "{dup}");
    assert_eq!(dup["code"], "plan_label_exists");
    // Emoji keep their variation selector.
    let (s, warn) = create_label(&fx, &writer, json!({"name": "⚠️"})).await;
    assert_eq!(s, StatusCode::CREATED, "{warn}");
    assert_eq!(warn["name"], "⚠️");
}
