//! Issue routes of the planning API (slice A10, T2a-2): create, get, update, delete —
//! spec 9.1 operations 2 to 5, 9.2 shapes and 9.4 errors.
//!
//! DB-gated: with no database a test skips only when `EGRET_ALLOW_DB_SKIP` is set and
//! otherwise fails, as every database-gated suite in this workspace does.

mod common;

use common::{Fixture, User};
use egret_metastore::Db;
use serde_json::{json, Value};
use uuid::Uuid;

async fn setup() -> Fixture {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    fx
}

async fn create(fx: &Fixture, who: &User, body: Value) -> (axum::http::StatusCode, Value) {
    fx.send_json("POST", "/plan/issues", Some(who), true, &body.to_string())
        .await
}

async fn patch(fx: &Fixture, who: &User, n: i32, body: Value) -> (axum::http::StatusCode, Value) {
    fx.send_json(
        "PATCH",
        &format!("/plan/issues/{n}"),
        Some(who),
        true,
        &body.to_string(),
    )
    .await
}

async fn get(fx: &Fixture, who: &User, n: i32) -> (axum::http::StatusCode, Value) {
    fx.send("GET", &format!("/plan/issues/{n}"), Some(who), true)
        .await
}

async fn delete(fx: &Fixture, who: &User, n: i32) -> (axum::http::StatusCode, Value) {
    fx.send("DELETE", &format!("/plan/issues/{n}"), Some(who), true)
        .await
}

/// Events of an issue, in insertion order, as `(event, data)`.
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

async fn issue_id(fx: &Fixture, number: i32) -> Uuid {
    sqlx::query_scalar("SELECT id FROM dbt.plan_issues WHERE workspace_id = $1 AND number = $2")
        .bind(fx.ws.0)
        .bind(number)
        .fetch_one(&fx.db.pool)
        .await
        .expect("issue id")
}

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

/// Waits until `n` other backends of this database wait on a row lock while their current
/// query names `plan_workspaces`.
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

