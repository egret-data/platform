//! Links between pull requests and issues (slice A10, T3b-1): the hook's text and branch links,
//! what a reader may see, and the person link and unlink operations.

mod common;

use axum::http::StatusCode;
use common::planning_links::{ctx, ctx_in, sign, LinkCtx, DEFAULT_BRANCH};
use common::User;
use egret_dbt::planning::errors::{PlanError, StoreError};
use egret_dbt::planning::links::Heard;
use egret_dbt::planning::read::{self, Reader};
use serde_json::json;
use uuid::Uuid;

async fn create_issues(c: &LinkCtx, who: &User, n: i32) -> Vec<i32> {
    let mut out = Vec::new();
    for k in 1..=n {
        out.push(c.issue(who, &format!("issue {k}")).await);
    }
    out
}

/// Events of an issue of one kind.
async fn count_events(c: &LinkCtx, issue: i32, kind: &str) -> usize {
    c.issue_events(issue)
        .await
        .iter()
        .filter(|(e, _, _)| e == kind)
        .count()
}

#[tokio::test]
async fn text_links_follow_the_description() {
    let c = ctx().await;
    let i1 = c.issue(&c.writer, "first").await;
    let i2 = c.issue(&c.writer, "second").await;
    let n = c.open_pr("feat-a", Some("Closes EG-1"), DEFAULT_BRANCH, false);

    // First sight links from the description.
    let (s, _) = c.opened("d1", n).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(c.links().await, vec![(i1, n, "description".into())]);

    // The description changes: the old keyword's link goes, the new one appears.
    c.pr_edit(n, |pr| pr.body = Some("Closes EG-2".into()));
    assert_eq!(c.edited("d2", n).await.0, StatusCode::OK);
    assert_eq!(c.links().await, vec![(i2, n, "description".into())]);

    // A person links EG-1 too.
    c.link(n, i1, c.writer.id).await.unwrap();
    assert_eq!(
        c.links().await,
        vec![(i1, n, "person".into()), (i2, n, "description".into())]
    );
    assert_eq!(count_events(&c, i1, "pull_request_linked").await, 2);
    assert_eq!(count_events(&c, i1, "pull_request_unlinked").await, 1);

    // The text names both issues; then it stops naming EG-1: its description row goes, the
    // person's link stays.
    c.pr_edit(n, |pr| {
        pr.body = Some("Closes EG-1 Closes EG-2".into());
    });
    assert_eq!(c.edited("d3", n).await.0, StatusCode::OK);
    assert_eq!(
        c.links().await,
        vec![
            (i1, n, "description".into()),
            (i1, n, "person".into()),
            (i2, n, "description".into()),
        ]
    );
    let (s, detail) = c.issue_detail(&c.writer, i1).await;
    assert_eq!(s, StatusCode::OK, "{detail}");
    let pr = &detail["pull_requests"][0];
    assert_eq!(pr["number"], n);
    assert_eq!(pr["from_description"], true);

    c.pr_edit(n, |pr| pr.body = Some("Closes EG-2".into()));
    assert_eq!(c.edited("d4", n).await.0, StatusCode::OK);
    assert_eq!(
        c.links().await,
        vec![(i1, n, "person".into()), (i2, n, "description".into())]
    );
    let (_, detail) = c.issue_detail(&c.writer, i1).await;
    assert_eq!(detail["pull_requests"][0]["from_description"], false);

    // The base moves away from the default branch: text links go, the person's link stays.
    c.pr_edit(n, |pr| pr.base_branch = "develop".into());
    assert_eq!(c.edited("d5", n).await.0, StatusCode::OK);
    assert_eq!(c.links().await, vec![(i1, n, "person".into())]);

    // No unlink event for EG-1 when only its description row went (the pair stayed).
    assert_eq!(count_events(&c, i1, "pull_request_linked").await, 2);
    assert_eq!(count_events(&c, i1, "pull_request_unlinked").await, 1);
    // EG-2: linked once and unlinked once.
    assert_eq!(count_events(&c, i2, "pull_request_linked").await, 1);
    assert_eq!(count_events(&c, i2, "pull_request_unlinked").await, 1);
}

#[tokio::test]
async fn hash_9_is_never_eg_9() {
    let c = ctx().await;
    let issues = create_issues(&c, &c.writer, 9).await;
    let i9 = issues[8];
    assert_eq!(i9, 9);

    // `#9` is GitHub's number and closes nothing.
    let n1 = c.open_pr("feat-a", Some("Closes #9"), DEFAULT_BRANCH, false);
    assert_eq!(c.opened("d1", n1).await.0, StatusCode::OK);
    assert!(c.links().await.is_empty(), "{:?}", c.links().await);

    // Pull request number 9 with `Closes EG-9` links only the issue.
    let mut n9 = n1;
    for k in 2..=9 {
        let _ = c.open_pr(&format!("dummy-{k}"), None, DEFAULT_BRANCH, false);
        n9 = k;
    }
    assert_eq!(n9, 9);
    c.pr_edit(n9, |pr| pr.body = Some("Closes EG-9".into()));
    assert_eq!(c.opened("d9", n9).await.0, StatusCode::OK);
    assert_eq!(c.links().await, vec![(9, 9, "description".into())]);
}

#[tokio::test]
async fn text_never_reaches_another_workspace() {
    let a = ctx().await;
    let b = ctx().await;

    // Workspace B has EG-9; workspace A has EG-1 and a deleted EG-2.
    let _b = create_issues(&b, &b.writer, 9).await;
    let _a1 = a.issue(&a.writer, "a one").await;
    let a2 = a.issue(&a.writer, "a two").await;
    let (s, d) = a.delete_issue(&a.writer, a2).await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{d}");

    let n_other = a.open_pr("f-other", Some("Closes EG-9"), DEFAULT_BRANCH, false);
    let n_deleted = a.open_pr("f-deleted", Some("Closes EG-2"), DEFAULT_BRANCH, false);
    let n_unknown = a.open_pr("f-unknown", Some("Closes EG-99"), DEFAULT_BRANCH, false);

    let r1 = a.opened("da1", n_other).await;
    let r2 = a.opened("da2", n_deleted).await;
    let r3 = a.opened("da3", n_unknown).await;
    // Same answer for every case: the text reveals nothing.
    for (s, body) in [&r1, &r2, &r3] {
        assert_eq!(
            (*s, body["outcome"].as_str()),
            (StatusCode::OK, Some("accepted")),
            "{body}"
        );
    }
    assert!(a.links().await.is_empty(), "{:?}", a.links().await);
    assert!(a.issue_events(1).await.is_empty());
    for n in [n_other, n_deleted, n_unknown] {
        assert!(
            !a.cr_events(n)
                .await
                .iter()
                .any(|(k, _, _)| k == "issue_linked"),
            "an issue link event was written for pull request {n}"
        );
    }
    // The other workspace's EG-9 was not linked either.
    assert!(b.links().await.is_empty());
}

