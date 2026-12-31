//! The pull request list of a workspace (route 26, spec sections 9.3 and 10.6).
//!
//! The search text is data: the same tokenizer and limits as the issue search, every value bound.
//! A page and what its rows show are loaded in a fixed number of statements. The review state is
//! not stored: it is decided with the functions of the merge gate, from what is already in the
//! database. So a `review:` term is applied to every pull request the other terms match.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::time::{Duration, Instant};

use axum::extract::{RawQuery, State};
use axum::Json;
use chrono::{DateTime, Utc};
use egret_core::authz::{Resource, Subject};
use egret_core::http::ErrorBody;
use egret_core::ids::{GroupId, UserId, WorkspaceId};
use egret_core::{WorkspaceContext, WorkspacePath};
use egret_dbt_api::*;
use egret_workspace::context::WsContext;
use serde::Serialize;
use uuid::Uuid;

use crate::change_api::need_to;
use crate::error::DbtResult;
use crate::gate::{review_requirements, ReviewFact, ReviewInputs};
use crate::planning::api::{limit, pairs, value};
use crate::planning::errors::{PlanError, StoreError};
use crate::planning::people::UNNAMED_USER;
use crate::planning::read;
use crate::planning::search::{
    self, begin_search, decode_cursor, encode_cursor, escape_like, invalid, push_word, sql_error,
    who_of, Term, Who, MAX_DIFFERENT_TERMS,
};
use crate::routes::DbtState;
use crate::{DBT_CR_READ, DBT_PLAN_READ, DBT_REVIEW};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
enum Is {
    Open,
    Closed,
    Merged,
}

/// One parsed search of the pull request list.
#[derive(Debug, Clone, Default, Serialize)]
struct PrSearch {
    words: Vec<String>,
    is: Option<Is>,
    draft: bool,
    author: Option<Who>,
    review: Option<DbtPullRequestReview>,
    project: Option<String>,
    head: Option<String>,
}

fn parse(q: &str) -> Result<PrSearch, PlanError> {
    let mut out = PrSearch::default();
    for term in search::terms(q)? {
        let Term {
            raw,
            whole,
            qualifier,
            value,
            ..
        } = term;
        match qualifier.as_deref().map(str::to_ascii_lowercase).as_deref() {
            Some("is") => match value.to_ascii_lowercase().as_str() {
                "open" => out.is = Some(Is::Open),
                "closed" => out.is = Some(Is::Closed),
                "merged" => out.is = Some(Is::Merged),
                "draft" => out.draft = true,
                _ => return Err(invalid(&raw)),
            },
            Some("review") => {
                out.review = Some(match value.to_ascii_lowercase().as_str() {
                    "required" => DbtPullRequestReview::Required,
                    "approved" => DbtPullRequestReview::Approved,
                    "changes-requested" => DbtPullRequestReview::ChangesRequested,
                    _ => return Err(invalid(&raw)),
                });
            }
            Some("author") => out.author = Some(who_of(&value)),
            Some("project") => out.project = Some(value),
            Some("head") => out.head = Some(value),
            _ => push_word(&mut out.words, &whole),
        }
    }
    let mut terms: Vec<String> = out.words.clone();
    for (used, name) in [
        (out.is.is_some(), "is"),
        (out.draft, "is:draft"),
        (out.author.is_some(), "author"),
        (out.review.is_some(), "review"),
        (out.project.is_some(), "project"),
        (out.head.is_some(), "head"),
    ] {
        if used {
            terms.push(name.into());
        }
    }
    if terms.len() > MAX_DIFFERENT_TERMS {
        return Err(PlanError::SearchTooMany {
            term: terms[MAX_DIFFERENT_TERMS].clone(),
        });
    }
    Ok(out)
}