/// A PATCH sent on its own task so two writers can wait on the same lock together.
fn spawn_patch(
    router: axum::Router,
    slug: String,
    token: String,
    n: i32,
    body: Value,
) -> tokio::task::JoinHandle<(axum::http::StatusCode, Value)> {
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

async fn detail(fx: &Fixture, number: i32) -> Option<Value> {
    sqlx::query_scalar(
        "SELECT to_jsonb(i) FROM dbt.plan_issues i WHERE workspace_id = $1 AND number = $2",
    )
    .bind(fx.ws.0)
    .bind(number)
    .fetch_optional(&fx.db.pool)
    .await
    .expect("issue row")
}

#[tokio::test]
async fn create_defaults() {
    let fx = setup().await;
    let writer = fx.member("dbt_plan_writer").await;

    let (status, one) = create(&fx, &writer, json!({"title": "First"})).await;
    assert_eq!(status, 201, "{one}");
    assert_eq!(one["number"], 1);
    assert_eq!(one["key"], "EG-1");
    assert_eq!(one["title"], "First");
    assert_eq!(one["description"], "");
    assert_eq!(one["text_version"], 1);
    assert_eq!(one["status"], "todo");
    assert_eq!(one["state"], "open");
    assert_eq!(one["type"], Value::Null);
    assert_eq!(one["close_reason"], Value::Null);
    assert_eq!(one["closed_at"], Value::Null);
    assert_eq!(one["closed_by"], Value::Null);
    assert_eq!(one["milestone"], Value::Null);
    assert_eq!(one["parent"], Value::Null);
    assert_eq!(one["children"], json!([]));
    assert_eq!(one["branches"], json!([]));
    assert_eq!(one["mentions"], json!([]));
    assert_eq!(one["assignees"], json!([]));
    assert_eq!(one["labels"], json!([]));
    assert_eq!(one["sub_issues"], json!({"total": 0, "closed": 0}));
    assert_eq!(one["pull_requests"], json!([]));
    assert_eq!(one["pull_requests_count"], 0);
    assert_eq!(one["comments_count"], 0);
    assert_eq!(one["author"]["id"], writer.id.to_string());
    assert_eq!(one["author"]["display_name"], "U");
    assert_eq!(one["author"]["hint"], Value::Null);
    assert_eq!(one["viewer"]["can_edit"], true);
    assert_eq!(one["viewer"]["can_delete"], true);
    assert_eq!(one["viewer"]["can_link"], true);
    assert_eq!(one["viewer"]["can_create_branch"], false);

    let (status, two) = create(&fx, &writer, json!({"title": "Second"})).await;
    assert_eq!(status, 201, "{two}");
    assert_eq!(two["number"], 2);
    assert_eq!(two["key"], "EG-2");

    // Another workspace starts at 1.
    let other = setup().await;
    let other_writer = other.member("dbt_plan_writer").await;
    let (status, other_one) = create(&other, &other_writer, json!({"title": "Elsewhere"})).await;
    assert_eq!(status, 201, "{other_one}");
    assert_eq!(other_one["number"], 1);
    assert_eq!(other_one["key"], "EG-1");
}

#[tokio::test]
async fn numbers_are_unique_under_load() {
    let fx = setup().await;
    let writer = fx.member("dbt_plan_writer").await;

    let futs = (0..50).map(|i| {
        let fx = &fx;
        let writer = &writer;
        async move {
            let title = format!("Concurrent {i}");
            create(fx, writer, json!({"title": title})).await
        }
    });
    let results = futures_util::future::join_all(futs).await;
    let mut numbers = Vec::new();
    for (status, body) in results {
        assert_eq!(status, 201, "{body}");
        numbers.push(body["number"].as_i64().unwrap() as i32);
    }
    numbers.sort_unstable();
    assert_eq!(
        numbers,
        (1..=50).collect::<Vec<i32>>(),
        "50 creates give 1 to 50 with no gap"
    );

    let (status, _) = delete(&fx, &writer, 7).await;
    assert_eq!(status, 204);
    let (status, next) = create(&fx, &writer, json!({"title": "After delete"})).await;
    assert_eq!(status, 201, "{next}");
    assert_eq!(next["number"], 51, "a deleted number is not used again");
}

#[tokio::test]
async fn closing_and_reopening() {
    let fx = setup().await;
    let writer = fx.member("dbt_plan_writer").await;

    // Close with no reason: completed.
    let (_, issue) = create(&fx, &writer, json!({"title": "Close me"})).await;
    let n = issue["number"].as_i64().unwrap() as i32;
    let id = issue_id(&fx, n).await;
    let (status, closed) = patch(&fx, &writer, n, json!({"status": "done"})).await;
    assert_eq!(status, 200, "{closed}");
    assert_eq!(closed["status"], "done");
    assert_eq!(closed["state"], "closed");
    assert_eq!(closed["close_reason"], "completed");
    assert_eq!(closed["closed_by"]["id"], writer.id.to_string());
    assert!(closed["closed_at"].is_string());
    let evs = events(&fx, id).await;
    assert_eq!(evs.len(), 1, "{evs:?}");
    assert_eq!(evs[0].0, "closed");
    assert_eq!(evs[0].1["reason"], "completed");

    // Reopen with a status: closed_by and closed_at are cleared.
    let (status, reopened) = patch(&fx, &writer, n, json!({"status": "in_review"})).await;
    assert_eq!(status, 200, "{reopened}");
    assert_eq!(reopened["status"], "in_review");
    assert_eq!(reopened["state"], "open");
    assert_eq!(reopened["close_reason"], Value::Null);
    assert_eq!(reopened["closed_by"], Value::Null);
    assert_eq!(reopened["closed_at"], Value::Null);
    let evs = events(&fx, id).await;
    assert_eq!(
        evs.iter().map(|(e, _)| e.as_str()).collect::<Vec<_>>(),
        ["closed", "reopened"]
    );

    // Reopen straight to todo.
    patch(&fx, &writer, n, json!({"status": "done"})).await;
    let (status, reopened) = patch(&fx, &writer, n, json!({"status": "todo"})).await;
    assert_eq!(status, 200, "{reopened}");
    assert_eq!(reopened["status"], "todo");
    assert_eq!(reopened["state"], "open");

    // Another reason picked on a closed issue: stays closed, reason changes.
    patch(
        &fx,
        &writer,
        n,
        json!({"status": "done", "close_reason": "not_planned"}),
    )
    .await;
    let (status, changed) = patch(&fx, &writer, n, json!({"close_reason": "duplicate"})).await;
    assert_eq!(status, 200, "{changed}");
    assert_eq!(changed["status"], "done");
    assert_eq!(changed["close_reason"], "duplicate");
    let evs = events(&fx, id).await;
    let last = evs.last().unwrap();
    assert_eq!(last.0, "closed");
    assert_eq!(last.1["reason"], "duplicate");

    // Sending done again with the same reason changes nothing.
    let before = detail(&fx, n).await.unwrap();
    let count_before = events(&fx, id).await.len();
    let (status, same) = patch(
        &fx,
        &writer,
        n,
        json!({"status": "done", "close_reason": "duplicate"}),
    )
    .await;
    assert_eq!(status, 200, "{same}");
    assert_eq!(events(&fx, id).await.len(), count_before, "no new event");
    assert_eq!(
        detail(&fx, n).await.unwrap()["updated_at"],
        before["updated_at"]
    );

    // A reason on an open issue without done is invalid.
    let (_, open) = create(&fx, &writer, json!({"title": "Open"})).await;
    let open_n = open["number"].as_i64().unwrap() as i32;
    let (status, body) = patch(&fx, &writer, open_n, json!({"close_reason": "completed"})).await;
    assert_eq!(status, 400, "{body}");
    assert_eq!(body["code"], "invalid_input");
    let (status, body) = patch(
        &fx,
        &writer,
        open_n,
        json!({"status": "in_progress", "close_reason": "completed"}),
    )
    .await;
    assert_eq!(status, 400, "{body}");
    assert_eq!(body["code"], "invalid_input");

    // Creating with status done creates a closed issue, closed as completed by its creator.
    let (status, created_closed) = create(
        &fx,
        &writer,
        json!({"title": "Born closed", "status": "done"}),
    )
    .await;
    assert_eq!(status, 201, "{created_closed}");
    assert_eq!(created_closed["status"], "done");
    assert_eq!(created_closed["state"], "closed");
    assert_eq!(created_closed["close_reason"], "completed");
    assert_eq!(created_closed["closed_by"]["id"], writer.id.to_string());
    assert!(created_closed["closed_at"].is_string());
}

#[tokio::test]
async fn two_writers_on_one_text() {
    let fx = setup().await;
    let one = fx.member("dbt_plan_writer").await;
    let two = fx.member("dbt_plan_writer").await;

    let (_, created) = create(
        &fx,
        &one,
        json!({"title": "Start", "description": "old body"}),
    )
    .await;
    let n = created["number"].as_i64().unwrap() as i32;
    assert_eq!(created["text_version"], 1);

    let (first_view, _) = get(&fx, &one, n).await;
    let (second_view, _) = get(&fx, &two, n).await;
    assert_eq!(first_view, 200);
    assert_eq!(second_view, 200);

    // The first writer saves title and description at version 1.
    let (status, saved) = patch(
        &fx,
        &one,
        n,
        json!({"title": "Winner", "description": "winner body", "text_version": 1}),
    )
    .await;
    assert_eq!(status, 200, "{saved}");
    assert_eq!(saved["title"], "Winner");
    assert_eq!(saved["description"], "winner body");
    assert_eq!(saved["text_version"], 2);

    // The second writer still has version 1: 409 with the current text, nothing overwritten.
    let (status, stale) = patch(
        &fx,
        &two,
        n,
        json!({"title": "Loser", "description": "loser body", "text_version": 1}),
    )
    .await;
    assert_eq!(status, 409, "{stale}");
    assert_eq!(stale["code"], "plan_issue_stale");
    assert_eq!(stale["details"]["current"]["title"], "Winner");
    assert_eq!(stale["details"]["current"]["description"], "winner body");
    assert_eq!(stale["details"]["current"]["version"], 2);

    let (_, now) = get(&fx, &one, n).await;
    assert_eq!(now["title"], "Winner");
    assert_eq!(now["description"], "winner body");
    assert_eq!(now["text_version"], 2);

    // Forced race: two writes with the same version start while the tree lock is held, so
    // both wait on the lock. After it is let go, the version is compared inside the
    // transaction: one saves and the other gets 409 with the winner's text.
    let (_, race) = create(
        &fx,
        &one,
        json!({"title": "Race", "description": "race body"}),
    )
    .await;
    let rn = race["number"].as_i64().unwrap() as i32;
    let lock = hold_tree_lock(&fx.db, fx.ws.0).await;
    let a = spawn_patch(
        fx.router.clone(),
        fx.slug.clone(),
        one.token.clone(),
        rn,
        json!({"title": "From one", "text_version": 1}),
    );
    let b = spawn_patch(
        fx.router.clone(),
        fx.slug.clone(),
        two.token.clone(),
        rn,
        json!({"title": "From two", "text_version": 1}),
    );
    wait_for_waiters(&fx.db, 2).await;
    lock.commit().await.unwrap();
    let (ra, rb) = (a.await.unwrap(), b.await.unwrap());
    let mut statuses = [ra.0, rb.0];
    statuses.sort();
    assert_eq!(
        statuses,
        [axum::http::StatusCode::OK, axum::http::StatusCode::CONFLICT],
        "one writer saves, the other is stale: {ra:?} {rb:?}"
    );
    let (winner_title, stale) = if ra.0 == axum::http::StatusCode::OK {
        (&ra.1["title"], &rb.1)
    } else {
        (&rb.1["title"], &ra.1)
    };
    assert_eq!(stale["code"], "plan_issue_stale");
    assert_eq!(stale["details"]["current"]["version"], 2);
    assert_eq!(
        stale["details"]["current"]["title"],
        winner_title.as_str().unwrap()
    );
    let (_, final_view) = get(&fx, &one, rn).await;
    assert_eq!(
        final_view["title"],
        winner_title.as_str().unwrap(),
        "the loser did not overwrite the winner"
    );
    assert_eq!(final_view["text_version"], 2);
}

#[tokio::test]
async fn status_write_does_not_touch_text_and_text_needs_version() {
    let fx = setup().await;
    let writer = fx.member("dbt_plan_writer").await;
    let (_, created) = create(&fx, &writer, json!({"title": "T", "description": "D"})).await;
    let n = created["number"].as_i64().unwrap() as i32;

    // A status write needs no text_version and keeps the text and its version.
    let (status, moved) = patch(&fx, &writer, n, json!({"status": "in_progress"})).await;
    assert_eq!(status, 200, "{moved}");
    assert_eq!(moved["status"], "in_progress");
    assert_eq!(moved["title"], "T");
    assert_eq!(moved["description"], "D");
    assert_eq!(moved["text_version"], 1);

    // Changing title or description without text_version is 400 invalid_input.
    for body in [
        json!({"title": "New"}),
        json!({"description": "New"}),
        json!({"title": "New", "description": "New"}),
    ] {
        let (status, err) = patch(&fx, &writer, n, body.clone()).await;
        assert_eq!(status, 400, "{body}: {err}");
        assert_eq!(err["code"], "invalid_input");
    }
    let (_, now) = get(&fx, &writer, n).await;
    assert_eq!(now["title"], "T");
    assert_eq!(now["description"], "D");
    assert_eq!(now["text_version"], 1);
}

#[tokio::test]
async fn assignee_without_rights_does_not_block() {
    let fx = setup().await;
    let writer = fx.member("dbt_plan_writer").await;
    let a = fx.member("dbt_plan_reader").await;
    let b = fx.member("dbt_plan_reader").await;
    let c = fx.member("dbt_plan_reader").await;

    let (status, created) = create(
        &fx,
        &writer,
        json!({"title": "Assignees", "assignees": [a.id, b.id]}),
    )
    .await;
    assert_eq!(status, 201, "{created}");
    let n = created["number"].as_i64().unwrap() as i32;
    let ids = |v: &Value| -> Vec<String> {
        let mut out: Vec<String> = v["assignees"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["id"].as_str().unwrap().to_string())
            .collect();
        out.sort();
        out
    };
    let mut want = vec![a.id.to_string(), b.id.to_string()];
    want.sort();
    assert_eq!(ids(&created), want);

    // B loses the right to read plans.
    sqlx::query(
        "DELETE FROM access_grants \
         WHERE principal_type = 'user' AND principal_id = $1 \
           AND scope_type = 'workspace' AND scope_id = $2",
    )
    .bind(b.id)
    .bind(fx.ws.0)
    .execute(&fx.db.pool)
    .await
    .unwrap();

    // Adding a third passes; B stays assigned.
    let (status, added) = patch(&fx, &writer, n, json!({"assignees": [a.id, b.id, c.id]})).await;
    assert_eq!(status, 200, "{added}");
    let mut want = vec![a.id.to_string(), b.id.to_string(), c.id.to_string()];
    want.sort();
    assert_eq!(ids(&added), want);

    // Removing B, then adding B again, is refused: only added assignees are checked.
    let (status, removed) = patch(&fx, &writer, n, json!({"assignees": [a.id, c.id]})).await;
    assert_eq!(status, 200, "{removed}");
    let (status, refused) = patch(&fx, &writer, n, json!({"assignees": [a.id, c.id, b.id]})).await;
    assert_eq!(status, 422, "{refused}");
    assert_eq!(refused["code"], "plan_person_not_allowed");
    let (_, now) = get(&fx, &writer, n).await;
    assert_eq!(ids(&now), {
        let mut v = vec![a.id.to_string(), c.id.to_string()];
        v.sort();
        v
    });
}

#[tokio::test]
async fn limits() {
    let fx = setup().await;
    let writer = fx.member("dbt_plan_writer").await;

    // 11 assignees: 422 plan_too_many.
    let mut assignees = Vec::new();
    for _ in 0..11 {
        assignees.push(json!(fx.member("dbt_plan_reader").await.id));
    }
    let (status, body) = create(
        &fx,
        &writer,
        json!({"title": "Too many people", "assignees": assignees}),
    )
    .await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(body["code"], "plan_too_many");
    assert_eq!(body["details"]["field"], "assignees");
    assert_eq!(body["details"]["max"], 10);

    // 21 labels: 422 plan_too_many.
    let label_ids: Vec<Uuid> = sqlx::query_scalar(
        "INSERT INTO dbt.plan_labels (workspace_id, name) \
         SELECT $1, 'label-' || g FROM generate_series(1, 21) g RETURNING id",
    )
    .bind(fx.ws.0)
    .fetch_all(&fx.db.pool)
    .await
    .unwrap();
    assert_eq!(label_ids.len(), 21);
    let (status, body) = create(
        &fx,
        &writer,
        json!({"title": "Too many labels", "labels": label_ids}),
    )
    .await;
    assert_eq!(status, 422, "{body}");
    assert_eq!(body["code"], "plan_too_many");
    assert_eq!(body["details"]["field"], "labels");
    assert_eq!(body["details"]["max"], 20);
    assert_eq!(detail(&fx, 1).await, None, "no issue was written");

    // 20,001 rows: 409 plan_limit_reached.
    let full = setup().await;
    let full_writer = full.member("dbt_plan_writer").await;
    sqlx::query(
        "INSERT INTO dbt.plan_issues (workspace_id, number, title) \
         SELECT $1, g, 'seeded' FROM generate_series(1, 20000) g",
    )
    .bind(full.ws.0)
    .execute(&full.db.pool)
    .await
    .unwrap();
    let (status, body) = create(&full, &full_writer, json!({"title": "One too many"})).await;
    assert_eq!(status, 409, "{body}");
    assert_eq!(body["code"], "plan_limit_reached");
    let rows: i64 =
        sqlx::query_scalar("SELECT count(*) FROM dbt.plan_issues WHERE workspace_id = $1")
            .bind(full.ws.0)
            .fetch_one(&full.db.pool)
            .await
            .unwrap();
    assert_eq!(rows, 20000, "no row was written");

    // 61 writes a minute by one person: the 61st is 429.
    let rate = setup().await;
    let rate_writer = rate.member("dbt_plan_writer").await;
    for i in 1..=60 {
        let (status, body) =
            create(&rate, &rate_writer, json!({"title": format!("Write {i}")})).await;
        assert_eq!(status, 201, "write {i}: {body}");
    }
    let (status, body) = create(&rate, &rate_writer, json!({"title": "Write 61"})).await;
    assert_eq!(status, 429, "{body}");
}

#[tokio::test]
async fn unknown_references() {
    let fx = setup().await;
    let writer = fx.member("dbt_plan_writer").await;
    let other = setup().await;
    let other_writer = other.member("dbt_plan_writer").await;

    let label_other: Uuid = sqlx::query_scalar(
        "INSERT INTO dbt.plan_labels (workspace_id, name) VALUES ($1, 'other') RETURNING id",
    )
    .bind(other.ws.0)
    .fetch_one(&other.db.pool)
    .await
    .unwrap();
    let milestone_other: Uuid = sqlx::query_scalar(
        "INSERT INTO dbt.plan_milestones (workspace_id, title) VALUES ($1, 'other') RETURNING id",
    )
    .bind(other.ws.0)
    .fetch_one(&other.db.pool)
    .await
    .unwrap();
    let closed_milestone: Uuid = sqlx::query_scalar(
        "INSERT INTO dbt.plan_milestones (workspace_id, title, closed_at) \
         VALUES ($1, 'closed', now()) RETURNING id",
    )
    .bind(fx.ws.0)
    .fetch_one(&fx.db.pool)
    .await
    .unwrap();
    let random = Uuid::new_v4();

    let cases: Vec<(&str, Value, &str, Value)> = vec![
        (
            "parent",
            json!({"parent": 999}),
            "plan_parent_not_found",
            json!({"parent": 4}),
        ),
        (
            "label",
            json!({"labels": [random]}),
            "plan_label_not_found",
            json!({"labels": [label_other]}),
        ),
        (
            "milestone",
            json!({"milestone": random}),
            "plan_milestone_not_found",
            json!({"milestone": milestone_other}),
        ),
        (
            "closed milestone",
            json!({"milestone": random}),
            "plan_milestone_not_found",
            json!({"milestone": closed_milestone}),
        ),
        (
            "person",
            json!({"assignees": [random]}),
            "plan_person_not_allowed",
            json!({"assignees": [other_writer.id]}),
        ),
    ];
    // The other workspace has issue number 4, so a lookup by number without workspace_id finds it.
    for n in 1..=4 {
        create(&other, &other_writer, json!({"title": format!("B {n}")})).await;
    }
    let with = |extra: &Value| {
        let mut body = json!({"title": "Bad reference"});
        body.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        body
    };
    for (what, unknown_ref, want_code, elsewhere_ref) in cases {
        let (unknown_status, unknown_body) = create(&fx, &writer, with(&unknown_ref)).await;
        assert_eq!(unknown_status, 422, "{what}: {unknown_body}");
        assert_eq!(unknown_body["code"], want_code, "{what}: {unknown_body}");

        let (elsewhere_status, elsewhere_body) = create(&fx, &writer, with(&elsewhere_ref)).await;
        assert_eq!(
            (elsewhere_status, &elsewhere_body),
            (unknown_status, &unknown_body),
            "{what}: another workspace is the same answer as unknown"
        );
    }
}

#[tokio::test]
async fn delete_rules() {
    let fx = setup().await;
    let creator = fx.member("dbt_plan_writer").await;
    let other_writer = fx.member("dbt_plan_writer").await;
    let manager = fx.member("ws_admin").await;

    let (_, issue) = create(&fx, &creator, json!({"title": "Delete me"})).await;
    let n = issue["number"].as_i64().unwrap() as i32;

    // Another writer may not delete it.
    let (status, body) = delete(&fx, &other_writer, n).await;
    assert_eq!(status, 403, "{body}");
    assert_eq!(body["code"], "plan_not_author");

    // The creator deletes their own.
    let (status, body) = delete(&fx, &creator, n).await;
    assert_eq!(status, 204, "{body}");

    // Afterwards every route is 404, the same as an unknown issue.
    let (unknown_get, unknown_get_body) = get(&fx, &creator, 999).await;
    let (gone_get, gone_get_body) = get(&fx, &creator, n).await;
    assert_eq!((gone_get, gone_get_body), (unknown_get, unknown_get_body));
    assert_eq!(gone_get, 404);
    let (unknown_patch_status, unknown_patch_body) =
        patch(&fx, &creator, 999, json!({"status": "in_progress"})).await;
    let (gone_patch_status, gone_patch_body) =
        patch(&fx, &creator, n, json!({"status": "in_progress"})).await;
    assert_eq!(
        (gone_patch_status, gone_patch_body),
        (unknown_patch_status, unknown_patch_body)
    );
    let (unknown_delete, unknown_delete_body) = delete(&fx, &creator, 999).await;
    let (gone_delete, gone_delete_body) = delete(&fx, &creator, n).await;
    assert_eq!(
        (gone_delete, gone_delete_body),
        (unknown_delete, unknown_delete_body)
    );
    assert_eq!(gone_delete, 404);

    // Its number is not used again.
    let (_, next) = create(&fx, &creator, json!({"title": "Next"})).await;
    assert_eq!(next["number"], n + 1);

    // A manager deletes someone else's issue.
    let (status, body) = delete(&fx, &manager, n + 1).await;
    assert_eq!(status, 204, "{body}");
}

#[tokio::test]
async fn events_and_audit() {
    let fx = setup().await;
    let writer = fx.member("dbt_plan_writer").await;

    let label: Uuid = sqlx::query_scalar(
        "INSERT INTO dbt.plan_labels (workspace_id, name) VALUES ($1, 'bug') RETURNING id",
    )
    .bind(fx.ws.0)
    .fetch_one(&fx.db.pool)
    .await
    .unwrap();
    let milestone: Uuid = sqlx::query_scalar(
        "INSERT INTO dbt.plan_milestones (workspace_id, title) VALUES ($1, 'Sprint') RETURNING id",
    )
    .bind(fx.ws.0)
    .fetch_one(&fx.db.pool)
    .await
    .unwrap();
    fx.drain_audit().await;

    let secret_title = "Secret Title ZZZ";
    let secret_body = "Secret body QQQ";
    let (status, created) = create(
        &fx,
        &writer,
        json!({"title": secret_title, "description": secret_body}),
    )
    .await;
    assert_eq!(status, 201, "{created}");
    let n = created["number"].as_i64().unwrap() as i32;
    let id = issue_id(&fx, n).await;

    // One event per changed field.
    let (status, changed) = patch(
        &fx,
        &writer,
        n,
        json!({
            "title": "Renamed ZZZ",
            "description": "New QQQ",
            "type": "bug",
            "status": "in_progress",
            "milestone": milestone,
            "labels": [label],
            "text_version": 1,
        }),
    )
    .await;
    assert_eq!(status, 200, "{changed}");
    let evs = events(&fx, id).await;
    let names: Vec<String> = evs.iter().map(|(e, _)| e.clone()).collect();
    for want in [
        "renamed",
        "description_edited",
        "type_changed",
        "status_changed",
        "milestone_changed",
        "labeled",
    ] {
        assert_eq!(
            names.iter().filter(|e| *e == want).count(),
            1,
            "{want} once in {names:?}"
        );
    }
    assert_eq!(names.len(), 6, "{names:?}");

    // A PATCH that changes nothing writes no event and no updated_at.
    let before = detail(&fx, n).await.unwrap();
    let count_before = events(&fx, id).await.len();
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    let (status, same) = patch(&fx, &writer, n, json!({})).await;
    assert_eq!(status, 200, "{same}");
    let (status, same_title) = patch(
        &fx,
        &writer,
        n,
        json!({"title": "Renamed ZZZ", "text_version": 2}),
    )
    .await;
    assert_eq!(status, 200, "{same_title}");
    assert_eq!(
        events(&fx, id).await.len(),
        count_before,
        "no event on a no-op"
    );
    assert_eq!(
        detail(&fx, n).await.unwrap()["updated_at"],
        before["updated_at"],
        "updated_at is not touched on a no-op"
    );

    // Audit rows hold numbers and field names, never the title, text or a person's name.
    let (status, _) = delete(&fx, &writer, n).await;
    assert_eq!(status, 204);
    let audit = format!("{:?}", fx.drain_audit().await);
    for action in [
        "dbt_plan_issue:create",
        "dbt_plan_issue:update",
        "dbt_plan_issue:delete",
    ] {
        assert!(audit.contains(action), "{action} missing in {audit}");
    }
    assert!(
        !audit.contains(secret_title),
        "audit holds no title: {audit}"
    );
    assert!(!audit.contains(secret_body), "audit holds no text: {audit}");
    assert!(
        !audit.contains("Renamed ZZZ"),
        "audit holds no new title: {audit}"
    );
    assert!(
        !audit.contains("New QQQ"),
        "audit holds no new text: {audit}"
    );
}

#[tokio::test]
async fn cr_fields_follow_the_reader() {
    let fx = setup().await;
    let writer = fx.member("dbt_plan_writer").await;
    let nocr = fx.member("dbt_plan_writer_nocr").await;
    let reader = fx.member("dbt_plan_reader").await;

    // A project, a change request and a linked issue.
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
         VALUES ($1, 'shop', 'https://git.example.test/acme/shop.git', $2, 'dev') RETURNING id",
    )
    .bind(fx.ws.0)
    .bind(db_id)
    .fetch_one(&fx.db.pool)
    .await
    .unwrap();
    let cr: Uuid = sqlx::query_scalar(
        "INSERT INTO dbt.change_requests \
           (project_id, number, title, head_branch, base_branch, head_sha, host_url, author_login, status) \
         VALUES ($1, 50, 'Book refunds', 'b', 'main', $2, 'https://git.example.test/acme/shop/pull/50', 'octo', 'open') \
         RETURNING id",
    )
    .bind(project)
    .bind("a".repeat(40))
    .fetch_one(&fx.db.pool)
    .await
    .unwrap();

    let (status, parent) = create(&fx, &writer, json!({"title": "Parent"})).await;
    assert_eq!(status, 201, "{parent}");
    let pn = parent["number"].as_i64().unwrap() as i32;
    let (status, child) = create(&fx, &writer, json!({"title": "Child", "parent": pn})).await;
    assert_eq!(status, 201, "{child}");
    let cn = child["number"].as_i64().unwrap() as i32;
    let child_id = issue_id(&fx, cn).await;
    sqlx::query(
        "INSERT INTO dbt.plan_links \
           (issue_id, change_request_id, project_id, workspace_id, source) \
         VALUES ($1, $2, $3, $4, 'person')",
    )
    .bind(child_id)
    .bind(cr)
    .bind(project)
    .bind(fx.ws.0)
    .execute(&fx.db.pool)
    .await
    .unwrap();

    // With dbt:cr:read the detail, the children list and every write answer carry the pull request.
    let (status, cr_view) = get(&fx, &writer, pn).await;
    assert_eq!(status, 200, "{cr_view}");
    let linked = &cr_view["children"][0];
    assert_eq!(linked["pull_requests_count"], 1);
    let pulls = linked["pull_requests"]
        .as_array()
        .expect("a list with cr read");
    assert_eq!(pulls.len(), 1);
    assert_eq!(pulls[0]["project"]["id"], project.to_string());
    assert_eq!(pulls[0]["project"]["name"], "shop");
    assert_eq!(pulls[0]["number"], 50);
    assert_eq!(pulls[0]["title"], "Book refunds");
    assert_eq!(pulls[0]["state"], "open");
    assert_eq!(pulls[0]["delivery"], Value::Null);
    assert_eq!(pulls[0]["reverted_by"], Value::Null);
    assert_eq!(pulls[0]["from_description"], false);
    assert!(pulls[0]["href"].as_str().unwrap().contains("/changes/"));

    let (status, write_view) = patch(&fx, &writer, cn, json!({"status": "in_progress"})).await;
    assert_eq!(status, 200, "{write_view}");
    assert_eq!(write_view["pull_requests"].as_array().unwrap().len(), 1);

    // Without dbt:cr:read: null in the list of the parent, in the detail and in every write answer.
    let (status, no_cr_view) = get(&fx, &nocr, pn).await;
    assert_eq!(status, 200, "{no_cr_view}");
    let linked = &no_cr_view["children"][0];
    assert_eq!(linked["pull_requests"], Value::Null);
    assert_eq!(linked["pull_requests_count"], 1);

    let (status, no_cr_detail) = get(&fx, &nocr, cn).await;
    assert_eq!(status, 200, "{no_cr_detail}");
    assert_eq!(no_cr_detail["pull_requests"], Value::Null);
    assert_eq!(no_cr_detail["pull_requests_count"], 1);

    let (status, no_cr_patch) = patch(&fx, &nocr, cn, json!({"status": "in_review"})).await;
    assert_eq!(status, 200, "{no_cr_patch}");
    assert_eq!(no_cr_patch["pull_requests"], Value::Null);
    assert_eq!(no_cr_patch["pull_requests_count"], 1);

    let (status, no_cr_create) = create(&fx, &nocr, json!({"title": "No cr reader"})).await;
    assert_eq!(status, 201, "{no_cr_create}");
    assert_eq!(no_cr_create["pull_requests"], Value::Null);
    assert_eq!(no_cr_create["pull_requests_count"], 0);

    // A plain reader never sees the pull request either.
    let (status, reader_view) = get(&fx, &reader, cn).await;
    assert_eq!(status, 200, "{reader_view}");
    assert_eq!(reader_view["pull_requests"], Value::Null);
    assert_eq!(reader_view["pull_requests_count"], 1);
}

