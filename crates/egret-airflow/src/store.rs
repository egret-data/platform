//! What is kept about the instances. Every statement is fixed text with bound values.

use chrono::{DateTime, Utc};
use egret_core::Error;
use egret_metastore::Db;
use serde::de::DeserializeOwned;
use serde::Serialize;
use sqlx::postgres::PgRow;
use sqlx::Row;
use uuid::Uuid;

use crate::{
    AirflowCheck, AirflowComponent, AirflowEvent, AirflowInstance, AirflowKey,
    AirflowMappedEnvironment, AirflowPhase, AirflowReason, AirflowWorkspaceEnvironment,
};

/// An instance and what only its own page shows.
pub(crate) struct Record {
    pub instance: AirflowInstance,
    pub running_task_pods: Option<i32>,
    pub namespace_gone: bool,
    pub has_run: bool,
}

#[derive(Clone)]
pub struct AirflowStore {
    pub(crate) db: Db,
}

pub(crate) fn internal(e: sqlx::Error) -> Error {
    Error::Internal(e.into())
}

/// A code column as its type. The error names the column and never the value.
fn code<T: DeserializeOwned>(column: &'static str, value: String) -> Result<T, Error> {
    serde_json::from_value(serde_json::Value::String(value))
        .map_err(|_| Error::Internal(anyhow::anyhow!("airflow: unknown value in {column}")))
}

pub(crate) fn column<'r, T>(row: &'r PgRow, name: &'static str) -> Result<T, Error>
where
    T: sqlx::Decode<'r, sqlx::Postgres> + sqlx::Type<sqlx::Postgres>,
{
    row.try_get(name).map_err(internal)
}

pub(crate) fn code_column<T: DeserializeOwned>(
    row: &PgRow,
    name: &'static str,
) -> Result<T, Error> {
    code(name, column(row, name)?)
}

pub(crate) fn reason_column(row: &PgRow) -> Result<Option<AirflowReason>, Error> {
    column::<Option<String>>(row, "reason")?
        .map(|v| code("reason", v))
        .transpose()
}

pub(crate) fn to_code<T: Serialize>(value: T) -> Result<String, Error> {
    match serde_json::to_value(value) {
        Ok(serde_json::Value::String(s)) => Ok(s),
        _ => Err(Error::Internal(anyhow::anyhow!("airflow: not a code"))),
    }
}

fn message(phase: AirflowPhase, reason: Option<AirflowReason>) -> &'static str {
    use AirflowPhase as P;
    if let Some(reason) = reason {
        return reason.detail();
    }
    match phase {
        P::Waiting => "Waiting to be installed.",
        P::Checking => "Checking what the instance needs.",
        P::Installing => "Installing Airflow.",
        P::Migrating => "Migrating the database.",
        P::Starting => "Starting Airflow.",
        P::Running => "Airflow is running.",
        P::Degraded => "A part of Airflow is not ready.",
        P::Stopping => "Stopping Airflow.",
        P::Stopped => "Airflow is stopped.",
        P::Blocked => "The instance cannot go on.",
        P::Deleting => "Deleting the instance.",
        P::Deleted => "The instance is deleted.",
    }
}

pub(crate) fn record(row: &PgRow) -> Result<Record, Error> {
    let reason = reason_column(row)?;
    Ok(Record {
        instance: AirflowInstance {
            id: column(row, "id")?,
            name: column(row, "name")?,
            workspace_id: column(row, "workspace_id")?,
            workspace_name: column(row, "workspace_name")?,
            tier: code_column(row, "tier")?,
            namespace: column(row, "namespace")?,
            desired: code_column(row, "desired")?,
            delete_data: column(row, "delete_data")?,
            max_task_pods: column(row, "max_task_pods")?,
            phase: code_column(row, "phase")?,
            reason,
            detail: reason.map(|r| r.detail().to_string()),
            phase_since: column(row, "phase_since")?,
            version: column(row, "running_version")?,
            generation: column(row, "generation")?,
            observed_generation: column(row, "observed_generation")?,
            created_at: column(row, "created_at")?,
        },
        running_task_pods: column(row, "running_task_pods")?,
        namespace_gone: column(row, "namespace_gone")?,
        has_run: column::<Option<DateTime<Utc>>>(row, "first_ran_at")?.is_some(),
    })
}

/// The columns [`record`] reads, followed by the rest of the statement. A deleted instance is a
/// record for the database only: no read returns it.
macro_rules! live_instances {
    ($rest:literal) => {
        concat!(
            "SELECT id, name, workspace_id, workspace_name, tier, namespace, desired, \
             delete_data, max_task_pods, phase, reason, phase_since, running_version, \
             generation, observed_generation, created_at, running_task_pods, namespace_gone, \
             first_ran_at FROM airflow.instances WHERE phase <> 'deleted' ",
            $rest
        )
    };
}

