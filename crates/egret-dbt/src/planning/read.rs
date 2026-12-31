//! Reads of the planning issue shapes (slice A10, T2a): the list item and the detail, with
//! a fixed number of queries whatever the number of issues. Pull request fields follow the
//! reader: `pull_requests` is `null` without `dbt:cr:read`, and `pull_requests_count` stays.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, NaiveDate, Utc};
use egret_core::WorkspaceContext;
use egret_dbt_api::*;
use egret_metastore::Db;
use serde_json::Value;
use uuid::Uuid;

use crate::error::{DbtApiError, DbtResult};
use crate::planning::branches;
use crate::planning::errors::StoreError;
use crate::planning::people;
use crate::planning::store::{close_reason_of, issue_type_of, status_of};
use crate::planning::text::mentions_in_text;
use crate::routes::DbtState;
use crate::{DBT_CR_READ, DBT_DEVELOP, DBT_ENVIRONMENT_READ, DBT_MANAGE, DBT_PLAN_WRITE};

/// What a reader may do and see; `cr` hides the pull request side, `env` the delivery stage,
/// `github` says whether any dbt project of the workspace has a GitHub connection (needed to
/// create a branch or link a pull request).
#[derive(Debug, Clone, Copy)]
pub struct Reader {
    pub user: Uuid,
    pub manages: bool,
    pub write: bool,
    pub develop: bool,
    pub cr: bool,
    pub env: bool,
    pub github: bool,
}

impl Reader {
    pub async fn for_ctx(st: &DbtState, ctx: &WorkspaceContext) -> DbtResult<Self> {
        let manages = egret_core::authz::require(&*st.pdp, ctx, DBT_MANAGE)
            .await
            .is_ok();
        let write = egret_core::authz::require(&*st.pdp, ctx, DBT_PLAN_WRITE)
            .await
            .is_ok();
        let develop = egret_core::authz::require(&*st.pdp, ctx, DBT_DEVELOP)
            .await
            .is_ok();
        let cr = egret_core::authz::require(&*st.pdp, ctx, DBT_CR_READ)
            .await
            .is_ok();
        let env = egret_core::authz::require(&*st.pdp, ctx, DBT_ENVIRONMENT_READ)
            .await
            .is_ok();
        let github: bool = sqlx::query_scalar(
            "SELECT EXISTS ( \
               SELECT 1 FROM dbt.git_hosts h \
               JOIN dbt.projects p ON p.id = h.project_id \
               WHERE p.workspace_id = $1 AND h.kind = 'github')",
        )
        .bind(ctx.workspace_id.0)
        .fetch_one(&st.planning.db.pool)
        .await
        .map_err(|e| DbtApiError::from(StoreError::Db(e)))?;
        Ok(Self {
            user: ctx.principal.user_id.0,
            manages,
            write,
            develop,
            cr,
            env,
            github,
        })
    }
}

const ROW_SELECT: &str = "SELECT i.id, i.number, i.parent_id, p.number AS parent_number, \
    i.type, i.title, i.description, i.text_version, i.status, i.close_reason, i.closed_at, \
    i.closed_by, i.created_by, i.created_at, i.updated_at \
    FROM dbt.plan_issues i \
    LEFT JOIN dbt.plan_issues p \
      ON p.id = i.parent_id AND p.workspace_id = i.workspace_id AND p.deleted_at IS NULL";

#[derive(Debug, sqlx::FromRow)]
struct Row {
    id: Uuid,
    number: i32,
    parent_id: Option<Uuid>,
    parent_number: Option<i32>,
    #[sqlx(rename = "type")]
    r#type: Option<String>,
    title: String,
    description: String,
    text_version: i32,
    status: String,
    close_reason: Option<String>,
    closed_at: Option<DateTime<Utc>>,
    closed_by: Option<Uuid>,
    created_by: Option<Uuid>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(Debug, sqlx::FromRow)]
struct LabelRow {
    issue_id: Uuid,
    id: Uuid,
    name: String,
    color: String,
}

#[derive(Debug, sqlx::FromRow)]
struct MilestoneRow {
    issue_id: Uuid,
    id: Uuid,
    title: String,
    due_date: Option<NaiveDate>,
}

#[derive(Debug, sqlx::FromRow)]
struct LinkRow {
    issue_id: Uuid,
    project_id: Uuid,
    project_name: String,
    change_request_id: Uuid,
    number: i32,
    title: String,
    status: String,
    draft: bool,
    from_description: bool,
    slug: String,
}

fn db_error(e: sqlx::Error) -> StoreError {
    StoreError::Db(e)
}

fn label_color(s: &str) -> DbtPlanningLabelColor {
    use DbtPlanningLabelColor::*;
    match s {
        "red" => Red,
        "orange" => Orange,
        "yellow" => Yellow,
        "green" => Green,
        "teal" => Teal,
        "blue" => Blue,
        "purple" => Purple,
        _ => Gray,
    }
}

fn person(id: Uuid, name: &str) -> DbtPlanningPerson {
    DbtPlanningPerson {
        id,
        display_name: people::display_name(name),
        hint: None,
    }
}

