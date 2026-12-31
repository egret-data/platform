//! Mentions of slice A10 T6 through the API: who may be named, what a save stores and takes
//! away, what a reader is shown, the picker of pull requests and the two "read" routes.

mod common;

use axum::http::StatusCode;
use common::planning_links::{ctx, LinkCtx};
use common::User;
use serde_json::{json, Value};
use uuid::Uuid;

fn mark(id: Uuid) -> String {
    format!("@[{id}] ")
}

async fn name(c: &LinkCtx, who: &User, name: &str) {
    sqlx::query("UPDATE users SET name = $2 WHERE id = $1")
        .bind(who.id)
        .bind(name)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
}

async fn call(
    c: &LinkCtx,
    method: &str,
    rest: &str,
    who: &User,
    body: Value,
) -> (StatusCode, Value) {
    c.fx.send_json(method, rest, Some(who), true, &body.to_string())
        .await
}

async fn get(c: &LinkCtx, who: &User, rest: &str) -> (StatusCode, Value) {
    c.fx.send("GET", rest, Some(who), false).await
}

/// `(user, reason, read)` of the notices of the workspace.
async fn notices(c: &LinkCtx) -> Vec<(Uuid, String, bool)> {
    let mut rows: Vec<(Uuid, String, bool)> = sqlx::query_as(
        "SELECT user_id, reason, read_at IS NOT NULL FROM dbt.plan_notices WHERE workspace_id = $1",
    )
    .bind(c.fx.ws.0)
    .fetch_all(&c.fx.db.pool)
    .await
    .unwrap();
    rows.sort();
    rows
}

fn mentioned(of: &[Uuid]) -> Vec<(Uuid, String, bool)> {
    let mut v: Vec<_> = of.iter().map(|u| (*u, "mentioned".into(), false)).collect();
    v.sort();
    v
}

/// Saves a new description over the current one.
async fn describe(c: &LinkCtx, n: i32, text: String) -> (StatusCode, Value) {
    let (_, now) = c.issue_detail(&c.writer, n).await;
    let body = json!({"description": text, "text_version": now["text_version"]});
    c.patch_issue(&c.writer, n, body).await
}

async fn pr(c: &LinkCtx) -> String {
    sqlx::query(
        "INSERT INTO dbt.change_requests \
           (project_id, number, title, head_branch, base_branch, head_sha, host_url, author_login, status) \
         VALUES ($1, 1, 'PR', 'b-1', 'main', $2, 'https://example.test/pr', 'author', 'open')",
    )
    .bind(c.pid)
    .bind("a".repeat(40))
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    format!("/projects/{}/change-requests/1", c.pid)
}

fn refused(answer: &(StatusCode, Value), code: &str) {
    assert_eq!(answer.0, StatusCode::UNPROCESSABLE_ENTITY, "{}", answer.1);
    assert_eq!(answer.1["code"], code, "{}", answer.1);
}

#[tokio::test]
async fn a_description_names_only_people_who_can_read_plans() {
    let c = ctx().await;
    name(&c, &c.reader, "Rea Der").await;
    // No plan permission, and a member of another workspace only.
    let elsewhere = ctx().await;
    for who in [c.blind.id, elsewhere.writer.id, Uuid::new_v4()] {
        let body = json!({"title": "t", "description": mark(who)});
        let answer = call(&c, "POST", "/plan/issues", &c.writer, body).await;
        refused(&answer, "plan_person_not_allowed");
    }
    assert_eq!(notices(&c).await, vec![]);

    let text = format!("see {} and {}", mark(c.reader.id), mark(c.writer.id));
    let body = json!({"title": "t", "description": text});
    let (s, b) = call(&c, "POST", "/plan/issues", &c.writer, body).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    assert_eq!(b["mentions"][0]["display_name"], "Rea Der", "{b}");
    assert_eq!(b["mentions"][1]["id"], json!(c.writer.id), "{b}");
    assert_eq!(notices(&c).await, mentioned(&[c.reader.id]));

    let n = b["number"].as_i64().unwrap() as i32;
    let answer = describe(&c, n, mark(c.blind.id)).await;
    refused(&answer, "plan_person_not_allowed");
    assert_eq!(notices(&c).await, mentioned(&[c.reader.id]));
    // Taken out of the text: the unread notice goes. Named again: no second notice.
    let (s, b) = describe(&c, n, "no one".into()).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(notices(&c).await, vec![]);
    assert_eq!(describe(&c, n, mark(c.reader.id)).await.0, StatusCode::OK);
    assert_eq!(notices(&c).await, vec![]);
}