/// `#50` as a pull request number.
fn number_word(word: &str) -> Option<i32> {
    let digits = word.strip_prefix('#')?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

const FROM: &str = "FROM dbt.change_requests cr \
    JOIN dbt.projects p ON p.id = cr.project_id \
    LEFT JOIN users au ON au.id = cr.author_user_id";

#[derive(Debug, sqlx::FromRow)]
struct Row {
    id: Uuid,
    project_id: Uuid,
    project_name: String,
    number: i32,
    title: String,
    status: String,
    draft: bool,
    head_sha: String,
    author_login: String,
    author_user_id: Option<Uuid>,
    author_name: Option<String>,
    created_at: DateTime<Utc>,
    merged_at: Option<DateTime<Utc>>,
    closed_at: Option<DateTime<Utc>>,
    change_class: Option<String>,
    class_head_sha: Option<String>,
    class_override: Option<String>,
}

const ROW: &str = "SELECT cr.id, cr.project_id, p.name AS project_name, cr.number, cr.title, \
    cr.status, cr.draft, cr.head_sha, cr.author_login, cr.author_user_id, \
    COALESCE(CASE WHEN btrim(au.name) = '' OR au.name LIKE '%@%' THEN NULL ELSE btrim(au.name) END, NULLIF(cr.author_login, ''), 'Unknown user') AS author_name, cr.created_at, cr.merged_at, \
    cr.closed_at, cr.change_class, cr.class_head_sha, cr.class_override";

/// The values of a search, bound in the order their placeholders were given out.
#[derive(Debug, Clone)]
enum Bind {
    Uuid(Uuid),
    I32(i32),
    I64(i64),
    Str(String),
    At(DateTime<Utc>),
}

struct Where {
    clauses: Vec<String>,
    binds: Vec<Bind>,
}

impl Where {
    /// Binds a value and returns its placeholder.
    fn bind(&mut self, v: Bind) -> String {
        self.binds.push(v);
        format!("${}", self.binds.len())
    }

    fn and(&mut self, clause: impl Into<String>) {
        self.clauses.push(clause.into());
    }

    fn sql(&self) -> String {
        self.clauses.join(" AND ")
    }
}

/// Everything but the `is:` terms, which the counts ignore.
fn base_where(ws: Uuid, me: Uuid, s: &PrSearch) -> Where {
    let mut w = Where {
        clauses: Vec::new(),
        binds: Vec::new(),
    };
    let n = w.bind(Bind::Uuid(ws));
    w.and(format!("p.workspace_id = {n}"));
    for word in &s.words {
        let p = w.bind(Bind::Str(format!("%{}%", escape_like(word))));
        match number_word(word) {
            Some(number) => {
                let n = w.bind(Bind::I32(number));
                w.and(format!(
                    "(cr.number = {n} OR cr.title ILIKE {p} ESCAPE '\\')"
                ));
            }
            None => w.and(format!("cr.title ILIKE {p} ESCAPE '\\'")),
        }
    }
    if let Some(name) = &s.project {
        let n = w.bind(Bind::Str(name.clone()));
        w.and(format!("lower(p.name) = lower({n})"));
    }
    if let Some(head) = &s.head {
        let n = w.bind(Bind::Str(head.clone()));
        w.and(format!("cr.head_branch = {n}"));
    }
    match &s.author {
        Some(who @ (Who::Me | Who::Id(_))) => {
            let id = match who {
                Who::Id(id) => *id,
                _ => me,
            };
            let n = w.bind(Bind::Uuid(id));
            // Opened through egret, or on the host by a login an admin mapped to the person.
            w.and(format!(
                "(cr.author_user_id = {n} OR (cr.author_user_id IS NULL AND EXISTS (\
                   SELECT 1 FROM dbt.host_identities h WHERE h.workspace_id = $1 \
                     AND h.host_kind = 'github' AND h.user_id = {n} \
                     AND lower(h.login) = lower(cr.author_login))))"
            ));
        }
        Some(Who::Name(name)) => {
            let unnamed = w.bind(Bind::Str(UNNAMED_USER.to_string()));
            let n = w.bind(Bind::Str(name.clone()));
            w.and(format!(
                "(lower(cr.author_login) = lower({n}) OR (au.id IS NOT NULL AND \
                  lower(CASE WHEN btrim(au.name) = '' OR au.name LIKE '%@%' \
                             THEN {unnamed} ELSE btrim(au.name) END) = lower({n})))"
            ));
        }
        None => {}
    }
    w
}

fn add_state(w: &mut Where, s: &PrSearch) {
    match s.is {
        Some(Is::Open) => w.and("cr.status = 'open'"),
        Some(Is::Closed) => w.and("cr.status <> 'open'"),
        Some(Is::Merged) => w.and("cr.status = 'merged'"),
        None => {}
    }
    if s.draft {
        w.and("cr.status = 'open' AND cr.draft");
    }
}

/// What a pull request needs to have a review state at all, so that only those are decided.
/// `open` and `closed` count both states, so the `is:` terms cannot narrow this.
fn add_review_needs(w: &mut Where, wanted: DbtPullRequestReview) {
    let has = |verdict: &str| {
        format!(
            "EXISTS (SELECT 1 FROM dbt.cr_reviews rv WHERE rv.cr_id = cr.id \
             AND rv.verdict = '{verdict}')"
        )
    };
    match wanted {
        DbtPullRequestReview::Required => w.and("cr.status = 'open' AND NOT cr.draft"),
        DbtPullRequestReview::Approved => w.and(has("approve")),
        DbtPullRequestReview::ChangesRequested => w.and(has("request_changes")),
    }
}

fn in_state(r: &Row, s: &PrSearch) -> bool {
    let is = match s.is {
        Some(Is::Open) => r.status == "open",
        Some(Is::Closed) => r.status != "open",
        Some(Is::Merged) => r.status == "merged",
        None => true,
    };
    is && (!s.draft || (r.status == "open" && r.draft))
}

async fn fetch<T>(conn: &mut sqlx::PgConnection, sql: String, binds: Vec<Bind>) -> DbtResult<Vec<T>>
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
            Bind::At(v) => q.bind(v),
        };
    }
    q.fetch_all(conn).await.map_err(sql_error)
}

