//! Search text, list and board of the planning API (slice A10, T2b): spec section 9.3.
//!
//! The parser is one pass over characters, no regex. Search text is data: every value is bound
//! apart from the SQL, `%` and `_` are literal characters, and every query carries the
//! workspace id. The list and the board load their page and its shapes in a fixed number of
//! statements, whatever the page size.

use std::collections::HashMap;

use chrono::{DateTime, Datelike, Utc};
use egret_dbt_api::*;
use egret_metastore::Db;
use serde::{Serialize, Serializer};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::error::{DbtApiError, DbtHttpError, DbtResult};
use crate::planning::errors::{PlanError, StoreError};
use crate::planning::people::UNNAMED_USER;
use crate::planning::read::{self, Reader};

/// The longest search text, in characters.
pub const MAX_QUERY_CHARS: usize = 500;
/// The most different words and terms one search can have.
pub const MAX_DIFFERENT_TERMS: usize = 20;
/// The statement limit of the list and board search queries, in milliseconds.
pub const SEARCH_TIMEOUT_MS: u64 = 5_000;
/// The longest board name, in characters (the same limit as the table's check).
pub const BOARD_NAME_MAX: u32 = 80;
/// Most cards of one board column.
pub const BOARD_CARD_LIMIT: i64 = 50;

/// A person term of the search: the reader, a user id, or a display name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Who {
    Me,
    Id(Uuid),
    Name(String),
}

impl Serialize for Who {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Who::Me => s.serialize_str("@me"),
            Who::Id(id) => {
                use serde::ser::SerializeMap as _;
                let mut m = s.serialize_map(Some(1))?;
                m.serialize_entry("id", id)?;
                m.end()
            }
            Who::Name(name) => {
                use serde::ser::SerializeMap as _;
                let mut m = s.serialize_map(Some(1))?;
                m.serialize_entry("name", name)?;
                m.end()
            }
        }
    }
}

/// What `no:` leaves out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Missing {
    Label,
    Assignee,
    Milestone,
    Type,
    Parent,
}

/// A sort order of the issue list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Sort {
    #[default]
    CreatedDesc,
    CreatedAsc,
    UpdatedDesc,
    UpdatedAsc,
}

/// One parsed search text (spec 9.3).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Search {
    pub words: Vec<String>,
    pub key: Option<i32>,
    pub open: Option<bool>,
    pub labels: Vec<Vec<String>>,
    pub assignee: Option<Who>,
    pub author: Option<Who>,
    pub milestone: Option<String>,
    pub issue_type: Option<DbtPlanningIssueType>,
    pub status: Option<DbtPlanningStatus>,
    pub reason: Option<DbtPlanningCloseReason>,
    pub parent: Option<i32>,
    pub no: Vec<Missing>,
    pub sort: Sort,
}

/// `EG-<n>` (any case, no leading zero, a positive i32) as an issue number.
fn parse_key(s: &str) -> Option<i32> {
    let prefix = s.get(..3)?;
    if !prefix.eq_ignore_ascii_case("EG-") {
        return None;
    }
    let digits = s.get(3..)?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if digits.starts_with('0') {
        return None;
    }
    let n: i32 = digits.parse().ok()?;
    (n > 0).then_some(n)
}

pub(crate) fn who_of(value: &str) -> Who {
    if value.eq_ignore_ascii_case("@me") {
        Who::Me
    } else if let Ok(id) = Uuid::parse_str(value) {
        Who::Id(id)
    } else {
        Who::Name(value.to_string())
    }
}

pub(crate) fn invalid(term: &str) -> PlanError {
    PlanError::Search {
        term: term.to_string(),
    }
}

pub(crate) fn push_word(words: &mut Vec<String>, word: &str) {
    let lower = word.to_lowercase();
    if !words.iter().any(|w| w.to_lowercase() == lower) {
        words.push(word.to_string());
    }
}

