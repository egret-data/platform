//! "Create a branch" on an issue (slice A10, T7): the branch name, the reservation row, the
//! host call and what each of its answers means.
//!
//! No database transaction is open during a host call.

use std::sync::Arc;

use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use egret_dbt_api::{codes, DbtPlanningBranch, DbtPlanningProjectRef};
use egret_metastore::Db;
use unicode_normalization::char::is_combining_mark;
use unicode_normalization::UnicodeNormalization;
use uuid::Uuid;

use crate::githost::{GitHost, GitHostError};
use crate::planning::errors::{PlanError, StoreError};
use crate::planning::links;
use crate::planning::store;

/// The longest name made from a title.
const DEFAULT_MAX: usize = 60;
/// The longest name a person may give.
const NAME_MAX: usize = 200;
/// A reservation older than this whose branch is not on the host was left by a request that
/// died. Longer than the two host calls a live request can still be waiting for (60 s each).
const STALE_AFTER: &str = "5 minutes";

/// `<n>-<title>` in lower-case ASCII, at most 60 characters; `<n>` when nothing of the title
/// is left.
pub fn default_name(number: i32, title: &str) -> String {
    let mut name = number.to_string();
    let mut gap = true;
    for c in title.nfd().filter(|c| !is_combining_mark(*c)) {
        // `đ` has no decomposition.
        let c = match c {
            'đ' | 'Đ' => 'd',
            c => c.to_ascii_lowercase(),
        };
        if c.is_ascii_alphanumeric() {
            if gap {
                name.push('-');
            }
            name.push(c);
            gap = false;
        } else {
            gap = true;
        }
    }
    // ASCII only, so any byte is a character boundary.
    name.truncate(DEFAULT_MAX);
    name.trim_end_matches('-').to_string()
}

/// Characters that show nothing, or only reorder what is around them: two names could look
/// the same. Unicode's default-ignorable code points, the Braille blank and the interlinear
/// annotation marks.
fn is_invisible(c: char) -> bool {
    matches!(
        c,
        '\u{ad}'
            | '\u{34f}'
            | '\u{61c}'
            | '\u{115f}'..='\u{1160}'
            | '\u{17b4}'..='\u{17b5}'
            | '\u{180b}'..='\u{180f}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{2800}'
            | '\u{3164}'
            | '\u{fe00}'..='\u{fe0f}'
            | '\u{feff}'
            | '\u{ffa0}'
            | '\u{fff0}'..='\u{fffb}'
            | '\u{1bca0}'..='\u{1bca3}'
            | '\u{1d173}'..='\u{1d17a}'
            | '\u{e0000}'..='\u{e0fff}'
    )
}

/// Git's rules for a ref name, plus ours: the sentence that says what is wrong.
pub fn check_name(name: &str, default_branch: &str) -> Result<(), &'static str> {
    if name.is_empty() {
        return Err("enter a branch name");
    }
    if name.chars().count() > NAME_MAX {
        return Err("a branch name can have at most 200 characters");
    }
    if name
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || is_invisible(c))
    {
        return Err("a branch name cannot contain spaces, control or invisible characters");
    }
    if name.chars().any(|c| "~^:?*[\\".contains(c)) {
        return Err("a branch name cannot contain ~ ^ : ? * [ or a backslash");
    }
    if name.contains("..") || name.contains("@{") || name.contains("//") {
        return Err("a branch name cannot contain '..', '@{' or '//'");
    }
    if name.starts_with('-') || name.starts_with('/') {
        return Err("a branch name cannot start with '-' or '/'");
    }
    if name.ends_with('.') || name.ends_with('/') {
        return Err("a branch name cannot end with '.' or '/'");
    }
    if name
        .split('/')
        .any(|part| part.starts_with('.') || part.ends_with(".lock"))
    {
        return Err("no part of a branch name can start with '.' or end with '.lock'");
    }
    if name == "@" || name == "HEAD" {
        return Err("this name is reserved by Git");
    }
    if name == default_branch {
        return Err("this is the default branch; choose another name");
    }
    Ok(())
}

/// The command that switches a clone to the branch, the name quoted when a shell needs it.
pub fn git_command(name: &str) -> String {
    let plain = name
        .chars()
        .all(|c| c.is_alphanumeric() || "._/@+-".contains(c));
    if plain {
        format!("git fetch && git switch {name}")
    } else {
        format!("git fetch && git switch '{}'", name.replace('\'', r"'\''"))
    }
}

pub fn branch_of(project: DbtPlanningProjectRef, name: String) -> DbtPlanningBranch {
    DbtPlanningBranch {
        project,
        git_command: git_command(&name),
        name,
        // Studio's clone is not fetched on a switch and Studio takes no branch in its address,
        // so there is no address that opens this branch there.
        studio_href: None,
    }
}

