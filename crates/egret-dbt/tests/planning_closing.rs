//! Closing issues on merge (slice A10, T3b-1): spec section 5's merge table, every case through
//! real webhook deliveries and the merge route.

mod common;

use axum::http::StatusCode;
use common::planning_links::{ctx, sign, LinkCtx, DEFAULT_BRANCH};
use egret_dbt::githost::{PrInfo, PrState};
use egret_dbt::planning::links::Heard;
use serde_json::{json, Value};
use uuid::Uuid;

async fn closed_events(c: &LinkCtx, issue: i32) -> Vec<(Option<Uuid>, Value)> {
    c.issue_events(issue)
        .await
        .into_iter()
        .filter(|(e, _, _)| e == "closed")
        .map(|(_, actor, data)| (actor, data))
        .collect()
}

#[tokio::test]
async fn merge_closes_every_linked_issue() {
    let c = ctx().await;
    let i_text = c.issue(&c.writer, "by text").await;
    let i_person = c.issue(&c.writer, "by person").await;
    let i_branch = c.issue(&c.writer, "by branch").await;
    let (s, b) = c
        .patch_issue(&c.writer, i_person, json!({"status": "in_progress"}))
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, b) = c
        .patch_issue(&c.writer, i_branch, json!({"status": "in_review"}))
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    c.add_branch("feat-1", i_branch).await;

    let n = c.open_pr("feat-1", Some("Closes EG-1"), DEFAULT_BRANCH, false);
    assert_eq!(c.opened("d1", n).await.0, StatusCode::OK);
    c.link(n, i_person, c.writer.id).await.unwrap();
    assert_eq!(c.links().await.len(), 3);

    c.merge_on_host(n);
    let (s, body) = c.merged_delivery("d2", n).await;
    assert_eq!(
        (s, body["outcome"].as_str()),
        (StatusCode::OK, Some("accepted")),
        "{body}"
    );

    for i in [i_text, i_person, i_branch] {
        let row = c.issue_row(i).await;
        assert_eq!(row.status, "done");
        assert_eq!(row.close_reason.as_deref(), Some("completed"));
        assert_eq!(row.closed_by, None, "a merge on GitHub names nobody");
        let evs = closed_events(&c, i).await;
        assert_eq!(evs.len(), 1, "issue {i}");
        assert_eq!(evs[0].0, None);
        assert_eq!(evs[0].1["reason"], "completed");
        assert_eq!(evs[0].1["change_request"], n);
        assert_eq!(evs[0].1["project_id"], json!(c.pid.to_string()));
    }

    let (s, tl) = c.issue_timeline(&c.writer, i_text).await;
    assert_eq!(s, StatusCode::OK, "{tl}");
    let closed = tl["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["event"] == "closed")
        .expect("closed entry");
    assert_eq!(closed["data"]["by_pull_request"], true);
    assert_eq!(closed["data"]["reason"], "completed");
    assert_eq!(closed["pull_request"]["number"], n);
    assert_eq!(closed["actor"], Value::Null);
}