#[tokio::test]
async fn one_repository_in_two_workspaces() {
    let repo = format!("acme/shared-{}", Uuid::new_v4().simple());
    let a = ctx_in(repo.clone()).await;
    let b = ctx_in(repo).await;
    let _a = create_issues(&a, &a.writer, 9).await;
    let _b = create_issues(&b, &b.writer, 9).await;

    let n = a.open_pr("feat-a", Some("Closes EG-9"), DEFAULT_BRANCH, false);
    assert_eq!(a.opened("da1", n).await.0, StatusCode::OK);
    assert_eq!(b.opened("db1", n).await.0, StatusCode::OK);
    assert_eq!(a.links().await, vec![(9, n, "description".into())]);
    assert_eq!(b.links().await, vec![(9, n, "description".into())]);

    a.merge_on_host(n);
    assert_eq!(a.merged_delivery("da2", n).await.0, StatusCode::OK);
    assert_eq!(a.issue_row(9).await.status, "done");
    assert_eq!(
        b.issue_row(9).await.status,
        "todo",
        "B is not closed by A's delivery"
    );

    assert_eq!(b.merged_delivery("db2", n).await.0, StatusCode::OK);
    assert_eq!(b.issue_row(9).await.status, "done");
}

#[tokio::test]
async fn issue_of_any_dbt_project() {
    let c = ctx().await;
    let i1 = c.issue(&c.writer, "one").await;
    let other_repo = format!("acme/{}", Uuid::new_v4().simple());
    let p2 = common::planning_links::add_project(&c.fx, &c.admin, &other_repo).await;

    let n1 = c.open_pr("p1", Some("Closes EG-1"), DEFAULT_BRANCH, false);
    assert_eq!(c.opened("d1", n1).await.0, StatusCode::OK);

    let n2 = common::forge_open(&other_repo, "p2", false);
    common::forge_change(&other_repo, n2, |pr| {
        pr.body = Some("Closes EG-1".into());
        pr.base_branch = DEFAULT_BRANCH.into();
    });
    let (s, body) = common::planning_links::send_hook(
        &c.fx,
        p2.pid,
        &other_repo,
        &p2.secret,
        "pull_request",
        "d2",
        "opened",
        n2,
        false,
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{body}");

    assert_eq!(
        c.links().await,
        vec![
            (i1, n1, "description".into()),
            (i1, n2, "description".into())
        ]
    );
}

#[tokio::test]
async fn branch_links_on_first_sight_only() {
    let c = ctx().await;
    let i1 = c.issue(&c.writer, "one").await;
    c.add_branch("9-x", i1).await;

    let n = c.open_pr("9-x", None, DEFAULT_BRANCH, false);
    assert_eq!(c.opened("d1", n).await.0, StatusCode::OK);
    assert_eq!(c.links().await, vec![(i1, n, "branch".into())]);
    assert_eq!(
        c.branch_row("9-x").await,
        None,
        "the row is deleted once used"
    );

    // A person removes the link; a later delivery does not bring it back.
    c.unlink(n, i1, c.writer.id).await.unwrap();
    assert!(c.links().await.is_empty());
    assert_eq!(c.edited("d2", n).await.0, StatusCode::OK);
    assert!(c.links().await.is_empty());

    // A branch with that shape that is not in `plan_branches` links nothing.
    let n2 = c.open_pr("9-y", None, DEFAULT_BRANCH, false);
    assert_eq!(c.opened("d3", n2).await.0, StatusCode::OK);
    assert!(c.links().await.is_empty());
}

#[tokio::test]
async fn a_reused_branch_name_links_once() {
    let c = ctx().await;
    let i1 = c.issue(&c.writer, "one").await;
    c.add_branch("9-x", i1).await;

    let n1 = c.open_pr("9-x", None, DEFAULT_BRANCH, false);
    assert_eq!(c.opened("d1", n1).await.0, StatusCode::OK);
    assert_eq!(c.links().await, vec![(i1, n1, "branch".into())]);

    c.merge_on_host(n1);
    assert_eq!(c.merged_delivery("d2", n1).await.0, StatusCode::OK);
    assert_eq!(c.issue_row(i1).await.status, "done");

    // A person reopens the issue and opens another pull request from the same branch name.
    let (s, b) = c
        .patch_issue(&c.writer, i1, json!({"status": "todo"}))
        .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let n2 = c.open_pr("9-x", None, DEFAULT_BRANCH, false);
    assert_eq!(c.opened("d3", n2).await.0, StatusCode::OK);
    assert_eq!(c.links().await, vec![(i1, n1, "branch".into())]);

    c.merge_on_host(n2);
    assert_eq!(c.merged_delivery("d4", n2).await.0, StatusCode::OK);
    let row = c.issue_row(i1).await;
    assert_eq!(row.status, "todo", "a reused branch name closes nothing");
    assert_eq!(row.close_reason, None);
}

#[tokio::test]
async fn a_link_from_the_description_cannot_be_unticked() {
    let c = ctx().await;
    let i1 = c.issue(&c.writer, "one").await;
    let n = c.open_pr("feat-a", Some("Closes EG-1"), DEFAULT_BRANCH, false);
    assert_eq!(c.opened("d1", n).await.0, StatusCode::OK);

    let r = c.unlink(n, i1, c.writer.id).await;
    assert!(
        matches!(r, Err(StoreError::Plan(PlanError::LinkFromDescription))),
        "{r:?}"
    );
    assert_eq!(c.links().await, vec![(i1, n, "description".into())]);

    // A person linked it too: still refused, nothing changes.
    c.link(n, i1, c.writer.id).await.unwrap();
    let r = c.unlink(n, i1, c.writer.id).await;
    assert!(
        matches!(r, Err(StoreError::Plan(PlanError::LinkFromDescription))),
        "{r:?}"
    );
    assert_eq!(
        c.links().await,
        vec![(i1, n, "description".into()), (i1, n, "person".into())]
    );

    // After the keyword is edited away the person's link is left and can be removed.
    c.pr_edit(n, |pr| pr.body = Some("no keyword".into()));
    assert_eq!(c.edited("d2", n).await.0, StatusCode::OK);
    assert_eq!(c.links().await, vec![(i1, n, "person".into())]);
    c.unlink(n, i1, c.writer.id).await.unwrap();
    assert!(c.links().await.is_empty());
}

#[tokio::test]
async fn limits_of_ten() {
    // A person linking to an issue already linked to ten pull requests gets 422 plan_too_many.
    let c = ctx().await;
    let i1 = c.issue(&c.writer, "one").await;
    let mut prs = Vec::new();
    for k in 1..=10 {
        let n = c.open_pr(&format!("b{k}"), None, DEFAULT_BRANCH, false);
        assert_eq!(c.opened(&format!("d{k}"), n).await.0, StatusCode::OK);
        c.link(n, i1, c.writer.id).await.unwrap();
        prs.push(n);
    }
    let n11 = c.open_pr("b11", None, DEFAULT_BRANCH, false);
    assert_eq!(c.opened("d11", n11).await.0, StatusCode::OK);
    let r = c.link(n11, i1, c.writer.id).await;
    match r {
        Err(StoreError::Plan(PlanError::TooMany { field, max })) => {
            assert_eq!((field, max), ("pull_requests", 10));
        }
        other => panic!("expected plan_too_many, got {other:?}"),
    }

    // From text: an issue at ten pull requests silently gets no eleventh link.
    let n12 = c.open_pr("text-full", Some("Closes EG-1"), DEFAULT_BRANCH, false);
    let (s, body) = c.opened("d12", n12).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert!(
        !c.links()
            .await
            .iter()
            .any(|(i, n, _)| *i == i1 && *n == n12),
        "text linked an issue that already had ten pull requests"
    );

    // A pull request linked to ten issues: a person gets 422 plan_too_many on the eleventh.
    let c2 = ctx().await;
    let n = c2.open_pr("big", None, DEFAULT_BRANCH, false);
    assert_eq!(c2.opened("d0", n).await.0, StatusCode::OK);
    let mut issues = Vec::new();
    for k in 1..=10 {
        let i = c2.issue(&c2.writer, &format!("i{k}")).await;
        c2.link(n, i, c2.writer.id).await.unwrap();
        issues.push(i);
    }
    let extra = c2.issue(&c2.writer, "extra").await;
    let r = c2.link(n, extra, c2.writer.id).await;
    match r {
        Err(StoreError::Plan(PlanError::TooMany { field, max })) => {
            assert_eq!((field, max), ("issues", 10));
        }
        other => panic!("expected plan_too_many, got {other:?}"),
    }

    // From text: twelve keys link the first ten, silently.
    let c3 = ctx().await;
    let _ = create_issues(&c3, &c3.writer, 12).await;
    let body = (1..=12)
        .map(|k| format!("Closes EG-{k}"))
        .collect::<Vec<_>>()
        .join(" ");
    let n = c3.open_pr("text-ten", Some(&body), DEFAULT_BRANCH, false);
    let (s, b) = c3.opened("d1", n).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let linked: Vec<i32> = c3
        .links()
        .await
        .into_iter()
        .filter(|(_, cr, _)| *cr == n)
        .map(|(i, _, _)| i)
        .collect();
    assert_eq!(linked, (1..=10).collect::<Vec<_>>());
}

#[tokio::test]
async fn two_writers_at_nine_force_one_through() {
    let c = ctx().await;
    let issue = c.issue(&c.writer, "race").await;
    for k in 1..=9 {
        let n = c.open_pr(&format!("r{k}"), None, DEFAULT_BRANCH, false);
        assert_eq!(c.opened(&format!("dr{k}"), n).await.0, StatusCode::OK);
        c.link(n, issue, c.writer.id).await.unwrap();
    }
    let a = c.open_pr("ra", None, DEFAULT_BRANCH, false);
    assert_eq!(c.opened("dra", a).await.0, StatusCode::OK);
    let b = c.open_pr("rb", None, DEFAULT_BRANCH, false);
    assert_eq!(c.opened("drb", b).await.0, StatusCode::OK);

    let info = c.issue_row(issue).await;
    let mut hold = c.fx.db.pool.begin().await.unwrap();
    sqlx::query(
        "SELECT id FROM dbt.plan_issues \
         WHERE workspace_id = $1 AND id = $2 FOR NO KEY UPDATE",
    )
    .bind(c.fx.ws.0)
    .bind(info.id)
    .execute(&mut *hold)
    .await
    .unwrap();

    let pool = c.fx.db.pool.clone();
    let ws = c.fx.ws.0;
    let pid = c.pid;
    let by = c.writer.id;
    let spawn_link = |cr: i32, pool: sqlx::PgPool| {
        tokio::spawn(async move {
            let mut tx = pool.begin().await.unwrap();
            let r = egret_dbt::planning::links::link(&mut tx, ws, pid, cr, issue, by).await;
            if r.is_ok() {
                tx.commit().await.unwrap();
            } else {
                let _ = tx.rollback().await;
            }
            r
        })
    };
    let ta = spawn_link(a, pool.clone());
    let tb = spawn_link(b, pool);
    c.wait_waiters("plan_issues", 2).await;
    hold.commit().await.unwrap();
    let (ra, rb) = (ta.await.unwrap(), tb.await.unwrap());
    let ok = [ra.is_ok(), rb.is_ok()].iter().filter(|x| **x).count();
    assert_eq!(ok, 1, "exactly one link passes at nine: {ra:?} / {rb:?}");
    let refused = if ra.is_ok() { rb } else { ra };
    assert!(
        matches!(refused, Err(StoreError::Plan(PlanError::TooMany { .. }))),
        "{refused:?}"
    );
    assert_eq!(
        c.links()
            .await
            .iter()
            .filter(|(i, _, _)| *i == issue)
            .count(),
        10
    );
}

#[tokio::test]
async fn forks_do_nothing() {
    let c = ctx().await;
    let _i1 = c.issue(&c.writer, "one").await;
    let n = common::forge_open(&c.repo, "forked", true);
    common::forge_change(&c.repo, n, |pr| {
        pr.body = Some("Closes EG-1".into());
        pr.base_branch = DEFAULT_BRANCH.into();
    });
    let body = c.payload("opened", n, false);
    let sig = common::planning_links::sign(&c.secret, &body);
    let (s, b) =
        c.fx.hook(
            &c.fx.slug,
            &c.pid.to_string(),
            &[
                ("x-github-event", "pull_request"),
                ("x-github-delivery", "df1"),
                ("x-hub-signature-256", &sig),
                ("content-type", "application/json"),
            ],
            &body,
        )
        .await;
    assert_eq!(
        (s, b["outcome"].as_str()),
        (StatusCode::OK, Some("ignored")),
        "{b}"
    );
    assert!(c.links().await.is_empty());
}

#[tokio::test]
async fn both_timelines_show_it() {
    let c = ctx().await;
    let i1 = c.issue(&c.writer, "Needle Issue Title").await;
    let n = c.open_pr("feat-a", Some("Closes EG-1"), DEFAULT_BRANCH, false);
    assert_eq!(c.opened("d1", n).await.0, StatusCode::OK);

    // Issue timeline, as a reader with dbt:cr:read.
    let (s, it) = c.issue_timeline(&c.writer, i1).await;
    assert_eq!(s, StatusCode::OK, "{it}");
    let linked = it["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["event"] == "pull_request_linked")
        .expect("pull_request_linked on the issue timeline");
    assert_eq!(linked["pull_request"]["number"], n);
    assert_eq!(linked["data"]["by_pull_request"], false);

    // Pull request timeline, as a reader with dbt:plan:read: the issue link carries the issue.
    let (s, pt) = c.pr_timeline(&c.writer, n).await;
    assert_eq!(s, StatusCode::OK, "{pt}");
    let ev = pt["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["kind"] == "issue_linked")
        .expect("issue_linked on the pull request timeline");
    assert_eq!(ev["data"]["issue"]["number"], i1);
    assert_eq!(ev["data"]["issue"]["key"], "EG-1");
    assert_eq!(ev["data"]["issue"]["title"], "Needle Issue Title");
    assert_eq!(ev["data"]["issue"]["state"], "open");
    let issue = ev["data"]["issue"].as_object().unwrap();
    let mut keys: Vec<&str> = issue.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        vec!["close_reason", "key", "number", "state", "title"],
        "{ev}"
    );

    // Without dbt:plan:read the issue events are left out of the answer entirely.
    let (s, pt2) = c.pr_timeline(&c.blind, n).await;
    assert_eq!(s, StatusCode::OK, "{pt2}");
    let items = pt2["items"].as_array().unwrap();
    assert!(
        !items
            .iter()
            .any(|e| e["kind"] == "issue_linked" || e["kind"] == "issue_unlinked"),
        "{pt2}"
    );
    let raw = pt2.to_string();
    assert!(!raw.contains("Needle Issue Title"), "{raw}");
    assert!(!raw.contains("EG-1"), "{raw}");

    // Without dbt:cr:read, the issue timeline leaves the pull request event out.
    let (s, it2) = c.issue_timeline(&c.nocr, i1).await;
    assert_eq!(s, StatusCode::OK, "{it2}");
    assert!(
        !it2["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["event"] == "pull_request_linked"),
        "{it2}"
    );
}

#[tokio::test]
async fn put_delete_and_list() {
    let c = ctx().await;
    let cr_reader = c.fx.member("dbt_plan_reader_cr").await;
    let i1 = c.issue(&c.writer, "Secret Audit Title").await;
    let n = c.open_pr("feat-a", None, DEFAULT_BRANCH, false);
    assert_eq!(c.opened("d1", n).await.0, StatusCode::OK);

    let pair = format!("/plan/issues/{i1}/pull-requests/{}/{n}", c.pid);
    let listed = format!("/projects/{}/change-requests/{n}/issues", c.pid);

    // Spec 8 permissions, refused before the path is read.
    let (s, b) = c.fx.send("PUT", &pair, Some(&c.reader), true).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    assert!(
        b["error"].as_str().unwrap().contains("dbt:plan:write"),
        "{b}"
    );
    let (s, b) = c.fx.send("DELETE", &pair, Some(&c.reader), true).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    assert!(
        b["error"].as_str().unwrap().contains("dbt:plan:write"),
        "{b}"
    );
    let (s, b) = c.fx.send("PUT", &pair, Some(&c.blind), true).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    assert!(
        b["error"].as_str().unwrap().contains("dbt:plan:read"),
        "{b}"
    );
    let (s, b) = c.fx.send("PUT", &pair, Some(&c.nocr), true).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    assert!(b["error"].as_str().unwrap().contains("dbt:cr:read"), "{b}");
    let (s, b) = c.fx.send("DELETE", &pair, Some(&c.nocr), true).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    assert!(b["error"].as_str().unwrap().contains("dbt:cr:read"), "{b}");
    for who in [&c.reader, &c.nocr] {
        let (s, b) = c.fx.send("GET", &listed, Some(who), false).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
        assert!(b["error"].as_str().unwrap().contains("dbt:cr:read"), "{b}");
    }
    let (s, b) = c.fx.send("GET", &listed, Some(&c.blind), false).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    assert!(
        b["error"].as_str().unwrap().contains("dbt:plan:read"),
        "{b}"
    );

    // A bad path is refused after the permission check, not before.
    let (s, b) =
        c.fx.send(
            "PUT",
            "/plan/issues/nope/pull-requests/x/y",
            Some(&c.reader),
            true,
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");

    // Unknown project or pull request: 404, the same answer for another workspace.
    let unknown_project = Uuid::new_v4();
    let (s_unknown, b_unknown) =
        c.fx.send(
            "PUT",
            &format!("/plan/issues/{i1}/pull-requests/{unknown_project}/{n}"),
            Some(&c.writer),
            true,
        )
        .await;
    assert_eq!(s_unknown, StatusCode::NOT_FOUND, "{b_unknown}");
    let other = ctx().await;
    let other_issue = other.issue(&other.writer, "Elsewhere").await;
    let other_pr = other.open_pr("other-a", None, DEFAULT_BRANCH, false);
    assert_eq!(other.opened("d1", other_pr).await.0, StatusCode::OK);
    let (s, b) =
        c.fx.send(
            "PUT",
            &format!(
                "/plan/issues/{other_issue}/pull-requests/{}/{other_pr}",
                other.pid
            ),
            Some(&c.writer),
            true,
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{b}");
    assert_eq!(
        (s, b),
        (s_unknown, b_unknown),
        "another workspace answers like an unknown id"
    );
    for (method, path) in [
        (
            "PUT",
            format!("/plan/issues/{i1}/pull-requests/{}/999", c.pid),
        ),
        (
            "DELETE",
            format!("/plan/issues/{i1}/pull-requests/{}/999", c.pid),
        ),
        (
            "GET",
            format!("/projects/{}/change-requests/999/issues", c.pid),
        ),
    ] {
        let (s, b) = c.fx.send(method, &path, Some(&c.writer), true).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{method} {path}: {b}");
    }

    // A reader with dbt:cr:read may list, without the edit controls.
    let (s, b) = c.fx.send("GET", &listed, Some(&cr_reader), false).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["items"].as_array().unwrap().len(), 0, "{b}");
    assert_eq!(b["can_edit"], false, "{b}");

    // Link: 200 with the issue detail; list shows it; audit holds numbers only.
    c.fx.drain_audit().await;
    let (s, b) = c.fx.send("PUT", &pair, Some(&c.writer), true).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["number"], i1);
    assert_eq!(b["pull_requests"][0]["number"], n);
    assert_eq!(b["pull_requests"][0]["from_description"], false);
    assert_eq!(b["viewer"]["can_link"], true);
    let (s, b) = c.fx.send("GET", &listed, Some(&c.writer), false).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["can_edit"], true, "{b}");
    let items = b["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{b}");
    assert_eq!(items[0]["issue"]["number"], i1);
    assert_eq!(items[0]["issue"]["key"], format!("EG-{i1}"));
    assert_eq!(items[0]["issue"]["title"], "Secret Audit Title");
    assert_eq!(items[0]["from_description"], false);
    let audit = format!("{:?}", c.fx.drain_audit().await);
    assert!(audit.contains("dbt_plan_issue:link"), "{audit}");
    assert!(!audit.contains("Secret Audit Title"), "{audit}");

    // The same link again changes nothing and writes no audit row.
    let (s, b) = c.fx.send("PUT", &pair, Some(&c.writer), true).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let audit = format!("{:?}", c.fx.drain_audit().await);
    assert!(!audit.contains("dbt_plan_issue:link"), "{audit}");

    // A link from the description cannot be unlinked: 409 and nothing changes.
    let desc_issue = c.issue(&c.writer, "By description").await;
    let desc_pr = c.open_pr(
        "desc-a",
        Some(&format!("Closes EG-{desc_issue}")),
        DEFAULT_BRANCH,
        false,
    );
    assert_eq!(c.opened("d2", desc_pr).await.0, StatusCode::OK);
    let (s, b) =
        c.fx.send(
            "DELETE",
            &format!(
                "/plan/issues/{desc_issue}/pull-requests/{}/{desc_pr}",
                c.pid
            ),
            Some(&c.writer),
            true,
        )
        .await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "plan_link_from_description", "{b}");
    assert!(c
        .links()
        .await
        .contains(&(desc_issue, desc_pr, "description".into())));

    // Unlink: 204, gone from the list, audit names the action with numbers only.
    c.fx.drain_audit().await;
    let (s, b) = c.fx.send("DELETE", &pair, Some(&c.writer), true).await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{b}");
    let (s, b) = c.fx.send("GET", &listed, Some(&c.writer), false).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert!(b["items"].as_array().unwrap().is_empty(), "{b}");
    let audit = format!("{:?}", c.fx.drain_audit().await);
    assert!(audit.contains("dbt_plan_issue:unlink"), "{audit}");
    assert!(!audit.contains("Secret Audit Title"), "{audit}");
    // Unlinking again: 404.
    let (s, b) = c.fx.send("DELETE", &pair, Some(&c.writer), true).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{b}");
}

#[tokio::test]
async fn an_issue_hides_pull_requests_without_cr_read() {
    let c = ctx().await;
    let i1 = c.issue(&c.writer, "Visible issue").await;
    let pname = c.project_name().await;
    let _dummy = c.open_pr("dummy-branch", None, DEFAULT_BRANCH, false);
    let n = c.open_pr("zebra-branch", Some("Closes EG-1"), DEFAULT_BRANCH, false);
    c.pr_edit(n, |pr| pr.title = "ZebraPullTitle".into());
    assert_eq!(c.opened("d1", n).await.0, StatusCode::OK);
    c.merge_on_host(n);
    assert_eq!(c.merged_delivery("d2", n).await.0, StatusCode::OK);
    let info = c.issue_row(i1).await;
    assert_eq!(info.status, "done");

    let hidden = ["ZebraPullTitle", "zebra-branch", pname.as_str()];

    // Issue detail as a reader with dbt:plan:read only.
    let (s, detail) = c.issue_detail(&c.reader, i1).await;
    assert_eq!(s, StatusCode::OK, "{detail}");
    assert!(detail["pull_requests"].is_null(), "{detail}");
    assert_eq!(detail["pull_requests_count"], 1);
    let raw = detail.to_string();
    for word in hidden {
        assert!(!raw.contains(word), "{word} leaked: {raw}");
    }

    // Timeline as the same reader: the link events are gone, `closed` stays without them.
    let (s, tl) = c.issue_timeline(&c.reader, i1).await;
    assert_eq!(s, StatusCode::OK, "{tl}");
    let items = tl["items"].as_array().unwrap();
    assert!(
        !items
            .iter()
            .any(|e| e["event"] == "pull_request_linked" || e["event"] == "pull_request_unlinked"),
        "{tl}"
    );
    let closed = items
        .iter()
        .find(|e| e["event"] == "closed")
        .expect("closed stays");
    assert_eq!(closed["data"]["by_pull_request"], true);
    assert_eq!(closed["data"]["reason"], "completed");
    assert!(closed["pull_request"].is_null(), "{closed}");
    let raw = tl.to_string();
    for word in hidden {
        assert!(!raw.contains(word), "{word} leaked: {raw}");
    }
    assert!(!raw.contains("\"project_id\""), "{raw}");
    assert!(!raw.contains("\"change_request\""), "{raw}");

    // List and board items (the shared reader) hide the same fields and keep the count.
    let who = Reader {
        user: c.reader.id,
        manages: false,
        develop: false,
        write: false,
        cr: false,
        env: false,
        github: false,
    };
    let items = read::load_issues(&c.fx.db, c.fx.ws.0, &who, &[info.id])
        .await
        .expect("load_issues");
    assert_eq!(items.len(), 1);
    let raw = serde_json::to_value(&items).unwrap().to_string();
    assert!(items[0].base.pull_requests.is_none());
    assert_eq!(items[0].base.pull_requests_count, 1);
    for word in hidden {
        assert!(!raw.contains(word), "{word} leaked in the list item: {raw}");
    }

    // The same reader without dbt:cr:read sees the detail and timeline as above; a reader
    // *with* dbt:cr:read sees the pull request.
    let (_, detail) = c.issue_detail(&c.writer, i1).await;
    assert_eq!(detail["pull_requests"][0]["number"], n);
    assert_eq!(detail["pull_requests"][0]["title"], "ZebraPullTitle");
    assert_eq!(detail["pull_requests_count"], 1);
}

#[tokio::test]
async fn deleting_the_issue_during_the_first_sight_of_its_branch_never_deadlocks() {
    use tower::ServiceExt;

    let c = ctx().await;
    let i = c.issue(&c.writer, "one").await;
    let head = "feat-race-delete";
    c.add_branch(head, i).await;
    let n = c.open_pr(head, Some("Closes EG-1"), DEFAULT_BRANCH, false);

    // Hold the branch row. The first sight queues on it before locking the issue; the delete
    // locks the issue first and then queues on the branch row: releasing the row lets the old
    // order deadlock (hook holds branch, wants issue; delete holds issue, wants branch).
    let mut hold = c.fx.db.pool.begin().await.unwrap();
    sqlx::query(
        "SELECT 1 FROM dbt.plan_branches \
         WHERE workspace_id = $1 AND project_id = $2 AND name = $3 FOR UPDATE",
    )
    .bind(c.fx.ws.0)
    .bind(c.pid)
    .bind(head)
    .execute(&mut *hold)
    .await
    .unwrap();

    let router = c.fx.router.clone();
    let slug = c.fx.slug.clone();
    let pid = c.pid.to_string();
    let body = c.payload("opened", n, false);
    let sig = sign(&c.secret, &body);
    let hook_task = tokio::spawn(async move {
        let req = axum::http::Request::builder()
            .method("POST")
            .uri(format!("/api/hooks/dbt/{slug}/{pid}/github"))
            .header("x-github-event", "pull_request")
            .header("x-github-delivery", "d-race-delete")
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
            serde_json::from_slice::<serde_json::Value>(&bytes).unwrap_or(serde_json::Value::Null),
        )
    });
    c.wait_waiters("plan_branches", 1).await;

    let router = c.fx.router.clone();
    let slug = c.fx.slug.clone();
    let token = c.writer.token.clone();
    let issue = i;
    let delete_task = tokio::spawn(async move {
        let req = axum::http::Request::builder()
            .method("DELETE")
            .uri(format!("/api/ws/{slug}/dbt/plan/issues/{issue}"))
            .header("Cookie", format!("egret_session={token}; egret_csrf=c1"))
            .header("x-egret-csrf", "c1")
            .body(axum::body::Body::empty())
            .unwrap();
        let resp = router.oneshot(req).await.unwrap();
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice::<serde_json::Value>(&bytes).unwrap_or(serde_json::Value::Null),
        )
    });
    c.wait_blocked(2).await;
    hold.rollback().await.unwrap();
    let (hook_status, hook_body) = hook_task.await.unwrap();
    let (delete_status, delete_body) = delete_task.await.unwrap();
    assert_eq!(
        delete_status,
        StatusCode::NO_CONTENT,
        "delete: {delete_body}"
    );
    assert_eq!(hook_status, StatusCode::OK, "hook: {hook_body}");
    assert_eq!(
        hook_body["outcome"].as_str(),
        Some("accepted"),
        "{hook_body}"
    );
    let left: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM dbt.plan_branches \
         WHERE workspace_id = $1 AND project_id = $2 AND name = $3",
    )
    .bind(c.fx.ws.0)
    .bind(c.pid)
    .bind(head)
    .fetch_one(&c.fx.db.pool)
    .await
    .unwrap();
    assert_eq!(left, 0, "the branch row is gone");
}