fn missing_str(missing: Missing) -> &'static str {
    match missing {
        Missing::Label => "label",
        Missing::Assignee => "assignee",
        Missing::Milestone => "milestone",
        Missing::Type => "type",
        Missing::Parent => "parent",
    }
}

fn check_term_count(out: &Search) -> Result<(), PlanError> {
    let mut terms: Vec<String> = out.words.clone();
    if let Some(key) = out.key {
        terms.push(format!("EG-{key}"));
    }
    for group in &out.labels {
        terms.push(format!("label:{}", group.join(",")));
    }
    for missing in &out.no {
        terms.push(format!("no:{}", missing_str(*missing)));
    }
    if out.open.is_some() {
        terms.push("is".into());
    }
    if out.assignee.is_some() {
        terms.push("assignee".into());
    }
    if out.author.is_some() {
        terms.push("author".into());
    }
    if out.milestone.is_some() {
        terms.push("milestone".into());
    }
    if out.issue_type.is_some() {
        terms.push("type".into());
    }
    if out.status.is_some() {
        terms.push("status".into());
    }
    if out.reason.is_some() {
        terms.push("reason".into());
    }
    if out.parent.is_some() {
        terms.push("parent".into());
    }
    if terms.len() > MAX_DIFFERENT_TERMS {
        return Err(PlanError::SearchTooMany {
            term: terms[MAX_DIFFERENT_TERMS].clone(),
        });
    }
    Ok(())
}

/// One term of a search text: as written (`raw`), without its quotes (`whole`), and split at
/// the first `:` outside quotes when something follows it.
pub(crate) struct Term {
    pub(crate) raw: String,
    pub(crate) whole: String,
    pub(crate) qualifier: Option<String>,
    pub(crate) value: String,
    pub(crate) quoted: bool,
}

/// Splits a search text (spec 9.3) in one pass over characters. `Err` for a NUL or a text longer
/// than 500 characters, with the whole text as the term.
pub(crate) fn terms(q: &str) -> Result<Vec<Term>, PlanError> {
    if q.contains('\0') {
        return Err(invalid(q));
    }
    if q.chars().count() > MAX_QUERY_CHARS {
        return Err(invalid(q));
    }
    let mut out = Vec::new();
    let chars: Vec<char> = q.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        if i >= chars.len() {
            break;
        }
        let start = i;
        let mut text: Vec<char> = Vec::new();
        let mut in_quote = false;
        let mut quoted = false;
        let mut sep: Option<usize> = None;
        while i < chars.len() {
            let c = chars[i];
            if c == '"' {
                in_quote = !in_quote;
                quoted = true;
                i += 1;
                continue;
            }
            if !in_quote && c.is_whitespace() {
                break;
            }
            if c == ':' && !in_quote && sep.is_none() {
                sep = Some(text.len());
            }
            text.push(c);
            i += 1;
        }
        let raw: String = chars[start..i].iter().collect();
        let whole: String = text.iter().collect();
        if whole.is_empty() {
            continue;
        }
        let (qualifier, value) = match sep {
            Some(k) if k < text.len() - 1 => (
                Some(text[..k].iter().collect::<String>()),
                text[k + 1..].iter().collect::<String>(),
            ),
            _ => (None, whole.clone()),
        };
        out.push(Term {
            raw,
            whole,
            qualifier,
            value,
            quoted,
        });
    }
    Ok(out)
}

