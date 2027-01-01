//! Search, issue list and board of the planning API (slice A10, T2b): spec 9.3 and operations
//! 1, 10 and 11. The parser examples are shared in `tests/fixtures/plan_search.json`.

mod common;

use axum::http::StatusCode;
use chrono::{DateTime, Duration, Utc};
use common::{Fixture, User};
use egret_dbt::planning::errors::PlanError;
use egret_dbt::planning::search;
use serde_json::{json, Value};
use uuid::Uuid;

async fn setup() -> Fixture {
    let fx = Fixture::new().await;
    fx.set_feature(true).await;
    fx
}

fn query(pairs: &[(&str, &str)]) -> String {
    let mut s = url::form_urlencoded::Serializer::new(String::new());
    for (k, v) in pairs {
        s.append_pair(k, v);
    }
    let text = s.finish();
    if text.is_empty() {
        String::new()
    } else {
        format!("?{text}")
    }
}

async fn list(fx: &Fixture, who: &User, pairs: &[(&str, &str)]) -> (StatusCode, Value) {
    fx.send(
        "GET",
        &format!("/plan/issues{}", query(pairs)),
        Some(who),
        true,
    )
    .await
}

async fn list_q(fx: &Fixture, who: &User, q: &str) -> (StatusCode, Value) {
    list(fx, who, &[("q", q), ("limit", "100")]).await
}

async fn list_page(
    fx: &Fixture,
    who: &User,
    q: &str,
    cursor: &str,
    limit: &str,
) -> (StatusCode, Value) {
    list(fx, who, &[("q", q), ("cursor", cursor), ("limit", limit)]).await
}

async fn board(fx: &Fixture, who: &User, q: Option<&str>) -> (StatusCode, Value) {
    match q {
        Some(q) => {
            fx.send(
                "GET",
                &format!("/plan/board{}", query(&[("q", q)])),
                Some(who),
                true,
            )
            .await
        }
        None => fx.send("GET", "/plan/board", Some(who), true).await,
    }
}

async fn rename_board(fx: &Fixture, who: &User, body: Value) -> (StatusCode, Value) {
    fx.send_json("PATCH", "/plan/board", Some(who), true, &body.to_string())
        .await
}

async fn create(fx: &Fixture, who: &User, body: Value) -> (StatusCode, Value) {
    fx.send_json("POST", "/plan/issues", Some(who), true, &body.to_string())
        .await
}

fn numbers(body: &Value) -> Vec<i32> {
    body["items"]
        .as_array()
        .unwrap_or_else(|| panic!("no items: {body}"))
        .iter()
        .map(|i| i["number"].as_i64().unwrap() as i32)
        .collect()
}

fn sorted_numbers(body: &Value) -> Vec<i32> {
    let mut v = numbers(body);
    v.sort_unstable();
    v
}

async fn set_name(fx: &Fixture, id: Uuid, name: &str) {
    sqlx::query("UPDATE users SET name = $2 WHERE id = $1")
        .bind(id)
        .bind(name)
        .execute(&fx.db.pool)
        .await
        .unwrap();
}

async fn seed_label(fx: &Fixture, name: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO dbt.plan_labels (workspace_id, name) VALUES ($1, $2) RETURNING id",
    )
    .bind(fx.ws.0)
    .bind(name)
    .fetch_one(&fx.db.pool)
    .await
    .unwrap()
}

async fn seed_milestone(fx: &Fixture, title: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO dbt.plan_milestones (workspace_id, title) VALUES ($1, $2) RETURNING id",
    )
    .bind(fx.ws.0)
    .bind(title)
    .fetch_one(&fx.db.pool)
    .await
    .unwrap()
}

async fn issue_id(fx: &Fixture, number: i32) -> Uuid {
    sqlx::query_scalar("SELECT id FROM dbt.plan_issues WHERE workspace_id = $1 AND number = $2")
        .bind(fx.ws.0)
        .bind(number)
        .fetch_one(&fx.db.pool)
        .await
        .unwrap()
}

#[allow(clippy::too_many_arguments)]
async fn insert_issue(
    fx: &Fixture,
    number: i32,
    title: &str,
    status: &str,
    reason: Option<&str>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    type_: Option<&str>,
) -> Uuid {
    let closed_at = (status == "done").then_some(created_at);
    sqlx::query_scalar(
        "INSERT INTO dbt.plan_issues \
           (workspace_id, number, title, status, close_reason, closed_at, type, \
            created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) RETURNING id",
    )
    .bind(fx.ws.0)
    .bind(number)
    .bind(title)
    .bind(status)
    .bind(reason)
    .bind(closed_at)
    .bind(type_)
    .bind(created_at)
    .bind(updated_at)
    .fetch_one(&fx.db.pool)
    .await
    .unwrap()
}

// ── Parser (spec 9.3, shared fixture) ───────────────────────────────────────

#[test]
fn every_example_parses() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/plan_search.json"
    );
    let text = std::fs::read_to_string(path).expect("read plan_search.json");
    let rows: Vec<Value> = serde_json::from_str(&text).expect("plan_search.json is valid JSON");
    for row in &rows {
        let q = row["q"].as_str().expect("q is a string");
        if let Some(want) = row.get("want") {
            let got = search::parse(q).unwrap_or_else(|e| panic!("{q:?} must parse, got {e:?}"));
            let got = serde_json::to_value(&got).expect("serialise Search");
            assert_eq!(&got, want, "parse({q:?})");
        } else if let Some(error) = row.get("error") {
            match search::parse(q) {
                Err(PlanError::Search { term }) => {
                    assert_eq!(term, error["term"].as_str().unwrap(), "term of {q:?}");
                }
                other => panic!("{q:?} must be {error}, got {other:?}"),
            }
        } else {
            panic!("row without want or error: {q:?}");
        }
    }
}

#[test]
fn duplicate_words_and_terms_are_dropped_and_at_most_twenty_count() {
    let s = search::parse("Foo foo label:bug label:BUG no:label no:label").unwrap();
    assert_eq!(s.words, vec!["Foo"], "{s:?}");
    assert_eq!(s.labels, vec![vec!["bug"]], "{s:?}");
    assert_eq!(s.no.len(), 1, "{s:?}");
    assert!(search::parse(&"a ".repeat(250)).is_ok());
    assert!(search::parse(&"label:a ".repeat(62)).is_ok());
    let q20 = (1..=20)
        .map(|i| format!("w{i}"))
        .collect::<Vec<_>>()
        .join(" ");
    assert!(search::parse(&q20).is_ok());
    let q21 = (1..=21)
        .map(|i| format!("w{i}"))
        .collect::<Vec<_>>()
        .join(" ");
    let err = search::parse(&q21).expect_err("21 different terms must be refused");
    assert_eq!(err.code(), "plan_search_invalid");
    assert!(err.message().contains("20"), "{err:?}");
}

#[tokio::test]
async fn nul_in_a_search_is_refused_not_a_server_error() {
    let fx = setup().await;
    let writer = fx.member("dbt_plan_writer").await;
    for q in [
        "\0",
        "label:\0",
        "milestone:\0",
        "assignee:x\0",
        "author:x\0",
        "foo:\0",
    ] {
        let (s, b) = list_q(&fx, &writer, q).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "list {q:?}: {b}");
        assert_eq!(b["code"], "plan_search_invalid", "list {q:?}: {b}");
        let (s, b) = board(&fx, &writer, Some(q)).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "board {q:?}: {b}");
        assert_eq!(b["code"], "plan_search_invalid", "board {q:?}: {b}");
    }
}