#[tokio::test]
async fn merge_closes_with_open_sub_issues() {
    let c = ctx().await;
    let parent = c.issue(&c.writer, "parent").await;
    let (s, child) =
        c.fx.send_json(
            "POST",
            "/plan/issues",
            Some(&c.writer),
            true,
            &json!({"title": "child", "parent": parent}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{child}");
    let child = child["number"].as_i64().unwrap() as i32;

    let n = c.open_pr("f", Some("Closes EG-1"), DEFAULT_BRANCH, false);
    assert_eq!(c.opened("d1", n).await.0, StatusCode::OK);
    c.merge_on_host(n);
    assert_eq!(c.merged_delivery("d2", n).await.0, StatusCode::OK);

    assert_eq!(c.issue_row(parent).await.status, "done");
    let row = c.issue_row(child).await;
    assert_eq!(row.status, "todo", "the sub-issue stays open");
    assert_eq!(row.close_reason, None);
    let (s, tl) = c.issue_timeline(&c.writer, parent).await;
    assert_eq!(s, StatusCode::OK, "{tl}");
    let base = &tl["items"][0];
    assert_eq!(base["kind"], "event");
}

#[tokio::test]
async fn closed_issues_keep_their_reason() {
    let c = ctx().await;
    let i = c.issue(&c.writer, "one").await;
    let (s, b) = c
        .patch_issue(
            &c.writer,
            i,
            json!({"status": "done", "close_reason": "not_planned"}),
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");

    let n = c.open_pr("f", Some("Closes EG-1"), DEFAULT_BRANCH, false);
    assert_eq!(c.opened("d1", n).await.0, StatusCode::OK);
    c.merge_on_host(n);
    assert_eq!(c.merged_delivery("d2", n).await.0, StatusCode::OK);

    let row = c.issue_row(i).await;
    assert_eq!(row.status, "done");
    assert_eq!(row.close_reason.as_deref(), Some("not_planned"));
    let evs = closed_events(&c, i).await;
    assert_eq!(evs.len(), 1, "no second closed event");
    assert_eq!(evs[0].1["reason"], "not_planned");
}

#[tokio::test]
async fn the_first_of_two_merges_closes() {
    let c = ctx().await;
    let i = c.issue(&c.writer, "one").await;
    let n1 = c.open_pr("f1", Some("Closes EG-1"), DEFAULT_BRANCH, false);
    let n2 = c.open_pr("f2", Some("Closes EG-1"), DEFAULT_BRANCH, false);
    assert_eq!(c.opened("d1", n1).await.0, StatusCode::OK);
    assert_eq!(c.opened("d2", n2).await.0, StatusCode::OK);
    assert_eq!(c.links().await.len(), 2);

    c.merge_on_host(n1);
    assert_eq!(c.merged_delivery("d3", n1).await.0, StatusCode::OK);
    assert_eq!(c.issue_row(i).await.status, "done");
    assert_eq!(closed_events(&c, i).await.len(), 1);

    c.merge_on_host(n2);
    assert_eq!(c.merged_delivery("d4", n2).await.0, StatusCode::OK);
    assert_eq!(c.issue_row(i).await.status, "done");
    assert_eq!(closed_events(&c, i).await.len(), 1, "no second close");
    assert_eq!(
        c.links().await.len(),
        2,
        "the second pull request stays linked"
    );
}

#[tokio::test]
async fn merge_elsewhere_closes_nothing() {
    let c = ctx().await;
    let i = c.issue(&c.writer, "one").await;
    let n = c.open_pr("f", Some("Closes EG-1"), DEFAULT_BRANCH, false);
    assert_eq!(c.opened("d1", n).await.0, StatusCode::OK);
    assert_eq!(c.links().await.len(), 1);

    // The base is changed away from the default branch: text links go.
    c.pr_edit(n, |pr| pr.base_branch = "develop".into());
    assert_eq!(c.edited("d2", n).await.0, StatusCode::OK);
    assert!(c.links().await.is_empty());

    c.merge_on_host(n);
    assert_eq!(c.merged_delivery("d3", n).await.0, StatusCode::OK);
    assert_eq!(c.issue_row(i).await.status, "todo");

    // First seen on a non-default base: text links nothing and its merge closes nothing.
    let n2 = c.open_pr("f2", Some("Closes EG-1"), "develop", true);
    assert_eq!(c.merged_delivery("d4", n2).await.0, StatusCode::OK);
    assert!(c.links().await.is_empty());
    assert_eq!(c.issue_row(i).await.status, "todo");
}

#[tokio::test]
async fn first_seen_in_its_merge_delivery_closes() {
    let c = ctx().await;
    let i = c.issue(&c.writer, "one").await;
    // The opening message was lost; the host already shows the pull request merged.
    let n = c.open_pr("f", Some("Closes EG-1"), DEFAULT_BRANCH, true);
    let (s, b) = c.merged_delivery("d1", n).await;
    assert_eq!(
        (s, b["outcome"].as_str()),
        (StatusCode::OK, Some("accepted")),
        "{b}"
    );
    assert_eq!(c.issue_row(i).await.status, "done");
    assert_eq!(c.links().await, vec![(i, n, "description".into())]);
    assert_eq!(closed_events(&c, i).await.len(), 1);
    assert!(!c.pending(n).await);
}

#[tokio::test]
async fn edit_of_an_unknown_old_merged_pr_closes_nothing() {
    let c = ctx().await;
    let i = c.issue(&c.writer, "one").await;
    let n = c.open_pr("f", Some("Closes EG-1"), DEFAULT_BRANCH, true);

    for (ev, action, delivery) in [
        ("pull_request", "edited", "d1"),
        ("pull_request", "synchronize", "d2"),
        ("pull_request_review", "submitted", "d3"),
        ("pull_request", "edited", "d4"),
    ] {
        let (s, b) = c.hook(ev, delivery, action, n, false).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert!(c.links().await.is_empty(), "after {action} {delivery}");
        assert_eq!(c.issue_row(i).await.status, "todo");
        assert!(c.issue_events(i).await.is_empty());
        assert!(c.pending(n).await, "the mark stays until the merge message");
    }
    assert!(
        !c.cr_events(n)
            .await
            .iter()
            .any(|(k, _, _)| k == "issue_linked"),
        "no link event on the pull request"
    );
}

#[tokio::test]
async fn opened_handled_after_the_merge_then_the_merge_delivery_closes() {
    let c = ctx().await;
    let i = c.issue(&c.writer, "one").await;
    c.add_branch("9-x", i).await;
    // Every message reads the pull request anew, so this `opened` already shows it merged.
    let n = c.open_pr("9-x", Some("Closes EG-1"), DEFAULT_BRANCH, true);
    let (s, b) = c.hook("pull_request", "d1", "opened", n, false).await;
    assert_eq!(
        (s, b["outcome"].as_str()),
        (StatusCode::OK, Some("accepted")),
        "{b}"
    );
    assert!(c.links().await.is_empty());
    assert_eq!(c.issue_row(i).await.status, "todo");
    assert!(c.pending(n).await);
    assert_eq!(
        c.branch_row("9-x").await,
        Some(i),
        "the branch row is kept for the merge delivery"
    );

    let (s, b) = c.merged_delivery("d2", n).await;
    assert_eq!(
        (s, b["outcome"].as_str()),
        (StatusCode::OK, Some("accepted")),
        "{b}"
    );
    assert_eq!(c.issue_row(i).await.status, "done");
    assert!(
        !c.pending(n).await,
        "the mark is cleared in the same transaction"
    );
    assert_eq!(c.branch_row("9-x").await, None, "the branch row is used");
    assert_eq!(
        c.links().await,
        vec![(i, n, "branch".into()), (i, n, "description".into())]
    );
    assert_eq!(closed_events(&c, i).await.len(), 1);

    // A person reopens the issue; the same delivery again stays open.
    let (s, b) = c.patch_issue(&c.writer, i, json!({"status": "todo"})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(c.merged_delivery("d3", n).await.0, StatusCode::OK);
    assert_eq!(c.issue_row(i).await.status, "todo");
    assert_eq!(closed_events(&c, i).await.len(), 1);
}

#[tokio::test]
async fn a_late_open_message_after_merge_does_nothing() {
    let c = ctx().await;
    let i = c.issue(&c.writer, "one").await;
    let n = c.open_pr("f", Some("Closes EG-1"), DEFAULT_BRANCH, true);
    assert_eq!(c.merged_delivery("d1", n).await.0, StatusCode::OK);
    assert_eq!(c.issue_row(i).await.status, "done");

    let (s, b) = c.patch_issue(&c.writer, i, json!({"status": "todo"})).await;
    assert_eq!(s, StatusCode::OK, "{b}");

    // A late `opened` message reads the pull request anew (merged) and changes nothing.
    let (s, b) = c.opened("d2", n).await;
    assert_eq!(
        (s, b["outcome"].as_str()),
        (StatusCode::OK, Some("accepted")),
        "{b}"
    );
    assert_eq!(c.issue_row(i).await.status, "todo");
    assert_eq!(closed_events(&c, i).await.len(), 1);
}

#[tokio::test]
async fn a_replay_does_not_close_a_reopened_issue() {
    let c = ctx().await;
    let i = c.issue(&c.writer, "one").await;
    let n = c.open_pr("f", Some("Closes EG-1"), DEFAULT_BRANCH, false);
    assert_eq!(c.opened("d1", n).await.0, StatusCode::OK);
    c.merge_on_host(n);
    assert_eq!(c.merged_delivery("d2", n).await.0, StatusCode::OK);
    assert_eq!(c.issue_row(i).await.status, "done");

    let (s, b) = c.patch_issue(&c.writer, i, json!({"status": "todo"})).await;
    assert_eq!(s, StatusCode::OK, "{b}");

    // The same delivery (duplicate), the same payload again, a title edit and a sync.
    let (s, b) = c.merged_delivery("d2", n).await;
    assert_eq!(
        (s, b["outcome"].as_str()),
        (StatusCode::OK, Some("duplicate")),
        "{b}"
    );
    assert_eq!(c.merged_delivery("d3", n).await.0, StatusCode::OK);
    c.pr_edit(n, |pr| pr.title = "edited title".into());
    assert_eq!(c.edited("d4", n).await.0, StatusCode::OK);
    let (s, b) = c.sync_route(&c.writer, n).await;
    assert_eq!(s, StatusCode::OK, "{b}");

    assert_eq!(c.issue_row(i).await.status, "todo");
    assert_eq!(closed_events(&c, i).await.len(), 1);
}

#[tokio::test]
async fn only_the_merger_is_named() {
    let c = ctx().await;
    let i = c.issue(&c.writer, "one").await;
    let author = c.fx.member("ws_editor").await;
    let editor = &c.admin;

    // Opened in Egret by one, edited in Egret by another, merged on GitHub.
    let n = c.open_egret(&author, "f1", "t", Some("Closes EG-1")).await;
    let (s, b) = c.edit_egret(editor, n, "edited Closes EG-1").await;
    assert_eq!(s, StatusCode::OK, "{b}");
    c.merge_on_host(n);
    assert_eq!(c.merged_delivery("d1", n).await.0, StatusCode::OK);
    let row = c.issue_row(i).await;
    assert_eq!(row.status, "done");
    assert_eq!(row.closed_by, None, "no Egret user merged it");
    let evs = closed_events(&c, i).await;
    assert_eq!(evs.len(), 1);
    assert_eq!(evs[0].0, None);

    // Merged in Egret: the person who merged is named.
    let i2 = c.issue(&c.writer, "two").await;
    let author2 = c.fx.member("ws_editor").await;
    let merger = c.fx.member("ws_editor").await;
    let n2 = c
        .open_egret(&author2, "f2", "t2", Some("Closes EG-2"))
        .await;
    let head = c.make_mergeable(n2).await;
    let (s, b) = c.merge_route(&merger, n2, &head).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let row = c.issue_row(i2).await;
    assert_eq!(row.status, "done");
    assert_eq!(row.closed_by, Some(merger.id));
    let evs = closed_events(&c, i2).await;
    assert_eq!(evs.len(), 1);
    assert_eq!(evs[0].0, Some(merger.id));
}

#[tokio::test]
async fn nothing_else_changes_a_status() {
    let c = ctx().await;
    let i = c.issue(&c.writer, "one").await;
    let (s, b) = c
        .patch_issue(&c.writer, i, json!({"status": "in_progress"}))
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let before = c.issue_row(i).await;
    let before_events = c.issue_events(i).await.len();

    let n = c.open_pr("f", None, DEFAULT_BRANCH, false);
    assert_eq!(c.opened("d1", n).await.0, StatusCode::OK);
    assert_eq!(
        c.hook("pull_request", "d2", "converted_to_draft", n, false)
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(
        c.hook("pull_request", "d3", "ready_for_review", n, false)
            .await
            .0,
        StatusCode::OK
    );
    c.pr_edit(n, |pr| pr.head_sha = "e".repeat(40));
    assert_eq!(c.synchronize("d4", n).await.0, StatusCode::OK);
    assert_eq!(c.review("d5", n).await.0, StatusCode::OK);

    // Closed without merging, then reopened.
    c.pr_edit(n, |pr| {
        pr.state = PrState::Closed;
        pr.merged = false;
    });
    assert_eq!(
        c.hook("pull_request", "d6", "closed", n, false).await.0,
        StatusCode::OK
    );
    c.pr_edit(n, |pr| pr.state = PrState::Open);
    assert_eq!(
        c.hook("pull_request", "d7", "reopened", n, false).await.0,
        StatusCode::OK
    );

    let mid = c.issue_row(i).await;
    assert_eq!(mid.status, "in_progress");
    assert_eq!(mid.updated_at, before.updated_at);

    // Linking writes the link event and changes neither status nor updated_at.
    c.link(n, i, c.writer.id).await.unwrap();
    let after = c.issue_row(i).await;
    assert_eq!(after.status, "in_progress");
    assert_eq!(after.updated_at, before.updated_at);
    let evs = c.issue_events(i).await;
    assert_eq!(evs.len(), before_events + 1, "{evs:?}");
    assert_eq!(evs.last().unwrap().0, "pull_request_linked");
}

#[tokio::test]
async fn a_failed_first_sight_of_a_merge_is_not_lost() {
    let c = ctx().await;
    let i = c.issue(&c.writer, "one").await;
    let ws = c.fx.ws.0;
    let name = ws.simple().to_string();
    c.fail_table(
        "plan_issues",
        "UPDATE",
        &name,
        &format!("OLD.workspace_id = '{ws}'::uuid"),
    )
    .await;

    let n = c.open_pr("f", Some("Closes EG-1"), DEFAULT_BRANCH, true);
    // The hook fails on the first merge delivery: nothing is stored.
    let (s, b) = c.merged_delivery("del1", n).await;
    assert!(s.is_server_error(), "{s} {b}");
    assert_eq!(c.cr_count(n).await, 0);

    // A sync message stores the row and sets the mark (it does not touch the issue, so the
    // trigger does not fire).
    let (s, b) = c.synchronize("del2", n).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(c.cr_status(n).await, "merged");
    assert!(c.pending(n).await);
    assert!(c.links().await.is_empty());
    assert_eq!(c.issue_row(i).await.status, "todo");

    // The merge delivery sent again acts on the mark and closes.
    c.drop_fail("plan_issues", &name).await;
    let (s, b) = c.merged_delivery("del1", n).await;
    assert_eq!(
        (s, b["outcome"].as_str()),
        (StatusCode::OK, Some("accepted")),
        "{b}"
    );
    assert_eq!(c.issue_row(i).await.status, "done");
    assert_eq!(c.links().await, vec![(i, n, "description".into())]);
    assert!(!c.pending(n).await);
    assert_eq!(closed_events(&c, i).await.len(), 1);
}

#[tokio::test]
async fn a_failure_rolls_back_the_pull_request_too() {
    let c = ctx().await;
    let i = c.issue(&c.writer, "one").await;
    let n = c.open_pr("f", Some("Closes EG-1"), DEFAULT_BRANCH, false);
    assert_eq!(c.opened("d1", n).await.0, StatusCode::OK);

    let ws = c.fx.ws.0;
    let name = ws.simple().to_string();
    c.fail_table(
        "plan_issues",
        "UPDATE",
        &name,
        &format!("OLD.workspace_id = '{ws}'::uuid"),
    )
    .await;
    c.merge_on_host(n);
    let (s, b) = c.merged_delivery("dm1", n).await;
    assert!(s.is_server_error(), "{s} {b}");

    // No merged state either; the delivery was released for the next attempt.
    assert_eq!(c.cr_status(n).await, "open");
    assert_eq!(c.issue_row(i).await.status, "todo");
    assert_eq!(closed_events(&c, i).await.len(), 0);

    c.drop_fail("plan_issues", &name).await;
    let (s, b) = c.merged_delivery("dm1", n).await;
    assert_eq!(
        (s, b["outcome"].as_str()),
        (StatusCode::OK, Some("accepted")),
        "{b}"
    );
    assert_eq!(c.cr_status(n).await, "merged");
    assert_eq!(c.issue_row(i).await.status, "done");
    assert_eq!(closed_events(&c, i).await.len(), 1);
}

#[tokio::test]
async fn connecting_a_repository_closes_nothing() {
    let c = ctx().await;
    let i = c.issue(&c.writer, "one").await;
    // Old merged pull requests the repository already had when it was connected: the sync
    // stores them as merged without links or closes.
    for number in [77, 78] {
        let pr = PrInfo {
            number,
            title: format!("old {number}"),
            body: Some("Closes EG-1".into()),
            state: PrState::Closed,
            merged: true,
            draft: false,
            head_branch: format!("old-{number}"),
            head_sha: "a".repeat(40),
            head_repo: Some(c.repo.clone()),
            base_branch: DEFAULT_BRANCH.into(),
            base_sha: Some("b".repeat(40)),
            base_repo: c.repo.clone(),
            base_repo_id: None,
            url: format!("https://git.example.test/{}/pull/{number}", c.repo),
            mergeable: Some(true),
            merged_sha: Some("c".repeat(40)),
            merged_at: None,
            author_login: "someone".into(),
            node_id: None,
        };
        c.fx.state
            .changes
            .apply_pr(
                c.fx.ws.0,
                c.pid,
                &c.repo,
                &pr,
                None,
                None,
                Heard::Other,
                None,
            )
            .await
            .expect("sync stores the old merged pull request");
        assert!(c.pending(number).await);
    }
    assert!(c.links().await.is_empty());
    assert_eq!(c.issue_row(i).await.status, "todo");
    assert_eq!(closed_events(&c, i).await.len(), 0);
}

#[tokio::test]
async fn merge_button_and_webhook_together() {
    let c = ctx().await;
    let i = c.issue(&c.writer, "one").await;
    let author = c.fx.member("ws_editor").await;
    let merger = c.fx.member("ws_editor").await;
    let n = c
        .open_egret(&author, "f-race", "t", Some("Closes EG-1"))
        .await;
    let head = c.make_mergeable(n).await;
    let cr_id: Uuid = sqlx::query_scalar(
        "SELECT id FROM dbt.change_requests WHERE project_id = $1 AND number = $2",
    )
    .bind(c.pid)
    .bind(n)
    .fetch_one(&c.fx.db.pool)
    .await
    .unwrap();

    // Hold the change request's row so both writers wait on it and are let go together.
    let mut hold = c.fx.db.pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM dbt.change_requests WHERE id = $1 FOR UPDATE")
        .bind(cr_id)
        .execute(&mut *hold)
        .await
        .unwrap();

    use tower::ServiceExt;
    let router = c.fx.router.clone();
    let token = merger.token.clone();
    let slug = c.fx.slug.clone();
    let pid = c.pid;
    let merge_task = tokio::spawn(async move {
        let req = axum::http::Request::builder()
            .method("POST")
            .uri(format!(
                "/api/ws/{slug}/dbt/projects/{pid}/change-requests/{n}/merge"
            ))
            .header("Cookie", format!("egret_session={token}; egret_csrf=c1"))
            .header("x-egret-csrf", "c1")
            .header("Content-Type", "application/json")
            .body(axum::body::Body::from(
                json!({"head_sha": head}).to_string(),
            ))
            .unwrap();
        let resp = router.oneshot(req).await.unwrap();
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null),
        )
    });

    let router = c.fx.router.clone();
    let slug = c.fx.slug.clone();
    let pid_s = c.pid.to_string();
    let body = c.payload("closed", n, true);
    let sig = sign(&c.secret, &body);
    let hook_task = tokio::spawn(async move {
        let req = axum::http::Request::builder()
            .method("POST")
            .uri(format!("/api/hooks/dbt/{slug}/{pid_s}/github"))
            .header("x-github-event", "pull_request")
            .header("x-github-delivery", "race-d1")
            .header("x-hub-signature-256", sig)
            .header("content-type", "application/json")
            .body(axum::body::Body::from(body))
            .unwrap();
        let resp = router.oneshot(req).await.unwrap();
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null),
        )
    });

    c.wait_blocked(2).await;
    hold.commit().await.unwrap();
    let (mr, hr) = (merge_task.await.unwrap(), hook_task.await.unwrap());
    assert!(
        mr.0 == StatusCode::OK || mr.0 == StatusCode::CONFLICT,
        "merge route: {:?} {}",
        mr.0,
        mr.1
    );
    assert_eq!(
        (hr.0, hr.1["outcome"].as_str()),
        (StatusCode::OK, Some("accepted")),
        "{hr:?}"
    );

    // One closed event, under the merger's name even when the webhook's write came first.
    let evs = closed_events(&c, i).await;
    assert_eq!(evs.len(), 1, "{evs:?}");
    let row = c.issue_row(i).await;
    assert_eq!(row.status, "done");
    assert_eq!(
        evs[0].0,
        Some(merger.id),
        "the merge event names the merger"
    );
    assert_eq!(
        row.closed_by,
        Some(merger.id),
        "only the merger is named when the webhook wins the race"
    );
}

#[tokio::test]
async fn one_bad_pull_request_does_not_stop_the_sync() {
    let c = ctx().await;
    let i1 = c.issue(&c.writer, "one").await;
    let info = c.issue_row(i1).await;
    let n1 = c.open_pr("p1", Some("Closes EG-1"), DEFAULT_BRANCH, false);
    let n2 = c.open_pr("p2", None, DEFAULT_BRANCH, false);
    let n3 = c.open_pr("p3", None, DEFAULT_BRANCH, false);

    let ws = c.fx.ws.0;
    let name = ws.simple().to_string();
    c.fail_table(
        "plan_links",
        "INSERT",
        &name,
        &format!(
            "NEW.workspace_id = '{ws}'::uuid AND NEW.issue_id = '{}'::uuid",
            info.id
        ),
    )
    .await;

    let r = egret_dbt::reconcile_project(&c.fx.state, c.fx.ws.0, c.pid).await;
    assert!(r.is_err(), "the pass reports the failure: {r:?}");

    let crs: Vec<i32> = sqlx::query_scalar(
        "SELECT number FROM dbt.change_requests WHERE project_id = $1 ORDER BY number",
    )
    .bind(c.pid)
    .fetch_all(&c.fx.db.pool)
    .await
    .unwrap();
    assert_eq!(crs, vec![n2, n3], "the other two are written");
    let stale: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM dbt.change_requests \
         WHERE project_id = $1 AND status = 'open' AND sync_state = 'stale'",
    )
    .bind(c.pid)
    .fetch_one(&c.fx.db.pool)
    .await
    .unwrap();
    assert_eq!(stale, 2, "the project is marked stale");

    c.drop_fail("plan_links", &name).await;
    assert_eq!(
        egret_dbt::reconcile_project(&c.fx.state, c.fx.ws.0, c.pid).await,
        Ok(())
    );
    let crs: Vec<i32> = sqlx::query_scalar(
        "SELECT number FROM dbt.change_requests WHERE project_id = $1 ORDER BY number",
    )
    .bind(c.pid)
    .fetch_all(&c.fx.db.pool)
    .await
    .unwrap();
    assert_eq!(crs, vec![n1, n2, n3], "the next pass repairs it");
    let ok: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM dbt.change_requests \
         WHERE project_id = $1 AND status = 'open' AND sync_state = 'ok'",
    )
    .bind(c.pid)
    .fetch_one(&c.fx.db.pool)
    .await
    .unwrap();
    assert_eq!(ok, 3);
    assert_eq!(c.links().await, vec![(i1, n1, "description".into())]);
}