pub(crate) fn pull_state(status: &str, draft: bool) -> DbtPlanningPullState {
    match status {
        "merged" => DbtPlanningPullState::Merged,
        "closed" => DbtPlanningPullState::Closed,
        _ if draft => DbtPlanningPullState::Draft,
        _ => DbtPlanningPullState::Open,
    }
}

/// A loaded issue together with its internal id, for the detail's parent and children.
struct Loaded {
    id: Uuid,
    issue: DbtPlanningIssue,
}

/// One page's or one detail's set of issues, in a fixed number of queries.
async fn load_all(
    db: &Db,
    ws: Uuid,
    who: &Reader,
    ids: &[Uuid],
) -> Result<Vec<Loaded>, StoreError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let sql = format!(
        "{ROW_SELECT} WHERE i.workspace_id = $1 AND i.id = ANY($2) AND i.deleted_at IS NULL \
         ORDER BY i.number"
    );
    let rows: Vec<Row> = sqlx::query_as::<_, Row>(sqlx::AssertSqlSafe(sql))
        .bind(ws)
        .bind(ids.to_vec())
        .fetch_all(&db.pool)
        .await
        .map_err(db_error)?;
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<Uuid> = rows.iter().map(|r| r.id).collect();

    let counts: HashMap<Uuid, (i32, i32)> = sqlx::query_as::<_, (Uuid, i32, i32)>(
        "SELECT parent_id, count(*)::int4, \
                count(*) FILTER (WHERE status = 'done')::int4 \
         FROM dbt.plan_issues \
         WHERE workspace_id = $1 AND parent_id = ANY($2) AND deleted_at IS NULL \
         GROUP BY parent_id",
    )
    .bind(ws)
    .bind(&ids)
    .fetch_all(&db.pool)
    .await
    .map_err(db_error)?
    .into_iter()
    .map(|(id, total, closed)| (id, (total, closed)))
    .collect();

    let mut user_ids: Vec<Uuid> = Vec::new();
    for r in &rows {
        for id in [r.created_by, r.closed_by].into_iter().flatten() {
            if !user_ids.contains(&id) {
                user_ids.push(id);
            }
        }
    }
    let users: HashMap<Uuid, String> =
        sqlx::query_as::<_, (Uuid, String)>("SELECT id, name FROM users WHERE id = ANY($1)")
            .bind(&user_ids)
            .fetch_all(&db.pool)
            .await
            .map_err(db_error)?
            .into_iter()
            .collect();

    let assignees: HashMap<Uuid, Vec<(Uuid, String)>> = sqlx::query_as::<_, (Uuid, Uuid, String)>(
        "SELECT a.issue_id, a.user_id, COALESCE(u.name, '') \
         FROM dbt.plan_assignees a \
         LEFT JOIN users u ON u.id = a.user_id \
         WHERE a.workspace_id = $1 AND a.issue_id = ANY($2) \
         ORDER BY a.issue_id, a.user_id",
    )
    .bind(ws)
    .bind(&ids)
    .fetch_all(&db.pool)
    .await
    .map_err(db_error)?
    .into_iter()
    .fold(
        HashMap::new(),
        |mut map: HashMap<Uuid, Vec<_>>, (issue, user, name)| {
            map.entry(issue).or_default().push((user, name));
            map
        },
    );

    let mut labels: HashMap<Uuid, Vec<DbtPlanningLabel>> = sqlx::query_as::<_, LabelRow>(
        "SELECT il.issue_id, l.id, l.name, l.color \
         FROM dbt.plan_issue_labels il \
         JOIN dbt.plan_labels l \
           ON l.id = il.label_id AND l.workspace_id = il.workspace_id \
         WHERE il.workspace_id = $1 AND il.issue_id = ANY($2) \
         ORDER BY il.issue_id, lower(l.name), l.id",
    )
    .bind(ws)
    .bind(&ids)
    .fetch_all(&db.pool)
    .await
    .map_err(db_error)?
    .into_iter()
    .fold(
        HashMap::new(),
        |mut map: HashMap<Uuid, Vec<DbtPlanningLabel>>, l| {
            map.entry(l.issue_id).or_default().push(DbtPlanningLabel {
                id: l.id,
                name: l.name,
                color: label_color(&l.color),
            });
            map
        },
    );

    let milestones: HashMap<Uuid, DbtPlanningMilestoneRef> = sqlx::query_as::<_, MilestoneRow>(
        "SELECT i.id AS issue_id, m.id, m.title, m.due_date \
         FROM dbt.plan_issues i \
         JOIN dbt.plan_milestones m \
           ON m.id = i.milestone_id AND m.workspace_id = i.workspace_id \
         WHERE i.workspace_id = $1 AND i.id = ANY($2)",
    )
    .bind(ws)
    .bind(&ids)
    .fetch_all(&db.pool)
    .await
    .map_err(db_error)?
    .into_iter()
    .map(|m| {
        (
            m.issue_id,
            DbtPlanningMilestoneRef {
                id: m.id,
                title: m.title,
                due_date: m.due_date,
            },
        )
    })
    .collect();

    let comments: HashMap<Uuid, i32> = sqlx::query_as::<_, (Uuid, i32)>(
        "SELECT issue_id, count(*)::int4 FROM dbt.plan_timeline \
         WHERE workspace_id = $1 AND issue_id = ANY($2) AND kind = 'comment' \
           AND deleted_at IS NULL \
         GROUP BY issue_id",
    )
    .bind(ws)
    .bind(&ids)
    .fetch_all(&db.pool)
    .await
    .map_err(db_error)?
    .into_iter()
    .collect();

    let (pull_lists, pull_counts): (HashMap<Uuid, Vec<DbtPlanningPullRef>>, HashMap<Uuid, i32>) =
        if who.cr {
            let links: Vec<LinkRow> = sqlx::query_as::<_, LinkRow>(
                "SELECT l.issue_id, p.id AS project_id, p.name AS project_name, \
                    l.change_request_id, cr.number, cr.title, cr.status, cr.draft, \
                    bool_or(l.source = 'description') AS from_description, w.slug \
             FROM dbt.plan_links l \
             JOIN dbt.projects p \
               ON p.id = l.project_id AND p.workspace_id = l.workspace_id \
             JOIN dbt.change_requests cr \
               ON cr.id = l.change_request_id AND cr.project_id = l.project_id \
             JOIN workspaces w ON w.id = l.workspace_id \
             WHERE l.workspace_id = $1 AND l.issue_id = ANY($2) \
             GROUP BY l.issue_id, l.change_request_id, p.id, p.name, cr.id, cr.number, \
                      cr.title, cr.status, cr.draft, w.slug \
             ORDER BY l.issue_id, cr.number",
            )
            .bind(ws)
            .bind(&ids)
            .fetch_all(&db.pool)
            .await
            .map_err(db_error)?;
            let stages = if who.env {
                let merged: Vec<(Uuid, Uuid)> = links
                    .iter()
                    .filter(|l| l.status == "merged")
                    .map(|l| (l.project_id, l.change_request_id))
                    .collect();
                crate::delivery::read::stages(db, ws, &merged)
                    .await
                    .map_err(db_error)?
            } else {
                HashMap::new()
            };
            let mut lists: HashMap<Uuid, Vec<DbtPlanningPullRef>> = HashMap::new();
            for l in links {
                let stage = stages.get(&l.change_request_id);
                let href =
                    crate::release_store::change_request_href(&l.slug, l.project_id, l.number);
                lists
                    .entry(l.issue_id)
                    .or_default()
                    .push(DbtPlanningPullRef {
                        project: DbtPlanningProjectRef {
                            id: l.project_id,
                            name: l.project_name,
                        },
                        number: l.number,
                        title: l.title,
                        state: pull_state(&l.status, l.draft),
                        delivery: stage.map(|s| s.delivery),
                        reverted_by: stage.and_then(|s| s.reverted_by),
                        from_description: l.from_description,
                        href,
                    });
            }
            let counts: HashMap<Uuid, i32> = lists
                .iter()
                .map(|(id, list)| (*id, list.len() as i32))
                .collect();
            (lists, counts)
        } else {
            let counts: HashMap<Uuid, i32> = sqlx::query_as::<_, (Uuid, i32)>(
                "SELECT issue_id, count(DISTINCT change_request_id)::int4 \
             FROM dbt.plan_links \
             WHERE workspace_id = $1 AND issue_id = ANY($2) \
             GROUP BY issue_id",
            )
            .bind(ws)
            .bind(&ids)
            .fetch_all(&db.pool)
            .await
            .map_err(db_error)?
            .into_iter()
            .collect();
            (HashMap::new(), counts)
        };

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let status = status_of(&row.status);
        let (total, closed) = counts.get(&row.id).copied().unwrap_or((0, 0));
        let people_of = |id: Option<Uuid>| -> Option<DbtPlanningPerson> {
            let id = id?;
            users.get(&id).map(|name| person(id, name))
        };
        let issue = DbtPlanningIssue {
            base: DbtPlanningIssueBase {
                r#ref: DbtPlanningIssueRef {
                    number: row.number,
                    key: format!("EG-{}", row.number),
                    title: row.title,
                    state: if status == DbtPlanningStatus::Done {
                        DbtPlanningIssueState::Closed
                    } else {
                        DbtPlanningIssueState::Open
                    },
                    close_reason: close_reason_of(row.close_reason.as_deref()),
                    status,
                },
                r#type: issue_type_of(row.r#type.as_deref()),
                sub_issues: DbtPlanningSubIssueCounts { total, closed },
                assignees: assignees
                    .get(&row.id)
                    .map(|list| {
                        list.iter()
                            .map(|(id, name)| person(*id, name))
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default(),
                labels: labels.remove(&row.id).unwrap_or_default(),
                milestone: milestones.get(&row.id).cloned(),
                author: people_of(row.created_by),
                closed_by: people_of(row.closed_by),
                closed_at: row.closed_at,
                pull_requests: if who.cr {
                    Some(pull_lists.get(&row.id).cloned().unwrap_or_default())
                } else {
                    None
                },
                pull_requests_count: pull_counts.get(&row.id).copied().unwrap_or(0),
                comments_count: comments.get(&row.id).copied().unwrap_or(0),
                created_at: row.created_at,
                updated_at: row.updated_at,
            },
            parent: row.parent_number,
        };
        out.push(Loaded { id: row.id, issue });
    }
    Ok(out)
}