#[tokio::test]
async fn too_many_terms_is_a_plain_search_error() {
    let fx = setup().await;
    let writer = fx.member("dbt_plan_writer").await;
    let q21 = (1..=21)
        .map(|i| format!("w{i}"))
        .collect::<Vec<_>>()
        .join(" ");
    let (s, b) = list_q(&fx, &writer, &q21).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
    assert_eq!(b["code"], "plan_search_invalid", "{b}");
    assert!(b["error"].as_str().unwrap_or("").contains("20"), "{b}");
    let (s, b) = board(&fx, &writer, Some(&q21)).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
    assert_eq!(b["code"], "plan_search_invalid", "{b}");
    // Repeated words and terms are one term, not many.
    let (s, b) = list_q(&fx, &writer, &"a ".repeat(250)).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, b) = board(&fx, &writer, Some(&"label:a ".repeat(62))).await;
    assert_eq!(s, StatusCode::OK, "{b}");
}

#[tokio::test]
async fn a_word_key_matches_the_number_or_the_title_and_two_keys_all_hold() {
    let fx = setup().await;
    let writer = fx.member("dbt_plan_writer").await;
    for title in [
        "plain one",
        "mentions EG-1 here",
        "mentions EG-2 as well",
        "links EG-1 and EG-2",
    ] {
        let (s, b) = create(&fx, &writer, json!({"title": title})).await;
        assert_eq!(s, StatusCode::CREATED, "{b}");
    }
    let (s, b) = list_q(&fx, &writer, "EG-1").await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(sorted_numbers(&b), vec![1, 2, 4], "{b}");
    let (s, b) = list_q(&fx, &writer, "EG-2").await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(sorted_numbers(&b), vec![2, 3, 4], "{b}");
    let (s, b) = list_q(&fx, &writer, "EG-1 EG-2").await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(sorted_numbers(&b), vec![2, 4], "{b}");
    // `#9` never matches EG-9.
    let (s, b) = list_q(&fx, &writer, "#1").await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert!(numbers(&b).is_empty(), "{b}");
}

#[tokio::test]
async fn cursor_micros_outside_years_1970_to_9999_are_invalid() {
    let fx = setup().await;
    let writer = fx.member("dbt_plan_writer").await;
    for i in 1..=3 {
        let (s, b) = create(&fx, &writer, json!({"title": format!("Word {i}")})).await;
        assert_eq!(s, StatusCode::CREATED, "{b}");
    }
    let (s, first) = list(&fx, &writer, &[("q", "Word"), ("limit", "1")]).await;
    assert_eq!(s, StatusCode::OK, "{first}");
    let cursor = first["next_cursor"].as_str().expect("a cursor").to_string();
    let (fp, rest) = cursor.split_once('.').expect("fp.micros.id");
    let (_, id) = rest.split_once('.').expect("micros.id");
    for micros in [
        "-1",
        "-211900000000000000",
        "-300000000000000000",
        "-8000000000000000000",
        "300000000000000000",
        "1000000000000000000",
    ] {
        let bad = format!("{fp}.{micros}.{id}");
        let (s, b) = list_page(&fx, &writer, "Word", &bad, "10").await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "micros {micros}: {b}");
        assert_eq!(b["code"], "invalid_cursor", "micros {micros}: {b}");
    }
    let end = chrono::DateTime::parse_from_rfc3339("9999-12-31T23:59:59.999999Z")
        .unwrap()
        .timestamp_micros();
    for micros in ["0".to_string(), end.to_string()] {
        let good = format!("{fp}.{micros}.{id}");
        let (s, b) = list_page(&fx, &writer, "Word", &good, "10").await;
        assert_eq!(s, StatusCode::OK, "micros {micros}: {b}");
    }
}

#[tokio::test]
async fn a_search_that_runs_too_long_is_a_plain_retryable_error() {
    // This test locks `dbt.plan_issues` for over five seconds; under plain `cargo test` every
    // other planning_list test shares the binary's database and would wait on that lock, so it
    // gets a database of its own.
    let Some(private) = egret_test_db::fresh().await else {
        return;
    };
    let fx = Fixture::new_on(private.url()).await;
    fx.set_feature(true).await;
    let writer = fx.member("dbt_plan_writer").await;
    let (s, b) = create(&fx, &writer, json!({"title": "Word slow"})).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let mut lock = fx.db.pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE dbt.plan_issues IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *lock)
        .await
        .unwrap();
    let release = tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(5600)).await;
        let _ = lock.rollback().await;
    });
    let ((s_list, b_list), (s_board, b_board)) =
        tokio::join!(list_q(&fx, &writer, "Word"), board(&fx, &writer, None));
    release.await.unwrap();
    for (what, status, body) in [("list", s_list, &b_list), ("board", s_board, &b_board)] {
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{what}: {body}");
        assert_eq!(body["code"], "plan_search_timeout", "{what}: {body}");
        assert!(
            body["error"]
                .as_str()
                .is_some_and(|e| !e.is_empty() && e != "internal error"),
            "{what}: {body}"
        );
    }
}

// ── List filters ────────────────────────────────────────────────────────────