/// Parses a search text (spec 9.3). `Err` carries the bad term as written; the whole text is the
/// term when it is longer than 500 characters.
pub fn parse(q: &str) -> Result<Search, PlanError> {
    let mut out = Search::default();
    for term in terms(q)? {
        let Term {
            raw,
            whole,
            qualifier,
            value,
            quoted,
        } = term;
        let Some(qualifier) = qualifier else {
            if !quoted {
                if let Some(n) = parse_key(&whole) {
                    match out.key {
                        None => out.key = Some(n),
                        Some(existing) if existing == n => {}
                        Some(_) => push_word(&mut out.words, &whole),
                    }
                    continue;
                }
            }
            push_word(&mut out.words, &whole);
            continue;
        };
        match qualifier.to_ascii_lowercase().as_str() {
            "is" => match value.to_ascii_lowercase().as_str() {
                "open" => out.open = Some(true),
                "closed" => out.open = Some(false),
                _ => return Err(invalid(&raw)),
            },
            "label" => {
                let mut parts: Vec<String> = Vec::new();
                for part in value.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                    let lower = part.to_lowercase();
                    if !parts.iter().any(|p| p.to_lowercase() == lower) {
                        parts.push(part.to_string());
                    }
                }
                if parts.is_empty() {
                    return Err(invalid(&raw));
                }
                let mut canonical: Vec<String> = parts.iter().map(|p| p.to_lowercase()).collect();
                canonical.sort();
                let duplicate = out.labels.iter().any(|group| {
                    let mut other: Vec<String> = group.iter().map(|p| p.to_lowercase()).collect();
                    other.sort();
                    other == canonical
                });
                if !duplicate {
                    out.labels.push(parts);
                }
            }
            "assignee" => out.assignee = Some(who_of(&value)),
            "author" => out.author = Some(who_of(&value)),
            "milestone" => out.milestone = Some(value),
            "type" => {
                out.issue_type = Some(match value.to_ascii_lowercase().as_str() {
                    "bug" => DbtPlanningIssueType::Bug,
                    "feature" => DbtPlanningIssueType::Feature,
                    "task" => DbtPlanningIssueType::Task,
                    _ => return Err(invalid(&raw)),
                });
            }
            "status" => {
                let norm = value.to_ascii_lowercase().replace('_', "-");
                out.status = Some(match norm.as_str() {
                    "todo" => DbtPlanningStatus::Todo,
                    "in-progress" => DbtPlanningStatus::InProgress,
                    "in-review" => DbtPlanningStatus::InReview,
                    "done" => DbtPlanningStatus::Done,
                    _ => return Err(invalid(&raw)),
                });
            }
            "reason" => {
                let norm = value.to_ascii_lowercase();
                out.reason = Some(match norm.as_str() {
                    "completed" => DbtPlanningCloseReason::Completed,
                    "not planned" | "not-planned" | "not_planned" => {
                        DbtPlanningCloseReason::NotPlanned
                    }
                    "duplicate" => DbtPlanningCloseReason::Duplicate,
                    _ => return Err(invalid(&raw)),
                });
            }
            "parent" => match parse_key(&value) {
                Some(n) => out.parent = Some(n),
                None => return Err(invalid(&raw)),
            },
            "no" => {
                let missing = match value.to_ascii_lowercase().as_str() {
                    "label" => Missing::Label,
                    "assignee" => Missing::Assignee,
                    "milestone" => Missing::Milestone,
                    "type" => Missing::Type,
                    "parent" => Missing::Parent,
                    _ => return Err(invalid(&raw)),
                };
                if !out.no.contains(&missing) {
                    out.no.push(missing);
                }
            }
            "sort" => {
                out.sort = match value.to_ascii_lowercase().as_str() {
                    "created-desc" => Sort::CreatedDesc,
                    "created-asc" => Sort::CreatedAsc,
                    "updated-desc" => Sort::UpdatedDesc,
                    "updated-asc" => Sort::UpdatedAsc,
                    _ => return Err(invalid(&raw)),
                };
            }
            _ => push_word(&mut out.words, &whole),
        }
    }
    check_term_count(&out)?;
    Ok(out)
}

fn issue_type_str(t: DbtPlanningIssueType) -> &'static str {
    match t {
        DbtPlanningIssueType::Bug => "bug",
        DbtPlanningIssueType::Feature => "feature",
        DbtPlanningIssueType::Task => "task",
    }
}