impl AirflowStore {
    pub fn new(db: Db) -> Self {
        Self { db }
    }

    async fn of_instance(&self, sql: &'static str, id: Uuid) -> Result<Vec<PgRow>, Error> {
        sqlx::query(sql)
            .bind(id)
            .fetch_all(&self.db.pool)
            .await
            .map_err(internal)
    }

    pub(crate) async fn list(&self) -> Result<Vec<AirflowInstance>, Error> {
        let rows = sqlx::query(live_instances!("ORDER BY name"))
            .fetch_all(&self.db.pool)
            .await
            .map_err(internal)?;
        rows.iter().map(|r| Ok(record(r)?.instance)).collect()
    }

    pub(crate) async fn list_of_workspace(
        &self,
        workspace_id: Uuid,
    ) -> Result<Vec<AirflowInstance>, Error> {
        let rows = self
            .of_instance(
                live_instances!("AND workspace_id = $1 ORDER BY name"),
                workspace_id,
            )
            .await?;
        rows.iter().map(|r| Ok(record(r)?.instance)).collect()
    }

    pub(crate) async fn get(&self, id: Uuid) -> Result<Option<Record>, Error> {
        let rows = self.of_instance(live_instances!("AND id = $1"), id).await?;
        rows.first().map(record).transpose()
    }

    pub(crate) async fn components(&self, id: Uuid) -> Result<Vec<AirflowComponent>, Error> {
        let rows = self
            .of_instance(
                "SELECT component, ready, replicas, ready_replicas \
                 FROM airflow.instance_components WHERE instance_id = $1 \
                 ORDER BY array_position(ARRAY['api_server', 'scheduler', 'dag_processor', \
                 'triggerer'], component)",
                id,
            )
            .await?;
        rows.iter()
            .map(|r| {
                Ok(AirflowComponent {
                    component: code_column(r, "component")?,
                    ready: column(r, "ready")?,
                    replicas: column(r, "replicas")?,
                    ready_replicas: column(r, "ready_replicas")?,
                })
            })
            .collect()
    }

    pub(crate) async fn checks(&self, id: Uuid) -> Result<Vec<AirflowCheck>, Error> {
        let rows = self
            .of_instance(
                "SELECT check_name, state, checked_at FROM airflow.instance_checks \
                 WHERE instance_id = $1 ORDER BY array_position(ARRAY['namespace', 'network', \
                 'database', 'keys', 'logs', 'api_access', 'task_pods'], check_name)",
                id,
            )
            .await?;
        rows.iter()
            .map(|r| {
                Ok(AirflowCheck {
                    check: code_column(r, "check_name")?,
                    state: code_column(r, "state")?,
                    checked_at: column(r, "checked_at")?,
                })
            })
            .collect()
    }

    /// Newest first.
    pub(crate) async fn events(&self, id: Uuid) -> Result<Vec<AirflowEvent>, Error> {
        let rows = self
            .of_instance(
                "SELECT at, phase, reason FROM airflow.instance_events \
                 WHERE instance_id = $1 ORDER BY id DESC LIMIT 200",
                id,
            )
            .await?;
        rows.iter()
            .map(|r| {
                let phase = code_column(r, "phase")?;
                let reason = reason_column(r)?;
                Ok(AirflowEvent {
                    at: column(r, "at")?,
                    phase,
                    reason,
                    message: message(phase, reason).to_string(),
                })
            })
            .collect()
    }

    /// The instance's keys, without their material or where it is kept.
    pub(crate) async fn keys(&self, id: Uuid) -> Result<Vec<AirflowKey>, Error> {
        let rows = self
            .of_instance(
                "SELECT purpose, kid, state, created_at FROM airflow.instance_keys \
                 WHERE instance_id = $1 ORDER BY purpose, created_at",
                id,
            )
            .await?;
        rows.iter()
            .map(|r| {
                Ok(AirflowKey {
                    purpose: code_column(r, "purpose")?,
                    kid: column(r, "kid")?,
                    state: code_column(r, "state")?,
                    created_at: column(r, "created_at")?,
                })
            })
            .collect()
    }

