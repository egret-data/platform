//! GitHub (and GitHub Enterprise) through the egress guard.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use egret_egress::{EgressError, EgressOptions, RequestSpec, Resolver, SsrfPolicy};
use reqwest::header::{HeaderMap, HeaderValue, ACCEPT, AUTHORIZATION, CONTENT_TYPE, USER_AGENT};
use reqwest::{Method, StatusCode};
use serde_json::{json, Value};

use super::{
    merge_refusal, ChangedFile, ChangedFiles, FileContent, GitHost, GitHostError, GitHostResult,
    HostCommit, HostReview, HostReviewState, MergeOutcome, NewPr, PrInfo, PrPatch, PrState,
    StatusState, TokenInfo, MAX_COMPARE_FILES, MAX_PR_COMMITS,
};

const DEFAULT_API: &str = "https://api.github.com";
const PAGE: usize = 100;
/// Pages of reviews read for one pull request (1000 reviews).
const REVIEW_PAGES: usize = 10;
const FILE_PAGES: usize = 30;

pub struct GitHubHost {
    api: String,
    token: String,
    policy: SsrfPolicy,
    resolver: Arc<dyn Resolver>,
}

impl GitHubHost {
    /// `api_base_url` is the REST root (`https://ghe.example/api/v3`); `None` is github.com.
    pub fn new(
        api_base_url: Option<&str>,
        token: &str,
        policy: SsrfPolicy,
        resolver: Arc<dyn Resolver>,
    ) -> Self {
        Self {
            api: api_base_url
                .unwrap_or(DEFAULT_API)
                .trim_end_matches('/')
                .into(),
            token: token.to_string(),
            policy,
            resolver,
        }
    }

    /// One call. The token never leaves this function: every error is built from a status or a
    /// fixed phrase, and the host's own message is scrubbed of the token before it is kept.
    async fn call(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> GitHostResult<(StatusCode, HeaderMap, Value)> {
        self.call_url(method, format!("{}{}", self.api, path), body)
            .await
    }

    async fn call_url(
        &self,
        method: Method,
        url: String,
        body: Option<Value>,
    ) -> GitHostResult<(StatusCode, HeaderMap, Value)> {
        let mut spec = RequestSpec::new(method, url);
        let auth = HeaderValue::from_str(&format!("Bearer {}", self.token))
            .map_err(|_| GitHostError::Unauthorized)?;
        let mut auth = auth;
        auth.set_sensitive(true);
        spec.headers.insert(AUTHORIZATION, auth);
        spec.headers.insert(
            ACCEPT,
            HeaderValue::from_static("application/vnd.github+json"),
        );
        spec.headers
            .insert(USER_AGENT, HeaderValue::from_static("egret-platform"));
        if let Some(b) = body {
            spec.headers
                .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
            spec.body = Some(serde_json::to_vec(&b).unwrap_or_default().into());
        }
        let options = EgressOptions {
            max_redirects: 3,
            // A write redirected into a GET would read a success it never made.
            keep_method: true,
            ..EgressOptions::default()
        };
        let resp = egret_egress::send(&self.policy, self.resolver.as_ref(), &options, spec)
            .await
            .map_err(|e| match e {
                EgressError::Destination { .. } => GitHostError::Blocked,
                _ => GitHostError::Unreachable,
            })?;
        let status = resp.status();
        let headers = resp.headers().clone();
        let bytes = resp.bytes().await.map_err(|_| GitHostError::Unreachable)?;
        let value: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        // GitHub's secondary rate limit may name itself only in the message.
        let said = value.get("message").and_then(Value::as_str).unwrap_or("");
        let limited = headers
            .get("x-ratelimit-remaining")
            .and_then(|v| v.to_str().ok())
            == Some("0")
            || headers.contains_key("retry-after")
            || said.contains("secondary rate limit")
            || said.contains("abuse detection");
        match status.as_u16() {
            200..=299 => Ok((status, headers, value)),
            401 => Err(GitHostError::Unauthorized),
            403 if !limited => Err(GitHostError::Unauthorized),
            404 => Err(GitHostError::NotFound),
            code => {
                let mut msg = said.to_string();
                // A validation failure says why in `errors`, not in `message`.
                for reason in value
                    .get("errors")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|e| e.get("message").and_then(Value::as_str))
                {
                    msg = format!("{msg}: {reason}");
                }
                if code == 403 && !msg.contains("rate limit") {
                    msg = format!("rate limit: {msg}");
                }
                let msg = msg.replace(&self.token, "[redacted]");
                let msg: String = msg.chars().take(200).collect();
                Err(GitHostError::Host(
                    format!("{code} {msg}").trim().to_string(),
                ))
            }
        }
    }
}