async fn patch_project(c: &LinkCtx, body: serde_json::Value) -> (StatusCode, serde_json::Value) {
    c.fx.send_json(
        "PATCH",
        &format!("/projects/{}", c.pid),
        Some(&c.admin),
        true,
        &body.to_string(),
    )
    .await
}

async fn project_row(c: &LinkCtx) -> (String, String) {
    sqlx::query_as("SELECT name, repo_url FROM dbt.projects WHERE id = $1")
        .bind(c.pid)
        .fetch_one(&c.fx.db.pool)
        .await
        .unwrap()
}

fn another_repository() -> String {
    format!(
        "https://git.example.test/acme/other-{}.git",
        Uuid::new_v4().simple()
    )
}

/// The 409 of a project that holds pull requests, by the reason its sentence gives.
const OTHER: &str =
    "This project already has pull requests. Create a new dbt project for another repository.";
const NOT_CONNECTED: &str = "This project already has pull requests, and without a Git host \
    connection a rename cannot be told from another repository. Connect the Git host, then save \
    again. For another repository, create a new dbt project.";
const NOT_LEARNED: &str = "This project already has pull requests, and Egret has not learned the \
    Git host's id of its repository yet, so it cannot tell a rename from another repository. Egret \
    learns it within 5 minutes while the connection works; then save again. For another \
    repository, create a new dbt project.";