#[tokio::test]
async fn link_after_merge_closes_nothing() {
    let c = ctx().await;
    let i = c.issue(&c.writer, "linked late").await;
    let n = c.open_pr("f", None, DEFAULT_BRANCH, false);
    assert_eq!(c.opened("d1", n).await.0, StatusCode::OK);
    c.merge_on_host(n);
    assert_eq!(c.merged_delivery("d2", n).await.0, StatusCode::OK);
    assert_eq!(c.issue_row(i).await.status, "todo", "not linked yet");

    let (s, b) =
        c.fx.send(
            "PUT",
            &format!("/plan/issues/{i}/pull-requests/{}/{n}", c.pid),
            Some(&c.writer),
            true,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(c.links().await, vec![(i, n, "person".into())]);
    let row = c.issue_row(i).await;
    assert_eq!(row.status, "todo", "linking after the merge closes nothing");
    assert_eq!(row.close_reason, None);
    assert!(closed_events(&c, i).await.is_empty());
}

#[tokio::test]
async fn default_branch_changed_before_merge_closes_the_issue() {
    let c = ctx().await;
    let i = c.issue(&c.writer, "one").await;
    // The pull request is already into `trunk`, but the setting still names `main`.
    let n = c.open_pr("f", Some("Closes EG-1"), "trunk", false);
    assert_eq!(c.opened("d1", n).await.0, StatusCode::OK);
    assert!(c.links().await.is_empty());
    assert_eq!(c.issue_row(i).await.status, "todo");

    c.set_default_branch("trunk").await;
    c.merge_on_host(n);
    assert_eq!(c.merged_delivery("d2", n).await.0, StatusCode::OK);
    assert_eq!(c.issue_row(i).await.status, "done");
    assert_eq!(
        c.links().await,
        vec![(i, n, "description".into())],
        "the links are recomputed before closing"
    );
    assert_eq!(closed_events(&c, i).await.len(), 1);
}

#[tokio::test]
async fn default_branch_renamed_and_retargeted_before_merge_still_closes_and_links() {
    let c = ctx().await;
    let i = c.issue(&c.writer, "one").await;
    let n = c.open_pr("f", Some("Closes EG-1"), DEFAULT_BRANCH, false);
    assert_eq!(c.opened("d1", n).await.0, StatusCode::OK);
    assert_eq!(c.links().await, vec![(i, n, "description".into())]);

    // The host renames the default branch to trunk and retargets the pull request; the setting
    // still names main, so the link is recomputed away.
    c.pr_edit(n, |pr| pr.base_branch = "trunk".into());
    assert_eq!(c.edited("d2", n).await.0, StatusCode::OK);
    assert!(c.links().await.is_empty());
    assert_eq!(c.issue_row(i).await.status, "todo");

    c.set_default_branch("trunk").await;
    c.merge_on_host(n);
    assert_eq!(c.merged_delivery("d3", n).await.0, StatusCode::OK);
    assert_eq!(c.issue_row(i).await.status, "done");
    assert_eq!(
        c.links().await,
        vec![(i, n, "description".into())],
        "the link comes back and closes the issue"
    );
    assert_eq!(closed_events(&c, i).await.len(), 1);
}

#[tokio::test]
async fn two_first_sights_at_once_close_the_issue() {
    let c = ctx().await;
    let i = c.issue(&c.writer, "one").await;
    // The repository was just connected and the opening message was lost: these are two
    // first sights of an already merged pull request, arriving at the same moment.
    let n = c.open_pr("f", Some("Closes EG-1"), DEFAULT_BRANCH, true);

    // Hold both inserts briefly so both transactions read "no row" before either inserts.
    let name = Uuid::new_v4().simple().to_string();
    let func = format!("dbt_test_slow_{name}");
    let trig = format!("dbt_test_slow_trig_{name}");
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "CREATE OR REPLACE FUNCTION {func}() RETURNS trigger AS $$ \
         BEGIN PERFORM pg_sleep(0.5); RETURN NEW; END $$ LANGUAGE plpgsql"
    )))
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "CREATE TRIGGER {trig} BEFORE INSERT ON dbt.change_requests FOR EACH ROW \
         WHEN (NEW.project_id = '{}'::uuid AND NEW.number = {n}) \
         EXECUTE FUNCTION {func}()",
        c.pid
    )))
    .execute(&c.fx.db.pool)
    .await
    .unwrap();

    let (sync, merge) = tokio::join!(c.synchronize("d-sync", n), c.merged_delivery("d-merge", n));
    assert_eq!(
        (sync.0, sync.1["outcome"].as_str()),
        (StatusCode::OK, Some("accepted")),
        "synchronize: {sync:?}"
    );
    assert_eq!(
        (merge.0, merge.1["outcome"].as_str()),
        (StatusCode::OK, Some("accepted")),
        "merge delivery: {merge:?}"
    );
    assert_eq!(c.issue_row(i).await.status, "done");
    assert_eq!(closed_events(&c, i).await.len(), 1);
    assert_eq!(c.links().await, vec![(i, n, "description".into())]);
    assert!(!c.pending(n).await, "the pending mark is cleared");
}