fn encode(x: &str) -> String {
    url::form_urlencoded::byte_serialize(x.as_bytes()).collect()
}

/// Each segment percent-encoded, the slashes between them kept.
fn encode_path(path: &str) -> String {
    path.split('/').map(encode).collect::<Vec<_>>().join("/")
}

fn s(v: &Value, k: &str) -> Option<String> {
    v.get(k).and_then(Value::as_str).map(str::to_string)
}

fn parse_pr(v: &Value) -> Option<PrInfo> {
    let head = v.get("head")?;
    let base = v.get("base")?;
    Some(PrInfo {
        number: i32::try_from(v.get("number")?.as_i64()?).ok()?,
        title: s(v, "title").unwrap_or_default(),
        body: s(v, "body"),
        state: if v.get("state").and_then(Value::as_str) == Some("open") {
            PrState::Open
        } else {
            PrState::Closed
        },
        merged: v.get("merged").and_then(Value::as_bool).unwrap_or(false)
            || v.get("merged_at").is_some_and(|m| !m.is_null()),
        draft: v.get("draft").and_then(Value::as_bool).unwrap_or(false),
        head_branch: s(head, "ref")?,
        head_sha: s(head, "sha")?,
        head_repo: head.get("repo").and_then(|r| s(r, "full_name")),
        base_branch: s(base, "ref")?,
        base_sha: s(base, "sha"),
        base_repo: base.get("repo").and_then(|r| s(r, "full_name"))?,
        base_repo_id: base.pointer("/repo/id").and_then(Value::as_i64),
        url: s(v, "html_url").unwrap_or_default(),
        mergeable: v.get("mergeable").and_then(Value::as_bool),
        merged_sha: s(v, "merge_commit_sha")
            .filter(|_| v.get("merged").and_then(Value::as_bool).unwrap_or(false)),
        merged_at: s(v, "merged_at").and_then(|t| t.parse().ok()),
        author_login: v
            .get("user")
            .and_then(|u| s(u, "login"))
            .unwrap_or_default(),
        node_id: s(v, "node_id"),
    })
}

fn parse_review(v: &Value) -> Option<HostReview> {
    let id = v.get("id")?.as_i64()?.to_string();
    let state = match v
        .get("state")
        .and_then(Value::as_str)?
        .to_ascii_uppercase()
        .as_str()
    {
        "APPROVED" => HostReviewState::Approved,
        "CHANGES_REQUESTED" => HostReviewState::ChangesRequested,
        "COMMENTED" => HostReviewState::Commented,
        "DISMISSED" => HostReviewState::Dismissed,
        _ => HostReviewState::Pending,
    };
    Some(HostReview {
        id,
        // A review by a deleted account has no user.
        login: v.get("user").and_then(|u| s(u, "login"))?,
        state,
        commit_id: s(v, "commit_id").unwrap_or_default(),
        submitted_at: s(v, "submitted_at")
            .and_then(|t| chrono::DateTime::parse_from_rfc3339(&t).ok())
            .map(|t| t.with_timezone(&chrono::Utc)),
        body: s(v, "body").filter(|b| !b.is_empty()),
    })
}

fn pr_or_err(v: &Value) -> GitHostResult<PrInfo> {
    parse_pr(v).ok_or_else(|| GitHostError::Host("unexpected pull request shape".into()))
}

fn host_commit(v: &Value) -> Option<HostCommit> {
    let commit = v.get("commit")?;
    let date = commit.get("committer").and_then(|c| s(c, "date"))?;
    let message = s(commit, "message").unwrap_or_default();
    Some(HostCommit {
        sha: s(v, "sha")?,
        message_first_line: message.lines().next().unwrap_or_default().to_string(),
        author_name: commit
            .get("author")
            .and_then(|a| s(a, "name"))
            .unwrap_or_default(),
        author_login: v.get("author").and_then(|a| s(a, "login")),
        committed_at: chrono::DateTime::parse_from_rfc3339(&date)
            .ok()?
            .with_timezone(&chrono::Utc),
    })
}

