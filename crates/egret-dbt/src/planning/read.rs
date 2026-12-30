//! Reads of the planning issue shapes (slice A10, T2a): the list item and the detail, with
//! a fixed number of queries whatever the number of issues. Pull request fields follow the
//! reader: `pull_requests` is `null` without `dbt:cr:read`, and `pull_requests_count` stays.

use std::collections::HashMap;

use chrono::{DateTime, NaiveDate, Utc};
use egret_core::WorkspaceContext;
use egret_dbt_api::*;
use egret_metastore::Db;
use uuid::Uuid;

use crate::error::DbtResult;
use crate::planning::errors::StoreError;
use crate::planning::people;
use crate::planning::store::{close_reason_of, issue_type_of, status_of};
use crate::routes::DbtState;
use crate::{DBT_CR_READ, DBT_ENVIRONMENT_READ, DBT_MANAGE, DBT_PLAN_WRITE};

/// What a reader may do and see; `cr` hides the pull request side, `env` the delivery stage.
#[derive(Debug, Clone, Copy)]
pub struct Reader {
    pub user: Uuid,
    pub manages: bool,
    pub write: bool,
    pub cr: bool,
    pub env: bool,
}

impl Reader {
    pub async fn for_ctx(st: &DbtState, ctx: &WorkspaceContext) -> DbtResult<Self> {
        let manages = egret_core::authz::require(&*st.pdp, ctx, DBT_MANAGE)
            .await
            .is_ok();
        let write = egret_core::authz::require(&*st.pdp, ctx, DBT_PLAN_WRITE)
            .await
            .is_ok();
        let cr = egret_core::authz::require(&*st.pdp, ctx, DBT_CR_READ)
            .await
            .is_ok();
        let env = egret_core::authz::require(&*st.pdp, ctx, DBT_ENVIRONMENT_READ)
            .await
            .is_ok();
        Ok(Self {
            user: ctx.principal.user_id.0,
            manages,
            write,
            cr,
            env,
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

fn pull_state(status: &str, draft: bool) -> DbtPlanningPullState {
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
                    cr.number, cr.title, cr.status, cr.draft, \
                    bool_or(l.source = 'description') AS from_description, w.slug \
             FROM dbt.plan_links l \
             JOIN dbt.projects p \
               ON p.id = l.project_id AND p.workspace_id = l.workspace_id \
             JOIN dbt.change_requests cr \
               ON cr.id = l.change_request_id AND cr.project_id = l.project_id \
             JOIN workspaces w ON w.id = l.workspace_id \
             WHERE l.workspace_id = $1 AND l.issue_id = ANY($2) \
             GROUP BY l.issue_id, p.id, p.name, cr.id, cr.number, cr.title, cr.status, \
                      cr.draft, w.slug \
             ORDER BY l.issue_id, cr.number",
            )
            .bind(ws)
            .bind(&ids)
            .fetch_all(&db.pool)
            .await
            .map_err(db_error)?;
            let mut lists: HashMap<Uuid, Vec<DbtPlanningPullRef>> = HashMap::new();
            for l in links {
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
                        delivery: None,
                        reverted_by: None,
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
            can_link: who.write && who.cr,
            can_create_branch: false,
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
    Ok(detail_from_row(who, row, children_ids, loaded))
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
