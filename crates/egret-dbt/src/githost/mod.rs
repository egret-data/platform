//! The git host a project's pull requests live on (P4.2).
//!
//! [`GitHost`] is the seam: change requests, CI and the commit statuses talk to it, never to
//! GitHub directly, so GitLab or Gitea later is one more implementation. [`GitHubHost`] is the
//! first. Every request goes through the egress guard, and no error text ever carries the token.

mod github;

use std::sync::Arc;

pub use github::GitHubHost;

/// Open or closed, as the host says (a merged pull request is closed with `merged`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrState {
    Open,
    Closed,
}

/// One pull request as the host reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrInfo {
    pub number: i32,
    pub title: String,
    pub body: Option<String>,
    pub state: PrState,
    pub merged: bool,
    pub draft: bool,
    pub head_branch: String,
    pub head_sha: String,
    /// `owner/name` of the head repository; differs from `base_repo` for a fork.
    pub head_repo: Option<String>,
    pub base_branch: String,
    pub base_sha: Option<String>,
    pub base_repo: String,
    pub url: String,
    /// `None` while the host has not computed it.
    pub mergeable: Option<bool>,
    pub merged_sha: Option<String>,
    pub author_login: String,
    /// The host's id for draft changes (GitHub's GraphQL node id).
    pub node_id: Option<String>,
}

impl PrInfo {
    /// A pull request from another repository: no CI runs its code on the workspace's engine.
    pub fn from_fork(&self) -> bool {
        self.head_repo
            .as_deref()
            .is_none_or(|h| !h.eq_ignore_ascii_case(&self.base_repo))
    }
}

#[derive(Debug, Clone)]
pub struct NewPr {
    pub head: String,
    pub base: String,
    pub title: String,
    pub body: Option<String>,
    pub draft: bool,
}

#[derive(Debug, Clone, Default)]
pub struct PrPatch {
    pub title: Option<String>,
    pub body: Option<String>,
    pub state: Option<PrState>,
    /// Changing the draft flag takes a second call on GitHub; see [`GitHost::set_draft`].
    pub draft: Option<bool>,
}

/// What the token can do, as far as the host tells.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TokenInfo {
    pub scopes: Vec<String>,
}

/// What a host review says (GitHub's `state`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostReviewState {
    Approved,
    ChangesRequested,
    Commented,
    /// Dismissed on the host.
    Dismissed,
    /// Started and not submitted: never read as a verdict.
    Pending,
}

/// One review as the host reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostReview {
    /// The host's id of the review (makes the sync idempotent).
    pub id: String,
    pub login: String,
    pub state: HostReviewState,
    /// The commit the reviewer looked at.
    pub commit_id: String,
    pub submitted_at: Option<chrono::DateTime<chrono::Utc>>,
    pub body: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusState {
    Pending,
    Success,
    Failure,
    Error,
}

impl StatusState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Success => "success",
            Self::Failure => "failure",
            Self::Error => "error",
        }
    }
}

/// Why a call to the host failed. The text is short and carries no token, URL query or body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitHostError {
    /// 401, or 403 without a rate limit: the token is wrong or lacks a permission.
    Unauthorized,
    /// The egress guard refused the host (internal address space).
    Blocked,
    /// No answer: DNS, connect, TLS or timeout.
    Unreachable,
    /// 404: no such repository or pull request, or the token cannot see it.
    NotFound,
    /// Any other answer.
    Host(String),
}

pub type GitHostResult<T> = Result<T, GitHostError>;

