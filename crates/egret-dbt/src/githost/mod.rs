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
    /// The host's id of the base repository; `None` when the answer names none.
    pub base_repo_id: Option<i64>,
    pub url: String,
    /// `None` while the host has not computed it.
    pub mergeable: Option<bool>,
    pub merged_sha: Option<String>,
    /// When the host says it was merged.
    pub merged_at: Option<chrono::DateTime<chrono::Utc>>,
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
    /// The host's own id of the repository: it stays the same through a rename or transfer.
    pub repository_id: Option<i64>,
    /// The `owner/name` the repository has now. A host that forwards an old name answers with
    /// the new one here.
    pub full_name: Option<String>,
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

/// One commit of a pull request as the host reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostCommit {
    pub sha: String,
    pub message_first_line: String,
    pub author_name: String,
    pub author_login: Option<String>,
    pub committed_at: chrono::DateTime<chrono::Utc>,
}

/// Most commits read of one pull request (GitHub itself answers no more).
pub const MAX_PR_COMMITS: usize = 250;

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

/// One file of a pull request as the host lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangedFile {
    pub path: String,
    /// `added`, `modified`, `removed` or `renamed` (the host's other words read as modified).
    pub status: String,
    pub previous_path: Option<String>,
    pub additions: i32,
    pub deletions: i32,
    /// The unified patch; the host leaves it out for a binary or a large file.
    pub patch: Option<String>,
    pub blob_url: Option<String>,
}

/// The host's page of changed files, capped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangedFiles {
    pub files: Vec<ChangedFile>,
    /// More files existed than the cap.
    pub truncated: bool,
    /// The commits the entries name as theirs (GitHub: the `ref` of `contents_url`). Removed
    /// files name the base, so they are left out: empty for a list of nothing but removals.
    pub named_heads: Vec<String>,
}

/// GitHub lists at most this many files for a comparison of two commits.
pub const MAX_COMPARE_FILES: usize = 300;

/// A file at a commit, up to a size.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileContent {
    pub text: String,
}

/// What the host said to a merge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeOutcome {
    Merged {
        sha: String,
    },
    /// The pull request head is not the `head_sha` sent.
    HeadChanged,
    /// Conflicts, or the host cannot merge it for another stated reason.
    NotMergeable(String),
    /// Branch protection or a required status or review the host enforces.
    BlockedByHost(String),
    /// The repository does not allow this merge method.
    MethodNotAllowed,
}

/// Reads the host's refusal of a merge. `None`: not a refusal (a transport error or a code this
/// does not know), so the caller treats the merge as unknown and reads the pull request.
pub fn merge_refusal(e: &GitHostError) -> Option<MergeOutcome> {
    let GitHostError::Host(m) = e else {
        return None;
    };
    let (code, msg) = m.split_once(' ').unwrap_or((m.as_str(), ""));
    let low = msg.to_lowercase();
    match code {
        "409" => Some(MergeOutcome::HeadChanged),
        "405" | "422" => {
            if low.contains("not allowed on this repository") || low.contains("merge method") {
                Some(MergeOutcome::MethodNotAllowed)
            } else if code == "422"
                || [
                    "protect",
                    "required",
                    "approving review",
                    "status check",
                    "signature",
                    "signed",
                    "policy",
                    "rule",
                ]
                .iter()
                .any(|k| low.contains(k))
            {
                Some(MergeOutcome::BlockedByHost(msg.to_string()))
            } else {
                Some(MergeOutcome::NotMergeable(msg.to_string()))
            }
        }
        _ => None,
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
    /// The files of a pull request, up to `cap` (GitHub: 3000).
    async fn list_pr_files(
        &self,
        repo: &str,
        number: i32,
        cap: usize,
    ) -> GitHostResult<ChangedFiles>;
    /// The files `head` changes since it left `base` (both commits), at most
    /// [`MAX_COMPARE_FILES`]; `truncated` when there may be more. `named_heads` is empty: the
    /// commits are the ones asked for.
    async fn compare_files(
        &self,
        repo: &str,
        base: &str,
        head: &str,
    ) -> GitHostResult<ChangedFiles>;
    /// Every file that differs between `head` and the commit it left `base` at, read from the
    /// trees, so none is cut off; `truncated` when there are too many directories to read. Only
    /// `path` and `status` are filled.
    async fn tree_changes(&self, repo: &str, base: &str, head: &str)
        -> GitHostResult<ChangedFiles>;
    /// A file at `sha`; `None` when it does not exist there or is larger than `max_bytes`.
    async fn get_file(
        &self,
        repo: &str,
        path: &str,
        sha: &str,
        max_bytes: usize,
    ) -> GitHostResult<Option<FileContent>>;
    /// Merges the pull request only if its head is still `head_sha`.
    async fn merge_pr(
        &self,
        repo: &str,
        number: i32,
        head_sha: &str,
        method: &str,
        title: &str,
        message: &str,
    ) -> GitHostResult<MergeOutcome>;
    async fn set_status(
        &self,
        repo: &str,
        sha: &str,
        context: &str,
        state: StatusState,
        description: &str,
        target_url: Option<&str>,
    ) -> GitHostResult<()>;
    /// The commit a branch stands at; `None` when there is no branch of exactly this name (or
    /// the token cannot see the repository).
    async fn branch_sha(&self, repo: &str, branch: &str) -> GitHostResult<Option<String>>;
    /// Branch names that start with `prefix`, and whether the host has more than these. With
    /// an empty prefix at most 3 pages of 100 are read.
    async fn list_branches(&self, repo: &str, prefix: &str) -> GitHostResult<(Vec<String>, bool)>;
    /// The commits of a pull request, oldest first, at most [`MAX_PR_COMMITS`], and whether it
    /// has more.
    async fn list_commits(&self, repo: &str, number: i32)
        -> GitHostResult<(Vec<HostCommit>, bool)>;
    /// Creates the branch `name` at `sha`.
    async fn create_branch(&self, repo: &str, name: &str, sha: &str) -> GitHostResult<()>;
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
    fn merge_refusals_are_read_by_code_and_text() {
        let h = |m: &str| GitHostError::Host(m.into());
        assert_eq!(
            merge_refusal(&h("409 Head branch was modified")),
            Some(MergeOutcome::HeadChanged)
        );
        assert_eq!(
            merge_refusal(&h("405 Merge commits are not allowed on this repository.")),
            Some(MergeOutcome::MethodNotAllowed)
        );
        assert!(matches!(
            merge_refusal(&h("405 Required status check \"x\" is expected.")),
            Some(MergeOutcome::BlockedByHost(_))
        ));
        assert!(matches!(
            merge_refusal(&h("405 Pull Request is not mergeable")),
            Some(MergeOutcome::NotMergeable(_))
        ));
        // A 422 is the host refusing on a rule, never a conflict; the message is kept.
        for m in [
            "422 Invalid sha format",
            "422 Commits must have verified signatures.",
            "405 Base branch policy prohibits the merge.",
            "405 Repository rule violations found",
        ] {
            assert!(
                matches!(merge_refusal(&h(m)), Some(MergeOutcome::BlockedByHost(_))),
                "{m}"
            );
        }
        assert_eq!(
            merge_refusal(&h("422 Invalid sha format")),
            Some(MergeOutcome::BlockedByHost("Invalid sha format".into()))
        );
        assert_eq!(merge_refusal(&GitHostError::Unreachable), None);
        assert_eq!(merge_refusal(&h("500 boom")), None);
    }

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
            base_repo_id: None,
            url: "u".into(),
            mergeable: None,
            merged_sha: None,
            merged_at: None,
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
