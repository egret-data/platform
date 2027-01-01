//! Which pull request reverts another (A10 T5.4): stored until the merge, on real repositories.

mod common;

use chrono::Utc;
use common::delivery::Rig;
use common::delivery_worker::worker;
use common::planning_links::{add_project, send_hook};
use egret_dbt::delivery::stage::{counts, Revert};
use std::collections::HashSet;
use uuid::Uuid;

/// What `number` is stored as reverting, as numbers.
async fn reverts(rig: &Rig, number: i32) -> Vec<i32> {
    sqlx::query_scalar(
        "SELECT of.number FROM dbt.change_request_reverts r \
         JOIN dbt.change_requests by_cr ON by_cr.id = r.change_request_id \
         JOIN dbt.change_requests of ON of.id = r.reverts_id \
         WHERE by_cr.project_id = $1 AND by_cr.number = $2 ORDER BY 1",
    )
    .bind(rig.project.pid)
    .bind(number)
    .fetch_all(&rig.fx.db.pool)
    .await
    .expect("reverts")
}

async fn heard(rig: &Rig, action: &str, n: i32) {
    let (s, b) = rig.deliver(action, n, false).await;
    assert!(s.is_success(), "{s} {b}");
}

/// A pull request with `body`, opened and delivered.
async fn open_with(rig: &Rig, head: &str, body: &str) -> i32 {
    let n = rig.open(head);
    let body = body.to_string();
    rig.edit(n, |pr| pr.body = Some(body));
    heard(rig, "opened", n).await;
    n
}

async fn describe(rig: &Rig, n: i32, body: &str) {
    let body = body.to_string();
    rig.edit(n, |pr| pr.body = Some(body));
    heard(rig, "edited", n).await;
}

async fn move_to(rig: &Rig, n: i32, base: &str) {
    let base = base.to_string();
    rig.edit(n, |pr| pr.base_branch = base);
    heard(rig, "edited", n).await;
}

#[tokio::test]
async fn stored_on_opening_and_followed_until_the_merge() {
    let rig = Rig::new().await;
    let a = open_with(&rig, "a", "").await;
    let b = open_with(&rig, "b", "").await;
    let r = open_with(&rig, "r", &format!("Reverts {}#{a}", rig.project.repo)).await;
    assert_eq!(reverts(&rig, r).await, [a]);
    describe(&rig, r, &format!("Reverts #{b}")).await;
    assert_eq!(reverts(&rig, r).await, [b]);
    describe(&rig, r, "Nothing to see").await;
    assert_eq!(reverts(&rig, r).await, [0i32; 0]);
    describe(&rig, r, &format!("Reverts #{a}")).await;
    rig.merged(r, &"a".repeat(40)).await;
    assert_eq!(reverts(&rig, r).await, [a]);
    describe(&rig, r, &format!("Reverts #{b}")).await;
    assert_eq!(reverts(&rig, r).await, [a], "frozen after the merge");
    move_to(&rig, r, "other").await;
    assert_eq!(reverts(&rig, r).await, [a], "frozen after the merge");
}

#[tokio::test]
async fn an_edit_heard_with_the_merge_is_still_read() {
    let rig = Rig::new().await;
    let a = open_with(&rig, "a", "").await;
    let r = open_with(&rig, "r", "").await;
    let body = format!("Reverts #{a}");
    rig.edit(r, |pr| pr.body = Some(body));
    rig.merged(r, &"a".repeat(40)).await;
    assert_eq!(reverts(&rig, r).await, [a]);
}

#[tokio::test]
async fn only_while_the_base_is_the_default_branch() {
    let rig = Rig::new().await;
    let a = open_with(&rig, "a", "").await;
    let r = open_with(&rig, "r", &format!("Reverts #{a}")).await;
    move_to(&rig, r, "release-1").await;
    assert_eq!(reverts(&rig, r).await, [0i32; 0]);
    move_to(&rig, r, "main").await;
    assert_eq!(reverts(&rig, r).await, [a]);
}

#[tokio::test]
async fn first_seen_merged_is_stored() {
    let rig = Rig::new().await;
    let a = open_with(&rig, "a", "").await;
    let r = rig.open("r");
    let body = format!("Reverts #{a}");
    rig.edit(r, |pr| pr.body = Some(body));
    rig.merged(r, &"a".repeat(40)).await;
    assert_eq!(reverts(&rig, r).await, [a]);
}