/// One entry of a file list: of a pull request or of a comparison.
fn parse_file(f: &Value) -> Option<ChangedFile> {
    let path = s(f, "filename")?;
    let num = |k: &str| {
        f.get(k)
            .and_then(Value::as_i64)
            .and_then(|x| i32::try_from(x).ok())
            .unwrap_or(0)
    };
    let status = match s(f, "status").as_deref() {
        Some("added") => "added",
        Some("removed") => "removed",
        Some("renamed") => "renamed",
        _ => "modified",
    };
    Some(ChangedFile {
        path,
        status: status.into(),
        previous_path: s(f, "previous_filename"),
        additions: num("additions"),
        deletions: num("deletions"),
        patch: s(f, "patch"),
        blob_url: s(f, "blob_url"),
    })
}

/// Most trees read to compare two commits.
const MAX_TREE_READS: usize = 400;

/// One entry of a directory's tree.
#[derive(PartialEq, Eq)]
struct TreeEntry {
    dir: bool,
    mode: String,
    sha: String,
}

impl GitHubHost {
    /// The entries of one directory; `sha` is a tree's, or a commit's for its root. `None`
    /// when the host cuts the answer.
    async fn tree(
        &self,
        repo: &str,
        sha: &str,
    ) -> GitHostResult<Option<BTreeMap<String, TreeEntry>>> {
        let (_, _, v) = self
            .call(
                Method::GET,
                &format!("/repos/{repo}/git/trees/{}", encode(sha)),
                None,
            )
            .await?;
        if v.get("truncated").and_then(Value::as_bool) == Some(true) {
            return Ok(None);
        }
        let Some(items) = v.get("tree").and_then(Value::as_array) else {
            return Err(GitHostError::Host("tree without entries".into()));
        };
        Ok(Some(
            items
                .iter()
                .filter_map(|e| {
                    let entry = TreeEntry {
                        dir: s(e, "type").as_deref() == Some("tree"),
                        mode: s(e, "mode").unwrap_or_default(),
                        sha: s(e, "sha")?,
                    };
                    Some((s(e, "path")?, entry))
                })
                .collect(),
        ))
    }
}

/// The commit an entry of a pull request's file list was read at.
fn named_head(f: &Value, status: &str) -> Option<String> {
    if status == "removed" {
        return None;
    }
    let url = s(f, "contents_url")?;
    let (_, sha) = url.rsplit_once("?ref=")?;
    Some(sha.to_string())
}

