//! The stored notices of slice A10 T6 (`planning::notices`): who gets one, who never gets a
//! second one, what takes one away and what reading marks.

mod common;

use common::planning_links::{ctx, LinkCtx};
use egret_dbt::planning::notices::{self, Target};
use uuid::Uuid;

async fn issue_id(c: &LinkCtx, title: &str) -> Uuid {
    let n = c.issue(&c.writer, title).await;
    sqlx::query_scalar("SELECT id FROM dbt.plan_issues WHERE workspace_id = $1 AND number = $2")
        .bind(c.fx.ws.0)
        .bind(n)
        .fetch_one(&c.fx.db.pool)
        .await
        .unwrap()
}

async fn cr_target(c: &LinkCtx, number: i32) -> Target {
    let cr: Uuid = sqlx::query_scalar(
        "INSERT INTO dbt.change_requests \
           (project_id, number, title, head_branch, base_branch, head_sha, host_url, author_login, status) \
         VALUES ($1, $2, 'PR', $3, 'main', $4, 'https://example.test/pr', 'author', 'open') \
         RETURNING id",
    )
    .bind(c.pid)
    .bind(number)
    .bind(format!("b-{number}"))
    .bind("a".repeat(40))
    .fetch_one(&c.fx.db.pool)
    .await
    .unwrap();
    Target::ChangeRequest { cr, project: c.pid }
}

/// `(user, reason, source, read)` of every notice of the workspace, in a stable order.
async fn rows(c: &LinkCtx) -> Vec<(Uuid, String, Uuid, bool)> {
    sqlx::query_as(
        "SELECT user_id, reason, source_id, read_at IS NOT NULL FROM dbt.plan_notices \
         WHERE workspace_id = $1 ORDER BY reason, source_id, user_id",
    )
    .bind(c.fx.ws.0)
    .fetch_all(&c.fx.db.pool)
    .await
    .unwrap()
}

fn users(rows: &[(Uuid, String, Uuid, bool)]) -> Vec<Uuid> {
    let mut v: Vec<Uuid> = rows.iter().map(|r| r.0).collect();
    v.sort();
    v
}

fn sorted(mut v: Vec<Uuid>) -> Vec<Uuid> {
    v.sort();
    v
}

#[tokio::test]
async fn a_mention_notifies_each_person_once_and_never_the_writer() {
    let c = ctx().await;
    let issue = Target::Issue(issue_id(&c, "one").await);
    let source = Uuid::new_v4();
    let (me, a, b) = (c.writer.id, c.reader.id, c.admin.id);
    let mut tx = c.fx.db.pool.begin().await.unwrap();
    notices::mention(&mut tx, c.fx.ws.0, issue, source, me, &[a, b, a, me])
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(users(&rows(&c).await), sorted(vec![a, b]));

    // Removed: the notice goes. Added again: nothing comes back.
    let mut tx = c.fx.db.pool.begin().await.unwrap();
    notices::unmention(&mut tx, source, &[a]).await.unwrap();
    notices::mention(&mut tx, c.fx.ws.0, issue, source, me, &[a])
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(users(&rows(&c).await), vec![b]);

    // Another text is another notice.
    let mut tx = c.fx.db.pool.begin().await.unwrap();
    notices::mention(&mut tx, c.fx.ws.0, issue, Uuid::new_v4(), me, &[a])
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(users(&rows(&c).await), sorted(vec![a, b]));
}

#[tokio::test]
async fn assigning_and_asking_for_review_notify_again_after_being_taken_back() {
    let c = ctx().await;
    let issue = issue_id(&c, "two").await;
    let cr = cr_target(&c, 1).await;
    let Target::ChangeRequest { cr: cr_id, project } = cr else {
        unreachable!()
    };
    let (me, a) = (c.writer.id, c.reader.id);
    let ws = c.fx.ws.0;
    for _ in 0..2 {
        let mut tx = c.fx.db.pool.begin().await.unwrap();
        notices::assigned(&mut tx, ws, issue, me, &[a, me])
            .await
            .unwrap();
        notices::review_requested(&mut tx, ws, cr_id, project, me, &[a, me])
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let got: Vec<(Uuid, String)> = rows(&c).await.into_iter().map(|r| (r.0, r.1)).collect();
        assert_eq!(
            got,
            vec![(a, "assigned".into()), (a, "review_requested".into())]
        );
        let mut tx = c.fx.db.pool.begin().await.unwrap();
        notices::unassigned(&mut tx, issue, &[a]).await.unwrap();
        notices::review_withdrawn(&mut tx, cr_id, &[a])
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert!(rows(&c).await.is_empty());
    }
}

#[tokio::test]
async fn deleting_a_text_or_an_issue_takes_its_notices_away() {
    let c = ctx().await;
    let id = issue_id(&c, "three").await;
    let other = issue_id(&c, "four").await;
    let (me, a) = (c.writer.id, c.reader.id);
    let ws = c.fx.ws.0;
    let comment = Uuid::new_v4();
    let mut tx = c.fx.db.pool.begin().await.unwrap();
    notices::mention(&mut tx, ws, Target::Issue(id), comment, me, &[a])
        .await
        .unwrap();
    notices::mention(&mut tx, ws, Target::Issue(id), id, me, &[a])
        .await
        .unwrap();
    notices::assigned(&mut tx, ws, id, me, &[a]).await.unwrap();
    notices::assigned(&mut tx, ws, other, me, &[a])
        .await
        .unwrap();
    notices::remove_text(&mut tx, comment).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(rows(&c).await.len(), 3);

    let mut tx = c.fx.db.pool.begin().await.unwrap();
    notices::remove_issue(&mut tx, id).await.unwrap();
    tx.commit().await.unwrap();
    let left = rows(&c).await;
    assert_eq!(left.len(), 1, "{left:?}");
    assert_eq!(left[0].2, other);
}

#[tokio::test]
async fn reading_marks_only_the_readers_own_notices_of_that_item() {
    let c = ctx().await;
    let id = issue_id(&c, "five").await;
    let other = issue_id(&c, "six").await;
    let cr = cr_target(&c, 2).await;
    let Target::ChangeRequest { cr: cr_id, .. } = cr else {
        unreachable!()
    };
    let (me, a, b) = (c.writer.id, c.reader.id, c.admin.id);
    let ws = c.fx.ws.0;
    let mut tx = c.fx.db.pool.begin().await.unwrap();
    notices::assigned(&mut tx, ws, id, me, &[a, b])
        .await
        .unwrap();
    notices::assigned(&mut tx, ws, other, me, &[a])
        .await
        .unwrap();
    notices::mention(&mut tx, ws, cr, Uuid::new_v4(), me, &[a])
        .await
        .unwrap();
    tx.commit().await.unwrap();

    let read = |rows: Vec<(Uuid, String, Uuid, bool)>| {
        rows.into_iter()
            .filter(|r| r.3)
            .map(|r| (r.0, r.1, r.2))
            .collect::<Vec<_>>()
    };
    // Another workspace's id changes nothing.
    notices::mark_issue_read(&c.fx.db.pool, Uuid::new_v4(), id, a)
        .await
        .unwrap();
    assert!(read(rows(&c).await).is_empty());
    notices::mark_issue_read(&c.fx.db.pool, ws, id, a)
        .await
        .unwrap();
    assert_eq!(read(rows(&c).await), vec![(a, "assigned".into(), id)]);
    notices::mark_cr_read(&c.fx.db.pool, ws, cr_id, a)
        .await
        .unwrap();
    assert_eq!(read(rows(&c).await).len(), 2);
}
