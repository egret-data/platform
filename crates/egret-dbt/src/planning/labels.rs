//! Labels of the planning slice (spec 9.1 operations 12 to 15): the store writes
//! `dbt.plan_labels` and removes rows of `dbt.plan_issue_labels`.
//!
//! Lock order (spec 4.3): `plan_workspaces` first, then the issues by number, then the label.
//! Every query names `workspace_id`, also when it looks up by a unique id.

use egret_dbt_api::{DbtPlanningLabel, DbtPlanningLabelColor};
use egret_metastore::Db;
use serde_json::json;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::planning::errors::{PlanError, StoreError};
use crate::planning::store;
use crate::planning::{rules, tree};

/// Labels of one workspace.
pub const MAX_LABELS: i64 = 200;

pub(crate) fn color_str(c: DbtPlanningLabelColor) -> &'static str {
    use DbtPlanningLabelColor::*;
    match c {
        Gray => "gray",
        Red => "red",
        Orange => "orange",
        Yellow => "yellow",
        Green => "green",
        Teal => "teal",
        Blue => "blue",
        Purple => "purple",
    }
}

pub(crate) fn color_of(s: &str) -> DbtPlanningLabelColor {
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

fn unique_to_exists(e: sqlx::Error) -> StoreError {
    if let sqlx::Error::Database(db) = &e {
        if db.code().as_deref() == Some("23505") {
            return PlanError::LabelExists.into();
        }
    }
    StoreError::Db(e)
}

/// A partial label update; absent fields stay unchanged.
#[derive(Debug, Clone, Default)]
pub struct LabelPatch {
    pub name: Option<String>,
    pub color: Option<DbtPlanningLabelColor>,
}

/// The labels of the workspace, by name (case-insensitive), then id.
pub async fn list(db: &Db, ws: Uuid) -> Result<Vec<DbtPlanningLabel>, StoreError> {
    let rows: Vec<(Uuid, String, String)> = sqlx::query_as(
        "SELECT id, name, color FROM dbt.plan_labels \
         WHERE workspace_id = $1 ORDER BY lower(name), id",
    )
    .bind(ws)
    .fetch_all(&db.pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, name, color)| DbtPlanningLabel {
            id,
            name,
            color: color_of(&color),
        })
        .collect())
}

/// Creates a label under the workspace lock: the 200 limit and the name (any case) are
/// checked after waiting, so two creates at 199 or with the same name cannot both pass.
pub async fn create(
    tx: &mut PgConnection,
    ws: Uuid,
    name: &str,
    color: Option<DbtPlanningLabelColor>,
) -> Result<DbtPlanningLabel, StoreError> {
    let name = rules::clean_label_name(name)?;
    let _lock = tree::lock_tree(&mut *tx, ws).await?;
    let total: i64 =
        sqlx::query_scalar("SELECT count(*) FROM dbt.plan_labels WHERE workspace_id = $1")
            .bind(ws)
            .fetch_one(&mut *tx)
            .await?;
    if total >= MAX_LABELS {
        return Err(PlanError::LimitReached.into());
    }
    let exists: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM dbt.plan_labels WHERE workspace_id = $1 AND lower(name) = lower($2)",
    )
    .bind(ws)
    .bind(&name)
    .fetch_optional(&mut *tx)
    .await?;
    if exists.is_some() {
        return Err(PlanError::LabelExists.into());
    }
    let color = color.unwrap_or(DbtPlanningLabelColor::Gray);
    let (id, name, color): (Uuid, String, String) = sqlx::query_as(
        "INSERT INTO dbt.plan_labels (workspace_id, name, color) VALUES ($1, $2, $3) \
         RETURNING id, name, color",
    )
    .bind(ws)
    .bind(&name)
    .bind(color_str(color))
    .fetch_one(&mut *tx)
    .await
    .map_err(unique_to_exists)?;
    Ok(DbtPlanningLabel {
        id,
        name,
        color: color_of(&color),
    })
}

