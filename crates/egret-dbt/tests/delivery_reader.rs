//! The clone the delivery worker reads: nothing of it is left behind, whatever happens to it.

mod common;

use base64::Engine as _;
use common::git_repo::GitRepo;
use common::FakeResolver;
use egret_dbt::delivery::worker::remove_leftovers;
use egret_dbt::{
    read_graph_with, GitCredential, GitHistoryReader, HistoryReader, ReadError, ReadLimits,
    HISTORY_CLONE_PREFIX,
};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

/// A folder for clones, removed at the end of the test.
struct Tmp(PathBuf);

impl Tmp {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("egret-reader-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn entries(&self) -> Vec<PathBuf> {
        std::fs::read_dir(&self.0)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect()
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Processes whose command line names something under `dir`.
fn processes_using(dir: &Path) -> Vec<String> {
    let needle = dir.display().to_string();
    std::fs::read_dir("/proc")
        .unwrap()
        .filter_map(|e| std::fs::read(e.ok()?.path().join("cmdline")).ok())
        .map(|c| String::from_utf8_lossy(&c).replace('\0', " "))
        .filter(|c| c.contains(&needle))
        .collect()
}

/// Waits for the killed processes to go; they die a moment after the signal.
async fn assert_nothing_left(tmp: &Tmp) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !processes_using(&tmp.0).is_empty() {
        assert!(
            Instant::now() < deadline,
            "still running: {:?}",
            processes_using(&tmp.0)
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(tmp.entries(), Vec::<PathBuf>::new());
}

/// A listener that accepts and never answers.
async fn hanging_remote() -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let task = tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((stream, _)) = listener.accept().await {
            held.push(stream);
        }
    });
    (format!("http://127.0.0.1:{port}/shop.git"), task)
}

async fn read(tmp: &Tmp, url: &str, branch: &str, limits: ReadLimits) -> Result<(), ReadError> {
    let protocols = if url.starts_with("file:") {
        "file"
    } else {
        "http"
    };
    read_graph_with(&tmp.0, url, branch, None, protocols, None, limits)
        .await
        .map(|_| ())
}

#[tokio::test]
async fn reads_every_commit_of_the_branch_only() {
    let git = GitRepo::new();
    let first = git.head();
    git.branch("side", 1);
    git.commit("second");
    let tmp = Tmp::new();
    let graph = read_graph_with(
        &tmp.0,
        &git.url(),
        "main",
        None,
        "file",
        None,
        ReadLimits::default(),
    )
    .await
    .unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(graph.history(&git.head()).unwrap().len(), 2);
    assert_eq!(graph.history(&first).unwrap().len(), 1);
    git.on("side");
    assert!(graph.history(&git.head()).is_none());
    assert_nothing_left(&tmp).await;
}

#[tokio::test]
async fn no_clone_is_left() {
    let git = GitRepo::new();
    git.commit("second");
    let tmp = Tmp::new();
    let missing = read(&tmp, &git.url(), "nope", ReadLimits::default()).await;
    assert!(
        matches!(missing, Err(ReadError::Unreachable(_))),
        "{missing:?}"
    );
    assert_nothing_left(&tmp).await;

    let commits = ReadLimits {
        commits: 1,
        ..ReadLimits::default()
    };
    assert_eq!(
        read(&tmp, &git.url(), "main", commits).await,
        Err(ReadError::TooLong)
    );
    assert_nothing_left(&tmp).await;

    let bytes = ReadLimits {
        bytes: 1,
        ..ReadLimits::default()
    };
    assert_eq!(
        read(&tmp, &git.url(), "main", bytes).await,
        Err(ReadError::TooLong)
    );
    assert_nothing_left(&tmp).await;

    let (url, hang) = hanging_remote().await;
    let time = ReadLimits {
        time: Duration::from_millis(500),
        ..ReadLimits::default()
    };
    let late = read(&tmp, &url, "main", time).await;
    assert!(
        matches!(&late, Err(ReadError::Unreachable(why)) if why.contains("timed out")),
        "{late:?}"
    );
    assert_nothing_left(&tmp).await;

    // Dropped in the middle, as at shutdown.
    let dir = tmp.0.clone();
    let task = tokio::spawn(async move {
        read_graph_with(
            &dir,
            &url,
            "main",
            None,
            "http",
            None,
            ReadLimits::default(),
        )
        .await
        .map(|_| ())
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    while processes_using(&tmp.0).is_empty() {
        assert!(Instant::now() < deadline, "git never started");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    task.abort();
    let _ = task.await;
    assert_nothing_left(&tmp).await;
    hang.abort();
}

#[tokio::test]
async fn a_blocked_host_is_never_dialled() {
    let tmp = Tmp::new();
    let reader = GitHistoryReader { tmp: tmp.0.clone() };
    let policy = egret_egress::SsrfPolicy {
        allow_hosts: Vec::new(),
    };
    let refused = reader
        .graph(
            "https://internal.example.test/shop.git",
            "main",
            None,
            &policy,
            &FakeResolver,
        )
        .await;
    match refused {
        Err(ReadError::Unreachable(why)) => {
            assert_eq!(why, "the repository host is not allowed")
        }
        Err(e) => panic!("{e:?}"),
        Ok(_) => panic!("read a blocked host"),
    }
    assert_eq!(tmp.entries(), Vec::<PathBuf>::new());
}

#[tokio::test]
async fn the_credential_is_not_in_the_error_text() {
    let tmp = Tmp::new();
    let password = "s3cret-password-value";
    let cred = GitCredential::Basic {
        username: "bot".into(),
        password: password.into(),
    };
    // Nothing listens on port 1.
    let Err(ReadError::Unreachable(why)) = read_graph_with(
        &tmp.0,
        "http://127.0.0.1:1/shop.git",
        "main",
        Some(&cred),
        "http",
        None,
        ReadLimits::default(),
    )
    .await
    else {
        panic!("nothing listens there");
    };
    let header = base64::engine::general_purpose::STANDARD.encode(format!("bot:{password}"));
    assert!(!why.contains(password) && !why.contains(&header), "{why}");
}

#[tokio::test]
async fn leftovers_of_a_crash_are_removed() {
    let tmp = Tmp::new();
    let folder = |name: &str, hours: u64| {
        let dir = tmp.0.join(name);
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("HEAD"), "x").unwrap();
        std::fs::File::open(&dir)
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(hours * 3600))
            .unwrap();
        dir
    };
    let old = folder(
        &format!("{HISTORY_CLONE_PREFIX}-{}", uuid::Uuid::new_v4()),
        2,
    );
    let fresh = folder(
        &format!("{HISTORY_CLONE_PREFIX}-{}", uuid::Uuid::new_v4()),
        0,
    );
    let other = folder("somebody-elses", 2);
    remove_leftovers(&tmp.0);
    assert!(!old.exists());
    assert!(fresh.exists() && other.exists());
}