#[tokio::test]
async fn each_term_on_forty_issues() {
    let fx = setup().await;
    let writer_a = fx.member("dbt_plan_writer").await;
    let writer_b = fx.member("dbt_plan_writer").await;
    set_name(&fx, writer_a.id, "Alice").await;
    set_name(&fx, writer_b.id, "Bob").await;
    let minh = fx.member("dbt_plan_reader").await;
    set_name(&fx, minh.id, "Minh").await;

    let lab_bug = seed_label(&fx, "bug").await;
    let lab_urgent = seed_label(&fx, "urgent").await;
    let lab_frontend = seed_label(&fx, "frontend").await;
    let sprint = seed_milestone(&fx, "Sprint 1").await;
    let jan = seed_milestone(&fx, "2027-01").await;

    let mut made = 0;
    for i in 1..=40i32 {
        let author = if i % 2 == 0 { &writer_a } else { &writer_b };
        let status = match i % 4 {
            0 => "done",
            1 => "todo",
            2 => "in_progress",
            _ => "in_review",
        };
        let reason = if status == "done" {
            match (i / 4) % 3 {
                1 => "completed",
                2 => "not_planned",
                _ => "duplicate",
            }
        } else {
            ""
        };
        let type_: Option<&str> = match i % 5 {
            0 => None,
            1 | 4 => Some("bug"),
            2 => Some("feature"),
            _ => Some("task"),
        };
        let mut title = format!("Item {i:02} {}", if i % 2 == 0 { "blue" } else { "red" });
        if i % 3 == 0 {
            title.push_str(" green");
        }
        if i == 9 {
            title = "hotfix".into();
        }
        let mut labels = Vec::new();
        if i % 3 == 0 {
            labels.push(lab_bug);
        }
        if i % 5 == 0 {
            labels.push(lab_urgent);
        }
        if i % 7 == 0 {
            labels.push(lab_frontend);
        }
        let mut assignees = Vec::new();
        if i % 2 == 0 {
            assignees.push(writer_a.id);
        }
        if i % 3 == 0 {
            assignees.push(minh.id);
        }
        let milestone = match i % 4 {
            0 => Some(sprint),
            2 => Some(jan),
            _ => None,
        };
        let mut body = json!({
            "title": title,
            "status": status,
            "labels": labels,
            "assignees": assignees,
        });
        if let Some(t) = type_ {
            body["type"] = json!(t);
        }
        if let Some(m) = milestone {
            body["milestone"] = json!(m);
        }
        if i == 2 || i == 3 {
            body["parent"] = json!(1);
        }
        let (s, created) = create(&fx, author, body).await;
        assert_eq!(s, StatusCode::CREATED, "{i}: {created}");
        assert_eq!(created["number"], i);
        if status == "done" && reason != "completed" {
            let (s, changed) = fx
                .send_json(
                    "PATCH",
                    &format!("/plan/issues/{i}"),
                    Some(author),
                    true,
                    &json!({"close_reason": reason}).to_string(),
                )
                .await;
            assert_eq!(s, StatusCode::OK, "{i}: {changed}");
        }
        made += 1;
    }
    assert_eq!(made, 40);

    let done: Vec<i32> = (1..=40).filter(|i| i % 4 == 0).collect();
    let in_progress: Vec<i32> = (1..=40).filter(|i| i % 4 == 2).collect();
    let in_review: Vec<i32> = (1..=40).filter(|i| i % 4 == 3).collect();
    let todo: Vec<i32> = (1..=40).filter(|i| i % 4 == 1).collect();
    let bug_type: Vec<i32> = (1..=40).filter(|i| i % 5 == 1 || i % 5 == 4).collect();
    let no_type: Vec<i32> = (1..=40).filter(|i| i % 5 == 0).collect();
    let no_label: Vec<i32> = (1..=40)
        .filter(|i| i % 3 != 0 && i % 5 != 0 && i % 7 != 0)
        .collect();
    let no_assignee: Vec<i32> = (1..=40).filter(|i| i % 2 != 0 && i % 3 != 0).collect();
    let no_milestone: Vec<i32> = (1..=40).filter(|i| i % 4 == 1 || i % 4 == 3).collect();
    let no_parent: Vec<i32> = (1..=40).filter(|i| *i != 2 && *i != 3).collect();
    // Every issue without a type carries the "urgent" label (multiples of 5), so no label and
    // no type together find nothing.
    let no_label_nor_type: Vec<i32> = Vec::new();

    let check = |body: &Value, want: &[i32], what: &str| {
        let got = sorted_numbers(body);
        let mut expected = want.to_vec();
        expected.sort_unstable();
        assert_eq!(got, expected, "{what}: {body}");
    };

    let (s, body) = list_q(&fx, &writer_a, "").await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_eq!(numbers(&body).len(), 40);
    assert_eq!(body["open"], 30, "{body}");
    assert_eq!(body["closed"], 10, "{body}");

    for (q, want) in [
        (
            "is:open",
            (1..=40).filter(|i| i % 4 != 0).collect::<Vec<_>>(),
        ),
        ("is:closed", done.clone()),
        ("status:todo", todo.clone()),
        ("status:in-progress", in_progress.clone()),
        ("status:in-review", in_review.clone()),
        ("status:done", done.clone()),
        ("reason:completed", vec![4, 16, 28, 40]),
        ("reason:\"not planned\"", vec![8, 20, 32]),
        ("reason:duplicate", vec![12, 24, 36]),
        ("type:bug", bug_type.clone()),
        ("type:feature", (1..=40).filter(|i| i % 5 == 2).collect()),
        ("type:task", (1..=40).filter(|i| i % 5 == 3).collect()),
        ("label:bug", (1..=40).filter(|i| i % 3 == 0).collect()),
        ("label:bug label:urgent", vec![15, 30]),
        ("label:a,b" /* unknown names */, Vec::new()),
        (
            "label:bug,frontend",
            (1..=40).filter(|i| i % 3 == 0 || i % 7 == 0).collect(),
        ),
        (
            "milestone:\"Sprint 1\"",
            (1..=40).filter(|i| i % 4 == 0).collect(),
        ),
        (
            "milestone:2027-01",
            (1..=40).filter(|i| i % 4 == 2).collect(),
        ),
        ("assignee:@me", (1..=40).filter(|i| i % 2 == 0).collect()),
        ("assignee:Alice", (1..=40).filter(|i| i % 2 == 0).collect()),
        ("assignee:Minh", (1..=40).filter(|i| i % 3 == 0).collect()),
        ("author:@me", (1..=40).filter(|i| i % 2 == 0).collect()),
        ("author:Bob", (1..=40).filter(|i| i % 2 == 1).collect()),
        ("parent:EG-1", vec![2, 3]),
        ("no:label", no_label.clone()),
        ("no:assignee", no_assignee.clone()),
        ("no:milestone", no_milestone.clone()),
        ("no:type", no_type.clone()),
        ("no:parent", no_parent.clone()),
        ("no:label no:type", no_label_nor_type.clone()),
        ("blue", (1..=40).filter(|i| i % 2 == 0).collect()),
        (
            "green",
            (1..=40).filter(|i| i % 3 == 0 && *i != 9).collect(),
        ),
        ("blue green", (1..=40).filter(|i| i % 6 == 0).collect()),
        ("hotfix EG-9", vec![9]),
        ("list EG-9", Vec::new()),
    ] {
        let (s, body) = list_q(&fx, &writer_a, q).await;
        assert_eq!(s, StatusCode::OK, "{q}: {body}");
        check(&body, &want, q);
    }

    // #9 is GitHub's number and never matches EG-9; EG-9 and eg-9 do.
    let (_, body) = list_q(&fx, &writer_a, "#9").await;
    assert!(numbers(&body).is_empty(), "{body}");
    let (_, body) = list_q(&fx, &writer_a, "EG-9").await;
    assert_eq!(numbers(&body), vec![9], "{body}");
    let (_, body) = list_q(&fx, &writer_a, "eg-9").await;
    assert_eq!(numbers(&body), vec![9], "{body}");
    let (_, body) = list_q(&fx, &writer_a, "EG-09").await;
    assert!(numbers(&body).is_empty(), "{body}");

    // A name with spaces and the id the screen sends for it both find the person.
    set_name(&fx, minh.id, "Minh Nguyen").await;
    let (_, body) = list_q(&fx, &writer_a, "assignee:\"Minh Nguyen\"").await;
    assert_eq!(
        sorted_numbers(&body),
        (1..=40).filter(|i| i % 3 == 0).collect::<Vec<_>>()
    );
    let (_, body) = list_q(&fx, &writer_a, &format!("assignee:{}", minh.id)).await;
    assert_eq!(
        sorted_numbers(&body),
        (1..=40).filter(|i| i % 3 == 0).collect::<Vec<_>>()
    );

    // Sort orders from the response's own timestamps.
    for (q, descending, field) in [
        ("sort:created-desc", true, "created_at"),
        ("sort:created-asc", false, "created_at"),
        ("sort:updated-desc", true, "updated_at"),
        ("sort:updated-asc", false, "updated_at"),
    ] {
        let (s, body) = list_q(&fx, &writer_a, q).await;
        assert_eq!(s, StatusCode::OK, "{q}: {body}");
        let ts: Vec<DateTime<Utc>> = body["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| serde_json::from_value(i[field].clone()).unwrap())
            .collect();
        assert_eq!(ts.len(), 40, "{q}");
        for pair in ts.windows(2) {
            if descending {
                assert!(pair[0] >= pair[1], "{q} not descending: {ts:?}");
            } else {
                assert!(pair[0] <= pair[1], "{q} not ascending: {ts:?}");
            }
        }
    }
}

#[tokio::test]
async fn percent_and_underscore_are_characters() {
    let fx = setup().await;
    let writer = fx.member("dbt_plan_writer").await;
    for title in ["100% done", "1000 done", "a_b", "axb", "back\\slash"] {
        let (s, body) = create(&fx, &writer, json!({"title": title})).await;
        assert_eq!(s, StatusCode::CREATED, "{body}");
    }
    let want = |q: &str, nums: Vec<i32>| {
        let fx = &fx;
        let writer = &writer;
        let q = q.to_string();
        async move {
            let (s, body) = list_q(fx, writer, &q).await;
            assert_eq!(s, StatusCode::OK, "{q}: {body}");
            assert_eq!(sorted_numbers(&body), nums, "{q}");
        }
    };
    want("%", vec![1]).await;
    want("_", vec![3]).await;
    want("a_b", vec![3]).await;
    want("\\", vec![5]).await;
    // A value that looks like SQL is data, not a predicate or an error.
    want("%' OR 1=1 --", Vec::new()).await;
    let (s, body) = list_q(&fx, &writer, "label:%").await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert!(numbers(&body).is_empty(), "{body}");
}

#[tokio::test]
async fn counts_ignore_state() {
    let fx = setup().await;
    let writer = fx.member("dbt_plan_writer").await;
    let label = seed_label(&fx, "bug").await;
    for (i, status, reason) in [
        ("Open one", "todo", None),
        ("Open two", "in_progress", None),
        ("Open three", "in_review", None),
        ("Closed one", "done", Some("completed")),
        ("Closed two", "done", Some("duplicate")),
    ] {
        let mut body = json!({"title": i, "status": status});
        if status == "done" {
            body["status"] = json!("done");
        }
        let (s, b) = create(&fx, &writer, body).await;
        assert_eq!(s, StatusCode::CREATED, "{b}");
        if let Some(r) = reason {
            if r != "completed" {
                let (s, changed) = fx
                    .send_json(
                        "PATCH",
                        &format!("/plan/issues/{}", b["number"]),
                        Some(&writer),
                        true,
                        &json!({"close_reason": r}).to_string(),
                    )
                    .await;
                assert_eq!(s, StatusCode::OK, "{changed}");
            }
        }
    }
    let first_id = issue_id(&fx, 1).await;
    sqlx::query(
        "INSERT INTO dbt.plan_issue_labels (issue_id, label_id, workspace_id) \
         VALUES ($1, $2, $3)",
    )
    .bind(first_id)
    .bind(label)
    .bind(fx.ws.0)
    .execute(&fx.db.pool)
    .await
    .unwrap();

    for q in [
        "",
        "is:open",
        "is:closed",
        "status:todo",
        "reason:duplicate",
    ] {
        let (s, body) = list_q(&fx, &writer, q).await;
        assert_eq!(s, StatusCode::OK, "{q}: {body}");
        assert_eq!(
            body["open"], 3,
            "{q}: counts ignore is:/status:/reason/: {body}"
        );
        assert_eq!(body["closed"], 2, "{q}: {body}");
    }
    // But the items respect them, and the other terms still filter both counts and items.
    let (_, body) = list_q(&fx, &writer, "is:closed").await;
    assert_eq!(numbers(&body).len(), 2, "{body}");
    let (_, body) = list_q(&fx, &writer, "status:in_review").await;
    assert_eq!(numbers(&body), vec![3], "{body}");
    let (_, body) = list_q(&fx, &writer, "label:bug is:open").await;
    assert_eq!(numbers(&body), vec![1], "{body}");
    assert_eq!(body["open"], 1, "{body}");
    assert_eq!(body["closed"], 0, "{body}");
}

#[tokio::test]
async fn a_name_shared_by_two_people() {
    let fx = setup().await;
    let writer = fx.member("dbt_plan_writer").await;
    let one = fx.member("dbt_plan_reader").await;
    let two = fx.member("dbt_plan_reader").await;
    set_name(&fx, one.id, "Minh").await;
    set_name(&fx, two.id, "Minh").await;
    let (s, a) = create(&fx, &writer, json!({"title": "One", "assignees": [one.id]})).await;
    assert_eq!(s, StatusCode::CREATED, "{a}");
    let (s, b) = create(&fx, &writer, json!({"title": "Two", "assignees": [two.id]})).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let (s, c) = create(&fx, &writer, json!({"title": "Three"})).await;
    assert_eq!(s, StatusCode::CREATED, "{c}");

    let (s, body) = list_q(&fx, &writer, "assignee:Minh").await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_eq!(sorted_numbers(&body), vec![1, 2], "{body}");
    let (_, body) = list_q(&fx, &writer, &format!("assignee:{}", one.id)).await;
    assert_eq!(numbers(&body), vec![1], "{body}");
    let (_, body) = list_q(&fx, &writer, &format!("assignee:{}", two.id)).await;
    assert_eq!(numbers(&body), vec![2], "{body}");
    let (_, body) = list_q(&fx, &writer, "assignee:Same").await;
    assert!(numbers(&body).is_empty(), "{body}");
}

#[tokio::test]
async fn unknown_values_find_nothing() {
    let fx = setup().await;
    let writer = fx.member("dbt_plan_writer").await;
    let (s, made) = create(&fx, &writer, json!({"title": "Only issue"})).await;
    assert_eq!(s, StatusCode::CREATED, "{made}");

    for q in [
        "label:missing".to_string(),
        "milestone:missing".to_string(),
        "assignee:nobody".to_string(),
        format!("assignee:{}", Uuid::new_v4()),
        "author:nobody".to_string(),
        format!("author:{}", Uuid::new_v4()),
        "parent:EG-999".to_string(),
    ] {
        let (s, body) = list_q(&fx, &writer, &q).await;
        assert_eq!(s, StatusCode::OK, "{q}: {body}");
        assert!(numbers(&body).is_empty(), "{q}: {body}");
        assert_eq!(body["open"], 0, "{q}: {body}");
        assert_eq!(body["closed"], 0, "{q}: {body}");
    }

    // A value outside a fixed list is an error carrying the term.
    for (q, term) in [
        ("is:banana", "is:banana"),
        ("sort:up", "sort:up"),
        ("no:cheese", "no:cheese"),
        ("parent:9", "parent:9"),
        ("type:epic", "type:epic"),
        ("status:blocked", "status:blocked"),
        ("reason:spam", "reason:spam"),
    ] {
        let (s, body) = list_q(&fx, &writer, q).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{q}: {body}");
        assert_eq!(body["code"], "plan_search_invalid", "{q}: {body}");
        assert_eq!(body["details"]["term"], term, "{q}: {body}");
    }
    let long = "a".repeat(501);
    let (s, body) = list_q(&fx, &writer, &long).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "plan_search_invalid", "{body}");
    assert_eq!(body["details"]["term"], long, "{body}");
    let ok = "a".repeat(500);
    let (s, body) = list_q(&fx, &writer, &ok).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert!(numbers(&body).is_empty(), "{body}");
}