/// Renames or recolours a label; returns the label and the field names that changed.
pub async fn update(
    tx: &mut PgConnection,
    ws: Uuid,
    id: Uuid,
    patch: LabelPatch,
) -> Result<(DbtPlanningLabel, Vec<&'static str>), StoreError> {
    let new_name = match &patch.name {
        Some(name) => Some(rules::clean_label_name(name)?),
        None => None,
    };
    let _lock = tree::lock_tree(&mut *tx, ws).await?;
    let cur: Option<(String, String)> = sqlx::query_as(
        "SELECT name, color FROM dbt.plan_labels \
         WHERE workspace_id = $1 AND id = $2 FOR UPDATE",
    )
    .bind(ws)
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((cur_name, cur_color)) = cur else {
        return Err(StoreError::NotFound);
    };

    let mut changed: Vec<&'static str> = Vec::new();
    let name = match new_name {
        Some(name) if name != cur_name => {
            let clash: Option<Uuid> = sqlx::query_scalar(
                "SELECT id FROM dbt.plan_labels \
                 WHERE workspace_id = $1 AND lower(name) = lower($2) AND id <> $3",
            )
            .bind(ws)
            .bind(&name)
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?;
            if clash.is_some() {
                return Err(PlanError::LabelExists.into());
            }
            changed.push("name");
            name
        }
        _ => cur_name.clone(),
    };
    let color = match patch.color {
        Some(color) if color_str(color) != cur_color => {
            changed.push("color");
            color
        }
        _ => color_of(&cur_color),
    };
    if changed.is_empty() {
        return Ok((DbtPlanningLabel { id, name, color }, changed));
    }
    let (name, color): (String, String) = sqlx::query_as(
        "UPDATE dbt.plan_labels SET name = $3, color = $4 \
         WHERE workspace_id = $1 AND id = $2 RETURNING name, color",
    )
    .bind(ws)
    .bind(id)
    .bind(&name)
    .bind(color_str(color))
    .fetch_one(&mut *tx)
    .await
    .map_err(unique_to_exists)?;
    Ok((
        DbtPlanningLabel {
            id,
            name,
            color: color_of(&color),
        },
        changed,
    ))
}

/// Deletes a label: its issues keep their place, lose the link and get one `unlabeled` event
/// each. The issues are locked by number and the label last.
pub async fn delete(tx: &mut PgConnection, ws: Uuid, by: Uuid, id: Uuid) -> Result<(), StoreError> {
    let _lock = tree::lock_tree(&mut *tx, ws).await?;
    let issues: Vec<(Uuid, i32)> = sqlx::query_as(
        "SELECT i.id, i.number FROM dbt.plan_issues i \
           JOIN dbt.plan_issue_labels il \
             ON il.issue_id = i.id AND il.workspace_id = i.workspace_id \
          WHERE i.workspace_id = $1 AND il.label_id = $2 AND i.deleted_at IS NULL \
          ORDER BY i.number \
          FOR NO KEY UPDATE OF i",
    )
    .bind(ws)
    .bind(id)
    .fetch_all(&mut *tx)
    .await?;
    let found: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM dbt.plan_labels WHERE workspace_id = $1 AND id = $2 FOR UPDATE",
    )
    .bind(ws)
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    if found.is_none() {
        return Err(StoreError::NotFound);
    }
    sqlx::query("DELETE FROM dbt.plan_issue_labels WHERE workspace_id = $1 AND label_id = $2")
        .bind(ws)
        .bind(id)
        .execute(&mut *tx)
        .await?;
    let ids: Vec<Uuid> = issues.iter().map(|(i, _)| *i).collect();
    for issue in &ids {
        store::event(
            &mut *tx,
            ws,
            *issue,
            Some(by),
            "unlabeled",
            json!({ "label_id": id }),
        )
        .await?;
    }
    if !ids.is_empty() {
        sqlx::query(
            "UPDATE dbt.plan_issues SET updated_at = now() \
             WHERE workspace_id = $1 AND id = ANY($2)",
        )
        .bind(ws)
        .bind(&ids)
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query("DELETE FROM dbt.plan_labels WHERE workspace_id = $1 AND id = $2")
        .bind(ws)
        .bind(id)
        .execute(&mut *tx)
        .await?;
    Ok(())
}