fn db_error(e: sqlx::Error) -> StoreError {
    StoreError::Db(e)
}

/// Gives the worker back now and then while many pull requests are decided, so that one request
/// does not hold it and the time limit can end the request.
struct Turns(Instant);

impl Turns {
    async fn take(&mut self) {
        if self.0.elapsed() >= Duration::from_millis(5) {
            tokio::task::yield_now().await;
            self.0 = Instant::now();
        }
    }
}

/// The review state of each of `rows`, in a fixed number of statements (the owners of a policy
/// add one per name it lists).
async fn verdicts(
    st: &DbtState,
    ws: Uuid,
    rows: &[&Row],
) -> DbtResult<HashMap<Uuid, DbtPullRequestReview>> {
    let db = &st.changes.db;
    let mut turns = Turns(Instant::now());
    let ids: Vec<Uuid> = rows.iter().map(|r| r.id).collect();
    let mut reviews: HashMap<Uuid, Vec<crate::review_store::ReviewRow>> = HashMap::new();
    for r in st.changes.list_reviews_many(ws, &ids).await? {
        reviews.entry(r.cr_id).or_default().push(r.row);
    }

    let logins: Vec<String> = rows.iter().map(|r| r.author_login.to_lowercase()).collect();
    let mapped: HashMap<String, Uuid> = sqlx::query_as::<_, (String, Uuid)>(
        "SELECT lower(login), user_id FROM dbt.host_identities \
          WHERE workspace_id = $1 AND host_kind = 'github' AND lower(login) = ANY($2)",
    )
    .bind(ws)
    .bind(&logins)
    .fetch_all(&db.pool)
    .await
    .map_err(db_error)?
    .into_iter()
    .collect();
    let authors_of = |r: &Row| -> Vec<Uuid> {
        r.author_user_id
            .into_iter()
            .chain(mapped.get(&r.author_login.to_lowercase()).copied())
            .collect()
    };

    // Who holds dbt:review, asked once for all reviewers whose answer matters.
    let mut asked: HashSet<Uuid> = HashSet::new();
    for r in rows {
        let authors = authors_of(r);
        for review in reviews.get(&r.id).into_iter().flatten() {
            if let Some(u) = review.user_id {
                if crate::review_api::needs_permission(
                    &r.head_sha,
                    &r.author_login,
                    &authors,
                    review,
                ) {
                    asked.insert(u);
                }
            }
        }
    }
    let asked: Vec<Uuid> = asked.into_iter().collect();
    let mut groups: HashMap<Uuid, Vec<GroupId>> = HashMap::new();
    for (user, group) in sqlx::query_as::<_, (Uuid, Uuid)>(
        "SELECT user_id, group_id FROM user_groups WHERE user_id = ANY($1)",
    )
    .bind(&asked)
    .fetch_all(&db.pool)
    .await
    .map_err(db_error)?
    {
        groups.entry(user).or_default().push(GroupId(group));
    }
    let subjects: Vec<Subject> = asked
        .iter()
        .map(|u| Subject {
            impersonator: None,
            user_id: UserId(*u),
            group_ids: groups.get(u).cloned().unwrap_or_default(),
        })
        .collect();
    // A failed probe refuses, as it does at the gate.
    let may_review: HashMap<Uuid, bool> = st
        .pdp
        .probe_many(&subjects, DBT_REVIEW, &Resource::Workspace(WorkspaceId(ws)))
        .await
        .map(|ds| {
            asked
                .iter()
                .copied()
                .zip(ds.into_iter().map(|d| d.allow))
                .collect()
        })
        .unwrap_or_default();

    let floor = crate::gate_ops::floor_of(st, ws).await?;
    let projects: Vec<Uuid> = rows.iter().map(|r| r.project_id).collect();
    let docs: HashMap<Uuid, serde_json::Value> = sqlx::query_as::<_, (Uuid, serde_json::Value)>(
        "SELECT pp.project_id, pp.doc FROM dbt.project_policy pp \
           JOIN dbt.projects p ON p.id = pp.project_id \
          WHERE p.workspace_id = $1 AND pp.project_id = ANY($2)",
    )
    .bind(ws)
    .bind(&projects)
    .fetch_all(&db.pool)
    .await
    .map_err(db_error)?
    .into_iter()
    .collect();
    let mut policies: HashMap<Uuid, DbtProjectPolicyDoc> = HashMap::new();
    for project in projects {
        policies.entry(project).or_insert_with(|| {
            let doc = docs
                .get(&project)
                .and_then(|d| serde_json::from_value(d.clone()).ok())
                .unwrap_or_else(crate::policy::default_policy);
            crate::policy::apply_floor(&doc, &floor).0
        });
    }
    let names: BTreeSet<String> = policies
        .values()
        .flat_map(|p| {
            p.owners
                .iter()
                .flat_map(|r| r.owners.iter())
                .chain(p.project_owners.iter())
        })
        .cloned()
        .collect();
    let names: Vec<String> = names.into_iter().collect();
    let specs = st.changes.resolve_owners(ws, &names).await?;
    let resolve = |names: &[String]| -> Vec<Uuid> {
        names
            .iter()
            .flat_map(|n| specs.get(n).into_iter().flatten().copied())
            .collect()
    };

    let mut facts: HashMap<Uuid, Vec<ReviewFact>> = HashMap::new();
    for r in rows {
        turns.take().await;
        let evals = crate::review_api::judge(
            &r.head_sha,
            &r.author_login,
            &authors_of(r),
            &may_review,
            reviews.remove(&r.id).unwrap_or_default(),
        );
        facts.insert(r.id, crate::review_api::review_facts(evals));
    }
    // The changed files matter only to owner rules, and those only once somebody approved.
    let approved: Vec<Uuid> = facts
        .iter()
        .filter(|(_, f)| f.iter().any(|f| f.counted && f.verdict == "approve"))
        .map(|(id, _)| *id)
        .collect();
    let mut files: HashMap<Uuid, Vec<String>> = HashMap::new();
    for (id, snapshot) in sqlx::query_as::<_, (Uuid, serde_json::Value)>(
        "SELECT s.cr_id, s.files FROM dbt.cr_snapshots s \
           JOIN dbt.change_requests c ON c.id = s.cr_id AND c.head_sha = s.head_sha \
          WHERE s.cr_id = ANY($1) AND s.verified",
    )
    .bind(&approved)
    .fetch_all(&db.pool)
    .await
    .map_err(db_error)?
    {
        turns.take().await;
        let snapshot: Vec<crate::gate_ops::SnapFile> =
            serde_json::from_value(snapshot).unwrap_or_default();
        files.insert(id, snapshot.into_iter().map(|f| f.path).collect());
    }

    let no_labels = BTreeMap::new();
    let mut out = HashMap::new();
    for r in rows {
        turns.take().await;
        let Some(policy) = policies.get(&r.project_id) else {
            continue;
        };
        let reviews = facts.remove(&r.id).unwrap_or_default();
        // The stored class holds for the head it was computed at; otherwise it is unknown.
        let class = r
            .change_class
            .as_deref()
            .filter(|_| r.class_head_sha.as_deref() == Some(r.head_sha.as_str()));
        let owners: Vec<Vec<Uuid>> = policy.owners.iter().map(|o| resolve(&o.owners)).collect();
        let requirements = review_requirements(&ReviewInputs {
            policy,
            raised: r.class_override.is_some() || class != Some("minor"),
            unclassified: r.class_override.is_none()
                && !matches!(class, Some("minor" | "model_extending")),
            reviews: &reviews,
            author_user: authors_of(r).first().copied(),
            files: files.get(&r.id).map(Vec::as_slice),
            owners: &owners,
            project_owner_users: &resolve(&policy.project_owners),
            owner_labels: &no_labels,
        });
        let counted = |v: &str| reviews.iter().any(|f| f.counted && f.verdict == v);
        let met = requirements.iter().all(|q| {
            matches!(
                q.status,
                DbtRequirementStatus::Met | DbtRequirementStatus::Skipped
            )
        });
        let verdict = if counted("changes_requested") {
            DbtPullRequestReview::ChangesRequested
        } else if met && counted("approve") {
            DbtPullRequestReview::Approved
        } else if r.status == "open" && !r.draft && !met {
            DbtPullRequestReview::Required
        } else {
            continue;
        };
        out.insert(r.id, verdict);
    }
    Ok(out)
}

