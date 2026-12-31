//! A worker over a [`Rig`]: its reader reads the repository on disk with the production code and
//! can be made to fail or to wait.
#![allow(dead_code)]

use super::delivery::Rig;
use chrono::{DateTime, Duration, Utc};
use egret_dbt::delivery::graph::Graph;
use egret_dbt::delivery::worker::Worker;
use egret_dbt::{HistoryReader, ReadError, ReadLimits};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::Semaphore;
use uuid::Uuid;

/// Holds one read after it has read, until it is let go.
#[derive(Clone)]
pub struct Hold {
    entered: Arc<Semaphore>,
    go: Arc<Semaphore>,
}

impl Hold {
    pub async fn entered(&self) {
        self.entered.acquire().await.unwrap().forget();
    }

    pub fn let_go(&self) {
        self.go.add_permits(1);
    }
}

pub struct Reader {
    repo: PathBuf,
    pub calls: AtomicUsize,
    pub fail: AtomicBool,
    pub max_commits: AtomicUsize,
    hold: Mutex<Option<Hold>>,
}

impl Reader {
    pub fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    pub fn fail(&self, on: bool) {
        self.fail.store(on, Ordering::SeqCst);
    }

    pub fn hold_next(&self) -> Hold {
        let hold = Hold {
            entered: Arc::new(Semaphore::new(0)),
            go: Arc::new(Semaphore::new(0)),
        };
        *self.hold.lock().unwrap() = Some(hold.clone());
        hold
    }
}

#[async_trait::async_trait]
impl HistoryReader for Reader {
    async fn graph(
        &self,
        _url: &str,
        branch: &str,
        _cred: Option<&egret_dbt::GitCredential>,
        _policy: &egret_egress::SsrfPolicy,
        _resolver: &dyn egret_egress::Resolver,
    ) -> Result<Graph, ReadError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let hold = self.hold.lock().unwrap().take();
        let read = if self.fail.load(Ordering::SeqCst) {
            Err(ReadError::Unreachable("the test says so".into()))
        } else {
            let limits = ReadLimits {
                commits: self.max_commits.load(Ordering::SeqCst),
                ..ReadLimits::default()
            };
            let url = format!("file://{}", self.repo.display());
            egret_dbt::read_graph_with(
                &std::env::temp_dir(),
                &url,
                branch,
                None,
                "file",
                None,
                limits,
            )
            .await
        };
        if let Some(hold) = hold {
            hold.entered.add_permits(1);
            hold.go.acquire().await.unwrap().forget();
        }
        read
    }
}

pub fn worker(rig: &Rig) -> (Worker, Arc<Reader>) {
    let reader = Arc::new(Reader {
        repo: rig.git.path().into(),
        calls: AtomicUsize::new(0),
        fail: AtomicBool::new(false),
        max_commits: AtomicUsize::new(ReadLimits::default().commits),
        hold: Mutex::new(None),
    });
    let worker = Worker {
        st: rig.fx.state.clone(),
        reader: reader.clone(),
    };
    (worker, reader)
}

pub fn later(by: Duration) -> DateTime<Utc> {
    Utc::now() + by
}

/// A row of `dbt.release_contents` as the worker's schedule sees it.
#[derive(Debug, sqlx::FromRow)]
pub struct Schedule {
    pub state: String,
    pub reason: Option<String>,
    pub tries: i16,
    pub marks: i32,
    pub next_at: Option<DateTime<Utc>>,
}

impl Rig {
    pub async fn schedule(&self, release: Uuid) -> Schedule {
        sqlx::query_as(
            "SELECT state, reason, tries, marks, next_at FROM dbt.release_contents \
             WHERE release_id = $1",
        )
        .bind(release)
        .fetch_one(&self.fx.db.pool)
        .await
        .expect("schedule")
    }

    pub async fn sql(&self, sql: &str, id: Uuid) {
        sqlx::query(sqlx::AssertSqlSafe(sql.to_string()))
            .bind(id)
            .execute(&self.fx.db.pool)
            .await
            .unwrap_or_else(|e| panic!("{sql}: {e}"));
    }

    /// Makes the row due now, keeping its set.
    pub async fn make_due(&self, release: Uuid) {
        self.sql(
            "UPDATE dbt.release_contents SET state = 'due', reason = NULL, next_at = now() \
             WHERE release_id = $1",
            release,
        )
        .await;
    }

    /// A release as one made before this table: no row.
    pub async fn forget(&self, release: Uuid) {
        self.sql(
            "DELETE FROM dbt.release_contents WHERE release_id = $1",
            release,
        )
        .await;
    }

    pub async fn pin(&self, release: Uuid) {
        let tag = &Uuid::new_v4().simple().to_string()[..8];
        let (s, e) = self
            .fx
            .send_json(
                "POST",
                &format!("/projects/{}/environments", self.project.pid),
                Some(&self.admin),
                true,
                &serde_json::json!({"name": format!("e{tag}"), "deployment_type": "staging",
                                    "target_catalog": "analytics", "target_schema": format!("s{tag}")})
                .to_string(),
            )
            .await;
        assert_eq!(s, axum::http::StatusCode::CREATED, "{e}");
        let env: Uuid = e["id"].as_str().unwrap().parse().unwrap();
        sqlx::query("UPDATE dbt.environments SET release_id = $2 WHERE id = $1")
            .bind(env)
            .bind(release)
            .execute(&self.fx.db.pool)
            .await
            .expect("pin");
    }

    /// Squash-merged on the host at `at`, not heard by Egret.
    pub fn squash_on_host(&self, name: &str, at: Option<DateTime<Utc>>) -> (i32, String) {
        let n = self.open(name);
        self.git.branch(name, 1);
        let sha = self.git.squash(name, n);
        self.merge_on_host(n, &sha);
        self.edit(n, |pr| pr.merged_at = at);
        (n, sha)
    }

    pub async fn hear_merge(&self, n: i32) {
        let (s, b) = self.deliver("closed", n, true).await;
        assert!(s.is_success(), "{s} {b}");
    }
}