#[tokio::test]
async fn viewer_flags() {
    let fx = setup().await;
    let creator = fx.member("dbt_plan_writer").await;
    let other_writer = fx.member("dbt_plan_writer").await;
    let nocr = fx.member("dbt_plan_writer_nocr").await;
    let reader = fx.member("dbt_plan_reader").await;
    let manager = fx.member("ws_admin").await;

    let (_, issue) = create(&fx, &creator, json!({"title": "Flags"})).await;
    let n = issue["number"].as_i64().unwrap() as i32;

    let flags = |v: &Value| {
        (
            v["viewer"]["can_edit"].as_bool().unwrap(),
            v["viewer"]["can_delete"].as_bool().unwrap(),
            v["viewer"]["can_link"].as_bool().unwrap(),
            v["viewer"]["can_create_branch"].as_bool().unwrap(),
        )
    };

    let (_, v) = get(&fx, &reader, n).await;
    assert_eq!(flags(&v), (false, false, false, false), "reader");
    let (_, v) = get(&fx, &creator, n).await;
    assert_eq!(flags(&v), (true, true, true, false), "creator");
    let (_, v) = get(&fx, &other_writer, n).await;
    assert_eq!(flags(&v), (true, false, true, false), "another writer");
    let (_, v) = get(&fx, &manager, n).await;
    assert_eq!(flags(&v), (true, true, true, false), "manager");
    let (_, v) = get(&fx, &nocr, n).await;
    assert_eq!(
        flags(&v),
        (true, false, false, false),
        "writer without cr read"
    );
}

