//! Which pull request reverts another (A10 T5.4). GitHub's "Revert" button writes
//! `Reverts owner/repo#N` into the description of the new pull request (seen for example in
//! <https://github.com/bkrrajmali/ecommerce-gitops/pull/22>); people write `Reverts #N` by hand.

use crate::planning::text::revert_lines;
use egret_metastore::Db;
use sqlx::PgConnection;
use uuid::Uuid;

const MAX_REVERTS: usize = 10;

/// The pull request numbers of this repository that the description says it reverts: the first
/// ten, each once. Only a line that starts with the word counts, so "never reverts" and
/// "Partially reverts" do not, and neither does quoted, struck or linked text. `repo` is
/// `owner/name`; another repository's name is ignored.
pub fn reverts_in_text(body: &str, repo: &str) -> Vec<i32> {
    let mut found: Vec<i32> = Vec::new();
    for line in revert_lines(body).lines() {
        if found.len() == MAX_REVERTS {
            break;
        }
        if let Some(number) = number_after_word(line.trim_start(), repo) {
            if !found.contains(&number) {
                found.push(number);
            }
        }
    }
    found
}

/// `N` when `text` starts with `Reverts #N` or `Reverts <repo>#N`.
fn number_after_word<'a>(text: &'a str, repo: &str) -> Option<i32> {
    let spaced = strip_ignoring_case(text, "reverts")?;
    let mut rest: &'a str = spaced.trim_start_matches([' ', '\t']);
    if rest.len() == spaced.len() {
        return None;
    }
    if !rest.starts_with('#') {
        rest = strip_ignoring_case(rest, repo)?;
    }
    let rest = rest.strip_prefix('#')?;
    let end = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    let (digits, after) = rest.split_at(end);
    if digits.len() > 9 || after.starts_with(char::is_alphanumeric) {
        return None;
    }
    digits.parse().ok().filter(|n| *n > 0)
}

fn strip_ignoring_case<'a>(text: &'a str, start: &str) -> Option<&'a str> {
    let head = text.get(..start.len())?;
    head.eq_ignore_ascii_case(start)
        .then(|| &text[start.len()..])
}

/// What `apply_pr` knows about the pull request it has just written.
pub(crate) struct RevertSeen<'a> {
    pub project: Uuid,
    pub cr: Uuid,
    pub number: i32,
    /// `owner/name` of the base repository.
    pub repo: &'a str,
    pub was_merged: bool,
    pub merged: bool,
    pub is_new: bool,
    pub base_is_default: bool,
    pub body: Option<&'a str>,
    /// The description or the base branch differ from the stored row.
    pub changed: bool,
}

/// Rewrites what this pull request reverts. Read on the first sight, on every change up to the
/// merge and at the merge; frozen afterwards. A revert pull request that is merged into another
/// branch and reaches the default branch later is not linked. On the first sight, later pull
/// requests that were stored before this one and say they revert it are linked too.
pub(crate) async fn on_pull_request(
    tx: &mut PgConnection,
    seen: &RevertSeen<'_>,
) -> Result<(), sqlx::Error> {
    if !(seen.is_new || (!seen.was_merged && (seen.changed || seen.merged))) {
        return Ok(());
    }
    if seen.is_new {
        link_waiting(tx, seen).await?;
    } else {
        sqlx::query("DELETE FROM dbt.change_request_reverts WHERE change_request_id = $1")
            .bind(seen.cr)
            .execute(&mut *tx)
            .await?;
    }
    let numbers = match seen.body {
        Some(body) if seen.base_is_default => reverts_in_text(body, seen.repo),
        _ => Vec::new(),
    };
    if numbers.is_empty() {
        return Ok(());
    }
    link(tx, seen.project, seen.cr, seen.number, &numbers).await
}

/// Links the reverts that were stored before the pull request they name: its webhooks were lost
/// or late. Their descriptions are read again, as their links were not kept.
// Two deliveries that store the two for the first time at the very same moment miss each other.
async fn link_waiting(tx: &mut PgConnection, seen: &RevertSeen<'_>) -> Result<(), sqlx::Error> {
    let later: Vec<(Uuid, i32, String)> = sqlx::query_as(
        "SELECT c.id, c.number, c.description FROM dbt.change_requests c \
         JOIN dbt.projects p ON p.id = c.project_id \
         WHERE c.project_id = $1 AND c.number > $2 AND c.base_branch = p.default_branch \
           AND c.description ILIKE '%reverts%'",
    )
    .bind(seen.project)
    .bind(seen.number)
    .fetch_all(&mut *tx)
    .await?;
    for (cr, number, description) in later {
        if reverts_in_text(&description, seen.repo).contains(&seen.number) {
            link(&mut *tx, seen.project, cr, number, &[seen.number]).await?;
        }
    }
    Ok(())
}