#[tokio::test]
async fn sub_issues_are_listed() {
    let fx = setup().await;
    let writer = fx.member("dbt_plan_writer").await;
    let (_, parent) = create(&fx, &writer, json!({"title": "Parent"})).await;
    let (_, _child) = create(&fx, &writer, json!({"title": "Child", "parent": 1})).await;
    create(&fx, &writer, json!({"title": "Child two", "parent": 1})).await;
    let (s, _) = fx
        .send_json(
            "PATCH",
            "/plan/issues/2",
            Some(&writer),
            true,
            &json!({"status": "done"}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    let _ = parent;

    let (s, body) = list_q(&fx, &writer, "sort:created-asc").await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_eq!(numbers(&body), vec![1, 2, 3], "{body}");
    let parent_item = &body["items"][0];
    assert_eq!(parent_item["parent"], Value::Null, "{parent_item}");
    assert_eq!(
        parent_item["sub_issues"],
        json!({"total": 2, "closed": 1}),
        "{parent_item}"
    );
    let child_item = &body["items"][1];
    assert_eq!(child_item["parent"], 1, "{child_item}");
    assert_eq!(child_item["state"], "closed", "{child_item}");
    let (_, children) = list_q(&fx, &writer, "parent:EG-1").await;
    assert_eq!(sorted_numbers(&children), vec![2, 3], "{children}");
    let (_, top) = list_q(&fx, &writer, "no:parent").await;
    assert_eq!(numbers(&top), vec![1], "{top}");
}

#[tokio::test]
async fn details_follow_the_reader() {
    let fx = setup().await;
    let writer = fx.member("dbt_plan_writer").await;
    let nocr = fx.member("dbt_plan_writer_nocr").await;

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
    let (s, made) = create(&fx, &writer, json!({"title": "Unrelated issue"})).await;
    assert_eq!(s, StatusCode::CREATED, "{made}");
    let id = issue_id(&fx, 1).await;
    sqlx::query(
        "INSERT INTO dbt.plan_links \
           (issue_id, change_request_id, project_id, workspace_id, source) \
         VALUES ($1, $2, $3, $4, 'person')",
    )
    .bind(id)
    .bind(cr)
    .bind(project)
    .bind(fx.ws.0)
    .execute(&fx.db.pool)
    .await
    .unwrap();

    let (s, with_cr) = list_q(&fx, &writer, "").await;
    assert_eq!(s, StatusCode::OK, "{with_cr}");
    let item = &with_cr["items"][0];
    assert_eq!(item["pull_requests_count"], 1, "{item}");
    assert_eq!(item["pull_requests"].as_array().unwrap().len(), 1, "{item}");
    assert_eq!(item["pull_requests"][0]["number"], 50, "{item}");

    let (s, without_cr) = list_q(&fx, &nocr, "").await;
    assert_eq!(s, StatusCode::OK, "{without_cr}");
    let item = &without_cr["items"][0];
    assert_eq!(item["pull_requests_count"], 1, "{item}");
    assert_eq!(item["pull_requests"], Value::Null, "{item}");

    // Neither the pull request's title nor a made-up qualifier reveals the link.
    let (s, body) = list_q(&fx, &nocr, "Book").await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert!(numbers(&body).is_empty(), "{body}");
    let (s, body) = list_q(&fx, &nocr, "pull_request:50").await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert!(numbers(&body).is_empty(), "{body}");
    // The board's cards follow the same reader.
    let (s, b) = board(&fx, &nocr, None).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(
        b["columns"][0]["items"][0]["pull_requests"],
        Value::Null,
        "{b}"
    );
    assert_eq!(b["columns"][0]["items"][0]["pull_requests_count"], 1, "{b}");
}

// ── Paging ──────────────────────────────────────────────────────────────────

#[tokio::test]
async fn pages_do_not_repeat_or_skip() {
    let fx = setup().await;
    let writer = fx.member("dbt_plan_writer").await;
    let base = Utc::now() - Duration::hours(2);
    // Equal timestamps first: every sort must use the id as its tiebreaker.
    for i in 1..=120i32 {
        insert_issue(
            &fx,
            i,
            &format!("Seed {i}"),
            if i % 3 == 0 { "done" } else { "todo" },
            (i % 3 == 0).then_some("completed"),
            base,
            base,
            None,
        )
        .await;
    }
    for sort in [
        "sort:created-desc",
        "sort:created-asc",
        "sort:updated-desc",
        "sort:updated-asc",
    ] {
        let mut all = Vec::new();
        let mut cursor: Option<String> = None;
        for page in 0..10 {
            let mut pairs = vec![("q", sort), ("limit", "25")];
            if let Some(c) = &cursor {
                pairs.push(("cursor", c));
            }
            let (s, body) = list(&fx, &writer, &pairs).await;
            assert_eq!(s, StatusCode::OK, "{sort} page {page}: {body}");
            all.extend(numbers(&body));
            cursor = body["next_cursor"].as_str().map(str::to_string);
            if cursor.is_none() {
                break;
            }
        }
        all.sort_unstable();
        assert_eq!(all, (1..=120).collect::<Vec<_>>(), "{sort}: pages");
    }

    // A row changed between pages: its title changes, its sort key does not. Pages still
    // neither repeat nor skip it.
    let (_, first) = list(&fx, &writer, &[("q", "sort:created-desc"), ("limit", "25")]).await;
    let mut cursor = first["next_cursor"].as_str().map(str::to_string);
    assert!(cursor.is_some(), "{first}");
    sqlx::query("UPDATE dbt.plan_issues SET title = 'Seed 1 changed' WHERE workspace_id = $1 AND number = 1")
        .bind(fx.ws.0)
        .execute(&fx.db.pool)
        .await
        .unwrap();
    let mut all = numbers(&first);
    while let Some(c) = cursor {
        let (s, body) = list_page(&fx, &writer, "sort:created-desc", &c, "25").await;
        assert_eq!(s, StatusCode::OK, "{body}");
        all.extend(numbers(&body));
        cursor = body["next_cursor"].as_str().map(str::to_string);
    }
    all.sort_unstable();
    assert_eq!(all, (1..=120).collect::<Vec<_>>(), "changed row: pages");

    // Distinct timestamps order by the sort key, not by id.
    let base = Utc::now() - Duration::hours(3);
    for i in 1..=120i32 {
        sqlx::query(
            "UPDATE dbt.plan_issues \
             SET created_at = $2 + make_interval(secs => $3), \
                 updated_at = $2 + make_interval(secs => 2000 - $3) \
             WHERE workspace_id = $1 AND number = $3",
        )
        .bind(fx.ws.0)
        .bind(base)
        .bind(i)
        .execute(&fx.db.pool)
        .await
        .unwrap();
    }
    for (sort, want_first, want_last) in [
        ("sort:created-desc", 120, 1),
        ("sort:created-asc", 1, 120),
        ("sort:updated-desc", 1, 120),
        ("sort:updated-asc", 120, 1),
    ] {
        let (s, page) = list(&fx, &writer, &[("q", sort), ("limit", "25")]).await;
        assert_eq!(s, StatusCode::OK, "{sort}: {page}");
        let ns = numbers(&page);
        assert_eq!(ns.len(), 25, "{sort}");
        assert_eq!(ns[0], want_first, "{sort}: first {ns:?}");
        let mut cursor = page["next_cursor"].as_str().map(str::to_string);
        let mut last = ns[ns.len() - 1];
        let mut pages = 1;
        while let Some(c) = cursor {
            let (_, body) = list_page(&fx, &writer, sort, &c, "25").await;
            let ns = numbers(&body);
            assert!(!ns.is_empty(), "{sort}: empty page");
            last = ns[ns.len() - 1];
            cursor = body["next_cursor"].as_str().map(str::to_string);
            pages += 1;
        }
        assert_eq!(pages, 5, "{sort}");
        assert_eq!(last, want_last, "{sort}: last");
    }
}

#[tokio::test]
async fn cursor_of_another_search() {
    let fx = setup().await;
    let writer = fx.member("dbt_plan_writer").await;
    for i in 1..=30i32 {
        let (s, b) = create(&fx, &writer, json!({"title": format!("Word {i}")})).await;
        assert_eq!(s, StatusCode::CREATED, "{b}");
    }
    let (s, first) = list(&fx, &writer, &[("q", "Word"), ("limit", "10")]).await;
    assert_eq!(s, StatusCode::OK, "{first}");
    let cursor = first["next_cursor"].as_str().expect("a cursor").to_string();

    let (s, body) = list_page(&fx, &writer, "Other", &cursor, "10").await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "invalid_cursor", "{body}");
    let (s, body) = list_page(&fx, &writer, "Word sort:created-asc", &cursor, "10").await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "invalid_cursor", "{body}");
    for bad in ["not-a-cursor", "a.b", "abc.1.2", "zzzzzzzzzzzzzzzz.1.2"] {
        let (s, body) = list_page(&fx, &writer, "Word", bad, "10").await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "cursor {bad}: {body}");
        assert_eq!(body["code"], "invalid_cursor", "cursor {bad}: {body}");
    }
    // The cursor works with its own search.
    let (s, body) = list_page(&fx, &writer, "Word", &cursor, "10").await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_eq!(numbers(&body).len(), 10, "{body}");
}