/// The dbt projects of a workspace with a GitHub connection, by name.
pub async fn connected_projects(
    db: &Db,
    ws: Uuid,
) -> Result<Vec<DbtPlanningProjectRef>, StoreError> {
    let rows: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT p.id, p.name FROM dbt.git_hosts h \
         JOIN dbt.projects p ON p.id = h.project_id \
         WHERE p.workspace_id = $1 AND h.kind = 'github' \
         ORDER BY lower(p.name), p.id",
    )
    .bind(ws)
    .fetch_all(&db.pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, name)| DbtPlanningProjectRef { id, name })
        .collect())
}

/// The proof that the creation behind a reservation `b` was confirmed: the `branch_created`
/// entry written after it. An older entry belongs to an earlier branch of the same name, and a
/// row without one was left by a request that died, or is still waiting for the host.
pub(crate) const CONFIRMED: &str = "EXISTS (SELECT 1 FROM dbt.plan_timeline t \
     WHERE t.workspace_id = b.workspace_id AND t.issue_id = b.issue_id \
       AND t.event = 'branch_created' AND t.created_at >= b.created_at \
       AND t.data->>'project_id' = b.project_id::text AND t.data->>'name' = b.name)";

/// The branches made for an issue that no pull request has been opened from, once confirmed.
pub async fn of_issue(
    db: &Db,
    ws: Uuid,
    issue: Uuid,
) -> Result<Vec<DbtPlanningBranch>, StoreError> {
    let sql = format!(
        "SELECT p.id, p.name, b.name FROM dbt.plan_branches b \
         JOIN dbt.projects p ON p.id = b.project_id AND p.workspace_id = b.workspace_id \
         WHERE b.workspace_id = $1 AND b.issue_id = $2 AND {CONFIRMED} \
         ORDER BY b.created_at, b.name"
    );
    let rows: Vec<(Uuid, String, String)> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(ws)
        .bind(issue)
        .fetch_all(&db.pool)
        .await?;
    Ok(rows
        .into_iter()
        .map(|(id, project, name)| branch_of(DbtPlanningProjectRef { id, name: project }, name))
        .collect())
}

/// Everything one creation needs, checked by the caller.
pub struct NewBranch {
    pub ws: Uuid,
    pub user: Uuid,
    pub issue: Uuid,
    pub project: Uuid,
    pub default_branch: String,
    pub repo: String,
    pub name: String,
    pub host: Arc<dyn GitHost>,
}

fn refusal(status: StatusCode, code: &'static str, message: &'static str) -> StoreError {
    PlanError::Host {
        status,
        code,
        message,
    }
    .into()
}

fn status_word(message: &str) -> u16 {
    message
        .split_whitespace()
        .next()
        .and_then(|w| w.parse().ok())
        .unwrap_or(0)
}

fn is_rate_limit(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    status_word(message) == 429 || lower.contains("rate limit") || lower.contains("abuse detection")
}

/// The sentence for a host that refused; the host's own text is logged, never sent.
fn refused(error: &GitHostError) -> StoreError {
    let bad_gateway = StatusCode::BAD_GATEWAY;
    match error {
        GitHostError::Unauthorized | GitHostError::NotFound => refusal(
            StatusCode::UNPROCESSABLE_ENTITY,
            codes::GIT_HOST_UNAUTHORIZED,
            "GitHub says this project's token may not create branches; no branch was created",
        ),
        GitHostError::Blocked | GitHostError::Unreachable => refusal(
            bad_gateway,
            codes::GIT_HOST_UNREACHABLE,
            "GitHub cannot be reached; no branch was created",
        ),
        GitHostError::Host(m) => {
            tracing::warn!("git host call failed: {m}");
            let lower = m.to_ascii_lowercase();
            let message = if is_rate_limit(m) {
                "GitHub's rate limit is reached; no branch was created, try again later"
            } else if lower.contains("rule") || lower.contains("protect") {
                "a branch rule or protection on GitHub does not allow this name; no branch was \
                 created"
            } else {
                "GitHub refused the request; no branch was created (the name may clash with an \
                 existing branch)"
            };
            refusal(bad_gateway, codes::GIT_HOST_ERROR, message)
        }
    }
}

/// Whether the answer to a create leaves open that the branch was made.
fn outcome_unknown(error: &GitHostError) -> bool {
    match error {
        GitHostError::Unreachable => true,
        GitHostError::Host(m) => {
            let status = status_word(m);
            !is_rate_limit(m) && (!(400..500).contains(&status) || status == 408)
        }
        GitHostError::Unauthorized | GitHostError::NotFound | GitHostError::Blocked => false,
    }
}

