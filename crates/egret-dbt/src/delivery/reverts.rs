//! Which pull request reverts another (A10 T5.4). GitHub's "Revert" button writes
//! `Reverts owner/repo#N` into the description of the new pull request (seen for example in
//! <https://github.com/bkrrajmali/ecommerce-gitops/pull/22>); people write `Reverts #N` by hand.

use crate::planning::text::visible_text;
use sqlx::PgConnection;
use uuid::Uuid;

const MAX_REVERTS: usize = 10;

/// The pull request numbers of this repository that the visible text says it reverts: the first
/// ten, each once. `repo` is `owner/name`; another repository's name is ignored.
pub fn reverts_in_text(body: &str, repo: &str) -> Vec<i32> {
    let text = visible_text(body);
    let mut found: Vec<i32> = Vec::new();
    for (at, _) in text.char_indices() {
        if found.len() == MAX_REVERTS {
            break;
        }
        let in_a_word = text[..at]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '-');
        if in_a_word {
            continue;
        }
        if let Some(number) = number_after_word(&text[at..], repo) {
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
    pub is_new: bool,
    pub base_is_default: bool,
    pub body: Option<&'a str>,
    /// The description or the base branch differ from the stored row.
    pub changed: bool,
}

/// Rewrites what this pull request reverts. Read on the first sight and on every change up to
/// the merge; frozen afterwards.
pub(crate) async fn on_pull_request(
    tx: &mut PgConnection,
    seen: &RevertSeen<'_>,
) -> Result<(), sqlx::Error> {
    if !(seen.is_new || (seen.changed && !seen.was_merged)) {
        return Ok(());
    }
    if !seen.is_new {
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
    // A pull request can only revert one opened before it, in its own dbt project.
    sqlx::query(
        "INSERT INTO dbt.change_request_reverts (change_request_id, reverts_id, project_id) \
         SELECT $1, id, project_id FROM dbt.change_requests \
         WHERE project_id = $2 AND number = ANY($3) AND number < $4",
    )
    .bind(seen.cr)
    .bind(seen.project)
    .bind(&numbers)
    .bind(seen.number)
    .execute(&mut *tx)
    .await?;
    Ok(())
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
        says("This reverts\t #45.", &[45]);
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
    fn each_number_needs_its_own_word() {
        says("Reverts #45\nReverts #46", &[45, 46]);
        says("Reverts #45, #46", &[45]);
        says("Reverts #46 and reverts #45, reverts #46", &[46, 45]);
        let twelve: String = (1..=12).map(|n| format!("Reverts #{n}\n\n")).collect();
        says(&twelve, &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10]);
    }
}