#[tokio::test]
async fn nothing_reaches_another_workspace() {
    let fx = setup().await;
    let writer = fx.member("dbt_plan_writer").await;
    let (s, own) = create(&fx, &writer, json!({"title": "Own issue"})).await;
    assert_eq!(s, StatusCode::CREATED, "{own}");

    // Workspace B has a matching title, a label and a milestone.
    let other = setup().await;
    let other_writer = other.member("dbt_plan_writer").await;
    let lab = seed_label(&other, "secret-label").await;
    let ms = seed_milestone(&other, "secret-milestone").await;
    let (s, b) = create(
        &other,
        &other_writer,
        json!({"title": "Own issue", "labels": [lab], "milestone": ms}),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let (s, b) = create(&other, &other_writer, json!({"title": "Other second"})).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");

    let (s, body) = list_q(&fx, &writer, "Own").await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_eq!(numbers(&body), vec![1], "{body}");
    assert_eq!(body["open"], 1, "{body}");
    assert_eq!(body["closed"], 0, "{body}");
    for q in [
        "label:secret-label".to_string(),
        "milestone:secret-milestone".to_string(),
        format!("assignee:{}", other_writer.id),
        format!("author:{}", other_writer.id),
        "parent:EG-1".to_string(),
    ] {
        let (s, body) = list_q(&fx, &writer, &q).await;
        assert_eq!(s, StatusCode::OK, "{q}: {body}");
        assert!(numbers(&body).is_empty(), "{q}: {body}");
        assert_eq!(body["open"], 0, "{q}: {body}");
        assert_eq!(body["closed"], 0, "{q}: {body}");
    }
    // A cursor of another workspace is invalid.
    let (_, other_list) = list(
        &other,
        &other_writer,
        &[("q", "sort:created-desc"), ("limit", "1")],
    )
    .await;
    let c = other_list["next_cursor"].as_str().expect("other cursor");
    let (s, body) = list_page(&fx, &writer, "sort:created-desc", c, "10").await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "invalid_cursor", "{body}");
    // The board counts only this workspace.
    let (s, b) = board(&fx, &writer, None).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["columns"][0]["total"], 1, "{b}");
}