#[async_trait::async_trait]
impl GitHost for GitHubHost {
    async fn check(&self, repo: &str) -> GitHostResult<TokenInfo> {
        let (_, headers, body) = self
            .call(Method::GET, &format!("/repos/{repo}"), None)
            .await?;
        let scopes = headers
            .get("x-oauth-scopes")
            .and_then(|v| v.to_str().ok())
            .map(|v| {
                v.split(',')
                    .map(|x| x.trim().to_string())
                    .filter(|x| !x.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        Ok(TokenInfo {
            scopes,
            repository_id: body.get("id").and_then(Value::as_i64),
            full_name: body
                .get("full_name")
                .and_then(Value::as_str)
                .map(str::to_string),
        })
    }

    async fn create_pr(&self, repo: &str, new: &NewPr) -> GitHostResult<PrInfo> {
        let (_, _, v) = self
            .call(
                Method::POST,
                &format!("/repos/{repo}/pulls"),
                Some(json!({
                    "title": new.title, "head": new.head, "base": new.base,
                    "body": new.body, "draft": new.draft,
                })),
            )
            .await?;
        pr_or_err(&v)
    }

    async fn get_pr(&self, repo: &str, number: i32) -> GitHostResult<PrInfo> {
        let (_, _, v) = self
            .call(Method::GET, &format!("/repos/{repo}/pulls/{number}"), None)
            .await?;
        pr_or_err(&v)
    }

    async fn update_pr(&self, repo: &str, number: i32, patch: &PrPatch) -> GitHostResult<PrInfo> {
        let mut body = serde_json::Map::new();
        if let Some(t) = &patch.title {
            body.insert("title".into(), json!(t));
        }
        if let Some(b) = &patch.body {
            body.insert("body".into(), json!(b));
        }
        if let Some(st) = patch.state {
            let st = if st == PrState::Open {
                "open"
            } else {
                "closed"
            };
            body.insert("state".into(), json!(st));
        }
        let (_, _, v) = self
            .call(
                Method::PATCH,
                &format!("/repos/{repo}/pulls/{number}"),
                Some(Value::Object(body)),
            )
            .await?;
        pr_or_err(&v)
    }

    async fn set_draft(&self, node_id: &str, draft: bool) -> GitHostResult<()> {
        let field = if draft {
            "convertPullRequestToDraft"
        } else {
            "markPullRequestReadyForReview"
        };
        let query = format!(
            "mutation($id: ID!) {{ {field}(input: {{pullRequestId: $id}}) {{ pullRequest {{ id }} }} }}"
        );
        // GitHub Enterprise serves GraphQL beside the REST root (`/api/v3` -> `/api/graphql`).
        let path = if let Some(root) = self.api.strip_suffix("/api/v3") {
            format!("{root}/api/graphql")
        } else {
            format!("{}/graphql", self.api)
        };
        let (_, _, v) = self
            .call_url(
                Method::POST,
                path,
                Some(json!({"query": query, "variables": {"id": node_id}})),
            )
            .await?;
        if v.get("errors").is_some_and(|e| !e.is_null()) {
            return Err(GitHostError::Host(
                "graphql refused the draft change".into(),
            ));
        }
        Ok(())
    }

    async fn list_open_prs(&self, repo: &str, cap: usize) -> GitHostResult<Vec<PrInfo>> {
        let mut out = Vec::new();
        let mut page = 1;
        while out.len() < cap {
            let (_, _, v) = self
                .call(
                    Method::GET,
                    &format!("/repos/{repo}/pulls?state=open&per_page={PAGE}&page={page}"),
                    None,
                )
                .await?;
            let items = v.as_array().cloned().unwrap_or_default();
            let n = items.len();
            out.extend(items.iter().filter_map(parse_pr));
            if n < PAGE {
                break;
            }
            page += 1;
        }
        out.truncate(cap);
        Ok(out)
    }

    async fn list_reviews(&self, repo: &str, number: i32) -> GitHostResult<Vec<HostReview>> {
        let mut out = Vec::new();
        for page in 1..=REVIEW_PAGES {
            let (_, _, v) = self
                .call(
                    Method::GET,
                    &format!("/repos/{repo}/pulls/{number}/reviews?per_page={PAGE}&page={page}"),
                    None,
                )
                .await?;
            let items = v.as_array().cloned().unwrap_or_default();
            let n = items.len();
            out.extend(items.iter().filter_map(parse_review));
            if n < PAGE {
                break;
            }
        }
        Ok(out)
    }

    async fn list_pr_files(
        &self,
        repo: &str,
        number: i32,
        cap: usize,
    ) -> GitHostResult<ChangedFiles> {
        let mut files = Vec::new();
        let mut named_heads: Vec<String> = Vec::new();
        let mut truncated = false;
        for page in 1..=FILE_PAGES {
            let (_, _, v) = self
                .call(
                    Method::GET,
                    &format!("/repos/{repo}/pulls/{number}/files?per_page={PAGE}&page={page}"),
                    None,
                )
                .await?;
            let items = v.as_array().cloned().unwrap_or_default();
            let n = items.len();
            for f in &items {
                let Some(file) = parse_file(f) else {
                    continue;
                };
                if files.len() >= cap {
                    truncated = true;
                    break;
                }
                if let Some(sha) = named_head(f, &file.status) {
                    if !named_heads.contains(&sha) {
                        named_heads.push(sha);
                    }
                }
                files.push(file);
            }
            if truncated {
                break;
            }
            if n < PAGE {
                break;
            }
            if page == FILE_PAGES {
                truncated = true;
            }
        }
        Ok(ChangedFiles {
            files,
            truncated,
            named_heads,
        })
    }

    async fn compare_files(
        &self,
        repo: &str,
        base: &str,
        head: &str,
    ) -> GitHostResult<ChangedFiles> {
        // `per_page` pages the commits; the files all come with the first page.
        let (_, _, v) = self
            .call(
                Method::GET,
                &format!(
                    "/repos/{repo}/compare/{}...{}?per_page=1",
                    encode(base),
                    encode(head)
                ),
                None,
            )
            .await?;
        let Some(items) = v.get("files").and_then(Value::as_array) else {
            return Err(GitHostError::Host("comparison without files".into()));
        };
        Ok(ChangedFiles {
            files: items.iter().filter_map(parse_file).collect(),
            truncated: items.len() >= MAX_COMPARE_FILES,
            named_heads: Vec::new(),
        })
    }

    async fn tree_changes(
        &self,
        repo: &str,
        base: &str,
        head: &str,
    ) -> GitHostResult<ChangedFiles> {
        let (_, _, v) = self
            .call(
                Method::GET,
                &format!(
                    "/repos/{repo}/compare/{}...{}?per_page=1",
                    encode(base),
                    encode(head)
                ),
                None,
            )
            .await?;
        let fork = v
            .pointer("/merge_base_commit/sha")
            .and_then(Value::as_str)
            .ok_or_else(|| GitHostError::Host("comparison without a merge base".into()))?;

        let mut files = Vec::new();
        let mut reads = 0;
        // (path of the directory, its tree before, its tree after)
        let mut dirs = vec![(
            String::new(),
            Some(fork.to_string()),
            Some(head.to_string()),
        )];
        while let Some((prefix, old, new)) = dirs.pop() {
            let mut sides = [BTreeMap::new(), BTreeMap::new()];
            for (side, sha) in sides.iter_mut().zip([old, new]) {
                let Some(sha) = sha else { continue };
                reads += 1;
                let tree = match reads <= MAX_TREE_READS {
                    true => self.tree(repo, &sha).await?,
                    false => None,
                };
                let Some(tree) = tree else {
                    return Ok(ChangedFiles {
                        files,
                        truncated: true,
                        named_heads: Vec::new(),
                    });
                };
                *side = tree;
            }
            let [old, new] = sides;
            let names: BTreeSet<&String> = old.keys().chain(new.keys()).collect();
            for name in names {
                let (a, b) = (old.get(name), new.get(name));
                if a == b {
                    continue;
                }
                let path = format!("{prefix}{name}");
                let dir = |e: Option<&TreeEntry>| e.filter(|e| e.dir).map(|e| e.sha.clone());
                if dir(a).is_some() || dir(b).is_some() {
                    dirs.push((format!("{path}/"), dir(a), dir(b)));
                }
                let status = match (a.filter(|e| !e.dir), b.filter(|e| !e.dir)) {
                    (Some(_), Some(_)) => "modified",
                    (Some(_), None) => "removed",
                    (None, Some(_)) => "added",
                    (None, None) => continue,
                };
                files.push(ChangedFile {
                    path,
                    status: status.into(),
                    previous_path: None,
                    additions: 0,
                    deletions: 0,
                    patch: None,
                    blob_url: None,
                });
            }
        }
        Ok(ChangedFiles {
            files,
            truncated: false,
            named_heads: Vec::new(),
        })
    }

    async fn get_file(
        &self,
        repo: &str,
        path: &str,
        sha: &str,
        max_bytes: usize,
    ) -> GitHostResult<Option<FileContent>> {
        let r = self
            .call(
                Method::GET,
                &format!(
                    "/repos/{repo}/contents/{}?ref={}",
                    encode_path(path),
                    encode(sha)
                ),
                None,
            )
            .await;
        let v = match r {
            Ok((_, _, v)) => v,
            Err(GitHostError::NotFound) => return Ok(None),
            Err(e) => return Err(e),
        };
        if v.get("type").and_then(Value::as_str) != Some("file") {
            return Ok(None);
        }
        if v.get("size").and_then(Value::as_u64).unwrap_or(0) > max_bytes as u64 {
            return Ok(None);
        }
        let raw: String = s(&v, "content")
            .unwrap_or_default()
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        use base64::Engine;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(raw)
            .map_err(|_| GitHostError::Host("bad file encoding".into()))?;
        Ok(String::from_utf8(bytes)
            .ok()
            .map(|text| FileContent { text }))
    }

    async fn merge_pr(
        &self,
        repo: &str,
        number: i32,
        head_sha: &str,
        method: &str,
        title: &str,
        message: &str,
    ) -> GitHostResult<MergeOutcome> {
        let r = self
            .call(
                Method::PUT,
                &format!("/repos/{repo}/pulls/{number}/merge"),
                Some(json!({
                    "sha": head_sha, "merge_method": method,
                    "commit_title": title, "commit_message": message,
                })),
            )
            .await;
        match r {
            Ok((_, _, v)) => match (s(&v, "sha"), v.get("merged").and_then(Value::as_bool)) {
                (Some(sha), Some(true)) => Ok(MergeOutcome::Merged { sha }),
                _ => Err(GitHostError::Host("merge answer not understood".into())),
            },
            Err(e) => merge_refusal(&e).ok_or(e),
        }
    }

    async fn branch_sha(&self, repo: &str, branch: &str) -> GitHostResult<Option<String>> {
        // `git/ref/` (singular) answers for exactly this name, never for names that start with it.
        let path = format!("/repos/{repo}/git/ref/heads/{}", encode_path(branch));
        match self.call(Method::GET, &path, None).await {
            Ok((_, _, v)) => v
                .get("object")
                .and_then(|o| s(o, "sha"))
                .map(Some)
                .ok_or_else(|| GitHostError::Host("unexpected ref shape".into())),
            Err(GitHostError::NotFound) => Ok(None),
            Err(e) => Err(e),
        }
    }

    async fn list_branches(&self, repo: &str, prefix: &str) -> GitHostResult<(Vec<String>, bool)> {
        let shape = || GitHostError::Host("unexpected branch list shape".into());
        // GitHub's branch list has no search: a prefix is asked of `matching-refs`, which
        // answers every ref that starts with it.
        if !prefix.is_empty() {
            let path = format!(
                "/repos/{repo}/git/matching-refs/heads/{}",
                encode_path(prefix)
            );
            let (_, _, v) = self.call(Method::GET, &path, None).await?;
            let names = v
                .as_array()
                .ok_or_else(shape)?
                .iter()
                .filter_map(|r| s(r, "ref"))
                .filter_map(|r| r.strip_prefix("refs/heads/").map(str::to_string))
                .collect();
            return Ok((names, false));
        }
        let mut names = Vec::new();
        for page in 1..=3 {
            let path = format!("/repos/{repo}/branches?per_page=100&page={page}");
            let (_, _, v) = self.call(Method::GET, &path, None).await?;
            let list = v.as_array().ok_or_else(shape)?;
            names.extend(list.iter().filter_map(|b| s(b, "name")));
            if list.len() < 100 {
                return Ok((names, false));
            }
        }
        Ok((names, true))
    }

    async fn list_commits(
        &self,
        repo: &str,
        number: i32,
    ) -> GitHostResult<(Vec<HostCommit>, bool)> {
        let shape = || GitHostError::Host("unexpected commit list shape".into());
        let mut commits = Vec::new();
        for page in 1..=3 {
            let path = format!("/repos/{repo}/pulls/{number}/commits?per_page=100&page={page}");
            let (_, _, v) = self.call(Method::GET, &path, None).await?;
            let list = v.as_array().ok_or_else(shape)?;
            for c in list {
                commits.push(host_commit(c).ok_or_else(shape)?);
            }
            if list.len() < 100 {
                break;
            }
        }
        // GitHub stops at 250 without saying so: the pull request itself has the count.
        let more = if commits.len() >= MAX_PR_COMMITS {
            let path = format!("/repos/{repo}/pulls/{number}");
            let (_, _, v) = self.call(Method::GET, &path, None).await?;
            v.get("commits").and_then(Value::as_u64).ok_or_else(shape)? > MAX_PR_COMMITS as u64
        } else {
            false
        };
        commits.truncate(MAX_PR_COMMITS);
        Ok((commits, more))
    }

    async fn create_branch(&self, repo: &str, name: &str, sha: &str) -> GitHostResult<()> {
        let wanted = format!("refs/heads/{name}");
        let (status, _, v) = self
            .call(
                Method::POST,
                &format!("/repos/{repo}/git/refs"),
                Some(json!({"ref": wanted, "sha": sha})),
            )
            .await?;
        let made = s(&v, "ref").as_deref() == Some(wanted.as_str())
            && v.get("object").and_then(|o| s(o, "sha")).as_deref() == Some(sha);
        if status != StatusCode::CREATED || !made {
            // The status goes first: a caller reads it to tell an unknown outcome.
            return Err(GitHostError::Host(format!(
                "{} the answer does not say the branch was created",
                status.as_u16()
            )));
        }
        Ok(())
    }

    async fn set_status(
        &self,
        repo: &str,
        sha: &str,
        context: &str,
        state: StatusState,
        description: &str,
        target_url: Option<&str>,
    ) -> GitHostResult<()> {
        let desc: String = description.chars().take(140).collect();
        self.call(
            Method::POST,
            &format!("/repos/{repo}/statuses/{sha}"),
            Some(json!({
                "state": state.as_str(), "context": context,
                "description": desc, "target_url": target_url,
            })),
        )
        .await?;
        Ok(())
    }
}