#[tokio::test]
async fn more_than_twenty_people_are_refused() {
    let c = ctx().await;
    let text: String = (0..21).map(|_| mark(Uuid::new_v4())).collect();
    let body = json!({"title": "t", "description": text});
    let answer = call(&c, "POST", "/plan/issues", &c.writer, body).await;
    refused(&answer, "plan_too_many");
}

#[tokio::test]
async fn an_issue_comment_names_stores_and_forgets() {
    let c = ctx().await;
    name(&c, &c.reader, "Rea Der").await;
    let n = c.issue(&c.writer, "t").await;
    let at = format!("/plan/issues/{n}/comments");
    let body = json!({"body_md": mark(c.blind.id)});
    let answer = call(&c, "POST", &at, &c.writer, body).await;
    refused(&answer, "plan_person_not_allowed");

    let body = json!({"body_md": mark(c.reader.id)});
    let (s, b) = call(&c, "POST", &at, &c.writer, body).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    assert_eq!(b["mentions"][0]["display_name"], "Rea Der", "{b}");
    assert_eq!(notices(&c).await, mentioned(&[c.reader.id]));
    let (_, t) = c.issue_timeline(&c.writer, n).await;
    let shown = t["items"].as_array().unwrap().iter();
    assert!(
        shown
            .clone()
            .any(|e| e["mentions"][0]["display_name"] == "Rea Der"),
        "{t}"
    );

    let id = b["id"].as_str().unwrap();
    let at = format!("/plan/comments/{id}");
    let body = json!({"body_md": mark(c.admin.id)});
    let (s, b) = call(&c, "PATCH", &at, &c.writer, body).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(notices(&c).await, mentioned(&[c.admin.id]));
    let (s, b) = c.fx.send("DELETE", &at, Some(&c.writer), true).await;
    assert!(s.is_success(), "{s} {b}");
    assert_eq!(notices(&c).await, vec![]);
}

#[tokio::test]
async fn assigning_stores_a_notice_and_reading_marks_only_ones_own() {
    let c = ctx().await;
    let n = c.issue(&c.writer, "t").await;
    let body = json!({"assignees": [c.reader.id, c.writer.id]});
    assert_eq!(c.patch_issue(&c.writer, n, body).await.0, StatusCode::OK);
    assert_eq!(describe(&c, n, mark(c.admin.id)).await.0, StatusCode::OK);

    let at = format!("/plan/issues/{n}/read");
    let (s, _) = c.fx.send("POST", &at, Some(&c.blind), true).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) = c.fx.send("POST", &at, Some(&c.reader), true).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let read: Vec<(Uuid, bool)> = notices(&c).await.iter().map(|r| (r.0, r.2)).collect();
    assert!(read.contains(&(c.reader.id, true)), "{read:?}");
    assert!(read.contains(&(c.admin.id, false)), "{read:?}");

    // An issue of another workspace answers like one that does not exist.
    let other = ctx().await;
    other.issue(&other.writer, "a").await;
    other.issue(&other.writer, "b").await;
    let theirs =
        c.fx.send("POST", "/plan/issues/2/read", Some(&c.reader), true)
            .await;
    let unknown =
        c.fx.send("POST", "/plan/issues/999/read", Some(&c.reader), true)
            .await;
    assert_eq!(theirs.0, StatusCode::NOT_FOUND);
    assert_eq!(theirs, unknown);

    assert_eq!(c.delete_issue(&c.admin, n).await.0, StatusCode::NO_CONTENT);
    assert_eq!(notices(&c).await, vec![]);
}