// ── Board ───────────────────────────────────────────────────────────────────

#[tokio::test]
async fn board_columns() {
    let fx = setup().await;
    let writer = fx.member("dbt_plan_writer").await;
    let bug = seed_label(&fx, "bug").await;
    let base = Utc::now() - Duration::hours(5);
    // 60 todo, 55 in progress, 2 in review, 3 done; updated_at increases with the number.
    let mut n = 1;
    for (status, count, reason) in [
        ("todo", 60, None),
        ("in_progress", 55, None),
        ("in_review", 2, None),
        ("done", 3, Some("completed")),
    ] {
        for _ in 0..count {
            let at = base + Duration::seconds(n as i64);
            let id = insert_issue(&fx, n, &format!("Card {n}"), status, reason, at, at, None).await;
            if n % 10 == 0 {
                sqlx::query(
                    "INSERT INTO dbt.plan_issue_labels (issue_id, label_id, workspace_id) \
                     VALUES ($1, $2, $3)",
                )
                .bind(id)
                .bind(bug)
                .bind(fx.ws.0)
                .execute(&fx.db.pool)
                .await
                .unwrap();
            }
            n += 1;
        }
    }

    let (s, b) = board(&fx, &writer, None).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let cols = b["columns"].as_array().expect("columns");
    assert_eq!(cols.len(), 4, "{b}");
    let statuses: Vec<&str> = cols.iter().map(|c| c["status"].as_str().unwrap()).collect();
    assert_eq!(
        statuses,
        ["todo", "in_progress", "in_review", "done"],
        "{b}"
    );
    assert_eq!(cols[0]["total"], 60, "{b}");
    assert_eq!(cols[1]["total"], 55, "{b}");
    assert_eq!(cols[2]["total"], 2, "{b}");
    assert_eq!(cols[3]["total"], 3, "{b}");
    assert_eq!(cols[0]["items"].as_array().unwrap().len(), 50, "{b}");
    assert_eq!(cols[1]["items"].as_array().unwrap().len(), 50, "{b}");
    assert_eq!(cols[2]["items"].as_array().unwrap().len(), 2, "{b}");
    assert_eq!(cols[3]["items"].as_array().unwrap().len(), 3, "{b}");
    // Cards are ordered by last change, newest first, and are full Issue shapes.
    let todo: Vec<i32> = cols[0]["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["number"].as_i64().unwrap() as i32)
        .collect();
    assert_eq!(todo[0], 60, "{todo:?}");
    assert_eq!(todo[49], 11, "{todo:?}");
    assert_eq!(cols[0]["items"][0]["key"], "EG-60", "{b}");
    assert!(cols[0]["items"][0]["sub_issues"].is_object(), "{b}");

    // `is:` in q is ignored by the board.
    let (s, open) = board(&fx, &writer, Some("is:open")).await;
    assert_eq!(s, StatusCode::OK, "{open}");
    assert_eq!(open["columns"][0]["total"], 60, "{open}");
    assert_eq!(open["columns"][3]["total"], 3, "{open}");
    // Other terms filter the cards and totals.
    let (s, bugged) = board(&fx, &writer, Some("label:bug")).await;
    assert_eq!(s, StatusCode::OK, "{bugged}");
    assert_eq!(bugged["columns"][0]["total"], 6, "{bugged}");
    assert_eq!(bugged["columns"][1]["total"], 5, "{bugged}");
    assert_eq!(bugged["columns"][2]["total"], 0, "{bugged}");
    assert_eq!(bugged["columns"][3]["total"], 1, "{bugged}");
    // A bad term is refused like the list.
    let (s, bad) = board(&fx, &writer, Some("is:banana")).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{bad}");
    assert_eq!(bad["code"], "plan_search_invalid", "{bad}");
    assert_eq!(bad["details"]["term"], "is:banana", "{bad}");
    // A reader without dbt:plan:read is refused before anything is read.
    let dbt_only = fx.member("dbt_d_none").await;
    let (s, refused) = board(&fx, &dbt_only, None).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{refused}");
}

#[tokio::test]
async fn board_name() {
    let fx = setup().await;
    let writer = fx.member("dbt_plan_writer").await;
    let reader = fx.member("dbt_plan_reader").await;
    let workspace_name: String = sqlx::query_scalar("SELECT name FROM workspaces WHERE id = $1")
        .bind(fx.ws.0)
        .fetch_one(&fx.db.pool)
        .await
        .unwrap();

    let (s, b) = board(&fx, &reader, None).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["name"], workspace_name, "{b}");

    let (s, renamed) = rename_board(&fx, &writer, json!({"name": "  Sprint board  "})).await;
    assert_eq!(s, StatusCode::OK, "{renamed}");
    assert_eq!(renamed["name"], "Sprint board", "{renamed}");
    let (_, b) = board(&fx, &reader, None).await;
    assert_eq!(b["name"], "Sprint board", "{b}");

    let (s, reset) = rename_board(&fx, &writer, json!({"name": null})).await;
    assert_eq!(s, StatusCode::OK, "{reset}");
    assert_eq!(reset["name"], workspace_name, "{reset}");
    let (_, b) = board(&fx, &reader, None).await;
    assert_eq!(b["name"], workspace_name, "{b}");

    let (s, empty) = rename_board(&fx, &writer, json!({"name": "   "})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{empty}");
    assert_eq!(empty["code"], "invalid_input", "{empty}");
    let too_long = "x".repeat(81);
    let (s, long) = rename_board(&fx, &writer, json!({"name": too_long})).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY, "{long}");
    assert_eq!(long["code"], "plan_text_too_long", "{long}");
    assert_eq!(long["details"]["field"], "name", "{long}");
    assert_eq!(long["details"]["max"], 80, "{long}");

    // Renaming needs dbt:plan:write.
    let (s, refused) = rename_board(&fx, &reader, json!({"name": "Mine"})).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{refused}");
    assert!(
        refused["error"]
            .as_str()
            .unwrap()
            .contains("dbt:plan:write"),
        "{refused}"
    );
    // The audit row names the field, never the board name.
    let audit = format!("{:?}", fx.drain_audit().await);
    assert!(audit.contains("dbt_plan_board:update"), "{audit}");
    assert!(
        !audit.contains("Sprint board"),
        "audit holds no board name: {audit}"
    );
}

// ── Query count and performance ─────────────────────────────────────────────