/// The issues of `ids` (live ones of `ws`), by number.
pub async fn load_issues(
    db: &Db,
    ws: Uuid,
    who: &Reader,
    ids: &[Uuid],
) -> Result<Vec<DbtPlanningIssue>, StoreError> {
    Ok(load_all(db, ws, who, ids)
        .await?
        .into_iter()
        .map(|l| l.issue)
        .collect())
}

/// Issue references by number (live ones of `ws`), for enriching the pull request timeline's
/// `issue_linked` and `issue_unlinked` events.
pub async fn load_issue_refs(
    db: &Db,
    ws: Uuid,
    numbers: &[i32],
) -> Result<HashMap<i32, DbtPlanningIssueRef>, StoreError> {
    if numbers.is_empty() {
        return Ok(HashMap::new());
    }
    let rows: Vec<(i32, String, String, Option<String>)> = sqlx::query_as(
        "SELECT number, title, status, close_reason FROM dbt.plan_issues \
         WHERE workspace_id = $1 AND number = ANY($2) AND deleted_at IS NULL",
    )
    .bind(ws)
    .bind(numbers)
    .fetch_all(&db.pool)
    .await
    .map_err(db_error)?;
    Ok(rows
        .into_iter()
        .map(|(number, title, status, close_reason)| {
            let status = status_of(&status);
            (
                number,
                DbtPlanningIssueRef {
                    number,
                    key: format!("EG-{number}"),
                    title,
                    state: if status == DbtPlanningStatus::Done {
                        DbtPlanningIssueState::Closed
                    } else {
                        DbtPlanningIssueState::Open
                    },
                    close_reason: close_reason_of(close_reason.as_deref()),
                    status,
                },
            )
        })
        .collect())
}