fn spawn_merge(
    c: &LinkCtx,
    who: &common::User,
    n: i32,
    head: &str,
) -> tokio::task::JoinHandle<(StatusCode, Value)> {
    use tower::ServiceExt;
    let router = c.fx.router.clone();
    let token = who.token.clone();
    let slug = c.fx.slug.clone();
    let pid = c.pid;
    let head = head.to_string();
    tokio::task::spawn(async move {
        let req = axum::http::Request::builder()
            .method("POST")
            .uri(format!(
                "/api/ws/{slug}/dbt/projects/{pid}/change-requests/{n}/merge"
            ))
            .header("Cookie", format!("egret_session={token}; egret_csrf=c1"))
            .header("x-egret-csrf", "c1")
            .header("Content-Type", "application/json")
            .body(axum::body::Body::from(
                json!({"head_sha": head}).to_string(),
            ))
            .unwrap();
        let resp = router.oneshot(req).await.unwrap();
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null),
        )
    })
}

#[tokio::test]
async fn an_old_claim_then_an_edit_then_a_merge_on_the_host_names_nobody() {
    let c = ctx().await;
    let merger = c.fx.member("ws_editor").await;
    let i = c.issue(&c.writer, "one").await;
    let n = c.open_pr("f", Some("Closes EG-1"), DEFAULT_BRANCH, false);
    assert_eq!(c.opened("d1", n).await.0, StatusCode::OK);
    let cr_id = c.cr_id(n).await;
    let head = c.head_sha(n).await;
    assert!(c
        .fx
        .state
        .changes
        .claim_merge(cr_id, &head, Uuid::new_v4(), merger.id)
        .await
        .unwrap());
    sqlx::query(
        "UPDATE dbt.change_requests \
         SET merge_claimed_at = now() - interval '1 hour', \
             updated_at = now() - interval '1 hour' WHERE id = $1",
    )
    .bind(cr_id)
    .execute(&c.fx.db.pool)
    .await
    .unwrap();

    // An edit on the host bumps updated_at; the claim is still old.
    c.pr_edit(n, |pr| pr.body = Some("Closes EG-1, edited".into()));
    assert_eq!(c.edited("d2", n).await.0, StatusCode::OK);
    c.merge_on_host(n);
    assert_eq!(c.merged_delivery("d3", n).await.0, StatusCode::OK);

    let row = c.issue_row(i).await;
    assert_eq!(row.status, "done");
    assert_eq!(row.closed_by, None, "an old claim names nobody");
    let evs = closed_events(&c, i).await;
    assert_eq!(evs.len(), 1);
    assert_eq!(evs[0].0, None);
}

