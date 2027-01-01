//! What a release contains is stored when it is made (A10 T5.2), on real repositories.

mod common;

use axum::http::StatusCode;
use common::delivery::{ready, Contents, Rig};
use common::git_repo::{GitRepo, LocalCommits};
use egret_dbt::delivery::graph::History;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use uuid::Uuid;

#[tokio::test]
async fn squash_merge_and_rebase_are_found() {
    let rig = Rig::new().await;
    let git = &rig.git;
    let (a, b, c) = (
        rig.open("squashed"),
        rig.open("merged"),
        rig.open("rebased"),
    );
    git.branch("squashed", 2);
    git.branch("merged", 2);
    git.branch("rebased", 2);
    let squash = git.squash("squashed", a);
    let merge = git.merge("merged", b);
    let rebase = git.rebase("rebased");
    rig.merged(a, &squash).await;
    rig.merged(b, &merge).await;
    rig.merged(c, &rebase).await;
    let r = rig.release(&git.head()).await;
    assert_eq!(rig.contents(r).await, Some(ready(&[a, b, c])));
}

#[tokio::test]
async fn sixty_commits_in_one_release() {
    let rig = Rig::new().await;
    let git = &rig.git;
    let first = rig.open("b0");
    git.branch("b0", 1);
    rig.merged(first, &git.squash("b0", first)).await;
    let r1 = rig.release(&git.head()).await;
    assert_eq!(rig.contents(r1).await, Some(ready(&[first])));
    let mut all = vec![first];
    for i in 1..=60 {
        let name = format!("b{i}");
        let n = rig.open(&name);
        git.branch(&name, 1);
        rig.merged(n, &git.squash(&name, n)).await;
        all.push(n);
    }
    let (s, body) = rig.release_answer(&git.head()).await;
    assert_eq!(s, StatusCode::CREATED, "{body}");
    let r2: Uuid = body["id"].as_str().unwrap().parse().unwrap();
    assert_eq!(rig.contents(r2).await, Some(ready(&all)));
    assert_eq!(body["change_requests"], serde_json::json!([all[60]]));
    let (_, detail) = rig
        .fx
        .send(
            "GET",
            &format!("/projects/{}/releases/{r2}", rig.project.pid),
            Some(&rig.admin),
            false,
        )
        .await;
    assert_eq!(detail["changelog"].as_array().unwrap().len(), 50);
}

#[tokio::test]
async fn a_merged_branch_carries_its_own_merges() {
    let rig = Rig::new().await;
    let git = &rig.git;
    let (inner, outer) = (rig.open("y"), rig.open("x"));
    git.branch("x", 1);
    git.on("x");
    git.branch("y", 1);
    let into_x = git.merge("y", inner);
    git.on("main");
    rig.merged(inner, &into_x).await;
    rig.merged(outer, &git.merge("x", outer)).await;
    let r = rig.release(&git.head()).await;
    assert_eq!(rig.contents(r).await, Some(ready(&[inner, outer])));
}

#[tokio::test]
async fn newer_merges_are_left_out() {
    let rig = Rig::new().await;
    let git = &rig.git;
    let (a, b) = (rig.open("a"), rig.open("b"));
    git.branch("a", 1);
    git.branch("b", 1);
    let older = git.squash("a", a);
    let newer = git.squash("b", b);
    rig.merged(a, &older).await;
    rig.merged(b, &newer).await;
    let r = rig.release(&older).await;
    assert_eq!(rig.contents(r).await, Some(ready(&[a])));
}

#[tokio::test]
async fn a_subject_with_a_number_is_not_a_pull_request() {
    let rig = Rig::new().await;
    let n = rig.open("open");
    let (s, b) = rig.deliver("opened", n, false).await;
    assert!(s.is_success(), "{b}");
    let sha = rig.git.commit(&format!("fix (#{n})"));
    let r = rig.release(&sha).await;
    assert_eq!(rig.contents(r).await, Some(ready(&[])));
}

#[tokio::test]
async fn an_empty_set_is_ready() {
    let rig = Rig::new().await;
    let r = rig.release(&rig.git.head()).await;
    assert_eq!(rig.contents(r).await, Some(ready(&[])));
}

/// The production reader, with the history replaced.
struct Hurt(LocalCommits, Arc<Mutex<Option<History>>>);

#[async_trait::async_trait]
impl egret_dbt::CommitInspector for Hurt {
    async fn inspect(
        &self,
        url: &str,
        branch: &str,
        cred: Option<&egret_dbt::GitCredential>,
        sha: &str,
        since: Option<&str>,
        policy: &egret_egress::SsrfPolicy,
        resolver: &dyn egret_egress::Resolver,
    ) -> Result<egret_dbt::CommitReport, egret_dbt::InspectError> {
        let mut report = self
            .0
            .inspect(url, branch, cred, sha, since, policy, resolver)
            .await?;
        if let Some(history) = self.1.lock().unwrap().clone() {
            report.history = history;
        }
        Ok(report)
    }
}