    /// The environments that use the instance.
    pub(crate) async fn environments(
        &self,
        id: Uuid,
    ) -> Result<Vec<AirflowMappedEnvironment>, Error> {
        let rows = self
            .of_instance(
                "SELECT e.id AS environment_id, e.name AS environment_name, \
                 p.id AS project_id, p.name AS project_name \
                 FROM airflow.environment_instances m \
                 JOIN dbt.environments e ON e.id = m.environment_id \
                 JOIN dbt.projects p ON p.id = m.project_id \
                 WHERE m.instance_id = $1 ORDER BY p.name, e.name",
                id,
            )
            .await?;
        rows.iter()
            .map(|r| {
                Ok(AirflowMappedEnvironment {
                    environment_id: column(r, "environment_id")?,
                    environment_name: column(r, "environment_name")?,
                    project_id: column(r, "project_id")?,
                    project_name: column(r, "project_name")?,
                })
            })
            .collect()
    }

    /// Every environment of the workspace's projects, with the live instance of that workspace
    /// it uses, if any. The caller decides who may see them.
    pub(crate) async fn workspace_environments(
        &self,
        workspace_id: Uuid,
    ) -> Result<Vec<AirflowWorkspaceEnvironment>, Error> {
        let rows = self
            .of_instance(
                "SELECT e.id AS environment_id, e.name AS environment_name, e.deployment_type, \
                 p.id AS project_id, p.name AS project_name, i.id AS instance_id \
                 FROM dbt.projects p \
                 JOIN dbt.environments e ON e.project_id = p.id \
                 LEFT JOIN airflow.environment_instances m ON m.environment_id = e.id \
                 LEFT JOIN airflow.instances i ON i.id = m.instance_id \
                 AND i.workspace_id = p.workspace_id AND i.phase <> 'deleted' \
                 WHERE p.workspace_id = $1 ORDER BY p.name, e.name",
                workspace_id,
            )
            .await?;
        rows.iter()
            .map(|r| {
                Ok(AirflowWorkspaceEnvironment {
                    environment_id: column(r, "environment_id")?,
                    environment_name: column(r, "environment_name")?,
                    deployment_type: code_column(r, "deployment_type")?,
                    project_id: column(r, "project_id")?,
                    project_name: column(r, "project_name")?,
                    instance_id: column(r, "instance_id")?,
                })
            })
            .collect()
    }

    /// The namespaces of the instances that are not deleted.
    pub(crate) async fn used_namespaces(&self) -> Result<Vec<String>, Error> {
        sqlx::query_scalar("SELECT namespace FROM airflow.instances WHERE phase <> 'deleted'")
            .fetch_all(&self.db.pool)
            .await
            .map_err(internal)
    }

    /// Records what happened to an instance and drops what is older than its newest 200 events.
    /// The instance's row is locked, so that writers at the same time count each other's rows.
    pub async fn add_event(
        &self,
        instance_id: Uuid,
        phase: AirflowPhase,
        reason: Option<AirflowReason>,
    ) -> Result<(), Error> {
        let mut tx = self.db.pool.begin().await.map_err(internal)?;
        add_event_in(&mut tx, instance_id, phase, reason).await?;
        tx.commit().await.map_err(internal)
    }
}

/// [`AirflowStore::add_event`] inside the caller's transaction.
pub(crate) async fn add_event_in(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    instance_id: Uuid,
    phase: AirflowPhase,
    reason: Option<AirflowReason>,
) -> Result<(), Error> {
    sqlx::query("SELECT 1 FROM airflow.instances WHERE id = $1 FOR NO KEY UPDATE")
        .bind(instance_id)
        .execute(&mut **tx)
        .await
        .map_err(internal)?;
    sqlx::query(
        "INSERT INTO airflow.instance_events (instance_id, phase, reason) VALUES ($1, $2, $3)",
    )
    .bind(instance_id)
    .bind(to_code(phase)?)
    .bind(reason.map(to_code).transpose()?)
    .execute(&mut **tx)
    .await
    .map_err(internal)?;
    sqlx::query(
        "DELETE FROM airflow.instance_events WHERE instance_id = $1 AND id <= \
         (SELECT id FROM airflow.instance_events WHERE instance_id = $1 \
          ORDER BY id DESC OFFSET 200 LIMIT 1)",
    )
    .bind(instance_id)
    .execute(&mut **tx)
    .await
    .map_err(internal)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unknown_code_is_an_error_that_does_not_repeat_it() {
        let marker = "LEAK connection refused by 10.0.0.1";
        let error = code::<AirflowPhase>("phase", marker.into()).expect_err("unknown");
        let shown = format!("{error} {error:?}");
        assert!(shown.contains("phase"), "{shown}");
        assert!(!shown.contains("LEAK"), "{shown}");
    }
}