#[tokio::test]
async fn a_webhook_during_an_open_attempt_names_nobody() {
    let c = ctx().await;
    let merger = c.fx.member("ws_editor").await;
    let i = c.issue(&c.writer, "one").await;
    let n = c.open_pr("f", Some("Closes EG-1"), DEFAULT_BRANCH, false);
    assert_eq!(c.opened("d1", n).await.0, StatusCode::OK);
    let cr_id = c.cr_id(n).await;
    let head = c.head_sha(n).await;
    // A's attempt is in flight (claimed) when B merges the pull request on GitHub.
    assert!(c
        .fx
        .state
        .changes
        .claim_merge(cr_id, &head, Uuid::new_v4(), merger.id)
        .await
        .unwrap());
    c.merge_on_host(n);
    assert_eq!(c.merged_delivery("d2", n).await.0, StatusCode::OK);

    let row = c.issue_row(i).await;
    assert_eq!(row.status, "done");
    assert_eq!(
        row.closed_by, None,
        "the in-flight attempt's person is not named"
    );
    let evs = closed_events(&c, i).await;
    assert_eq!(evs.len(), 1);
    assert_eq!(evs[0].0, None);
}

#[tokio::test]
async fn the_claim_window_starts_at_the_claim_and_no_other_write_touches_it() {
    let c = ctx().await;
    let first = c.fx.member("ws_editor").await;
    let second = c.fx.member("ws_editor").await;
    let n = c.open_egret(&first, "f-claim", "t", None).await;
    let head = c.head_sha(n).await;
    let cr_id = c.cr_id(n).await;
    let attempt = Uuid::new_v4();
    assert!(c
        .fx
        .state
        .changes
        .claim_merge(cr_id, &head, attempt, first.id)
        .await
        .unwrap());
    let (state, claimed, _) = c.merge_row(n).await;
    assert_eq!(state, "merging");
    let claimed = claimed.expect("claim_merge records when the attempt was claimed");

    // An edit bumps updated_at, not merge_claimed_at: the attempt stays open.
    sqlx::query("UPDATE dbt.change_requests SET updated_at = now() WHERE id = $1")
        .bind(cr_id)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    assert!(
        !c.fx
            .state
            .changes
            .claim_merge(cr_id, &head, Uuid::new_v4(), second.id)
            .await
            .unwrap(),
        "a recent claim is still open after an edit bumps updated_at"
    );

    // Once the claim itself is older than five minutes, another attempt may take over.
    sqlx::query("UPDATE dbt.change_requests SET merge_claimed_at = now() - interval '6 minutes' WHERE id = $1")
        .bind(cr_id)
        .execute(&c.fx.db.pool)
        .await
        .unwrap();
    let second_attempt = Uuid::new_v4();
    assert!(
        c.fx.state
            .changes
            .claim_merge(cr_id, &head, second_attempt, second.id)
            .await
            .unwrap(),
        "an old claim can be claimed again"
    );
    let (_, claimed_before_release, _) = c.merge_row(n).await;
    let claimed_before_release = claimed_before_release.expect("a takeover records its claim time");
    assert_ne!(claimed_before_release, claimed);
    c.fx.state
        .changes
        .release_merge(cr_id, second_attempt, "failed")
        .await
        .unwrap();
    let (state, claimed_after_release, _) = c.merge_row(n).await;
    assert_eq!(state, "failed");
    assert_eq!(
        claimed_after_release,
        Some(claimed_before_release),
        "release_merge does not touch merge_claimed_at"
    );
}