#[async_trait::async_trait]
pub trait GitHost: Send + Sync {
    /// Reads the repository with the token: proves the repository exists and the token sees it.
    async fn check(&self, repo: &str) -> GitHostResult<TokenInfo>;
    async fn create_pr(&self, repo: &str, new: &NewPr) -> GitHostResult<PrInfo>;
    async fn get_pr(&self, repo: &str, number: i32) -> GitHostResult<PrInfo>;
    async fn update_pr(&self, repo: &str, number: i32, patch: &PrPatch) -> GitHostResult<PrInfo>;
    /// Marks the pull request a draft or ready for review (GitHub needs its GraphQL node id).
    async fn set_draft(&self, node_id: &str, draft: bool) -> GitHostResult<()>;
    /// Every open pull request (for the reconcile pass), capped at `cap`.
    async fn list_open_prs(&self, repo: &str, cap: usize) -> GitHostResult<Vec<PrInfo>>;
    /// The reviews of a pull request, oldest first (capped; the host pages).
    async fn list_reviews(&self, repo: &str, number: i32) -> GitHostResult<Vec<HostReview>>;
    async fn set_status(
        &self,
        repo: &str,
        sha: &str,
        context: &str,
        state: StatusState,
        description: &str,
        target_url: Option<&str>,
    ) -> GitHostResult<()>;
}

/// Builds the host for a project's connection: the token comes from the workspace secret store,
/// so nothing above this seam holds it longer than a call.
pub trait GitHostFactory: Send + Sync {
    fn open(&self, api_base_url: Option<&str>, token: &str) -> Arc<dyn GitHost>;
}

/// The production factory: GitHub (or GitHub Enterprise) through the egress guard.
pub struct EgressGitHosts {
    pub policy: egret_egress::SsrfPolicy,
    pub resolver: Arc<dyn egret_egress::Resolver>,
}

impl GitHostFactory for EgressGitHosts {
    fn open(&self, api_base_url: Option<&str>, token: &str) -> Arc<dyn GitHost> {
        Arc::new(GitHubHost::new(
            api_base_url,
            token,
            self.policy.clone(),
            self.resolver.clone(),
        ))
    }
}

/// `owner/name` of a repository URL (`https://host/owner/name(.git)`, `ssh://git@host/owner/name`
/// or `git@host:owner/name.git`).
pub fn repo_slug(repo_url: &str) -> Option<String> {
    let path = if repo_url.starts_with("https://") || repo_url.starts_with("ssh://") {
        url::Url::parse(repo_url).ok()?.path().to_string()
    } else {
        repo_url.split_once(':')?.1.to_string()
    };
    let path = path.trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let mut it = path.split('/');
    let (owner, name) = (it.next()?, it.next()?);
    let ok = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    };
    (it.next().is_none() && ok(owner) && ok(name)).then(|| format!("{owner}/{name}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repo_slug_reads_the_three_shapes() {
        for (url, want) in [
            ("https://github.com/acme/shop.git", Some("acme/shop")),
            ("https://github.com/acme/shop", Some("acme/shop")),
            ("ssh://git@github.com/acme/shop.git", Some("acme/shop")),
            ("git@github.com:acme/shop.git", Some("acme/shop")),
            ("https://github.com/acme", None),
            ("https://github.com/acme/shop/extra", None),
            ("https://github.com/ac me/shop", None),
        ] {
            assert_eq!(repo_slug(url).as_deref(), want, "{url}");
        }
    }

    #[test]
    fn a_pr_without_a_head_repo_is_treated_as_a_fork() {
        let mut pr = PrInfo {
            number: 1,
            title: "t".into(),
            body: None,
            state: PrState::Open,
            merged: false,
            draft: false,
            head_branch: "h".into(),
            head_sha: "a".repeat(40),
            head_repo: Some("Acme/Shop".into()),
            base_branch: "main".into(),
            base_sha: None,
            base_repo: "acme/shop".into(),
            url: "u".into(),
            mergeable: None,
            merged_sha: None,
            author_login: "x".into(),
            node_id: None,
        };
        assert!(!pr.from_fork());
        pr.head_repo = Some("evil/shop".into());
        assert!(pr.from_fork());
        pr.head_repo = None; // a deleted fork
        assert!(pr.from_fork());
    }
}