async fn page(
    st: &DbtState,
    ctx: &WorkspaceContext,
    search: &PrSearch,
    cursor: Option<(DateTime<Utc>, Uuid)>,
    limit: i64,
) -> DbtResult<DbtPullRequestPage> {
    let ws = ctx.workspace_id.0;
    let me = ctx.principal.user_id.0;
    let db = &st.changes.db;
    let mut tx = begin_search(db).await?;
    let (mut rows, open, closed, mut review) = if let Some(wanted) = search.review {
        // The verdict is not a column: read every match of the other terms, then decide.
        let mut w = base_where(ws, me, search);
        add_review_needs(&mut w, wanted);
        let all: Vec<Row> = fetch(
            &mut tx,
            format!(
                "{ROW} {FROM} WHERE {} ORDER BY cr.created_at DESC, cr.id DESC",
                w.sql()
            ),
            w.binds,
        )
        .await?;
        tx.commit().await.map_err(sql_error)?;
        let refs: Vec<&Row> = all.iter().collect();
        let review = verdicts(st, ws, &refs).await?;
        let all: Vec<Row> = all
            .into_iter()
            .filter(|r| review.get(&r.id) == Some(&wanted))
            .collect();
        let open = all.iter().filter(|r| r.status == "open").count();
        let closed = all.len() - open;
        let rows: Vec<Row> = all
            .into_iter()
            .filter(|r| in_state(r, search))
            .filter(|r| cursor.is_none_or(|c| (r.created_at, r.id) < c))
            .take(limit as usize + 1)
            .collect();
        (rows, open as i64, closed as i64, review)
    } else {
        let mut w = base_where(ws, me, search);
        add_state(&mut w, search);
        if let Some((at, id)) = cursor {
            let at = w.bind(Bind::At(at));
            let id = w.bind(Bind::Uuid(id));
            w.and(format!("(cr.created_at, cr.id) < ({at}, {id})"));
        }
        let n = w.bind(Bind::I64(limit + 1));
        let rows: Vec<Row> = fetch(
            &mut tx,
            format!(
                "{ROW} {FROM} WHERE {} ORDER BY cr.created_at DESC, cr.id DESC LIMIT {n}",
                w.sql()
            ),
            w.binds,
        )
        .await?;
        let w = base_where(ws, me, search);
        let counts: Vec<(i64, i64)> = fetch(
            &mut tx,
            format!(
                "SELECT count(*) FILTER (WHERE cr.status = 'open'), \
                        count(*) FILTER (WHERE cr.status <> 'open') {FROM} WHERE {}",
                w.sql()
            ),
            w.binds,
        )
        .await?;
        tx.commit().await.map_err(sql_error)?;
        let (open, closed) = counts.first().copied().unwrap_or_default();
        (rows, open, closed, HashMap::new())
    };

    let more = rows.len() as i64 > limit;
    rows.truncate(limit as usize);
    let next_cursor = rows
        .last()
        .filter(|_| more)
        .map(|r| encode_cursor(ws, search, r.created_at, r.id));
    if search.review.is_none() {
        let refs: Vec<&Row> = rows.iter().collect();
        review = verdicts(st, ws, &refs).await?;
    }
    let ids: Vec<Uuid> = rows.iter().map(|r| r.id).collect();

    let ci: HashMap<Uuid, String> = sqlx::query_as::<_, (Uuid, String)>(
        "SELECT DISTINCT ON (r.cr_id) r.cr_id, r.status FROM dbt.ci_runs r \
           JOIN dbt.change_requests c ON c.id = r.cr_id AND c.head_sha = r.head_sha \
          WHERE r.cr_id = ANY($1) ORDER BY r.cr_id, r.queued_at DESC, r.id DESC",
    )
    .bind(&ids)
    .fetch_all(&db.pool)
    .await
    .map_err(db_error)?
    .into_iter()
    .collect();

    let reads_plans = egret_core::authz::require(&*st.pdp, ctx, DBT_PLAN_READ)
        .await
        .is_ok();
    let mut issues: HashMap<Uuid, Vec<DbtPlanningIssueRef>> = HashMap::new();
    if reads_plans {
        let links: Vec<(Uuid, i32)> = sqlx::query_as(
            "SELECT DISTINCT l.change_request_id, i.number FROM dbt.plan_links l \
               JOIN dbt.plan_issues i ON i.id = l.issue_id AND i.workspace_id = l.workspace_id \
              WHERE l.workspace_id = $1 AND l.change_request_id = ANY($2) \
                AND i.deleted_at IS NULL ORDER BY 1, 2",
        )
        .bind(ws)
        .bind(&ids)
        .fetch_all(&db.pool)
        .await
        .map_err(db_error)?;
        let numbers: Vec<i32> = links.iter().map(|(_, n)| *n).collect();
        let refs = read::load_issue_refs(db, ws, &numbers).await?;
        for (cr, number) in links {
            if let Some(r) = refs.get(&number) {
                issues.entry(cr).or_default().push(r.clone());
            }
        }
    }

    let items = rows
        .into_iter()
        .map(|r| DbtPullRequest {
            project: DbtPlanningProjectRef {
                id: r.project_id,
                name: r.project_name,
            },
            number: r.number,
            title: r.title,
            state: read::pull_state(&r.status, r.draft),
            author: DbtCrAuthor {
                user: r.author_user_id.map(|id| DbtUserRef {
                    id,
                    display_name: r.author_name.unwrap_or_default(),
                }),
                host_login: r.author_login,
            },
            created_at: r.created_at,
            merged_at: r.merged_at,
            closed_at: r.closed_at,
            review: review.get(&r.id).copied(),
            issues: reads_plans.then(|| issues.remove(&r.id).unwrap_or_default()),
            ci: crate::cr_api::ci_state(ci.get(&r.id).map(String::as_str)),
        })
        .collect();
    let count = |n: i64| i32::try_from(n).unwrap_or(i32::MAX);
    Ok(DbtPullRequestPage {
        items,
        next_cursor,
        open: count(open),
        closed: count(closed),
    })
}