#[tokio::test]
async fn query_count_is_fixed() {
    // The counter sees a known query.
    let fx = setup().await;
    let (_, known) = count_statements(async {
        sqlx::query_scalar::<_, i32>("SELECT 1")
            .fetch_one(&fx.db.pool)
            .await
            .unwrap()
    })
    .await;
    assert_eq!(known, 1, "the statement counter sees a known query");

    let writer = fx.member("dbt_plan_writer").await;
    let (_, parent) = create(&fx, &writer, json!({"title": "Parent"})).await;
    let pn = parent["number"].as_i64().unwrap() as i32;
    create(&fx, &writer, json!({"title": "One child", "parent": pn})).await;
    let (_, parent_many) = create(&fx, &writer, json!({"title": "Parent many"})).await;
    let mn = parent_many["number"].as_i64().unwrap() as i32;
    let filler = fx.member("dbt_plan_writer").await;
    for i in 0..60 {
        let (status, body) = create(
            &fx,
            &filler,
            json!({"title": format!("Child {i}"), "parent": mn}),
        )
        .await;
        assert_eq!(status, 201, "{body}");
    }

    let ((s1, _), one_child) = count_statements(get(&fx, &writer, pn)).await;
    assert_eq!(s1, 200);
    let ((s2, _), sixty_children) = count_statements(get(&fx, &writer, mn)).await;
    assert_eq!(s2, 200);
    assert!(one_child > 0, "the counter saw the request");
    assert_eq!(
        one_child, sixty_children,
        "the same number of statements for 1 and 60 children"
    );
}

