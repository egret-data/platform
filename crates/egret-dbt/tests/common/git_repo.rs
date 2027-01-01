//! A repository on disk, built with the `git` command: no global or system configuration, fixed
//! names and dates, `file` as the only protocol.
#![allow(dead_code)]

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::process::Command;
use uuid::Uuid;

pub struct GitRepo {
    dir: PathBuf,
    clock: Cell<u32>,
}

impl Drop for GitRepo {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl GitRepo {
    pub fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("egret-gitrepo-{}", Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let repo = Self {
            dir,
            clock: Cell::new(0),
        };
        repo.git(&["init", "--quiet", "-b", "main"]);
        repo.commit("start");
        repo
    }

    pub fn path(&self) -> &Path {
        &self.dir
    }

    pub fn url(&self) -> String {
        format!("file://{}", self.dir.display())
    }

    fn git(&self, args: &[&str]) -> String {
        let n = self.clock.get();
        self.clock.set(n + 1);
        let date = format!("{} +0000", 1_700_000_000 + u64::from(n));
        let out = Command::new("git")
            .arg("-C")
            .arg(&self.dir)
            .args(args)
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", &self.dir)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_ALLOW_PROTOCOL", "file")
            .env("GIT_AUTHOR_NAME", "An Author")
            .env("GIT_AUTHOR_EMAIL", "author@example.test")
            .env("GIT_COMMITTER_NAME", "An Author")
            .env("GIT_COMMITTER_EMAIL", "author@example.test")
            .env("GIT_AUTHOR_DATE", &date)
            .env("GIT_COMMITTER_DATE", &date)
            .output()
            .expect("git runs");
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    pub fn head(&self) -> String {
        self.git(&["rev-parse", "HEAD"])
    }

    /// Checks `branch` out; the next commits and merges go there.
    pub fn on(&self, branch: &str) {
        self.git(&["checkout", "--quiet", branch]);
    }

    /// A commit on the current branch that adds a file of its own; returns the sha.
    pub fn commit(&self, subject: &str) -> String {
        std::fs::write(self.dir.join(format!("f-{}", Uuid::new_v4())), subject).unwrap();
        self.git(&["add", "-A"]);
        self.git(&["commit", "--quiet", "-m", subject]);
        self.head()
    }

    /// A new branch from the current one with `commits` commits; the current one stays.
    pub fn branch(&self, name: &str, commits: usize) {
        let was = self.git(&["symbolic-ref", "--short", "HEAD"]);
        self.git(&["checkout", "--quiet", "-b", name]);
        for i in 0..commits {
            self.commit(&format!("{name} {i}"));
        }
        self.on(&was);
    }

    /// A merge commit, as GitHub's "Create a merge commit" writes it.
    pub fn merge(&self, branch: &str, n: i32) -> String {
        let subject = format!("Merge pull request #{n} from acme/{branch}");
        self.git(&["merge", "--quiet", "--no-ff", "-m", &subject, branch]);
        self.head()
    }

    /// One commit with the branch's changes, as "Squash and merge" writes it.
    pub fn squash(&self, branch: &str, n: i32) -> String {
        self.git(&["merge", "--quiet", "--squash", branch]);
        self.git(&["commit", "--quiet", "-m", &format!("{branch} (#{n})")]);
        self.head()
    }

    /// Replays the branch's commits on the current one; returns the last.
    pub fn rebase(&self, branch: &str) -> String {
        self.git(&["cherry-pick", &format!("HEAD..{branch}")]);
        self.head()
    }

    /// A squash-merged revert of the single-parent commit `sha`.
    pub fn revert(&self, sha: &str, n: i32) -> String {
        self.git(&["revert", "--no-commit", sha]);
        self.git(&["commit", "--quiet", "-m", &format!("Revert (#{n})")]);
        self.head()
    }

    pub fn force_back(&self, sha: &str) {
        self.git(&["reset", "--quiet", "--hard", sha]);
    }
}

/// Reads commits of a repository on disk with the production code, whatever URL it is given.
pub struct LocalCommits(pub PathBuf);

#[async_trait::async_trait]
impl egret_dbt::CommitInspector for LocalCommits {
    async fn inspect(
        &self,
        _url: &str,
        branch: &str,
        _cred: Option<&egret_dbt::GitCredential>,
        sha: &str,
        since: Option<&str>,
        _policy: &egret_egress::SsrfPolicy,
        _resolver: &dyn egret_egress::Resolver,
    ) -> Result<egret_dbt::CommitReport, egret_dbt::InspectError> {
        let url = format!("file://{}", self.0.display());
        egret_dbt::inspect_with(&url, branch, None, "file", None, sha, since).await
    }
}