#[utoipa::path(
    get,
    path = "/api/ws/{workspace}/dbt/change-requests",
    summary = "List the pull requests of the workspace",
    description = "All dbt projects of the workspace, newest first. `q` takes `is:open`, `is:closed` (includes merged), `is:merged`, `is:draft`, `author:`, `review:required|approved|changes-requested`, `project:`, `head:` and words; `#50` finds that pull request. `open` and `closed` count the search without its `is:` terms. Needs `dbt:cr:read`; `issues` is `null` without `dbt:plan:read`.",
    tag = "dbt",
    params(
        WorkspacePath,
        ("q" = Option<String>, Query, description = "Search text"),
        ("cursor" = Option<String>, Query, description = "`next_cursor` of the page before"),
        ("limit" = Option<i64>, Query, description = "1 to 100, default 25"),
    ),
    responses(
        (status = 200, description = "OK", body = DbtPullRequestPage),
        (status = 400, description = "`plan_search_invalid` (`details.term`), `invalid_cursor` or `invalid_input`", body = ErrorBody),
        (status = 401, description = "Not authenticated", body = ErrorBody),
        (status = 403, description = "Missing dbt:read or dbt:cr:read, or the dbt module is disabled for this workspace", body = ErrorBody),
        (status = 500, description = "Internal error", body = ErrorBody),
        (status = 503, description = "`plan_search_timeout`", body = ErrorBody),
    ),
)]
pub(crate) async fn list_pull_requests(
    State(st): State<DbtState>,
    WsContext(ctx): WsContext,
    RawQuery(raw): RawQuery,
) -> DbtResult<Json<DbtPullRequestPage>> {
    need_to(&st, &ctx, DBT_CR_READ, "list pull requests").await?;
    let query = pairs(raw);
    let search = parse(value(&query, "q").as_deref().unwrap_or_default())?;
    let limit = limit(&query)?;
    let ws: Uuid = ctx.workspace_id.0;
    let cursor = value(&query, "cursor")
        .map(|c| decode_cursor(ws, &search, &c))
        .transpose()?;
    // One limit for the whole request: the queries and the deciding of the review states.
    let limit_of_all = Duration::from_millis(search::SEARCH_TIMEOUT_MS);
    let page = tokio::time::timeout(limit_of_all, page(&st, &ctx, &search, cursor, limit))
        .await
        .map_err(|_| PlanError::SearchTimeout)??;
    Ok(Json(page))
}