fn status_str(s: DbtPlanningStatus) -> &'static str {
    match s {
        DbtPlanningStatus::Todo => "todo",
        DbtPlanningStatus::InProgress => "in_progress",
        DbtPlanningStatus::InReview => "in_review",
        DbtPlanningStatus::Done => "done",
    }
}

fn reason_str(r: DbtPlanningCloseReason) -> &'static str {
    match r {
        DbtPlanningCloseReason::Completed => "completed",
        DbtPlanningCloseReason::NotPlanned => "not_planned",
        DbtPlanningCloseReason::Duplicate => "duplicate",
    }
}

/// Escapes `\`, `%` and `_` so a word is matched as written.
pub(crate) fn escape_like(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if matches!(c, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

#[derive(Debug, Clone)]
enum Bind {
    Uuid(Uuid),
    I32(i32),
    I64(i64),
    Str(String),
    Strs(Vec<String>),
    At(DateTime<Utc>),
}

#[derive(Debug, Default)]
struct Where {
    clauses: Vec<String>,
    binds: Vec<Bind>,
}

impl Where {
    fn numbered(&mut self, sql: impl FnOnce(usize) -> String, binds: Vec<Bind>) {
        let first = self.binds.len() + 1;
        self.clauses.push(sql(first));
        self.binds.extend(binds);
    }

    fn plain(&mut self, clause: impl Into<String>) {
        self.clauses.push(clause.into());
    }

    fn sql(&self) -> String {
        self.clauses.join(" AND ")
    }
}

/// The WHERE clauses and their bound values of a search. `$1` is always the workspace and
/// `i` is `dbt.plan_issues`. Every value is bound: no search text is put into the SQL.
fn where_of(ws: Uuid, s: &Search) -> Where {
    let mut w = Where::default();
    w.plain("i.workspace_id = $1");
    w.binds.push(Bind::Uuid(ws));
    w.plain("i.deleted_at IS NULL");
    for word in &s.words {
        let pattern = format!("%{}%", escape_like(word));
        if let Some(number) = parse_key(word) {
            w.numbered(
                |n| format!("(i.title ILIKE ${n} ESCAPE '\\' OR i.number = ${})", n + 1),
                vec![Bind::Str(pattern), Bind::I32(number)],
            );
        } else {
            w.numbered(
                |n| format!("i.title ILIKE ${n} ESCAPE '\\'"),
                vec![Bind::Str(pattern)],
            );
        }
    }
    if let Some(key) = s.key {
        let pattern = format!("%EG-{key}%");
        w.numbered(
            |n| format!("(i.number = ${} OR i.title ILIKE ${n} ESCAPE '\\')", n + 1),
            vec![Bind::Str(pattern), Bind::I32(key)],
        );
    }
    if let Some(open) = s.open {
        w.plain(if open {
            "i.status <> 'done'"
        } else {
            "i.status = 'done'"
        });
    }
    if let Some(status) = s.status {
        w.numbered(
            |n| format!("i.status = ${n}"),
            vec![Bind::Str(status_str(status).to_string())],
        );
    }
    if let Some(reason) = s.reason {
        w.numbered(
            |n| format!("i.close_reason = ${n}"),
            vec![Bind::Str(reason_str(reason).to_string())],
        );
    }
    for group in &s.labels {
        let names: Vec<String> = group.iter().map(|n| n.to_lowercase()).collect();
        w.numbered(
            |n| {
                format!(
                    "EXISTS (SELECT 1 FROM dbt.plan_issue_labels il \
                       JOIN dbt.plan_labels l \
                         ON l.id = il.label_id AND l.workspace_id = il.workspace_id \
                      WHERE il.workspace_id = $1 AND il.issue_id = i.id \
                        AND lower(l.name) = ANY(${n}::text[]))"
                )
            },
            vec![Bind::Strs(names)],
        );
    }
    if let Some(who) = &s.assignee {
        match who {
            Who::Me | Who::Id(_) => {
                let id = match who {
                    Who::Id(id) => *id,
                    _ => Uuid::nil(), // replaced below by the caller's user id
                };
                w.numbered(
                    |n| {
                        format!(
                            "EXISTS (SELECT 1 FROM dbt.plan_assignees a \
                              WHERE a.workspace_id = $1 AND a.issue_id = i.id \
                                AND a.user_id = ${n})"
                        )
                    },
                    vec![Bind::Uuid(id)],
                );
            }
            Who::Name(name) => w.numbered(
                |n| {
                    format!(
                        "EXISTS (SELECT 1 FROM dbt.plan_assignees a \
                           JOIN users u ON u.id = a.user_id \
                          WHERE a.workspace_id = $1 AND a.issue_id = i.id \
                            AND lower(CASE WHEN btrim(u.name) = '' OR u.name LIKE '%@%' \
                                           THEN ${n} ELSE btrim(u.name) END) = lower(${}))",
                        n + 1
                    )
                },
                vec![Bind::Str(UNNAMED_USER.to_string()), Bind::Str(name.clone())],
            ),
        }
    }
    if let Some(who) = &s.author {
        match who {
            Who::Me | Who::Id(_) => {
                let id = match who {
                    Who::Id(id) => *id,
                    _ => Uuid::nil(),
                };
                w.numbered(|n| format!("i.created_by = ${n}"), vec![Bind::Uuid(id)]);
            }
            Who::Name(name) => w.numbered(
                |n| {
                    format!(
                        "i.created_by IN (SELECT u.id FROM users u \
                          WHERE lower(CASE WHEN btrim(u.name) = '' OR u.name LIKE '%@%' \
                                           THEN ${n} ELSE btrim(u.name) END) = lower(${}))",
                        n + 1
                    )
                },
                vec![Bind::Str(UNNAMED_USER.to_string()), Bind::Str(name.clone())],
            ),
        }
    }
    if let Some(title) = &s.milestone {
        w.numbered(
            |n| {
                format!(
                    "i.milestone_id IN (SELECT m.id FROM dbt.plan_milestones m \
                      WHERE m.workspace_id = $1 AND lower(m.title) = lower(${n}))"
                )
            },
            vec![Bind::Str(title.clone())],
        );
    }
    if let Some(t) = s.issue_type {
        w.numbered(
            |n| format!("i.type = ${n}"),
            vec![Bind::Str(issue_type_str(t).to_string())],
        );
    }
    if let Some(parent) = s.parent {
        w.numbered(
            |n| {
                format!(
                    "i.parent_id IN (SELECT p.id FROM dbt.plan_issues p \
                      WHERE p.workspace_id = $1 AND p.number = ${n} \
                        AND p.deleted_at IS NULL)"
                )
            },
            vec![Bind::I32(parent)],
        );
    }
    for missing in &s.no {
        match missing {
            Missing::Label => w.plain(
                "NOT EXISTS (SELECT 1 FROM dbt.plan_issue_labels il \
                  WHERE il.workspace_id = $1 AND il.issue_id = i.id)",
            ),
            Missing::Assignee => w.plain(
                "NOT EXISTS (SELECT 1 FROM dbt.plan_assignees a \
                  WHERE a.workspace_id = $1 AND a.issue_id = i.id)",
            ),
            Missing::Milestone => w.plain("i.milestone_id IS NULL"),
            Missing::Type => w.plain("i.type IS NULL"),
            Missing::Parent => w.plain("i.parent_id IS NULL"),
        }
    }
    w
}

/// `who` with `@me` replaced by the signed-in person's id.
fn with_reader(s: &Search, who: &Reader) -> Search {
    let mut out = s.clone();
    let me = Some(Who::Id(who.user));
    if out.assignee == Some(Who::Me) {
        out.assignee = me.clone();
    }
    if out.author == Some(Who::Me) {
        out.author = me;
    }
    out
}

pub(crate) fn fingerprint<S: Serialize>(ws: Uuid, search: &S) -> String {
    let mut h = Sha256::new();
    h.update(ws.as_bytes());
    h.update(b"|");
    h.update(serde_json::to_string(search).unwrap_or_default().as_bytes());
    hex::encode(&h.finalize()[..8])
}

pub(crate) fn encode_cursor<S: Serialize>(
    ws: Uuid,
    search: &S,
    at: DateTime<Utc>,
    id: Uuid,
) -> String {
    format!(
        "{}.{}.{}",
        fingerprint(ws, search),
        at.timestamp_micros(),
        id
    )
}

/// A cursor belongs to this workspace, this search and this sort; anything else is
/// `invalid_cursor`, as is a malformed one.
pub fn decode_cursor<S: Serialize>(
    ws: Uuid,
    search: &S,
    raw: &str,
) -> Result<(DateTime<Utc>, Uuid), DbtApiError> {
    let bad = || DbtApiError::Domain(DbtHttpError::InvalidCursor);
    let (fp, rest) = raw.split_once('.').ok_or_else(bad)?;
    let (micros, id) = rest.split_once('.').ok_or_else(bad)?;
    if fp != fingerprint(ws, search) {
        return Err(bad());
    }
    let micros: i64 = micros.parse().map_err(|_| bad())?;
    let at = DateTime::from_timestamp_micros(micros).ok_or_else(bad)?;
    if !(1970..=9999).contains(&at.year()) {
        return Err(bad());
    }
    Ok((at, Uuid::parse_str(id).map_err(|_| bad())?))
}

pub(crate) fn is_statement_timeout(e: &sqlx::Error) -> bool {
    matches!(e, sqlx::Error::Database(db) if db.code().as_deref() == Some("57014"))
}

pub(crate) fn sql_error(e: sqlx::Error) -> DbtApiError {
    if is_statement_timeout(&e) {
        PlanError::SearchTimeout.into()
    } else {
        StoreError::Db(e).into()
    }
}

/// Begins a transaction for one search query, with the 5 s statement timeout.
pub(crate) async fn begin_search(
    db: &Db,
) -> Result<sqlx::Transaction<'static, sqlx::Postgres>, DbtApiError> {
    let mut tx = db.pool.begin().await.map_err(sql_error)?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "SET LOCAL statement_timeout = '{SEARCH_TIMEOUT_MS}ms'"
    )))
    .execute(&mut *tx)
    .await
    .map_err(sql_error)?;
    Ok(tx)
}