/// Removes the reservation this request made, and no later one of the same name.
async fn release(db: &Db, new: &NewBranch, at: DateTime<Utc>) -> Result<(), StoreError> {
    sqlx::query(
        "DELETE FROM dbt.plan_branches \
         WHERE project_id = $1 AND name = $2 AND issue_id = $3 AND created_at = $4",
    )
    .bind(new.project)
    .bind(&new.name)
    .bind(new.issue)
    .bind(at)
    .execute(&db.pool)
    .await?;
    Ok(())
}

/// Writes the row for the name; a primary key conflict is `plan_branch_exists`. The host has
/// just said the name is free, so an old row of that name is a leftover and goes first.
async fn reserve(db: &Db, new: &NewBranch) -> Result<DateTime<Utc>, StoreError> {
    let mut tx = db.pool.begin().await?;
    if store::lock_issues(&mut tx, new.ws, &[new.issue])
        .await?
        .is_empty()
    {
        return Err(StoreError::NotFound);
    }
    sqlx::query(
        "DELETE FROM dbt.plan_branches \
         WHERE project_id = $1 AND name = $2 AND created_at < now() - $3::interval",
    )
    .bind(new.project)
    .bind(&new.name)
    .bind(STALE_AFTER)
    .execute(&mut *tx)
    .await?;
    let at: Option<DateTime<Utc>> = sqlx::query_scalar(
        "INSERT INTO dbt.plan_branches (project_id, workspace_id, name, issue_id, created_by) \
         VALUES ($1, $2, $3, $4, $5) ON CONFLICT (project_id, name) DO NOTHING \
         RETURNING created_at",
    )
    .bind(new.project)
    .bind(new.ws)
    .bind(&new.name)
    .bind(new.issue)
    .bind(new.user)
    .fetch_optional(&mut *tx)
    .await?;
    let at = at.ok_or(PlanError::BranchExists)?;
    tx.commit().await?;
    Ok(at)
}