#[tokio::test]
async fn a_client_that_disconnects_leaves_no_claim_behind() {
    let c = ctx().await;
    let author = c.fx.member("ws_editor").await;
    let merger = c.fx.member("ws_editor").await;
    let i = c.issue(&c.writer, "one").await;
    let n = c
        .open_egret(&author, "f-gone", "t", Some("Closes EG-1"))
        .await;
    let head = c.make_mergeable(n).await;
    let name = Uuid::new_v4().simple().to_string();
    let func = format!("dbt_test_slow_close_{name}");
    let trig = format!("dbt_test_trig_slow_close_{name}");
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "CREATE OR REPLACE FUNCTION {func}() RETURNS trigger AS $$ \
         BEGIN PERFORM pg_sleep(0.8); RETURN NEW; END $$ LANGUAGE plpgsql"
    )))
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "CREATE TRIGGER {trig} BEFORE UPDATE ON dbt.plan_issues FOR EACH ROW \
         WHEN (OLD.status <> 'done' AND NEW.status = 'done') EXECUTE FUNCTION {func}()"
    )))
    .execute(&c.fx.db.pool)
    .await
    .unwrap();

    let task = spawn_merge(&c, &merger, n, &head);
    let mut saw_claim = false;
    for _ in 0..200 {
        if c.merge_row(n).await.0 == "merging" {
            saw_claim = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(15)).await;
    }
    assert!(saw_claim, "the merge attempt was claimed");
    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    // The client goes away in the middle of the merge.
    task.abort();
    let _ = task.await;

    let mut final_state = String::new();
    for _ in 0..300 {
        final_state = c.merge_row(n).await.0;
        if final_state != "merging" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP TRIGGER IF EXISTS {trig} ON dbt.plan_issues"
    )))
    .execute(&c.fx.db.pool)
    .await
    .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP FUNCTION IF EXISTS {func}()"
    )))
    .execute(&c.fx.db.pool)
    .await
    .unwrap();

    assert_eq!(
        final_state, "merged",
        "the merge finished and ended the claim after the client left"
    );
    let row = c.issue_row(i).await;
    assert_eq!(row.status, "done");
    assert_eq!(row.closed_by, Some(merger.id));
    let evs = closed_events(&c, i).await;
    assert_eq!(evs.len(), 1);
    assert_eq!(evs[0].0, Some(merger.id));
}