#[tokio::test]
async fn a_higher_number_itself_and_another_project_are_refused() {
    let rig = Rig::new().await;
    let early = rig.open("early");
    let later = open_with(&rig, "later", "").await;
    rig.edit(early, |pr| {
        pr.body = Some(format!("Reverts #{later}\nReverts #{early}"))
    });
    heard(&rig, "opened", early).await;
    assert_eq!(reverts(&rig, early).await, [0i32; 0]);

    // The number exists only in another dbt project of the workspace.
    let repo = format!("acme/other-{}", &Uuid::new_v4().simple().to_string()[..12]);
    let other = add_project(&rig.fx, &rig.admin, &repo).await;
    for head in ["o1", "o2", "o3", "o4"] {
        common::forge_open(&other.repo, head, false);
    }
    let (s, b) = send_hook(
        &rig.fx,
        other.pid,
        &other.repo,
        &other.secret,
        "pull_request",
        &Uuid::new_v4().to_string(),
        "opened",
        3,
        false,
    )
    .await;
    assert!(s.is_success(), "{s} {b}");
    let _not_delivered = (rig.open("three"), rig.open("four"));
    let r = open_with(&rig, "r", "Reverts #3").await;
    assert!(r > 3);
    assert_eq!(reverts(&rig, r).await, [0i32; 0]);
}

#[tokio::test]
async fn a_github_number_never_touches_an_egret_issue_key() {
    let rig = Rig::new().await;
    let a = open_with(&rig, "a", "").await;
    let r = open_with(&rig, "r", &format!("Reverts EG-{a}")).await;
    assert_eq!(reverts(&rig, r).await, [0i32; 0]);
}

#[tokio::test]
async fn a_failure_of_the_hook_rolls_the_pull_request_back() {
    let (_db, rig) = Rig::private().await;
    let a = open_with(&rig, "a", "").await;
    for sql in [
        "CREATE FUNCTION refuse_revert() RETURNS trigger LANGUAGE plpgsql AS \
         $$ BEGIN RAISE 'no'; END $$",
        "CREATE TRIGGER refuse_revert BEFORE INSERT ON dbt.change_request_reverts \
         FOR EACH ROW EXECUTE FUNCTION refuse_revert()",
    ] {
        sqlx::query(sql).execute(&rig.fx.db.pool).await.unwrap();
    }
    let r = rig.open("r");
    let body = format!("Reverts #{a}");
    rig.edit(r, |pr| pr.body = Some(body));
    let (s, b) = rig.deliver("opened", r, false).await;
    assert!(s.is_server_error(), "{s} {b}");
    let stored: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM dbt.change_requests WHERE project_id = $1 AND number = $2",
    )
    .bind(rig.project.pid)
    .bind(r)
    .fetch_one(&rig.fx.db.pool)
    .await
    .unwrap();
    assert_eq!(stored, 0);
}

#[tokio::test]
async fn revert_of_a_revert() {
    let rig = Rig::new().await;
    let git = &rig.git;
    let a = rig.open("a");
    git.branch("a", 2);
    let squash = git.squash("a", a);
    rig.merged(a, &squash).await;
    let r1 = rig.release(&git.head()).await;

    let r = rig.open("r");
    let body = format!("Reverts {}#{a}", rig.project.repo);
    rig.edit(r, |pr| pr.body = Some(body));
    let revert = git.revert(&squash, r);
    rig.merged(r, &revert).await;
    let r2 = rig.release(&git.head()).await;

    let x = rig.open("x");
    let body = format!("Reverts {}#{r}", rig.project.repo);
    rig.edit(x, |pr| pr.body = Some(body));
    let back = git.revert(&revert, x);
    rig.merged(x, &back).await;
    let r3 = rig.release(&git.head()).await;

    let rows: Vec<(Uuid, i32, Uuid)> = sqlx::query_as(
        "SELECT r.change_request_id, c.number, r.reverts_id FROM dbt.change_request_reverts r \
         JOIN dbt.change_requests c ON c.id = r.change_request_id WHERE r.project_id = $1",
    )
    .bind(rig.project.pid)
    .fetch_all(&rig.fx.db.pool)
    .await
    .unwrap();
    let all: Vec<Revert> = rows
        .into_iter()
        .map(|(by, by_number, of)| Revert { by, by_number, of })
        .collect();
    let first: Uuid = sqlx::query_scalar(
        "SELECT id FROM dbt.change_requests WHERE project_id = $1 AND number = $2",
    )
    .bind(rig.project.pid)
    .bind(a)
    .fetch_one(&rig.fx.db.pool)
    .await
    .unwrap();

    for (release, set, live) in [
        (r1, vec![a], true),
        (r2, vec![a, r], false),
        (r3, vec![a, r, x], true),
    ] {
        assert_eq!(rig.contents(release).await.and_then(|c| c.set), Some(set));
        let ids: Vec<Uuid> = sqlx::query_scalar(
            "SELECT unnest(change_requests) FROM dbt.release_contents WHERE release_id = $1",
        )
        .bind(release)
        .fetch_all(&rig.fx.db.pool)
        .await
        .unwrap();
        let ids: HashSet<Uuid> = ids.into_iter().collect();
        assert_eq!(
            counts(first, &|c| ids.contains(&c), &all),
            live,
            "{release}"
        );
    }
}