fn detail_from_row(
    who: &Reader,
    row: Row,
    children_ids: Vec<Uuid>,
    loaded: Vec<Loaded>,
) -> DbtPlanningIssueDetail {
    let mut by_id: HashMap<Uuid, DbtPlanningIssue> =
        loaded.into_iter().map(|l| (l.id, l.issue)).collect();
    let me = by_id.remove(&row.id).expect("the issue itself was loaded");
    let parent = row.parent_id.and_then(|pid| {
        by_id.remove(&pid).map(|p| DbtPlanningParentRef {
            r#ref: p.base.r#ref,
            sub_issues: p.base.sub_issues,
        })
    });
    let mut children: Vec<DbtPlanningIssue> = children_ids
        .iter()
        .filter_map(|cid| by_id.remove(cid))
        .collect();
    children.sort_by_key(|c| c.base.r#ref.number);
    let can_delete = who.write && (row.created_by == Some(who.user) || who.manages);
    DbtPlanningIssueDetail {
        base: me.base,
        description: row.description,
        text_version: row.text_version,
        parent,
        children,
        branches: Vec::new(),
        mentions: Vec::new(),
        viewer: DbtPlanningViewer {
            can_edit: who.write,
            can_delete,
            can_link: who.write && who.cr && who.github,
            // The three below are filled in by `detail_for_row`, which can ask the database.
            can_create_branch: false,
            branch_projects: None,
            branch_name: None,
        },
    }
}

async fn detail_for_row(
    db: &Db,
    ws: Uuid,
    who: &Reader,
    row: Row,
) -> Result<DbtPlanningIssueDetail, StoreError> {
    let children_ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM dbt.plan_issues \
         WHERE workspace_id = $1 AND parent_id = $2 AND deleted_at IS NULL \
         ORDER BY number ASC LIMIT 100",
    )
    .bind(ws)
    .bind(row.id)
    .fetch_all(&db.pool)
    .await
    .map_err(db_error)?;
    let mut ids = vec![row.id];
    ids.extend(children_ids.iter().copied());
    if let Some(pid) = row.parent_id {
        ids.push(pid);
    }
    let loaded = load_all(db, ws, who, &ids).await?;
    let issue = row.id;
    let mut detail = detail_from_row(who, row, children_ids, loaded);
    let named = mentions_in_text(&detail.description);
    let names = people::member_names(&db.pool, ws, &named)
        .await
        .map_err(db_error)?;
    detail.mentions = people::mentioned(&named, &names);
    if who.cr {
        detail.branches = branches::of_issue(db, ws, issue).await?;
    }
    if who.write && who.develop && who.cr {
        let projects = branches::connected_projects(db, ws).await?;
        detail.viewer.can_create_branch = !projects.is_empty();
        detail.viewer.branch_projects = Some(projects);
        detail.viewer.branch_name = Some(branches::default_name(
            detail.base.r#ref.number,
            &detail.base.r#ref.title,
        ));
    }
    Ok(detail)
}

/// The detail of the issue with this number; `StoreError::NotFound` for unknown, deleted or
/// another workspace.
pub async fn load_detail_by_number(
    db: &Db,
    ws: Uuid,
    number: i32,
    who: &Reader,
) -> Result<DbtPlanningIssueDetail, StoreError> {
    let sql = format!(
        "{ROW_SELECT} WHERE i.workspace_id = $1 AND i.number = $2 AND i.deleted_at IS NULL"
    );
    let row: Option<Row> = sqlx::query_as::<_, Row>(sqlx::AssertSqlSafe(sql))
        .bind(ws)
        .bind(number)
        .fetch_optional(&db.pool)
        .await
        .map_err(db_error)?;
    let Some(row) = row else {
        return Err(StoreError::NotFound);
    };
    detail_for_row(db, ws, who, row).await
}