/// A pull request can only revert one opened before it, in its own dbt project.
async fn link(
    tx: &mut PgConnection,
    project: Uuid,
    cr: Uuid,
    number: i32,
    numbers: &[i32],
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO dbt.change_request_reverts (change_request_id, reverts_id, project_id) \
         SELECT $1, id, project_id FROM dbt.change_requests \
         WHERE project_id = $2 AND number = ANY($3) AND number < $4 \
         ON CONFLICT DO NOTHING",
    )
    .bind(cr)
    .bind(project)
    .bind(numbers)
    .bind(number)
    .execute(tx)
    .await?;
    Ok(())
}

/// Queued pull requests read in one go.
const QUEUE_BATCH: i64 = 100;

#[derive(sqlx::FromRow)]
struct Queued {
    cr: Uuid,
    project: Uuid,
    number: i32,
    description: Option<String>,
    base_branch: String,
    default_branch: String,
    repo_url: String,
}

/// Reads some of the stored descriptions that the migration queued (pull requests from before
/// reverts were read) and takes them off the queue; `false`: the queue is empty or taken.
pub(crate) async fn read_queued(db: &Db) -> Result<bool, sqlx::Error> {
    let mut tx = db.pool.begin().await?;
    // The pull request is locked too: a delivery that rewrites its links waits, or it is skipped.
    let queued: Vec<Queued> = sqlx::query_as(
        "SELECT c.id AS cr, c.project_id AS project, c.number, c.description, c.base_branch, \
                p.default_branch, p.repo_url \
         FROM dbt.revert_reads q \
         JOIN dbt.change_requests c ON c.id = q.change_request_id \
         JOIN dbt.projects p ON p.id = c.project_id \
         ORDER BY q.change_request_id LIMIT $1 FOR UPDATE OF q, c SKIP LOCKED",
    )
    .bind(QUEUE_BATCH)
    .fetch_all(&mut *tx)
    .await?;
    if queued.is_empty() {
        return Ok(false);
    }
    for q in &queued {
        let repo = crate::githost::repo_slug(&q.repo_url).unwrap_or_default();
        let numbers = match &q.description {
            Some(text) if q.base_branch == q.default_branch => reverts_in_text(text, &repo),
            _ => Vec::new(),
        };
        if !numbers.is_empty() {
            link(&mut tx, q.project, q.cr, q.number, &numbers).await?;
        }
    }
    let done: Vec<Uuid> = queued.iter().map(|q| q.cr).collect();
    sqlx::query("DELETE FROM dbt.revert_reads WHERE change_request_id = ANY($1)")
        .bind(&done)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::reverts_in_text;

    #[track_caller]
    fn says(body: &str, expected: &[i32]) {
        assert_eq!(reverts_in_text(body, "acme/shop"), expected, "{body:?}");
    }

    #[test]
    fn the_words_github_writes_and_people_write() {
        says("Reverts acme/shop#45", &[45]);
        says("reverts #45", &[45]);
        says("REVERTS ACME/Shop#45", &[45]);
        says("Revert \"Add orders\"\n\nReverts acme/shop#45\n", &[45]);
        says("Reverts acme/shop#45\r\n", &[45]);
        says("Reverts\t #45.", &[45]);
        says("  Reverts #45", &[45]);
        says("<!-- note --> Reverts #45", &[45]);
        assert_eq!(
            reverts_in_text("Reverts My_Org/dbt.models-x#7", "my_org/DBT.Models-x"),
            [7]
        );
    }

    #[test]
    fn everything_else_is_nothing() {
        for body in [
            "Reverts other/shop#45",
            "Reverts acme/shop-old#45",
            "Reverts xacme/shop#45",
            "Reverts EG-45",
            "Reverts #EG-45",
            "Unreverts #45",
            "un-reverts #45",
            "Reverts#45",
            "Reverts\n#45",
            "Reverts 45",
            "Revert #45",
            "Reverts #45abc",
            "Reverts #0",
            "Reverts #1234567890",
            "Reverts `#45`",
            "```\nReverts #45\n```",
            "<!-- Reverts #45 -->",
            "Reverts ![x](y) #45",
            "",
        ] {
            says(body, &[]);
        }
    }

    #[test]
    fn only_at_the_start_of_a_line_and_never_in_quoted_struck_or_linked_text() {
        for body in [
            "This never reverts #45",
            "Partially reverts #45",
            "This reverts #45.",
            "> Reverts #45",
            "> quoted\nReverts #45",
            "~~Reverts #45~~",
            "~~old\nReverts #45~~",
            "<del>Reverts #45</del>",
            "[Reverts #45](https://example.test)",
            "[see\nReverts #45](https://example.test)",
        ] {
            says(body, &[]);
        }
        says("> old\n\nReverts #45", &[45]);
        says("~~not this~~\n\nReverts acme/shop#45", &[45]);
    }

    #[test]
    fn each_number_needs_its_own_word() {
        says("Reverts #45\nReverts #46", &[45, 46]);
        says("Reverts #45, #46", &[45]);
        says("Reverts #46 and reverts #45, reverts #46", &[46]);
        let twelve: String = (1..=12).map(|n| format!("Reverts #{n}\n\n")).collect();
        says(&twelve, &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10]);
    }
}
