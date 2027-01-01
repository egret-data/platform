//! A dbt project whose repository is a [`GitRepo`]: pull requests recorded through the webhook,
//! releases made through the API.
#![allow(dead_code)]

use super::git_repo::{GitRepo, LocalCommits};
use super::planning_links::{add_project, send_hook, SubProject};
use super::{forge_change, forge_open, Fixture, User};
use axum::http::StatusCode;
use egret_dbt::githost::{PrInfo, PrState};
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

pub struct Rig {
    pub fx: Fixture,
    pub admin: User,
    pub project: SubProject,
    pub git: GitRepo,
}

/// The stored row of a release, with the pull requests as their numbers.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct Contents {
    pub state: String,
    pub reason: Option<String>,
    /// `None`: never read.
    pub set: Option<Vec<i32>>,
}

pub fn ready(set: &[i32]) -> Contents {
    Contents {
        state: "ready".into(),
        reason: None,
        set: Some(set.to_vec()),
    }
}

impl Rig {
    pub async fn new() -> Self {
        let git = GitRepo::new();
        let commits = Arc::new(LocalCommits(git.path().into()));
        Self::with_commits(git, commits).await
    }

    pub async fn with_commits(git: GitRepo, commits: Arc<dyn egret_dbt::CommitInspector>) -> Self {
        Self::on(Fixture::new().await, git, commits).await
    }

    /// A rig on a database of its own: for a test that changes the schema (a trigger), which
    /// the other tests of the binary would meet.
    #[allow(dead_code)]
    pub async fn private() -> (egret_test_db::TestDatabase, Self) {
        let db = egret_test_db::fresh()
            .await
            .expect("a database is required");
        let git = GitRepo::new();
        let commits = Arc::new(LocalCommits(git.path().into()));
        let rig = Self::on(Fixture::new_on(db.url()).await, git, commits).await;
        (db, rig)
    }

    async fn on(fx: Fixture, git: GitRepo, commits: Arc<dyn egret_dbt::CommitInspector>) -> Self {
        let fx = fx.with_commits(commits);
        fx.set_feature(true).await;
        let admin = fx.member("ws_admin").await;
        let repo = format!("acme/shop-{}", &Uuid::new_v4().simple().to_string()[..12]);
        let project = add_project(&fx, &admin, &repo).await;
        Self {
            fx,
            admin,
            project,
            git,
        }
    }

    /// A pull request opened on the host; nothing is delivered to Egret yet.
    pub fn open(&self, head: &str) -> i32 {
        forge_open(&self.project.repo, head, false)
    }

    pub fn edit(&self, n: i32, f: impl FnOnce(&mut PrInfo)) {
        forge_change(&self.project.repo, n, f);
    }

    pub async fn deliver(&self, action: &str, n: i32, merged: bool) -> (StatusCode, Value) {
        send_hook(
            &self.fx,
            self.project.pid,
            &self.project.repo,
            &self.project.secret,
            "pull_request",
            &Uuid::new_v4().to_string(),
            action,
            n,
            merged,
        )
        .await
    }

    /// Merged on the host as `sha`; nothing is delivered yet.
    pub fn merge_on_host(&self, n: i32, sha: &str) {
        self.edit(n, |pr| {
            pr.state = PrState::Closed;
            pr.merged = true;
            pr.merged_sha = Some(sha.into());
        });
    }

    /// Merged on the host and heard by the webhook.
    pub async fn merged(&self, n: i32, sha: &str) {
        self.merge_on_host(n, sha);
        let (s, b) = self.deliver("closed", n, true).await;
        assert!(s.is_success(), "{s} {b}");
    }

    pub async fn release_answer(&self, sha: &str) -> (StatusCode, Value) {
        self.fx
            .send_json(
                "POST",
                &format!("/projects/{}/releases", self.project.pid),
                Some(&self.admin),
                true,
                &json!({ "sha": sha }).to_string(),
            )
            .await
    }

    /// Releases `sha`; returns the release id.
    pub async fn release(&self, sha: &str) -> Uuid {
        let (s, r) = self.release_answer(sha).await;
        assert_eq!(s, StatusCode::CREATED, "{r}");
        r["id"].as_str().unwrap().parse().unwrap()
    }

    pub async fn contents(&self, release: Uuid) -> Option<Contents> {
        sqlx::query_as(
            "SELECT c.state, c.reason, \
               CASE WHEN c.change_requests IS NOT NULL THEN \
                 ARRAY(SELECT cr.number FROM dbt.change_requests cr \
                       WHERE cr.id = ANY(c.change_requests) ORDER BY cr.number) END AS set \
             FROM dbt.release_contents c WHERE c.release_id = $1",
        )
        .bind(release)
        .fetch_optional(&self.fx.db.pool)
        .await
        .expect("release contents")
    }
}