#[tokio::test]
async fn query_count_is_fixed() {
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
    for i in 1..=120i32 {
        insert_issue(
            &fx,
            i,
            &format!("Issue {i}"),
            "todo",
            None,
            Utc::now(),
            Utc::now(),
            None,
        )
        .await;
    }

    // Warm the paths once.
    let (s, _) = list(&fx, &writer, &[("limit", "1")]).await;
    assert_eq!(s, StatusCode::OK);
    let (s, _) = list(&fx, &writer, &[("limit", "100")]).await;
    assert_eq!(s, StatusCode::OK);
    let (s, _) = board(&fx, &writer, None).await;
    assert_eq!(s, StatusCode::OK);

    // Count the planning tables' statements: the session and role queries around a request
    // are the middleware's, the same on every request and not what a page's size decides.
    let plan_queries = |texts: &[String]| texts.iter().filter(|s| s.contains("dbt.plan_")).count();
    let ((s1, page1), t1) = count_statements_text(list(&fx, &writer, &[("limit", "1")])).await;
    assert_eq!(s1, StatusCode::OK);
    let ((s2, page2), t2) = count_statements_text(list(&fx, &writer, &[("limit", "100")])).await;
    assert_eq!(s2, StatusCode::OK);
    let n1 = plan_queries(&t1);
    let n2 = plan_queries(&t2);
    assert!(n1 > 0, "the counter saw the planning queries");
    assert_eq!(n1, n2, "1 and 100 issues: the same statements");
    assert_eq!(numbers(&page1).len(), 1);
    assert_eq!(numbers(&page2).len(), 100);
    let ((bs, board_body), tb) = count_statements_text(board(&fx, &writer, None)).await;
    assert_eq!(bs, StatusCode::OK, "{board_body}");
    let bn = plan_queries(&tb);
    assert_eq!(
        bn,
        n1 + 1,
        "the board adds its name query to the same fixed load: list {n1}, board {bn}"
    );
}

#[tokio::test]
#[ignore = "hostile-search benchmark on 20,000 issues; run explicitly with --ignored"]
async fn hostile_searches_on_twenty_thousand_issues() {
    let fx = setup().await;
    let writer = fx.member("dbt_plan_writer").await;
    sqlx::query(
        "INSERT INTO dbt.plan_issues \
           (workspace_id, number, title, status, created_by, created_at, updated_at) \
         SELECT $1, g, 'Issue ' || g || ' ' || repeat('a', 180), 'todo', $2, \
                now() - make_interval(secs => 20000 - g), \
                now() - make_interval(secs => g) \
         FROM generate_series(1, 20000) g",
    )
    .bind(fx.ws.0)
    .bind(writer.id)
    .execute(&fx.db.pool)
    .await
    .unwrap();
    let label = seed_label(&fx, "a").await;
    sqlx::query(
        "INSERT INTO dbt.plan_issue_labels (issue_id, label_id, workspace_id) \
         SELECT id, $2, $1 FROM dbt.plan_issues \
          WHERE workspace_id = $1 AND number % 2 = 0 ON CONFLICT DO NOTHING",
    )
    .bind(fx.ws.0)
    .bind(label)
    .execute(&fx.db.pool)
    .await
    .unwrap();

    let twenty = format!(
        "Issue a {}",
        (1..=18)
            .map(|i| format!("w{i}"))
            .collect::<Vec<_>>()
            .join(" ")
    );
    let twenty_one = format!(
        "Issue a {}",
        (1..=19)
            .map(|i| format!("w{i}"))
            .collect::<Vec<_>>()
            .join(" ")
    );
    let cases = [
        (
            "duplicate words (250 x a)",
            "a ".repeat(250),
            StatusCode::OK,
        ),
        (
            "duplicate label (62 x label:a)",
            "label:a ".repeat(62),
            StatusCode::OK,
        ),
        ("20 distinct terms (max allowed)", twenty, StatusCode::OK),
        (
            "21 distinct terms (refused)",
            twenty_one,
            StatusCode::BAD_REQUEST,
        ),
    ];
    for (what, q, expect) in cases {
        let mut list_ms = Vec::new();
        let mut board_ms = Vec::new();
        for _ in 0..3 {
            let started = std::time::Instant::now();
            let (s, b) = list_q(&fx, &writer, &q).await;
            list_ms.push(started.elapsed().as_secs_f64() * 1000.0);
            assert_eq!(s, expect, "{what} list: {b}");
            let started = std::time::Instant::now();
            let (s, b) = board(&fx, &writer, Some(&q)).await;
            board_ms.push(started.elapsed().as_secs_f64() * 1000.0);
            assert_eq!(s, expect, "{what} board: {b}");
        }
        list_ms.sort_by(|a, b| a.partial_cmp(b).unwrap());
        board_ms.sort_by(|a, b| a.partial_cmp(b).unwrap());
        eprintln!(
            "{what}: list {:.1} ms (min {:.1}, max {:.1}), board {:.1} ms (min {:.1}, max {:.1})",
            list_ms[1], list_ms[0], list_ms[2], board_ms[1], board_ms[0], board_ms[2]
        );
    }
    let started = std::time::Instant::now();
    let (s, b) = list_q(&fx, &writer, "").await;
    let empty_list = started.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(s, StatusCode::OK, "{b}");
    let started = std::time::Instant::now();
    let (s, b) = board(&fx, &writer, None).await;
    let empty_board = started.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(s, StatusCode::OK, "{b}");
    eprintln!("empty search baseline: list {empty_list:.1} ms, board {empty_board:.1} ms");
}