#[tokio::test]
async fn a_history_that_cannot_be_read_does_not_stop_the_release() {
    let git = GitRepo::new();
    let answer = Arc::new(Mutex::new(Some(History::Unreadable)));
    let hurt = Hurt(LocalCommits(git.path().into()), answer.clone());
    let rig = Rig::with_commits(git, Arc::new(hurt)).await;
    let n = rig.open("a");
    rig.git.branch("a", 1);
    rig.merged(n, &rig.git.squash("a", n)).await;
    let r1 = rig.release(&rig.git.head()).await;
    let unread = |state: &str, reason: Option<&str>| {
        Some(Contents {
            state: state.into(),
            reason: reason.map(Into::into),
            set: None,
        })
    };
    assert_eq!(rig.contents(r1).await, unread("due", None));
    *answer.lock().unwrap() = Some(History::TooLong);
    let r2 = rig.release(&rig.git.commit("more")).await;
    assert_eq!(
        rig.contents(r2).await,
        unread("failed", Some("history_too_long"))
    );
}

/// Waits until `n` statements of this test's database wait for a lock.
async fn blocked(rig: &Rig, n: i64) {
    for _ in 0..600 {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity \
             WHERE datname = current_database() AND wait_event_type = 'Lock'",
        )
        .fetch_one(&rig.fx.db.pool)
        .await
        .unwrap();
        if waiting >= n {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("fewer than {n} statements wait for a lock");
}

#[tokio::test]
async fn a_merge_waiting_for_the_project_is_seen_by_the_release() {
    let rig = Rig::new().await;
    let n = rig.open("a");
    let (s, b) = rig.deliver("opened", n, false).await;
    assert!(s.is_success(), "{b}");
    rig.git.branch("a", 1);
    let sha = rig.git.squash("a", n);
    rig.merge_on_host(n, &sha);
    let mut hold = rig.fx.db.pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM dbt.change_requests WHERE project_id = $1 FOR UPDATE")
        .bind(rig.project.pid)
        .execute(&mut *hold)
        .await
        .unwrap();
    // The merge holds the project row and waits for the pull request row; the release, its clone
    // already read, waits behind it for the project row.
    let merge = rig.deliver("closed", n, true);
    let release = async {
        blocked(&rig, 1).await;
        rig.release(&sha).await
    };
    let let_go = async {
        blocked(&rig, 2).await;
        hold.commit().await.unwrap();
    };
    let ((s, b), r, ()) = tokio::join!(merge, release, let_go);
    assert!(s.is_success(), "{b}");
    assert_eq!(rig.contents(r).await, Some(ready(&[n])));
}

#[tokio::test]
async fn another_project_is_not_mixed_in() {
    let rig = Rig::new().await;
    let n = rig.open("a");
    rig.git.branch("a", 1);
    let sha = rig.git.squash("a", n);
    rig.merged(n, &sha).await;
    // A second dbt project on a repository that has the very same commit.
    let other = common::planning_links::add_project(&rig.fx, &rig.admin, "acme/copy").await;
    let (s, r) = rig
        .fx
        .send_json(
            "POST",
            &format!("/projects/{}/releases", other.pid),
            Some(&rig.admin),
            true,
            &serde_json::json!({ "sha": sha }).to_string(),
        )
        .await;
    assert_eq!(s, StatusCode::CREATED, "{r}");
    let theirs: Uuid = r["id"].as_str().unwrap().parse().unwrap();
    assert_eq!(rig.contents(theirs).await, Some(ready(&[])));
    let ours = rig.release(&sha).await;
    assert_eq!(rig.contents(ours).await, Some(ready(&[n])));
}

#[tokio::test]
async fn an_open_pull_request_is_not_counted() {
    let rig = Rig::new().await;
    let n = rig.open("a");
    let head = rig.git.commit("on main");
    // A host names a commit for an open pull request too: the status decides, not the name.
    rig.edit(n, |pr| pr.merged_sha = Some(head.clone()));
    let (s, b) = rig.deliver("opened", n, false).await;
    assert!(s.is_success(), "{b}");
    let r = rig.release(&head).await;
    assert_eq!(rig.contents(r).await, Some(ready(&[])));
}

#[tokio::test]
async fn a_set_that_cannot_be_stored_does_not_stop_the_release() {
    let (_db, rig) = Rig::private().await;
    sqlx::raw_sql(
        "CREATE FUNCTION dbt.refuse_contents() RETURNS trigger LANGUAGE plpgsql AS \
           $$ BEGIN RAISE EXCEPTION 'refused'; END $$; \
         CREATE TRIGGER refuse_contents BEFORE INSERT ON dbt.release_contents \
           FOR EACH ROW EXECUTE FUNCTION dbt.refuse_contents()",
    )
    .execute(&rig.fx.db.pool)
    .await
    .unwrap();
    let r = rig.release(&rig.git.head()).await;
    assert_eq!(rig.contents(r).await, None);
}
