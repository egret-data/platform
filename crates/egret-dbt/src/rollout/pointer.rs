//! What an Airflow instance loads for a project, and who holds it: a deployment or a try.
//!
//! Lock order, for everything of Airflow deployments and tries: project, instance, pointer,
//! deployments by id, environment, try.

use chrono::{DateTime, Utc};
use egret_core::http::ApiError;
use egret_core::Error;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::error::DbtResult;

type Tx<'a> = Transaction<'a, Postgres>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Holder {
    Deployment(Uuid),
    Try(Uuid),
}

impl Holder {
    fn columns(self) -> (&'static str, Uuid) {
        match self {
            Self::Deployment(id) => ("deployment", id),
            Self::Try(id) => ("try", id),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Pointer {
    pub instance_id: Uuid,
    /// Phase `running` or `degraded`, desired `running`.
    pub instance_ready: bool,
    pub project_id: Uuid,
    pub environment_id: Uuid,
    pub version: Option<Uuid>,
    pub holder: Option<(Holder, DateTime<Utc>)>,
}

fn internal(e: sqlx::Error) -> crate::error::DbtApiError {
    ApiError::from(Error::Internal(e.into()))
}

type Row = (
    Option<Uuid>,
    Option<String>,
    Option<Uuid>,
    Option<DateTime<Utc>>,
);

/// Instance `FOR SHARE`, then pointer `FOR UPDATE`. `None`: the environment is not mapped.
/// The caller holds the project (`release_store::lock_project`).
pub async fn lock(tx: &mut Tx<'_>, project: Uuid, env: Uuid) -> DbtResult<Option<Pointer>> {
    let instance: Option<Uuid> = sqlx::query_scalar(
        "SELECT instance_id FROM airflow.pointers WHERE environment_id = $1 AND project_id = $2",
    )
    .bind(env)
    .bind(project)
    .fetch_optional(&mut **tx)
    .await
    .map_err(internal)?;
    let Some(instance_id) = instance else {
        return Ok(None);
    };
    let instance_ready: bool = sqlx::query_scalar(
        "SELECT phase IN ('running', 'degraded') AND desired = 'running' \
           FROM airflow.instances WHERE id = $1 FOR SHARE",
    )
    .bind(instance_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(internal)?;
    // Gone when the instance was removed while its lock was awaited.
    let row: Option<Row> = sqlx::query_as(
        "SELECT version, holder_kind, holder_id, held_since FROM airflow.pointers \
          WHERE instance_id = $1 AND project_id = $2 AND environment_id = $3 FOR UPDATE",
    )
    .bind(instance_id)
    .bind(project)
    .bind(env)
    .fetch_optional(&mut **tx)
    .await
    .map_err(internal)?;
    Ok(row.map(|(version, kind, id, since)| Pointer {
        instance_id,
        instance_ready,
        project_id: project,
        environment_id: env,
        version,
        holder: id.zip(since).map(|(id, since)| {
            let holder = match kind.as_deref() {
                Some("try") => Holder::Try(id),
                _ => Holder::Deployment(id),
            };
            (holder, since)
        }),
    }))
}

/// `false`: somebody else holds it. Taking what one holds already is `true`.
pub async fn take(tx: &mut Tx<'_>, p: &Pointer, by: &Holder) -> DbtResult<bool> {
    let (kind, id) = by.columns();
    let done = sqlx::query(
        "UPDATE airflow.pointers \
            SET holder_kind = $3, holder_id = $4, held_since = COALESCE(held_since, now()) \
          WHERE instance_id = $1 AND project_id = $2 \
            AND (holder_id IS NULL OR (holder_kind = $3 AND holder_id = $4))",
    )
    .bind(p.instance_id)
    .bind(p.project_id)
    .bind(kind)
    .bind(id)
    .execute(&mut **tx)
    .await
    .map_err(internal)?;
    Ok(done.rows_affected() == 1)
}

/// Nothing happens when `by` does not hold it.
pub async fn let_go(tx: &mut Tx<'_>, p: &Pointer, by: &Holder) -> DbtResult<()> {
    let (kind, id) = by.columns();
    sqlx::query(
        "UPDATE airflow.pointers SET holder_kind = NULL, holder_id = NULL, held_since = NULL \
          WHERE instance_id = $1 AND project_id = $2 AND holder_kind = $3 AND holder_id = $4",
    )
    .bind(p.instance_id)
    .bind(p.project_id)
    .bind(kind)
    .bind(id)
    .execute(&mut **tx)
    .await
    .map_err(internal)?;
    Ok(())
}