#[tokio::test]
async fn a_pull_request_comment_names_whoever_can_open_the_pull_request() {
    let c = ctx().await;
    name(&c, &c.blind, "Bli Nd").await;
    let base = pr(&c).await;
    let at = format!("{base}/comments");
    let elsewhere = ctx().await;
    for who in [c.reader.id, elsewhere.admin.id] {
        let body = json!({"body_md": mark(who)});
        let answer = call(&c, "POST", &at, &c.admin, body).await;
        refused(&answer, "plan_person_not_allowed");
    }

    // `blind` has no plan permission and can open the pull request.
    let body = json!({"body_md": mark(c.blind.id)});
    let (s, b) = call(&c, "POST", &at, &c.admin, body).await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    assert_eq!(b["mentions"][0]["display_name"], "Bli Nd", "{b}");
    assert_eq!(notices(&c).await, mentioned(&[c.blind.id]));
    let (_, t) = c.pr_timeline(&c.admin, 1).await;
    let shown = t["items"].as_array().unwrap().iter();
    assert!(
        shown
            .clone()
            .any(|e| e["mentions"][0]["display_name"] == "Bli Nd"),
        "{t}"
    );

    let one = format!("{at}/{}", b["id"].as_str().unwrap());
    let body = json!({"body_md": mark(c.reader.id)});
    let answer = call(&c, "PATCH", &one, &c.admin, body).await;
    refused(&answer, "plan_person_not_allowed");
    let body = json!({"body_md": "nobody"});
    assert_eq!(
        call(&c, "PATCH", &one, &c.admin, body).await.0,
        StatusCode::OK
    );
    assert_eq!(notices(&c).await, vec![]);
    let body = json!({"body_md": mark(c.writer.id)});
    assert_eq!(
        call(&c, "PATCH", &one, &c.admin, body).await.0,
        StatusCode::OK
    );
    assert_eq!(notices(&c).await, mentioned(&[c.writer.id]));
    let (s, _) = c.fx.send("DELETE", &one, Some(&c.admin), true).await;
    assert!(s.is_success(), "{s}");
    assert_eq!(notices(&c).await, vec![]);
}

#[tokio::test]
async fn somebody_who_is_not_a_member_of_this_workspace_reads_former_member() {
    let c = ctx().await;
    let elsewhere = ctx().await;
    name(&elsewhere, &elsewhere.writer, "Secret Name").await;
    let n = c.issue(&c.writer, "t").await;
    // A text saved before mentions existed can name anybody.
    let text = format!("{} {}", mark(elsewhere.writer.id), mark(Uuid::new_v4()));
    sqlx::query(
        "UPDATE dbt.plan_issues SET description = $3 WHERE workspace_id = $1 AND number = $2",
    )
    .bind(c.fx.ws.0)
    .bind(n)
    .bind(&text)
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    let (s, b) = c.issue_detail(&c.writer, n).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["mentions"][0]["display_name"], "Former member", "{b}");
    assert_eq!(b["mentions"][1]["display_name"], "Former member", "{b}");
    assert!(!b.to_string().contains("Secret Name"), "{b}");
}