const OLD_NAME: &str = "This project already has pull requests, and the Git host only forwards \
    this name to another one. Use the repository's current name.";

fn assert_in_use(s: StatusCode, b: &serde_json::Value, why: &str) {
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert_eq!(b["code"], "project_repository_in_use", "{b}");
    assert_eq!(b["error"], why, "{b}");
}

#[tokio::test]
async fn a_project_with_pull_requests_cannot_move_to_another_repository() {
    let c = ctx().await;
    let i_open = c.issue(&c.writer, "open").await;
    let i_branch = c.issue(&c.writer, "by branch").await;
    let n = c.open_pr("open-branch", Some("Closes EG-1"), DEFAULT_BRANCH, false);
    assert_eq!(c.opened("d1", n).await.0, StatusCode::OK);
    c.add_branch("feat-old", i_branch).await;
    let links = c.links().await;
    let history = c.cr_events(n).await;
    let before = project_row(&c).await;

    // Nothing of the same PATCH is written.
    let (s, b) = patch_project(
        &c,
        json!({"repo_url": another_repository(), "name": "renamed"}),
    )
    .await;
    assert_in_use(s, &b, NOT_LEARNED);
    assert_eq!(project_row(&c).await, before);
    assert_eq!(c.links().await, links);
    assert_eq!(c.cr_events(n).await, history);
    assert_eq!(c.branch_row("feat-old").await, Some(i_branch));

    // Another spelling of the same repository is no move.
    for variant in [
        format!("https://git.example.test/{}/", c.repo),
        format!("https://GIT.EXAMPLE.TEST/{}.git/", c.repo),
        format!("ssh://git@git.example.test/{}.git", c.repo),
    ] {
        let (s, b) = patch_project(&c, json!({"repo_url": variant})).await;
        assert_eq!(s, StatusCode::OK, "{variant}: {b}");
        assert_eq!(c.links().await, links, "{variant} keeps links");
        assert_eq!(c.branch_row("feat-old").await, Some(i_branch));
    }

    // The pull request of the project still closes its issue.
    c.merge_on_host(n);
    assert_eq!(c.merged_delivery("d2", n).await.0, StatusCode::OK);
    assert_eq!(c.issue_row(i_open).await.status, "done");

    // A merged pull request is enough to refuse.
    let (s, b) = patch_project(&c, json!({"repo_url": another_repository()})).await;
    assert_in_use(s, &b, NOT_LEARNED);
}