/// Runs a page query with its bound values.
async fn fetch_rows(
    conn: &mut sqlx::PgConnection,
    sql: String,
    binds: Vec<Bind>,
) -> Result<Vec<(Uuid, i32, DateTime<Utc>)>, DbtApiError> {
    let mut q = sqlx::query_as::<_, (Uuid, i32, DateTime<Utc>)>(sqlx::AssertSqlSafe(sql));
    for b in binds {
        q = match b {
            Bind::Uuid(v) => q.bind(v),
            Bind::I32(v) => q.bind(v),
            Bind::I64(v) => q.bind(v),
            Bind::Str(v) => q.bind(v),
            Bind::Strs(v) => q.bind(v),
            Bind::At(v) => q.bind(v),
        };
    }
    q.fetch_all(&mut *conn).await.map_err(sql_error)
}

async fn fetch_pairs<T>(
    conn: &mut sqlx::PgConnection,
    sql: String,
    binds: Vec<Bind>,
) -> Result<Vec<T>, DbtApiError>
where
    T: for<'r> sqlx::FromRow<'r, sqlx::postgres::PgRow> + Send + Unpin,
{
    let mut q = sqlx::query_as::<_, T>(sqlx::AssertSqlSafe(sql));
    for b in binds {
        q = match b {
            Bind::Uuid(v) => q.bind(v),
            Bind::I32(v) => q.bind(v),
            Bind::I64(v) => q.bind(v),
            Bind::Str(v) => q.bind(v),
            Bind::Strs(v) => q.bind(v),
            Bind::At(v) => q.bind(v),
        };
    }
    q.fetch_all(&mut *conn).await.map_err(sql_error)
}