/// Takes a listed branch off its issue: Egret's row only, the branch stays on the host.
/// `NotFound` when the issue lists no such branch.
pub async fn remove(
    db: &Db,
    ws: Uuid,
    user: Uuid,
    issue: Uuid,
    project: Uuid,
    name: &str,
) -> Result<(), StoreError> {
    // Postgres takes no NUL in text, and no branch has one.
    if name.contains('\0') {
        return Err(StoreError::NotFound);
    }
    let mut tx = db.pool.begin().await?;
    if store::lock_issues(&mut tx, ws, &[issue]).await?.is_empty() {
        return Err(StoreError::NotFound);
    }
    let sql = format!(
        "DELETE FROM dbt.plan_branches b WHERE b.workspace_id = $1 AND b.issue_id = $2 \
         AND b.project_id = $3 AND b.name = $4 AND {CONFIRMED}"
    );
    let gone = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(ws)
        .bind(issue)
        .bind(project)
        .bind(name)
        .execute(&mut *tx)
        .await?;
    if gone.rows_affected() == 0 {
        return Err(StoreError::NotFound);
    }
    store::event(
        &mut tx,
        ws,
        issue,
        Some(user),
        "branch_removed",
        serde_json::json!({"project_id": project, "name": name}),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Creates the branch on the host and records it. The caller runs this on its own task: a
/// client that goes away must not stop it between the host call and the record. `unknown` is
/// set when this fails and the branch may stand on the host all the same.
pub async fn create(db: &Db, new: NewBranch, unknown: &mut bool) -> Result<(), StoreError> {
    let host = &new.host;
    let sha = match host.branch_sha(&new.repo, &new.default_branch).await {
        Ok(Some(sha)) => sha,
        Ok(None) => {
            return Err(refusal(
                StatusCode::BAD_GATEWAY,
                codes::GIT_HOST_ERROR,
                "the project's default branch was not found on GitHub; no branch was created",
            ))
        }
        Err(e) => return Err(refused(&e)),
    };
    match host.branch_sha(&new.repo, &new.name).await {
        Ok(None) => {}
        Ok(Some(_)) => return Err(PlanError::BranchExists.into()),
        Err(e) => return Err(refused(&e)),
    }
    let at = reserve(db, &new).await?;
    if let Err(e) = host.create_branch(&new.repo, &new.name, &sha).await {
        if !outcome_unknown(&e) {
            release(db, &new, at).await?;
            return Err(match &e {
                GitHostError::Host(m) if status_word(m) == 422 && m.contains("already exists") => {
                    PlanError::BranchExists.into()
                }
                _ => refused(&e),
            });
        }
        let stands = matches!(
            host.branch_sha(&new.repo, &new.name).await,
            Ok(Some(ref at_sha)) if *at_sha == sha
        );
        if !stands {
            *unknown = true;
            release(db, &new, at).await?;
            return Err(refusal(
                StatusCode::SERVICE_UNAVAILABLE,
                codes::GIT_HOST_UNREACHABLE,
                "GitHub did not say whether the branch was created. Look at GitHub before trying \
                 again.",
            ));
        }
    }
    *unknown = true;
    let mut tx = db.pool.begin().await?;
    // A pull request of this branch may have been stored while the record was still
    // unconfirmed. Its rows are locked before the issue, in the order `apply_pr` takes them.
    let waiting = links::stored_pull_request(&mut tx, new.ws, new.project, &new.name, at).await?;
    if let Some(issue) = store::lock_issues(&mut tx, new.ws, &[new.issue])
        .await?
        .first()
    {
        let number = issue.number;
        store::event(
            &mut tx,
            new.ws,
            new.issue,
            Some(new.user),
            "branch_created",
            serde_json::json!({"project_id": new.project, "name": new.name}),
        )
        .await?;
        if let Some((cr, pr, open)) = waiting {
            links::link_confirmed_branch(&mut tx, &new, number, cr, pr, open).await?;
        }
    }
    tx.commit().await?;
    *unknown = false;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_made_from_titles() {
        for (n, title, want) in [
            (7, "Số đơn hàng đã giao", "7-so-don-hang-da-giao"),
            (7, "Đơn ĐẶT hàng", "7-don-dat-hang"),
            (7, "  Fix: the `orders` model!! ", "7-fix-the-orders-model"),
            (7, "🚀🔥", "7"),
            (7, "", "7"),
            (7, "中文", "7"),
            (7, "a..b.lock", "7-a-b-lock"),
        ] {
            assert_eq!(default_name(n, title), want, "{title:?}");
        }
        // "12-" and 56 letters is 59; the dash after them is character 60 and goes.
        let title = format!("{} tail", "a".repeat(56));
        assert_eq!(default_name(12, &title), format!("12-{}", "a".repeat(56)));
        let long = default_name(12, &"b".repeat(100));
        assert_eq!(long, format!("12-{}", "b".repeat(57)));
    }

    #[test]
    fn names_a_person_gives() {
        for ok in [
            "a",
            "7-fix",
            "feat/x",
            "Fix_1.2",
            "sửa-lỗi",
            // Look-alike letters are allowed.
            "m\u{430}in",
            "a@b",
            "it's",
            "x.locked",
            &"a".repeat(200),
            &"ữ".repeat(200),
        ] {
            assert_eq!(check_name(ok, "main"), Ok(()), "{ok:?}");
        }
        for bad in [
            "",
            "main",
            "@",
            "HEAD",
            "a..b",
            "a~b",
            "a^b",
            "a:b",
            "a?b",
            "a*b",
            "a[b",
            "a]b[",
            "a\\b",
            "a b",
            "a\tb",
            "a\nb",
            "a\u{7f}b",
            "a\u{0}b",
            "a\u{a0}b",
            "a\u{85}b",
            "a\u{202e}b",
            "a\u{2066}b",
            "a\u{200f}b",
            "a\u{61c}b",
            "a\u{200b}b",
            "a\u{200c}b",
            "a\u{200d}b",
            "a\u{2060}b",
            "a\u{feff}b",
            "a\u{ad}b",
            "a\u{34f}b",
            "a\u{115f}b",
            "a\u{3164}b",
            "a\u{ffa0}b",
            "a\u{2800}b",
            "a\u{180e}b",
            "a\u{fe0f}b",
            "a\u{e0041}b",
            "-a",
            "/a",
            "a/",
            "a.",
            "a.lock",
            "a.lock/b",
            ".a",
            "a/.b",
            "a@{1}",
            "a//b",
            &"a".repeat(201),
        ] {
            assert!(check_name(bad, "main").is_err(), "{bad:?}");
        }
        assert!(check_name("trunk", "trunk").is_err());
        assert!(check_name("main", "trunk").is_ok());
    }

    #[test]
    fn the_git_command_quotes_what_a_shell_would_read() {
        assert_eq!(
            git_command("7-fix/a_b.c"),
            "git fetch && git switch 7-fix/a_b.c"
        );
        assert_eq!(git_command("a$(x)"), "git fetch && git switch 'a$(x)'");
        assert_eq!(git_command("a;rm"), "git fetch && git switch 'a;rm'");
        assert_eq!(git_command("it's"), r"git fetch && git switch 'it'\''s'");
    }
}