#[tokio::test]
async fn a_closed_pull_request_is_enough_to_refuse_a_move() {
    let c = ctx().await;
    let n = c.open_pr("closed-branch", None, DEFAULT_BRANCH, false);
    c.pr_edit(n, |pr| pr.state = egret_dbt::githost::PrState::Closed);
    assert_eq!(c.opened("d1", n).await.0, StatusCode::OK);
    assert_eq!(c.cr_status(n).await, "closed");
    let (s, b) = patch_project(&c, json!({"repo_url": another_repository()})).await;
    assert_in_use(s, &b, NOT_LEARNED);
}

#[tokio::test]
async fn a_project_without_pull_requests_can_move_and_forgets_its_branches() {
    let c = ctx().await;
    let i = c.issue(&c.writer, "by branch").await;
    c.add_branch("feat-old", i).await;
    let other = another_repository();
    let (s, b) = patch_project(&c, json!({"repo_url": other})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["repo_url"], other, "{b}");
    assert_eq!(c.branch_row("feat-old").await, None);
}

#[tokio::test]
async fn a_move_waits_for_a_pull_request_being_written() {
    let c = std::sync::Arc::new(ctx().await);
    // What `apply_pr` holds while it writes the first pull request.
    let mut writing = c.fx.db.pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM dbt.projects WHERE id = $1 FOR SHARE")
        .bind(c.pid)
        .execute(&mut *writing)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO dbt.change_requests (project_id, number, title, head_branch, base_branch, \
           head_sha, host_url, author_login) VALUES ($1, 1, 't', 'f', 'main', $2, 'u', 'a')",
    )
    .bind(c.pid)
    .bind("a".repeat(40))
    .execute(&mut *writing)
    .await
    .unwrap();
    let before = project_row(&c).await;
    let other = c.clone();
    let patch = tokio::spawn(async move {
        patch_project(&other, json!({"repo_url": another_repository()})).await
    });
    c.wait_blocked(1).await;
    writing.commit().await.unwrap();
    let (s, b) = patch.await.unwrap();
    assert_in_use(s, &b, NOT_LEARNED);
    assert_eq!(project_row(&c).await, before);
}