#[tokio::test]
async fn an_egret_merge_names_the_merger_when_the_webhook_was_first() {
    let c = ctx().await;
    let author = c.fx.member("ws_editor").await;
    let merger = c.fx.member("ws_editor").await;
    let i = c.issue(&c.writer, "one").await;
    let n = c
        .open_egret(&author, "f-web-first", "t", Some("Closes EG-1"))
        .await;
    let head = c.make_mergeable(n).await;
    let (entered, release) = common::forge_pause_merge(&c.repo);
    let task = spawn_merge(&c, &merger, n, &head);
    tokio::time::timeout(std::time::Duration::from_secs(5), entered.notified())
        .await
        .expect("the merge reached the host");

    // The host has merged; the webhook lands before the route's own write.
    let (s, b) = c.merged_delivery("d-web", n).await;
    assert_eq!(
        (s, b["outcome"].as_str()),
        (StatusCode::OK, Some("accepted")),
        "{b}"
    );
    let row = c.issue_row(i).await;
    assert_eq!(row.status, "done");
    assert_eq!(
        row.closed_by, None,
        "the webhook path never guesses the merger"
    );
    assert_eq!(closed_events(&c, i).await[0].0, None);

    release.notify_one();
    let (s, b) = task.await.unwrap();
    assert_eq!(s, StatusCode::OK, "{b}");
    let row = c.issue_row(i).await;
    assert_eq!(
        row.closed_by,
        Some(merger.id),
        "the successful merge names the merger"
    );
    let evs = closed_events(&c, i).await;
    assert_eq!(evs.len(), 1);
    assert_eq!(evs[0].0, Some(merger.id));
}