#[tokio::test]
#[ignore = "20,000-issue benchmark; run explicitly with --ignored"]
async fn performance_with_twenty_thousand_issues() {
    let fx = setup().await;
    let writer = fx.member("dbt_plan_writer").await;
    let other = fx.member("dbt_plan_writer").await;
    set_name(&fx, other.id, "Minh").await;
    let bug = seed_label(&fx, "bug").await;
    let urgent = seed_label(&fx, "urgent").await;
    let sprint = seed_milestone(&fx, "Sprint 1").await;

    sqlx::query(
        "INSERT INTO dbt.plan_issues \
           (workspace_id, number, title, type, status, close_reason, closed_at, \
            milestone_id, created_by, created_at, updated_at) \
         SELECT $1, g, 'Issue ' || g || CASE WHEN g % 7 = 0 THEN ' hotfix' ELSE '' END, \
                CASE g % 4 WHEN 0 THEN NULL WHEN 1 THEN 'bug' WHEN 2 THEN 'feature' ELSE 'task' END, \
                CASE g % 4 WHEN 0 THEN 'done' WHEN 1 THEN 'todo' WHEN 2 THEN 'in_progress' ELSE 'in_review' END, \
                CASE WHEN g % 4 = 0 THEN CASE (g / 4) % 3 WHEN 1 THEN 'completed' WHEN 2 THEN 'not_planned' ELSE 'duplicate' END ELSE NULL END, \
                CASE WHEN g % 4 = 0 THEN now() ELSE NULL END, \
                CASE WHEN g % 4 = 1 THEN $3 ELSE NULL END, \
                CASE WHEN g % 2 = 0 THEN $2 ELSE $4 END, \
                now() - make_interval(secs => 20000 - g), \
                now() - make_interval(secs => g) \
         FROM generate_series(1, 20000) g",
    )
    .bind(fx.ws.0)
    .bind(writer.id)
    .bind(sprint)
    .bind(other.id)
    .execute(&fx.db.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO dbt.plan_issue_labels (issue_id, label_id, workspace_id) \
         SELECT id, $2, $1 FROM dbt.plan_issues WHERE workspace_id = $1 AND number % 5 = 0 \
         ON CONFLICT DO NOTHING",
    )
    .bind(fx.ws.0)
    .bind(bug)
    .execute(&fx.db.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO dbt.plan_issue_labels (issue_id, label_id, workspace_id) \
         SELECT id, $2, $1 FROM dbt.plan_issues WHERE workspace_id = $1 AND number % 7 = 0 \
         ON CONFLICT DO NOTHING",
    )
    .bind(fx.ws.0)
    .bind(urgent)
    .execute(&fx.db.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO dbt.plan_assignees (issue_id, user_id, workspace_id) \
         SELECT id, $2, $1 FROM dbt.plan_issues WHERE workspace_id = $1 AND number % 3 = 0 \
         ON CONFLICT DO NOTHING",
    )
    .bind(fx.ws.0)
    .bind(other.id)
    .execute(&fx.db.pool)
    .await
    .unwrap();

    let cases = [
        "",
        "sort:created-asc",
        "sort:updated-desc",
        "sort:updated-asc",
        "is:open",
        "is:closed",
        "label:bug",
        "label:bug label:urgent",
        "assignee:Minh",
        "assignee:@me",
        "author:Minh",
        "author:@me",
        "milestone:\"Sprint 1\"",
        "type:bug",
        "status:todo",
        "reason:completed",
        "parent:EG-1",
        "no:label",
        "no:assignee",
        "hotfix",
        "status:done type:bug label:bug",
    ];
    let mut slowest = ("", 0.0f64);
    for q in cases {
        // Warm.
        let (s, body) = list_q(&fx, &writer, q).await;
        assert_eq!(s, StatusCode::OK, "{q}: {body}");
        let mut times = Vec::new();
        for _ in 0..3 {
            let t = std::time::Instant::now();
            let (s, body) = list_q(&fx, &writer, q).await;
            let ms = t.elapsed().as_secs_f64() * 1000.0;
            assert_eq!(s, StatusCode::OK, "{q}: {body}");
            times.push(ms);
        }
        times.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let median = times[1];
        eprintln!(
            "list {q:?}: {:.1} ms (min {:.1}, max {:.1})",
            median, times[0], times[2]
        );
        assert!(median < 200.0, "list {q:?} took {median:.1} ms");
        if median > slowest.1 {
            slowest = (q, median);
        }
    }
    let t = std::time::Instant::now();
    let (s, b) = board(&fx, &writer, None).await;
    let board_ms = t.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(s, StatusCode::OK, "{b}");
    eprintln!("board: {:.1} ms", board_ms);
    assert!(board_ms < 200.0, "board took {board_ms:.1} ms");

    eprintln!(
        "slowest list search: {:?} at {:.1} ms",
        slowest.0, slowest.1
    );
    // EXPLAIN of the slowest search measured above: two label terms.
    let explain = |sql: String| {
        let fx = &fx;
        async move {
            let lines: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "EXPLAIN (ANALYZE, BUFFERS) {sql}"
            )))
            .fetch_all(&fx.db.pool)
            .await
            .unwrap();
            lines.join("\n")
        }
    };
    let labels = |names: &str| {
        format!(
            "EXISTS (SELECT 1 FROM dbt.plan_issue_labels il \
               JOIN dbt.plan_labels l ON l.id = il.label_id AND l.workspace_id = il.workspace_id \
              WHERE il.workspace_id = '{}' AND il.issue_id = i.id \
                AND lower(l.name) = ANY(ARRAY[{names}]))",
            fx.ws.0
        )
    };
    eprintln!(
        "EXPLAIN slowest (label:bug label:urgent) page:\n{}",
        explain(format!(
            "SELECT i.id, i.number, i.created_at AS sort_at FROM dbt.plan_issues i \
             WHERE i.workspace_id = '{}' AND i.deleted_at IS NULL AND {} AND {} \
             ORDER BY i.created_at DESC, i.id DESC LIMIT 101",
            fx.ws.0,
            labels("'bug'"),
            labels("'urgent'")
        ))
        .await
    );
    eprintln!(
        "EXPLAIN slowest counts:\n{}",
        explain(format!(
            "SELECT count(*) FILTER (WHERE i.status <> 'done')::int4 AS open, \
                    count(*) FILTER (WHERE i.status = 'done')::int4 AS closed \
             FROM dbt.plan_issues i WHERE i.workspace_id = '{}' AND i.deleted_at IS NULL \
               AND {} AND {}",
            fx.ws.0,
            labels("'bug'"),
            labels("'urgent'")
        ))
        .await
    );
    let ids: Vec<uuid::Uuid> = sqlx::query_scalar(
        "SELECT id FROM dbt.plan_issues WHERE workspace_id = $1 \
         ORDER BY created_at DESC, id DESC LIMIT 100",
    )
    .bind(fx.ws.0)
    .fetch_all(&fx.db.pool)
    .await
    .unwrap();
    let idlist = ids
        .iter()
        .map(|id| format!("'{id}'::uuid"))
        .collect::<Vec<_>>()
        .join(",");
    let ws = fx.ws.0;
    for (label, sql) in [
        (
            "rows",
            format!("SELECT i.id FROM dbt.plan_issues i LEFT JOIN dbt.plan_issues p ON p.id = i.parent_id AND p.workspace_id = i.workspace_id AND p.deleted_at IS NULL WHERE i.workspace_id = '{ws}' AND i.id = ANY(ARRAY[{idlist}]) AND i.deleted_at IS NULL ORDER BY i.number"),
        ),
        (
            "children counts",
            format!("SELECT parent_id, count(*)::int4, count(*) FILTER (WHERE status = 'done')::int4 FROM dbt.plan_issues WHERE workspace_id = '{ws}' AND parent_id = ANY(ARRAY[{idlist}]) AND deleted_at IS NULL GROUP BY parent_id"),
        ),
        (
            "assignees",
            format!("SELECT a.issue_id, a.user_id, COALESCE(u.name, '') FROM dbt.plan_assignees a LEFT JOIN users u ON u.id = a.user_id WHERE a.workspace_id = '{ws}' AND a.issue_id = ANY(ARRAY[{idlist}]) ORDER BY a.issue_id, a.user_id"),
        ),
        (
            "labels",
            format!("SELECT il.issue_id, l.id, l.name, l.color FROM dbt.plan_issue_labels il JOIN dbt.plan_labels l ON l.id = il.label_id AND l.workspace_id = il.workspace_id WHERE il.workspace_id = '{ws}' AND il.issue_id = ANY(ARRAY[{idlist}]) ORDER BY il.issue_id, lower(l.name), l.id"),
        ),
        (
            "milestones",
            format!("SELECT i.id AS issue_id, m.id, m.title, m.due_date FROM dbt.plan_issues i JOIN dbt.plan_milestones m ON m.id = i.milestone_id AND m.workspace_id = i.workspace_id WHERE i.workspace_id = '{ws}' AND i.id = ANY(ARRAY[{idlist}])"),
        ),
        (
            "comments",
            format!("SELECT issue_id, count(*)::int4 FROM dbt.plan_timeline WHERE workspace_id = '{ws}' AND issue_id = ANY(ARRAY[{idlist}]) AND kind = 'comment' GROUP BY issue_id"),
        ),
        (
            "links",
            format!("SELECT l.issue_id, p.id, p.name, cr.number, cr.title, cr.status, cr.draft, bool_or(l.source = 'description') AS from_description, w.slug FROM dbt.plan_links l JOIN dbt.projects p ON p.id = l.project_id AND p.workspace_id = l.workspace_id JOIN dbt.change_requests cr ON cr.id = l.change_request_id AND cr.project_id = l.project_id JOIN workspaces w ON w.id = l.workspace_id WHERE l.workspace_id = '{ws}' AND l.issue_id = ANY(ARRAY[{idlist}]) GROUP BY l.issue_id, p.id, p.name, cr.id, cr.number, cr.title, cr.status, cr.draft, w.slug ORDER BY l.issue_id, cr.number"),
        ),
    ] {
        let plan = explain(sql).await;
        let time = plan
            .lines()
            .find(|l| l.contains("Execution Time"))
            .unwrap_or("?");
        eprintln!("EXPLAIN load {label}: {time}");
        if std::env::var("EXPLAIN_FULL").is_ok() {
            eprintln!("{plan}");
        }
    }
}

// ── Statement counter ───────────────────────────────────────────────────────

type Captured = (std::thread::ThreadId, String);
type QueryLog = std::sync::Mutex<Vec<Captured>>;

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
        // The pool's own check before it hands a connection out.
        if sql.0.contains("pool_check") {
            return;
        }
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

async fn count_statements<T>(fut: impl std::future::Future<Output = T>) -> (T, usize) {
    let (out, texts) = count_statements_text(fut).await;
    (out, texts.len())
}

async fn count_statements_text<T>(fut: impl std::future::Future<Output = T>) -> (T, Vec<String>) {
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
    let all = log.lock().unwrap();
    let texts: Vec<String> = all
        .iter()
        .filter(|(thread, _)| *thread == me)
        .skip(before)
        .map(|(_, sql)| sql.clone())
        .collect();
    (out, texts)
}