#[tokio::test]
async fn a_pull_request_read_before_a_move_is_not_written_after_it() {
    let c = ctx().await;
    let n = c.open_pr("f", None, DEFAULT_BRANCH, false);
    // Read from the host while the project still pointed at the old repository.
    let mut read = None;
    c.pr_edit(n, |pr| read = Some(pr.clone()));
    let pr = read.unwrap();
    let (s, b) = patch_project(&c, json!({"repo_url": another_repository()})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let written =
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
            .await;
    assert!(
        matches!(written, Err(egret_core::Error::Conflict(_))),
        "{:?}",
        written.err()
    );
    assert_eq!(c.cr_count(n).await, 0);
}

#[tokio::test]
async fn github_case_and_a_trailing_dot_host_keep_links_and_branches() {
    let c = ctx().await;
    let i = c.issue(&c.writer, "one").await;
    let n = c.open_pr("f", Some("Closes EG-1"), DEFAULT_BRANCH, false);
    assert_eq!(c.opened("d1", n).await.0, StatusCode::OK);
    c.add_branch("feat-keep", i).await;
    let linked = vec![(i, n, "description".to_string())];
    assert_eq!(c.links().await, linked);

    let upper = format!("https://git.example.test/{}.git", c.repo.to_uppercase());
    let dotted = format!("https://git.example.test./{}.git", c.repo.to_uppercase());
    for variant in [upper, dotted] {
        let (s, b) =
            c.fx.send_json(
                "PATCH",
                &format!("/projects/{}", c.pid),
                Some(&c.admin),
                true,
                &json!({"repo_url": variant}).to_string(),
            )
            .await;
        assert_eq!(s, StatusCode::OK, "{variant}: {b}");
        assert_eq!(b["repo_url"], variant, "{variant}: {b}");
        assert_eq!(c.links().await, linked, "{variant} keeps links");
        assert_eq!(
            c.branch_row("feat-keep").await,
            Some(i),
            "{variant} keeps the branch row"
        );
    }
}

// ---------------------------------------------------------------------------------------------
// A repository renamed or moved to another owner keeps its project.

fn renamed_repo() -> String {
    format!("newowner/{}", Uuid::new_v4().simple())
}

fn url_of(repo: &str) -> String {
    format!("https://git.example.test/{repo}.git")
}

async fn stored_repo_id(c: &LinkCtx) -> Option<i64> {
    sqlx::query_scalar("SELECT host_repo_id FROM dbt.projects WHERE id = $1")
        .bind(c.pid)
        .fetch_one(&c.fx.db.pool)
        .await
        .unwrap()
}

/// A project whose host names its repository `id`, with one open pull request.
async fn ctx_with_id(id: Option<i64>) -> (LinkCtx, i32) {
    let repo = format!("acme/{}", Uuid::new_v4().simple());
    common::refs(&repo, |r| r.repo_id = id);
    let c = ctx_in(repo).await;
    let n = c.open_pr("open-branch", None, DEFAULT_BRANCH, false);
    assert_eq!(c.opened("d1", n).await.0, StatusCode::OK);
    (c, n)
}

#[tokio::test]
async fn a_renamed_repository_moves_the_project_and_its_webhooks_follow() {
    let (c, n) = ctx_with_id(Some(4242)).await;
    let i = c.issue(&c.writer, "by branch").await;
    c.add_branch("feat-keep", i).await;
    let renamed = renamed_repo();
    common::refs(&renamed, |r| r.repo_id = Some(4242));

    let (s, b) = patch_project(&c, json!({"repo_url": url_of(&renamed)})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["repo_url"], url_of(&renamed), "{b}");
    assert_eq!(c.branch_row("feat-keep").await, Some(i));
    assert_eq!(c.cr_count(n).await, 1);

    let first = common::forge_open(&renamed, "open-branch", false);
    assert_eq!(first, n);
    let second = common::forge_open(&renamed, "after-rename", false);
    let hook = |delivery: &'static str, repo: String, number: i32| {
        let c = &c;
        async move {
            common::planning_links::send_hook(
                &c.fx,
                c.pid,
                &repo,
                &c.secret,
                "pull_request",
                delivery,
                "opened",
                number,
                false,
            )
            .await
        }
    };
    let (s, b) = hook("new-name", renamed.clone(), second).await;
    assert_eq!(
        (s, b["outcome"].as_str()),
        (StatusCode::OK, Some("accepted")),
        "{b}"
    );
    assert_eq!(c.cr_count(second).await, 1);
    let (s, b) = hook("old-name", c.repo.clone(), n).await;
    assert_eq!(
        (s, b["outcome"].as_str()),
        (StatusCode::OK, Some("ignored")),
        "{b}"
    );
}