#[tokio::test]
async fn the_pull_request_picker_needs_what_a_comment_needs() {
    let c = ctx().await;
    name(&c, &c.blind, "Zed Blind").await;
    name(&c, &c.reader, "Zed Reader").await;
    let elsewhere = ctx().await;
    name(&elsewhere, &elsewhere.admin, "Zed Elsewhere").await;
    let base = pr(&c).await;
    let at = format!("{base}/comments/people?q=zed");
    // `writer` reads pull requests and cannot comment.
    for who in [&c.writer, &c.reader, &c.nocr] {
        let (s, b) = get(&c, who, &at).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    }
    let (s, b) = get(&c, &c.blind, &at).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let names: Vec<&str> = b["people"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["display_name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Zed Blind"], "{b}");
    let other = format!(
        "/projects/{}/change-requests/1/comments/people",
        elsewhere.pid
    );
    assert_eq!(get(&c, &c.blind, &other).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn reading_a_pull_request_of_another_workspace_is_like_an_unknown_one() {
    let c = ctx().await;
    let base = pr(&c).await;
    let body = json!({"body_md": mark(c.blind.id)});
    let at = format!("{base}/comments");
    assert_eq!(
        call(&c, "POST", &at, &c.admin, body).await.0,
        StatusCode::CREATED
    );
    let at = format!("{base}/read");
    let (s, _) = c.fx.send("POST", &at, Some(&c.reader), true).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) = c.fx.send("POST", &at, Some(&c.blind), true).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert!(notices(&c).await[0].2);

    let other = ctx().await;
    pr(&other).await;
    let theirs = format!("/projects/{}/change-requests/1/read", other.pid);
    let unknown = format!("/projects/{}/change-requests/1/read", Uuid::new_v4());
    let theirs = c.fx.send("POST", &theirs, Some(&c.blind), true).await;
    let unknown = c.fx.send("POST", &unknown, Some(&c.blind), true).await;
    assert_eq!(theirs.0, StatusCode::NOT_FOUND);
    assert_eq!(theirs, unknown);
}

#[tokio::test]
async fn asking_for_a_review_stores_a_notice_and_taking_it_back_removes_it() {
    let c = ctx().await;
    let base = pr(&c).await;
    let reviewer = c.fx.member("ws_admin").await;
    let at = format!("{base}/reviewers");
    let body = json!({"user_ids": [reviewer.id]});
    let (s, b) = call(&c, "PUT", &at, &c.admin, body).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(
        notices(&c).await,
        vec![(reviewer.id, "review_requested".into(), false)]
    );
    let (s, b) = call(&c, "PUT", &at, &c.admin, json!({"user_ids": []})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(notices(&c).await, vec![]);
}

/// `(status, title, href)` of the caller's mention and assignment items.
async fn inbox(c: &LinkCtx, who: &User) -> Vec<(String, String, String)> {
    let (s, b) = get(c, who, "/inbox").await;
    assert_eq!(s, StatusCode::OK, "{b}");
    b["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["kind"] == "plan_notice")
        .map(|i| {
            let text = |k: &str| i[k].as_str().unwrap().to_string();
            (text("status"), text("title"), text("href"))
        })
        .collect()
}

#[tokio::test]
async fn the_inbox_has_one_item_per_issue_until_it_is_opened() {
    let c = ctx().await;
    let n = c.issue(&c.writer, "Fix the load").await;
    assert_eq!(describe(&c, n, mark(c.reader.id)).await.0, StatusCode::OK);
    let body = json!({"assignees": [c.reader.id]});
    assert_eq!(c.patch_issue(&c.writer, n, body).await.0, StatusCode::OK);
    let href = format!("/pipelines/{}/issues/EG-{n}", c.fx.slug);
    let one = ("assigned".into(), format!("EG-{n} Fix the load"), href);
    assert_eq!(inbox(&c, &c.reader).await, vec![one]);
    assert_eq!(inbox(&c, &c.writer).await, vec![]);
    let at = format!("/plan/issues/{n}/read");
    let (s, _) = c.fx.send("POST", &at, Some(&c.reader), true).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert_eq!(inbox(&c, &c.reader).await, vec![]);
}

#[tokio::test]
async fn the_inbox_drops_what_the_person_can_no_longer_see() {
    let c = ctx().await;
    let n = c.issue(&c.writer, "t").await;
    assert_eq!(describe(&c, n, mark(c.reader.id)).await.0, StatusCode::OK);
    let base = pr(&c).await;
    let at = format!("{base}/comments");
    let body = json!({"body_md": mark(c.blind.id)});
    assert_eq!(
        call(&c, "POST", &at, &c.admin, body).await.0,
        StatusCode::CREATED
    );
    let href = format!("/pipelines/{}/changes/{}/1", c.fx.slug, c.pid);
    let one = ("mentioned".into(), "#1 PR".into(), href);
    assert_eq!(inbox(&c, &c.blind).await, vec![one]);
    assert_eq!(inbox(&c, &c.reader).await.len(), 1);
    // Plan access is taken away: `dbt:read` stays, the item goes.
    for (who, role) in [(&c.reader, "dbt_d_none"), (&c.blind, "dbt_d_none")] {
        sqlx::query(
            "UPDATE access_grants SET role_id = (SELECT id FROM roles WHERE name = $2) \
             WHERE principal_id = $1 AND scope_id = $3",
        )
        .bind(who.id)
        .bind(role)
        .bind(c.fx.ws.0)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    }
    let fresh = c.fx.send("GET", "/inbox", Some(&c.reader), false).await;
    assert_eq!(fresh.0, StatusCode::OK, "{}", fresh.1);
    assert_eq!(inbox(&c, &c.reader).await, vec![]);
    assert_eq!(inbox(&c, &c.blind).await, vec![]);
}