/// One captured statement: the thread that emitted it and its text.
type Captured = (std::thread::ThreadId, String);
type QueryLog = std::sync::Mutex<Vec<Captured>>;

/// Every `sqlx::query` statement of this process, with the thread that emitted it. A global
/// subscriber is installed once so parallel tests cannot hide the callsite from each other.
static QUERY_LOG: std::sync::OnceLock<std::sync::Arc<QueryLog>> = std::sync::OnceLock::new();

#[derive(Clone)]
struct QueryCapture(std::sync::Arc<QueryLog>);

impl<S> tracing_subscriber::Layer<S> for QueryCapture
where
    S: tracing::Subscriber + for<'a> tracing_subscriber::registry::LookupSpan<'a>,
{
    fn on_event(
        &self,
        event: &tracing::Event<'_>,
        _ctx: tracing_subscriber::layer::Context<'_, S>,
    ) {
        if event.metadata().target() != "sqlx::query" {
            return;
        }
        struct Sql(String);
        impl tracing::field::Visit for Sql {
            fn record_debug(&mut self, f: &tracing::field::Field, v: &dyn std::fmt::Debug) {
                if matches!(f.name(), "summary" | "db.statement") {
                    self.0.push_str(&format!("{v:?} "));
                }
            }
            fn record_str(&mut self, f: &tracing::field::Field, v: &str) {
                if matches!(f.name(), "summary" | "db.statement") {
                    self.0.push_str(v);
                    self.0.push(' ');
                }
            }
        }
        let mut sql = Sql(String::new());
        event.record(&mut sql);
        self.0
            .lock()
            .unwrap()
            .push((std::thread::current().id(), sql.0));
    }
}

fn install_query_capture() {
    use tracing_subscriber::layer::SubscriberExt;
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let seen = QUERY_LOG
            .get_or_init(|| std::sync::Arc::new(std::sync::Mutex::new(Vec::new())))
            .clone();
        let subscriber =
            tracing_subscriber::registry().with(tracing_subscriber::Layer::with_filter(
                QueryCapture(seen),
                tracing_subscriber::filter::Targets::new()
                    .with_target("sqlx::query", tracing::Level::TRACE),
            ));
        let _ = tracing::subscriber::set_global_default(subscriber);
    });
}

/// Runs `fut` and counts the statements its thread emitted.
async fn count_statements<T>(fut: impl std::future::Future<Output = T>) -> (T, usize) {
    install_query_capture();
    let me = std::thread::current().id();
    let log = QUERY_LOG.get().expect("installed");
    let before = log
        .lock()
        .unwrap()
        .iter()
        .filter(|(thread, _)| *thread == me)
        .count();
    let out = fut.await;
    let after = log
        .lock()
        .unwrap()
        .iter()
        .filter(|(thread, _)| *thread == me)
        .count();
    (out, after - before)
}