// ── Timeline ─────────────────────────────────────────────────────────────────

#[derive(Debug, sqlx::FromRow)]
struct TimelineRow {
    id: Uuid,
    issue_id: Uuid,
    kind: String,
    actor: Option<Uuid>,
    event: Option<String>,
    data: Option<sqlx::types::Json<Value>>,
    body_md: Option<String>,
    created_at: DateTime<Utc>,
    edited_at: Option<DateTime<Utc>>,
    deleted_at: Option<DateTime<Utc>>,
}

fn timeline_event(name: &str) -> Option<DbtPlanningTimelineEvent> {
    use DbtPlanningTimelineEvent::*;
    Some(match name {
        "labeled" => Labeled,
        "unlabeled" => Unlabeled,
        "assigned" => Assigned,
        "unassigned" => Unassigned,
        "type_changed" => TypeChanged,
        "milestone_changed" => MilestoneChanged,
        "status_changed" => StatusChanged,
        "renamed" => Renamed,
        "description_edited" => DescriptionEdited,
        "parent_changed" => ParentChanged,
        "sub_issue_added" => SubIssueAdded,
        "sub_issue_removed" => SubIssueRemoved,
        "closed" => Closed,
        "reopened" => Reopened,
        "pull_request_linked" => PullRequestLinked,
        "pull_request_unlinked" => PullRequestUnlinked,
        "branch_created" => BranchCreated,
        "branch_removed" => BranchRemoved,
        _ => return None,
    })
}

fn value_str(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str).map(str::to_string)
}

fn value_uuid(v: Option<&Value>) -> Option<Uuid> {
    v.and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok())
}

fn value_i64(v: Option<&Value>) -> Option<i64> {
    v.and_then(|x| {
        x.as_i64()
            .or_else(|| x.as_str().and_then(|s| s.parse().ok()))
    })
}

#[derive(Debug, Clone)]
struct CrInfo {
    id: Uuid,
    title: String,
    status: String,
    draft: bool,
}

struct TimelineCtx {
    users: HashMap<Uuid, String>,
    labels: HashMap<Uuid, DbtPlanningLabel>,
    milestones: HashMap<Uuid, DbtPlanningMilestoneRef>,
    issues: HashMap<Uuid, DbtPlanningIssueRef>,
    projects: HashMap<Uuid, String>,
    crs: HashMap<(Uuid, i32), CrInfo>,
    description_links: HashSet<(Uuid, Uuid)>,
    slug: String,
}

impl TimelineCtx {
    fn person_of(&self, id: Uuid) -> Option<DbtPlanningPerson> {
        self.users.get(&id).map(|name| person(id, name))
    }

    fn pull_ref(&self, project_id: Uuid, number: i32) -> Option<DbtPlanningPullRef> {
        let cr = self.crs.get(&(project_id, number))?;
        let project_name = self.projects.get(&project_id)?;
        let from_description = self.description_links.contains(&(project_id, cr.id));
        let href = crate::release_store::change_request_href(&self.slug, project_id, number);
        Some(DbtPlanningPullRef {
            project: DbtPlanningProjectRef {
                id: project_id,
                name: project_name.clone(),
            },
            number,
            title: cr.title.clone(),
            state: pull_state(&cr.status, cr.draft),
            delivery: None,
            reverted_by: None,
            from_description,
            href,
        })
    }
}