/// What an older server left behind: pull requests without their link.
async fn unlink(rig: &Rig) {
    sqlx::query("DELETE FROM dbt.change_request_reverts WHERE project_id = $1")
        .bind(rig.project.pid)
        .execute(&rig.fx.db.pool)
        .await
        .unwrap();
}

#[tokio::test]
async fn read_again_when_the_pull_request_becomes_merged() {
    let rig = Rig::new().await;
    let a = open_with(&rig, "a", "").await;
    let r = open_with(&rig, "r", &format!("Reverts #{a}")).await;
    unlink(&rig).await;
    rig.merged(r, &"a".repeat(40)).await;
    assert_eq!(reverts(&rig, r).await, [a]);
}

/// The descriptions the migration queued are read once, by the worker.
#[tokio::test]
async fn queued_descriptions_are_read_once() {
    let rig = Rig::new().await;
    let a = open_with(&rig, "a", "").await;
    let open = open_with(&rig, "r", &format!("Reverts {}#{a}", rig.project.repo)).await;
    let merged = open_with(&rig, "s", &format!("Reverts #{a}")).await;
    rig.merged(merged, &"a".repeat(40)).await;
    unlink(&rig).await;
    sqlx::query(
        "INSERT INTO dbt.revert_reads (change_request_id) \
         SELECT id FROM dbt.change_requests WHERE project_id = $1",
    )
    .bind(rig.project.pid)
    .execute(&rig.fx.db.pool)
    .await
    .unwrap();

    let (worker, _) = worker(&rig);
    while worker.tick(Utc::now()).await {}
    assert_eq!(reverts(&rig, open).await, [a]);
    assert_eq!(reverts(&rig, merged).await, [a]);
    let left: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM dbt.revert_reads q \
         JOIN dbt.change_requests c ON c.id = q.change_request_id WHERE c.project_id = $1",
    )
    .bind(rig.project.pid)
    .fetch_one(&rig.fx.db.pool)
    .await
    .unwrap();
    assert_eq!(left, 0);
}

/// The webhooks of the target were lost until after the revert had merged.
#[tokio::test]
async fn a_revert_heard_before_its_target_is_linked_when_the_target_arrives() {
    let rig = Rig::new().await;
    let late_open = rig.open("open");
    let late_merged = rig.open("merged");
    let r = rig.open("r");
    let body = format!(
        "Reverts {}#{late_open}\nReverts #{late_merged}",
        rig.project.repo
    );
    rig.edit(r, |pr| pr.body = Some(body));
    rig.merged(r, &"a".repeat(40)).await;
    assert_eq!(reverts(&rig, r).await, [0i32; 0]);

    heard(&rig, "opened", late_open).await;
    assert_eq!(reverts(&rig, r).await, [late_open]);
    rig.merged(late_merged, &"b".repeat(40)).await;
    assert_eq!(reverts(&rig, r).await, [late_open, late_merged]);
}

/// Waiting reverts follow the same rules as the others: the default branch only, and no quotes.
#[tokio::test]
async fn an_arriving_target_links_no_other_text() {
    let rig = Rig::new().await;
    let a = rig.open("a");
    let elsewhere = open_with(&rig, "r", &format!("Reverts #{a}")).await;
    move_to(&rig, elsewhere, "release-1").await;
    let quoted = open_with(&rig, "q", &format!("> Reverts #{a}")).await;
    heard(&rig, "opened", a).await;
    assert_eq!(reverts(&rig, elsewhere).await, [0i32; 0]);
    assert_eq!(reverts(&rig, quoted).await, [0i32; 0]);
}