fn sort_column(sort: Sort) -> (&'static str, &'static str, &'static str) {
    match sort {
        Sort::CreatedDesc => ("i.created_at", "DESC", "<"),
        Sort::CreatedAsc => ("i.created_at", "ASC", ">"),
        Sort::UpdatedDesc => ("i.updated_at", "DESC", "<"),
        Sort::UpdatedAsc => ("i.updated_at", "ASC", ">"),
    }
}

/// One page of the issue list (spec 9.1 operation 1): the page's items, the next cursor, and
/// the open and closed counts of the search without its `is:`, `status:` and `reason:` terms.
pub async fn list_issues(
    db: &Db,
    ws: Uuid,
    who: &Reader,
    search: &Search,
    cursor: Option<(DateTime<Utc>, Uuid)>,
    limit: i64,
) -> DbtResult<DbtPlanningIssuePage> {
    // The cursor belongs to the search as written; `@me` is the person's id only in the SQL.
    let effective = with_reader(search, who);
    let (col, dir, cmp) = sort_column(effective.sort);

    let mut w = where_of(ws, &effective);
    if let Some((at, id)) = cursor {
        w.numbered(
            move |n| format!("({col}, i.id) {cmp} (${n}, ${})", n + 1),
            vec![Bind::At(at), Bind::Uuid(id)],
        );
    }
    let (page_sql, page_binds) = {
        let mut binds = w.binds.clone();
        let n = binds.len() + 1;
        binds.push(Bind::I64(limit + 1));
        (
            format!(
                "SELECT i.id, i.number, {col} AS sort_at \
                 FROM dbt.plan_issues i \
                 WHERE {} \
                 ORDER BY {col} {dir}, i.id {dir} \
                 LIMIT ${n}",
                w.sql()
            ),
            binds,
        )
    };
    let mut tx = begin_search(db).await?;
    let mut rows = fetch_rows(&mut tx, page_sql, page_binds).await?;
    let has_more = rows.len() as i64 > limit;
    if has_more {
        rows.truncate(limit as usize);
    }
    let next_cursor = if has_more {
        rows.last()
            .map(|(id, _, at)| encode_cursor(ws, search, *at, *id))
    } else {
        None
    };

    // Counts ignore `is:`, `status:` and `reason:`; the other terms still apply.
    let quiet = Search {
        open: None,
        status: None,
        reason: None,
        ..effective.clone()
    };
    let cw = where_of(ws, &quiet);
    #[derive(Debug, sqlx::FromRow)]
    struct CountsRow {
        open: i32,
        closed: i32,
    }
    let counts: CountsRow = fetch_pairs::<CountsRow>(
        &mut tx,
        format!(
            "SELECT count(*) FILTER (WHERE i.status <> 'done')::int4 AS open, \
                    count(*) FILTER (WHERE i.status = 'done')::int4 AS closed \
             FROM dbt.plan_issues i WHERE {}",
            cw.sql()
        ),
        cw.binds,
    )
    .await?
    .into_iter()
    .next()
    .unwrap_or(CountsRow { open: 0, closed: 0 });
    tx.commit().await.map_err(sql_error)?;

    let ids: Vec<Uuid> = rows.iter().map(|(id, _, _)| *id).collect();
    let loaded = read::load_issues(db, ws, who, &ids).await?;
    let order: HashMap<i32, usize> = rows
        .iter()
        .enumerate()
        .map(|(i, (_, number, _))| (*number, i))
        .collect();
    let mut items = loaded;
    items.sort_by_key(|it| {
        order
            .get(&it.base.r#ref.number)
            .copied()
            .unwrap_or(usize::MAX)
    });

    Ok(DbtPlanningIssuePage {
        items,
        next_cursor,
        open: counts.open,
        closed: counts.closed,
    })
}

/// The workspace's board name: the board's own name, or the workspace's until changed.
pub async fn board_name(db: &Db, ws: Uuid) -> DbtResult<String> {
    let name: Option<String> = sqlx::query_scalar(
        "SELECT COALESCE(pw.board_name, w.name) FROM workspaces w \
         LEFT JOIN dbt.plan_workspaces pw ON pw.workspace_id = w.id \
         WHERE w.id = $1",
    )
    .bind(ws)
    .fetch_optional(&db.pool)
    .await
    .map_err(sql_error)?;
    name.ok_or_else(|| egret_core::Error::NotFound("workspace".into()).into())
}

#[derive(Debug, sqlx::FromRow)]
struct CardRow {
    id: Uuid,
    number: i32,
    status: String,
}

/// The board (spec 9.1 operation 10): four columns in status order, each with its total and
/// at most 50 cards by last change. `is:` in `q` is ignored.
pub async fn board(
    db: &Db,
    ws: Uuid,
    who: &Reader,
    search: &Search,
) -> DbtResult<DbtPlanningBoard> {
    let search = with_reader(search, who);
    let mut bsearch = search.clone();
    bsearch.open = None;
    let w = where_of(ws, &bsearch);
    let where_sql = w.sql();

    #[derive(Debug, sqlx::FromRow)]
    struct TotalRow {
        status: String,
        total: i32,
    }
    let mut tx = begin_search(db).await?;
    let totals: HashMap<String, i32> = fetch_pairs::<TotalRow>(
        &mut tx,
        format!(
            "SELECT i.status, count(*)::int4 AS total \
             FROM dbt.plan_issues i WHERE {where_sql} GROUP BY i.status"
        ),
        w.binds.clone(),
    )
    .await?
    .into_iter()
    .map(|r| (r.status, r.total))
    .collect();

    let cards: Vec<CardRow> = fetch_pairs(
        &mut tx,
        format!(
            "SELECT t.id, t.number, t.status FROM ( \
               SELECT i.id, i.number, i.status, \
                      ROW_NUMBER() OVER ( \
                        PARTITION BY i.status ORDER BY i.updated_at DESC, i.id DESC) AS rn \
               FROM dbt.plan_issues i WHERE {where_sql} \
             ) t WHERE t.rn <= {BOARD_CARD_LIMIT} ORDER BY t.status, t.rn"
        ),
        w.binds,
    )
    .await?;
    tx.commit().await.map_err(sql_error)?;

    let ids: Vec<Uuid> = cards.iter().map(|c| c.id).collect();
    let loaded = read::load_issues(db, ws, who, &ids).await?;
    let by_number: HashMap<i32, DbtPlanningIssue> = loaded
        .into_iter()
        .map(|i| (i.base.r#ref.number, i))
        .collect();

    let statuses = [
        (DbtPlanningStatus::Todo, "todo"),
        (DbtPlanningStatus::InProgress, "in_progress"),
        (DbtPlanningStatus::InReview, "in_review"),
        (DbtPlanningStatus::Done, "done"),
    ];
    let mut columns: Vec<DbtPlanningBoardColumn> = statuses
        .iter()
        .map(|(status, key)| DbtPlanningBoardColumn {
            status: *status,
            total: totals.get(*key).copied().unwrap_or(0),
            items: Vec::new(),
        })
        .collect();
    for card in cards {
        let Some(issue) = by_number.get(&card.number) else {
            continue;
        };
        let Some(col) = columns
            .iter_mut()
            .find(|c| status_str(c.status) == card.status)
        else {
            continue;
        };
        col.items.push(issue.clone());
    }

    Ok(DbtPlanningBoard {
        name: board_name(db, ws).await?,
        columns,
    })
}