#[tokio::test]
async fn a_move_needs_the_same_repository_id_from_the_same_host() {
    let (c, _) = ctx_with_id(Some(4242)).await;
    let before = project_row(&c).await;

    let different = renamed_repo();
    common::refs(&different, |r| r.repo_id = Some(4243));
    let (s, b) = patch_project(&c, json!({"repo_url": url_of(&different)})).await;
    assert_in_use(s, &b, OTHER);

    let unknown = renamed_repo();
    let (s, b) = patch_project(&c, json!({"repo_url": url_of(&unknown)})).await;
    assert_in_use(s, &b, OTHER);

    // An old name of the same repository, which the host still forwards.
    let old_name = renamed_repo();
    common::refs(&old_name, |r| {
        r.repo_id = Some(4242);
        r.forwarded_to = Some(renamed_repo());
    });
    let (s, b) = patch_project(&c, json!({"repo_url": url_of(&old_name)})).await;
    assert_in_use(s, &b, OLD_NAME);

    // The connection's host says nothing about a repository named on another web host.
    let same = renamed_repo();
    common::refs(&same, |r| r.repo_id = Some(4242));
    let (s, b) = patch_project(
        &c,
        json!({"repo_url": format!("https://other.example.test/{same}.git")}),
    )
    .await;
    assert_in_use(s, &b, OTHER);
    assert_eq!(project_row(&c).await, before);

    // Another workspace cannot move it.
    let other = common::Fixture::new().await;
    other.set_feature(true).await;
    let stranger = other.member("ws_admin").await;
    let (s, b) = other
        .send_json(
            "PATCH",
            &format!("/projects/{}", c.pid),
            Some(&stranger),
            true,
            &json!({"repo_url": url_of(&same)}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{b}");
    // Nor can a member without the right to manage the project.
    let (s, b) =
        c.fx.send_json(
            "PATCH",
            &format!("/projects/{}", c.pid),
            Some(&c.writer),
            true,
            &json!({"repo_url": url_of(&same)}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
    assert_eq!(project_row(&c).await, before);

    // Without a connection there is no host to ask.
    let (s, b) =
        c.fx.send(
            "DELETE",
            &format!("/projects/{}/git-host", c.pid),
            Some(&c.admin),
            true,
        )
        .await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{b}");
    let (s, b) = patch_project(&c, json!({"repo_url": url_of(&same)})).await;
    assert_in_use(s, &b, NOT_CONNECTED);
    assert_eq!(project_row(&c).await, before);
}

#[tokio::test]
async fn a_repository_id_is_learned_by_the_reconcile_of_an_older_connection() {
    let (c, _) = ctx_with_id(None).await;
    assert_eq!(stored_repo_id(&c).await, None);
    let renamed = renamed_repo();
    common::refs(&renamed, |r| r.repo_id = Some(77));
    let (s, b) = patch_project(&c, json!({"repo_url": url_of(&renamed)})).await;
    assert_in_use(s, &b, NOT_LEARNED);

    common::refs(&c.repo, |r| r.repo_id = Some(77));
    egret_dbt::reconcile_project(&c.fx.state, c.fx.ws.0, c.pid)
        .await
        .unwrap();
    assert_eq!(stored_repo_id(&c).await, Some(77));
    let (s, b) = patch_project(&c, json!({"repo_url": url_of(&renamed)})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(stored_repo_id(&c).await, Some(77));
}

#[tokio::test]
async fn a_project_without_pull_requests_forgets_the_repository_id_when_it_moves() {
    let repo = format!("acme/{}", Uuid::new_v4().simple());
    common::refs(&repo, |r| r.repo_id = Some(1));
    let c = ctx_in(repo).await;
    assert_eq!(stored_repo_id(&c).await, Some(1));
    let (s, b) = patch_project(&c, json!({"repo_url": another_repository()})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(stored_repo_id(&c).await, None);
}

// ---------------------------------------------------------------------------------------------
// The API host of the connection is part of which repository the pull requests belong to.

async fn connect_to(c: &LinkCtx, api: Option<&str>) -> (StatusCode, serde_json::Value) {
    let token =
        c.fx.secrets
            .create_typed(
                Some(c.fx.ws.0),
                &format!("gh-{}", Uuid::new_v4().simple()),
                None,
                "kubernetes.io/basic-auth",
                &[("username", "bot"), ("password", "good-token")]
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .into(),
            )
            .await
            .unwrap();
    let mut body = json!({"kind": "github", "token_secret_id": token});
    if let Some(api) = api {
        body["api_base_url"] = json!(api);
    }
    c.fx.send_json(
        "PUT",
        &format!("/projects/{}/git-host", c.pid),
        Some(&c.admin),
        true,
        &body.to_string(),
    )
    .await
}

async fn stored_api(c: &LinkCtx) -> Option<Option<String>> {
    sqlx::query_scalar("SELECT api_base_url FROM dbt.git_hosts WHERE project_id = $1")
        .bind(c.pid)
        .fetch_optional(&c.fx.db.pool)
        .await
        .unwrap()
}

const OTHER_API: &str = "https://ghe.example.test/api/v3";

#[tokio::test]
async fn a_project_with_pull_requests_keeps_its_api_host() {
    let (c, _) = ctx_with_id(Some(5)).await;
    for other in [OTHER_API, "https://api.github.com:8443"] {
        let (s, b) = connect_to(&c, Some(other)).await;
        assert_in_use(s, &b, OTHER);
        assert_eq!(stored_api(&c).await, Some(None), "{other}");
    }
    // Spelling out the default host changes nothing.
    for same in [
        Some("https://api.github.com"),
        Some("https://API.GITHUB.COM./"),
        None,
    ] {
        let (s, b) = connect_to(&c, same).await;
        assert_eq!(s, StatusCode::OK, "{same:?}: {b}");
    }
    // Disconnecting does not forget where the pull requests came from.
    let path = format!("/projects/{}/git-host", c.pid);
    let (s, b) = c.fx.send("DELETE", &path, Some(&c.admin), true).await;
    assert_eq!(s, StatusCode::NO_CONTENT, "{b}");
    let (s, b) = connect_to(&c, Some(OTHER_API)).await;
    assert_in_use(s, &b, OTHER);
    assert_eq!(stored_api(&c).await, None);
    let (s, b) = connect_to(&c, None).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    // The right to connect is still asked first.
    let (s, b) =
        c.fx.send_json(
            "PUT",
            &path,
            Some(&c.writer),
            true,
            &json!({"kind": "github", "token_secret_id": Uuid::new_v4()}).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
}

#[tokio::test]
async fn a_project_without_pull_requests_can_change_its_api_host() {
    let c = ctx().await;
    let (s, b) = connect_to(&c, Some(OTHER_API)).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, b) = connect_to(&c, None).await;
    assert_eq!(s, StatusCode::OK, "{b}");
}

// ---------------------------------------------------------------------------------------------
// The planning writes share one limit per person.

#[tokio::test]
async fn links_board_labels_and_milestones_are_limited_like_issue_writes() {
    let c = ctx().await;
    let i = c.issue(&c.writer, "one").await;
    let n = c.open_pr("f", None, DEFAULT_BRANCH, false);
    assert_eq!(c.opened("d1", n).await.0, StatusCode::OK);
    let pair = format!("/plan/issues/{i}/pull-requests/{}/{n}", c.pid);

    let other = c.fx.member("dbt_plan_writer").await;
    let make = |path: &'static str, body: serde_json::Value| {
        let c = &c;
        let who = &other;
        async move {
            let (s, b) =
                c.fx.send_json("POST", path, Some(who), true, &body.to_string())
                    .await;
            assert_eq!(s, StatusCode::CREATED, "{b}");
            b["id"].as_str().unwrap().to_string()
        }
    };
    let label = make("/plan/labels", json!({"name": "kept"})).await;
    let milestone = make("/plan/milestones", json!({"title": "kept"})).await;

    // The writer has used one write; these are the rest of the minute's.
    for k in 2..=60 {
        c.issue(&c.writer, &format!("write {k}")).await;
    }
    let calls: Vec<(&str, String, serde_json::Value)> = vec![
        ("PUT", pair.clone(), json!({})),
        ("DELETE", pair.clone(), json!({})),
        ("PATCH", "/plan/board".into(), json!({"name": "Board"})),
        ("POST", "/plan/labels".into(), json!({"name": "new"})),
        (
            "PATCH",
            format!("/plan/labels/{label}"),
            json!({"name": "renamed"}),
        ),
        ("DELETE", format!("/plan/labels/{label}"), json!({})),
        ("POST", "/plan/milestones".into(), json!({"title": "new"})),
        (
            "PATCH",
            format!("/plan/milestones/{milestone}"),
            json!({"title": "renamed"}),
        ),
        ("DELETE", format!("/plan/milestones/{milestone}"), json!({})),
    ];
    for (method, path, body) in &calls {
        let (s, b) =
            c.fx.send_json(method, path, Some(&c.writer), true, &body.to_string())
                .await;
        assert_eq!(s, StatusCode::TOO_MANY_REQUESTS, "{method} {path}: {b}");
        // A caller without the right is refused for that, whatever the limit says.
        let (s, b) =
            c.fx.send_json(method, path, Some(&c.reader), true, &body.to_string())
                .await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{method} {path}: {b}");
    }
    assert!(c.links().await.is_empty());
    // The limit is each person's own.
    for (method, path, body) in &calls {
        let (s, b) =
            c.fx.send_json(method, path, Some(&other), true, &body.to_string())
                .await;
        assert!(s.is_success(), "{method} {path}: {s} {b}");
    }
}