/// Loads everything the entries name in a fixed number of queries, whatever the page size.
async fn load_timeline_ctx(
    db: &Db,
    ws: Uuid,
    issue_id: Uuid,
    rows: &[TimelineRow],
) -> Result<TimelineCtx, StoreError> {
    let mut user_ids: Vec<Uuid> = Vec::new();
    let mut label_ids: Vec<Uuid> = Vec::new();
    let mut milestone_ids: Vec<Uuid> = Vec::new();
    let mut issue_ids: Vec<Uuid> = Vec::new();
    let mut project_ids: Vec<Uuid> = Vec::new();
    let mut cr_pairs: Vec<(Uuid, i32)> = Vec::new();
    let push = |list: &mut Vec<Uuid>, id: Option<Uuid>| {
        if let Some(id) = id {
            if !list.contains(&id) {
                list.push(id);
            }
        }
    };
    for row in rows {
        push(&mut user_ids, row.actor);
        let Some(data) = row.data.as_ref().map(|j| &j.0) else {
            continue;
        };
        push(&mut user_ids, value_uuid(data.get("user_id")));
        push(&mut label_ids, value_uuid(data.get("label_id")));
        match row.event.as_deref() {
            Some("milestone_changed") => {
                push(&mut milestone_ids, value_uuid(data.get("from")));
                push(&mut milestone_ids, value_uuid(data.get("to")));
            }
            Some("sub_issue_added") | Some("sub_issue_removed") => {
                push(&mut issue_ids, value_uuid(data.get("issue_id")));
            }
            Some("closed")
            | Some("pull_request_linked")
            | Some("pull_request_unlinked")
            | Some("branch_created")
            | Some("branch_removed") => {
                if let Some(pid) = value_uuid(data.get("project_id")) {
                    push(&mut project_ids, Some(pid));
                    match row.event.as_deref() {
                        Some("branch_created") | Some("branch_removed") => {}
                        _ => {
                            if let Some(number) = value_i64(data.get("change_request")) {
                                let pair = (pid, number as i32);
                                if !cr_pairs.contains(&pair) {
                                    cr_pairs.push(pair);
                                }
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }

    let users: HashMap<Uuid, String> =
        sqlx::query_as::<_, (Uuid, String)>("SELECT id, name FROM users WHERE id = ANY($1)")
            .bind(&user_ids)
            .fetch_all(&db.pool)
            .await
            .map_err(db_error)?
            .into_iter()
            .collect();

    let labels: HashMap<Uuid, DbtPlanningLabel> = sqlx::query_as::<_, LabelRow>(
        "SELECT id AS issue_id, id, name, color FROM dbt.plan_labels \
         WHERE workspace_id = $1 AND id = ANY($2)",
    )
    .bind(ws)
    .bind(&label_ids)
    .fetch_all(&db.pool)
    .await
    .map_err(db_error)?
    .into_iter()
    .map(|l| {
        (
            l.id,
            DbtPlanningLabel {
                id: l.id,
                name: l.name,
                color: label_color(&l.color),
            },
        )
    })
    .collect();

    let milestones: HashMap<Uuid, DbtPlanningMilestoneRef> =
        sqlx::query_as::<_, (Uuid, String, Option<NaiveDate>)>(
            "SELECT id, title, due_date FROM dbt.plan_milestones \
             WHERE workspace_id = $1 AND id = ANY($2)",
        )
        .bind(ws)
        .bind(&milestone_ids)
        .fetch_all(&db.pool)
        .await
        .map_err(db_error)?
        .into_iter()
        .map(|(id, title, due_date)| {
            (
                id,
                DbtPlanningMilestoneRef {
                    id,
                    title,
                    due_date,
                },
            )
        })
        .collect();

    let issues: HashMap<Uuid, DbtPlanningIssueRef> =
        sqlx::query_as::<_, (Uuid, i32, String, String, Option<String>)>(
            "SELECT id, number, title, status, close_reason FROM dbt.plan_issues \
             WHERE workspace_id = $1 AND id = ANY($2) AND deleted_at IS NULL",
        )
        .bind(ws)
        .bind(&issue_ids)
        .fetch_all(&db.pool)
        .await
        .map_err(db_error)?
        .into_iter()
        .map(|(id, number, title, status, close_reason)| {
            let status = status_of(&status);
            (
                id,
                DbtPlanningIssueRef {
                    number,
                    key: format!("EG-{number}"),
                    title,
                    state: if status == DbtPlanningStatus::Done {
                        DbtPlanningIssueState::Closed
                    } else {
                        DbtPlanningIssueState::Open
                    },
                    close_reason: close_reason_of(close_reason.as_deref()),
                    status,
                },
            )
        })
        .collect();

    let projects: HashMap<Uuid, String> = sqlx::query_as::<_, (Uuid, String)>(
        "SELECT id, name FROM dbt.projects WHERE workspace_id = $1 AND id = ANY($2)",
    )
    .bind(ws)
    .bind(&project_ids)
    .fetch_all(&db.pool)
    .await
    .map_err(db_error)?
    .into_iter()
    .collect();

    let (pair_projects, pair_numbers): (Vec<Uuid>, Vec<i32>) = cr_pairs.iter().copied().unzip();
    let crs: HashMap<(Uuid, i32), CrInfo> =
        sqlx::query_as::<_, (Uuid, Uuid, i32, String, String, bool)>(
            "SELECT cr.id, cr.project_id, cr.number, cr.title, cr.status, cr.draft \
         FROM dbt.change_requests cr \
         JOIN dbt.projects p ON p.id = cr.project_id AND p.workspace_id = $3 \
         JOIN unnest($1::uuid[], $2::int4[]) AS t(project_id, number) \
           ON cr.project_id = t.project_id AND cr.number = t.number",
        )
        .bind(&pair_projects)
        .bind(&pair_numbers)
        .bind(ws)
        .fetch_all(&db.pool)
        .await
        .map_err(db_error)?
        .into_iter()
        .map(|(id, project_id, number, title, status, draft)| {
            (
                (project_id, number),
                CrInfo {
                    id,
                    title,
                    status,
                    draft,
                },
            )
        })
        .collect();

    let description_links: HashSet<(Uuid, Uuid)> = sqlx::query_as::<_, (Uuid, Uuid)>(
        "SELECT project_id, change_request_id FROM dbt.plan_links \
             WHERE workspace_id = $1 AND issue_id = $2 AND source = 'description'",
    )
    .bind(ws)
    .bind(issue_id)
    .fetch_all(&db.pool)
    .await
    .map_err(db_error)?
    .into_iter()
    .collect();

    let slug: String = sqlx::query_scalar("SELECT slug FROM workspaces WHERE id = $1")
        .bind(ws)
        .fetch_one(&db.pool)
        .await
        .map_err(db_error)?;

    Ok(TimelineCtx {
        users,
        labels,
        milestones,
        issues,
        projects,
        crs,
        description_links,
        slug,
    })
}

async fn build_timeline_entries(
    db: &Db,
    ws: Uuid,
    issue_id: Uuid,
    rows: Vec<TimelineRow>,
    who: &Reader,
) -> Result<Vec<DbtPlanningTimelineEntry>, StoreError> {
    let ctx = load_timeline_ctx(db, ws, issue_id, &rows).await?;
    let named: Vec<Vec<Uuid>> = rows
        .iter()
        .map(|row| match (&row.body_md, row.deleted_at) {
            (Some(body), None) if row.kind == "comment" => mentions_in_text(body),
            _ => Vec::new(),
        })
        .collect();
    let names = people::member_names(&db.pool, ws, &named.concat())
        .await
        .map_err(db_error)?;
    let mut entries = Vec::with_capacity(rows.len());
    for (row, named) in rows.into_iter().zip(named) {
        let deleted = row.deleted_at.is_some();
        let actor = row.actor.and_then(|id| ctx.person_of(id));
        if row.kind == "comment" {
            let own = row.actor == Some(who.user);
            entries.push(DbtPlanningTimelineEntry {
                id: row.id,
                kind: DbtPlanningTimelineKind::Comment,
                actor,
                event: None,
                data: None,
                pull_request: None,
                body_md: if deleted { None } else { row.body_md.clone() },
                mentions: people::mentioned(&named, &names),
                created_at: row.created_at,
                edited_at: row.edited_at,
                deleted,
                can_edit: !deleted && who.write && own,
                can_delete: !deleted && who.write && (own || who.manages),
            });
            continue;
        }
        let Some(ev_name) = row.event.as_deref() else {
            continue;
        };
        let Some(ev) = timeline_event(ev_name) else {
            continue;
        };
        let raw = row.data.as_ref().map(|j| &j.0);
        let project_id = value_uuid(raw.and_then(|d| d.get("project_id")));
        let cr_number = value_i64(raw.and_then(|d| d.get("change_request"))).map(|n| n as i32);
        let by_pull_request =
            ev == DbtPlanningTimelineEvent::Closed && project_id.is_some() && cr_number.is_some();
        let mut data = DbtPlanningEventData {
            by_pull_request,
            ..Default::default()
        };
        let of_branch = matches!(
            ev,
            DbtPlanningTimelineEvent::BranchCreated | DbtPlanningTimelineEvent::BranchRemoved
        );
        if who.cr && of_branch {
            if let Some(pid) = project_id {
                data.branch = ctx.projects.get(&pid).map(|name| DbtPlanningEventBranch {
                    project: DbtPlanningProjectRef {
                        id: pid,
                        name: name.clone(),
                    },
                    name: value_str(raw.and_then(|d| d.get("name"))).unwrap_or_default(),
                });
            }
        }
        let mut pull_request = None;
        match ev {
            DbtPlanningTimelineEvent::Labeled | DbtPlanningTimelineEvent::Unlabeled => {
                data.label = value_uuid(raw.and_then(|d| d.get("label_id")))
                    .and_then(|id| ctx.labels.get(&id).cloned());
            }
            DbtPlanningTimelineEvent::Assigned | DbtPlanningTimelineEvent::Unassigned => {
                data.person =
                    value_uuid(raw.and_then(|d| d.get("user_id"))).and_then(|id| ctx.person_of(id));
            }
            DbtPlanningTimelineEvent::TypeChanged
            | DbtPlanningTimelineEvent::StatusChanged
            | DbtPlanningTimelineEvent::Renamed => {
                data.from = value_str(raw.and_then(|d| d.get("from")));
                data.to = value_str(raw.and_then(|d| d.get("to")));
            }
            DbtPlanningTimelineEvent::DescriptionEdited => {
                data.from = value_i64(raw.and_then(|d| d.get("from"))).map(|n| n.to_string());
                data.to = value_i64(raw.and_then(|d| d.get("to"))).map(|n| n.to_string());
            }
            DbtPlanningTimelineEvent::ParentChanged => {
                data.from = value_i64(raw.and_then(|d| d.get("from"))).map(|n| format!("EG-{n}"));
                data.to = value_i64(raw.and_then(|d| d.get("to"))).map(|n| format!("EG-{n}"));
            }
            DbtPlanningTimelineEvent::MilestoneChanged => {
                data.milestone_from = value_uuid(raw.and_then(|d| d.get("from")))
                    .and_then(|id| ctx.milestones.get(&id).cloned());
                data.milestone_to = value_uuid(raw.and_then(|d| d.get("to")))
                    .and_then(|id| ctx.milestones.get(&id).cloned());
            }
            DbtPlanningTimelineEvent::SubIssueAdded | DbtPlanningTimelineEvent::SubIssueRemoved => {
                data.issue = value_uuid(raw.and_then(|d| d.get("issue_id")))
                    .and_then(|id| ctx.issues.get(&id).cloned());
            }
            DbtPlanningTimelineEvent::Closed => {
                data.reason =
                    close_reason_of(value_str(raw.and_then(|d| d.get("reason"))).as_deref());
            }
            DbtPlanningTimelineEvent::Reopened => {}
            DbtPlanningTimelineEvent::PullRequestLinked
            | DbtPlanningTimelineEvent::PullRequestUnlinked
            | DbtPlanningTimelineEvent::BranchCreated
            | DbtPlanningTimelineEvent::BranchRemoved => {}
        }
        if who.cr {
            if let (Some(pid), Some(number)) = (project_id, cr_number) {
                if !of_branch {
                    pull_request = ctx.pull_ref(pid, number);
                }
            }
        }
        entries.push(DbtPlanningTimelineEntry {
            id: row.id,
            kind: DbtPlanningTimelineKind::Event,
            actor,
            event: Some(ev),
            data: Some(data),
            pull_request,
            body_md: None,
            mentions: Vec::new(),
            created_at: row.created_at,
            edited_at: row.edited_at,
            deleted: false,
            can_edit: false,
            can_delete: false,
        });
    }
    Ok(entries)
}

/// One page of an issue's timeline, oldest first. A cursor is the `(created_at, id)` of the
/// last entry of the previous page, so entries arriving between pages don't shift it.
/// Without `dbt:cr:read` the pull request and branch events are left out in the query, so
/// pages stay full; `closed` stays with `by_pull_request` and `pull_request: null`.
pub async fn load_timeline(
    db: &Db,
    ws: Uuid,
    number: i32,
    who: &Reader,
    cursor: Option<(DateTime<Utc>, Uuid)>,
    limit: i64,
) -> Result<DbtPlanningTimelinePage, StoreError> {
    let issue_id: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM dbt.plan_issues \
         WHERE workspace_id = $1 AND number = $2 AND deleted_at IS NULL",
    )
    .bind(ws)
    .bind(number)
    .fetch_optional(&db.pool)
    .await
    .map_err(db_error)?;
    let Some(issue_id) = issue_id else {
        return Err(StoreError::NotFound);
    };
    let (cursor_at, cursor_id) = match cursor {
        Some((at, id)) => (Some(at), Some(id)),
        None => (None, None),
    };
    let rows: Vec<TimelineRow> = sqlx::query_as(
        "SELECT id, issue_id, kind, actor, event, data, body_md, created_at, edited_at, \
                deleted_at \
         FROM dbt.plan_timeline \
         WHERE workspace_id = $1 AND issue_id = $2 \
           AND ($3::timestamptz IS NULL OR (created_at, id) > ($3, $4)) \
           AND ($5 OR kind = 'comment' \
                OR event NOT IN ('pull_request_linked', 'pull_request_unlinked', \
                                 'branch_created', 'branch_removed')) \
         ORDER BY created_at ASC, id ASC \
         LIMIT $6",
    )
    .bind(ws)
    .bind(issue_id)
    .bind(cursor_at)
    .bind(cursor_id)
    .bind(who.cr)
    .bind(limit + 1)
    .fetch_all(&db.pool)
    .await
    .map_err(db_error)?;

    let has_more = rows.len() as i64 > limit;
    let mut rows = rows;
    if has_more {
        rows.truncate(limit as usize);
    }
    let next_cursor = if has_more {
        rows.last()
            .map(|r| format!("{}.{}", r.created_at.timestamp_micros(), r.id))
    } else {
        None
    };
    let items = build_timeline_entries(db, ws, issue_id, rows, who).await?;
    Ok(DbtPlanningTimelinePage { items, next_cursor })
}

/// One comment entry by id (for the create and edit answers).
pub async fn load_comment_entry(
    db: &Db,
    ws: Uuid,
    id: Uuid,
    who: &Reader,
) -> Result<DbtPlanningTimelineEntry, StoreError> {
    let row: Option<TimelineRow> = sqlx::query_as(
        "SELECT t.id, t.issue_id, t.kind, t.actor, t.event, t.data, t.body_md, t.created_at, \
                t.edited_at, t.deleted_at \
         FROM dbt.plan_timeline t \
         JOIN dbt.plan_issues i \
           ON i.id = t.issue_id AND i.workspace_id = t.workspace_id \
         WHERE t.workspace_id = $1 AND t.id = $2 AND t.kind = 'comment' \
           AND i.deleted_at IS NULL",
    )
    .bind(ws)
    .bind(id)
    .fetch_optional(&db.pool)
    .await
    .map_err(db_error)?;
    let Some(row) = row else {
        return Err(StoreError::NotFound);
    };
    let issue_id = row.issue_id;
    let mut entries = build_timeline_entries(db, ws, issue_id, vec![row], who).await?;
    entries.pop().ok_or(StoreError::NotFound)
}

/// The detail of the issue with this id; `StoreError::NotFound` when it no longer exists.
pub async fn load_detail_by_id(
    db: &Db,
    ws: Uuid,
    id: Uuid,
    who: &Reader,
) -> Result<DbtPlanningIssueDetail, StoreError> {
    let sql =
        format!("{ROW_SELECT} WHERE i.workspace_id = $1 AND i.id = $2 AND i.deleted_at IS NULL");
    let row: Option<Row> = sqlx::query_as::<_, Row>(sqlx::AssertSqlSafe(sql))
        .bind(ws)
        .bind(id)
        .fetch_optional(&db.pool)
        .await
        .map_err(db_error)?;
    let Some(row) = row else {
        return Err(StoreError::NotFound);
    };
    detail_for_row(db, ws, who, row).await
}
