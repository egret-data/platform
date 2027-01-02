//! What the writes record. None of them touches the cluster: they change the wanted state and
//! set `next_at`, and the reconciler does the rest.

use egret_audit::platform::action;
use serde_json::Value;
use uuid::Uuid;

use crate::store::{internal, record, to_code};
use crate::{
    AirflowCreateInstance, AirflowDeleteInstance, AirflowDesired, AirflowError, AirflowErrorCode,
    AirflowInstance, AirflowStore,
};

fn invalid(field: &'static str, message: &'static str) -> AirflowError {
    AirflowError::Invalid { field, message }
}

/// The request's values one by one, so that a wrong one is answered with its name.
pub(crate) fn create_request(
    body: &Value,
    most_task_pods: i32,
) -> Result<AirflowCreateInstance, AirflowError> {
    let text = |field: &str| body.get(field).and_then(Value::as_str);
    let name = text("name").filter(|n| is_name(n)).ok_or_else(|| {
        invalid(
            "name",
            "use lower case letters, digits and inner hyphens, at most 40",
        )
    })?;
    let workspace_id = text("workspace_id")
        .and_then(|v| Uuid::parse_str(v).ok())
        .ok_or_else(|| invalid("workspace_id", "must be a workspace id"))?;
    let tier = body
        .get("tier")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .ok_or_else(|| invalid("tier", "must be production or non_production"))?;
    let namespace = text("namespace")
        .filter(|n| !n.is_empty())
        .ok_or_else(|| invalid("namespace", "must be a namespace"))?;
    let max_task_pods = body
        .get("max_task_pods")
        .and_then(Value::as_i64)
        .and_then(|n| i32::try_from(n).ok())
        .filter(|n| (1..=most_task_pods).contains(n))
        .ok_or_else(|| {
            invalid(
                "max_task_pods",
                "must be between 1 and the installation's cap",
            )
        })?;
    Ok(AirflowCreateInstance {
        name: name.to_string(),
        workspace_id,
        tier,
        namespace: namespace.to_string(),
        max_task_pods,
    })
}

/// The rule of the table's `name` check.
fn is_name(name: &str) -> bool {
    (1..=40).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !name.starts_with('-')
        && !name.ends_with('-')
}

/// What a delete asks for, its values one by one.
pub(crate) fn delete_request(body: &Value) -> Result<AirflowDeleteInstance, AirflowError> {
    let flag = |field: &'static str| match body.get(field) {
        None => Ok(false),
        Some(v) => v
            .as_bool()
            .ok_or_else(|| invalid(field, "must be true or false")),
    };
    let confirm_name = match body.get("confirm_name") {
        None | Some(Value::Null) => None,
        Some(v) => Some(
            v.as_str()
                .ok_or_else(|| invalid("confirm_name", "must be the instance's name"))?
                .to_string(),
        ),
    };
    Ok(AirflowDeleteInstance {
        confirm_name,
        delete_data: flag("delete_data")?,
        cluster_already_removed: flag("cluster_already_removed")?,
    })
}

/// A refusal of the database as the API's answer. Of two writers at once, the second meets the
/// rule here and nowhere earlier.
fn refusal(e: sqlx::Error) -> AirflowError {
    use AirflowErrorCode as C;
    let constraint = e.as_database_error().and_then(|d| d.constraint());
    let code = match constraint {
        Some("instances_name_live") => C::NameInUse,
        Some("instances_namespace_live") => C::NamespaceInUse,
        Some("instances_workspace_tier_live") => C::TierExists,
        Some("instances_name_check") => return invalid("name", "is not a valid name"),
        Some("instances_max_task_pods_check") => {
            return invalid("max_task_pods", "must be at least 1")
        }
        Some("instances_active_workspace" | "instances_workspace_id_fkey") => {
            return egret_core::Error::NotFound("workspace".into()).into()
        }
        Some("environment_instances_instance_id_project_id_key") => {
            return AirflowError::Refused(
                C::EnvironmentMapped,
                "another environment of the project uses this Airflow instance",
            )
        }
        Some("environment_instances_tier") => C::TierMismatch,
        Some("environment_instances_instance_going") => C::Busy,
        Some("environment_instances_one_workspace" | "environment_instances_instance_id_fkey") => {
            return no_instance()
        }
        Some("environment_instances_environment") => {
            return egret_core::Error::NotFound("environment".into()).into()
        }
        Some("environment_instances_safe_publish") => C::SafePublish,
        Some("pointers_held") => return AirflowError::Held(None),
        _ => return internal(e).into(),
    };
    AirflowError::Coded(code)
}

impl AirflowStore {
    /// [`refusal`], with who holds the pointer when that is what refused.
    async fn refused_mapping(&self, e: sqlx::Error, column: &str, id: Uuid) -> AirflowError {
        match refusal(e) {
            AirflowError::Held(_) => {
                let sql = format!(
                    "SELECT holder_kind FROM airflow.pointers \
                     WHERE {column} = $1 AND holder_kind IS NOT NULL LIMIT 1"
                );
                match sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
                    .bind(id)
                    .fetch_optional(&self.db.pool)
                    .await
                {
                    Ok(holder) => AirflowError::Held(holder),
                    Err(e) => internal(e).into(),
                }
            }
            other => other,
        }
    }

    /// An instance wanted `running`, in an active workspace.
    pub(crate) async fn create(
        &self,
        request: &AirflowCreateInstance,
    ) -> Result<AirflowInstance, AirflowError> {
        let row = sqlx::query(
            "INSERT INTO airflow.instances (name, workspace_id, workspace_name, tier, \
             namespace, max_task_pods) \
             SELECT $1, id, name, $3, $4, $5 FROM workspaces \
             WHERE id = $2 AND status = 'active' RETURNING *",
        )
        .bind(&request.name)
        .bind(request.workspace_id)
        .bind(to_code(request.tier)?)
        .bind(&request.namespace)
        .bind(request.max_task_pods)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(refusal)?
        .ok_or_else(|| egret_core::Error::NotFound("workspace".into()))?;
        Ok(record(&row)?.instance)
    }

    /// Wants `desired`, or with none only another look (**check**), and calls the reconciler.
    /// Only a change of what is wanted, the release of a held instance and every check is a new
    /// generation, which ends a round that is under way.
    pub(crate) async fn want(
        &self,
        id: Uuid,
        desired: Option<AirflowDesired>,
    ) -> Result<AirflowInstance, AirflowError> {
        let row = sqlx::query(
            "UPDATE airflow.instances SET \
             generation = generation + CASE WHEN desired = $2 AND NOT held THEN 0 ELSE 1 END, \
             desired = COALESCE($2, desired), next_at = now(), tries = 0, held = false, \
             rerun_migration = rerun_migration OR reason IS NOT DISTINCT FROM 'migration' \
             WHERE id = $1 AND phase <> 'deleted' AND desired <> 'deleted' RETURNING *",
        )
        .bind(id)
        .bind(desired.map(to_code).transpose()?)
        .fetch_optional(&self.db.pool)
        .await
        .map_err(refusal)?;
        match row {
            Some(row) => Ok(record(&row)?.instance),
            None if self.get(id).await?.is_some() => {
                Err(AirflowError::Coded(AirflowErrorCode::Busy))
            }
            None => Err(no_instance()),
        }
    }

    /// Wants the instance gone and takes its mappings away, together. A delete that runs is not
    /// asked again, except to say what only a person can: that the cluster objects are gone,
    /// once the namespace is. That second request does not take back the removal of the data.
    pub(crate) async fn remove(
        &self,
        id: Uuid,
        request: &AirflowDeleteInstance,
    ) -> Result<AirflowInstance, AirflowError> {
        let mut tx = self.db.pool.begin().await.map_err(internal)?;
        let (name, desired, namespace_gone, said): (String, String, bool, bool) = sqlx::query_as(
            "SELECT name, desired, namespace_gone, cluster_already_removed \
             FROM airflow.instances WHERE id = $1 AND phase <> 'deleted' FOR UPDATE",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(internal)?
        .ok_or_else(no_instance)?;
        let claim = request.cluster_already_removed;
        if desired == "deleted" && !(claim && namespace_gone && !said) {
            return Err(AirflowError::Coded(AirflowErrorCode::Busy));
        }
        if claim && !namespace_gone {
            return Err(invalid(
                "cluster_already_removed",
                "the namespace is still there",
            ));
        }
        match &request.confirm_name {
            Some(typed) if *typed != name => {
                return Err(invalid("confirm_name", "is not the instance's name"))
            }
            None if request.delete_data => {
                return Err(invalid(
                    "confirm_name",
                    "type the instance's name to delete its data",
                ))
            }
            _ => {}
        }
        if let Err(e) =
            sqlx::query("DELETE FROM airflow.environment_instances WHERE instance_id = $1")
                .bind(id)
                .execute(&mut *tx)
                .await
        {
            return Err(self.refused_mapping(e, "instance_id", id).await);
        }
        let row = sqlx::query(
            "UPDATE airflow.instances SET desired = 'deleted', \
             delete_data = delete_data OR $2, \
             cluster_already_removed = $3, generation = generation + 1, next_at = now(), \
             tries = 0 WHERE id = $1 RETURNING *",
        )
        .bind(id)
        .bind(request.delete_data)
        .bind(claim)
        .fetch_one(&mut *tx)
        .await
        .map_err(refusal)?;
        let instance = record(&row)?.instance;
        tx.commit().await.map_err(internal)?;
        Ok(instance)
    }
}

/// A change of one environment's mapping. With no `action` nothing changed.
pub(crate) struct Mapped {
    /// The instance the answer shows.
    pub instance: Uuid,
    pub project_id: Uuid,
    /// The instances that lost or gained the environment, for the audit log.
    pub changed: Vec<(&'static str, Uuid, String)>,
}

/// The value the request names; `null` unmaps, and leaving it out is not `null`.
pub(crate) fn mapping_request(body: &Value) -> Result<Option<Uuid>, AirflowError> {
    match body.get("instance_id") {
        Some(Value::Null) => Ok(None),
        v => v
            .and_then(Value::as_str)
            .and_then(|v| Uuid::parse_str(v).ok())
            .map(Some)
            .ok_or_else(|| invalid("instance_id", "must be an instance id or null")),
    }
}

impl AirflowStore {
    /// Maps the environment of `workspace_id` to `target`, or unmaps it. The project is locked
    /// first, then the instances involved: the order of Airflow deployments and tries.
    pub(crate) async fn map(
        &self,
        workspace_id: Uuid,
        environment_id: Uuid,
        target: Option<Uuid>,
    ) -> Result<Mapped, AirflowError> {
        const CURRENT: &str = "SELECT instance_id FROM airflow.environment_instances \
                               WHERE environment_id = $1";
        let mut tx = self.db.pool.begin().await.map_err(internal)?;
        // Of two changes of one environment, the second sees what the first did.
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('airflow-map:' || $1, 0))")
            .bind(environment_id.to_string())
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
        let project_id: Uuid = sqlx::query_scalar(
            "SELECT p.id FROM dbt.environments e JOIN dbt.projects p ON p.id = e.project_id \
             WHERE e.id = $1 AND p.workspace_id = $2 FOR SHARE OF p",
        )
        .bind(environment_id)
        .bind(workspace_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(internal)?
        .ok_or_else(|| egret_core::Error::NotFound("environment".into()))?;
        let before: Option<Uuid> = sqlx::query_scalar(CURRENT)
            .bind(environment_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(internal)?;
        let ids: Vec<Uuid> = [before, target].into_iter().flatten().collect();
        let live: Vec<(Uuid, String)> = sqlx::query_as(
            "SELECT id, name FROM airflow.instances \
             WHERE id = ANY($1) AND workspace_id = $2 AND phase <> 'deleted' \
             ORDER BY id FOR NO KEY UPDATE",
        )
        .bind(&ids)
        .bind(workspace_id)
        .fetch_all(&mut *tx)
        .await
        .map_err(internal)?;
        let name = |id: Uuid| live.iter().find(|(i, _)| *i == id).map(|(_, n)| n.clone());
        if target.is_some_and(|id| name(id).is_none()) {
            return Err(no_instance());
        }
        // A delete that ran while the lock was awaited has taken the mapping away.
        let before: Option<Uuid> = sqlx::query_scalar(CURRENT)
            .bind(environment_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(internal)?;
        let instance = target
            .or(before)
            .ok_or_else(|| egret_core::Error::NotFound("airflow mapping".into()))?;
        let mut changed = Vec::new();
        if before != target {
            // Deleted and inserted, not updated: the pointer refers to the instance of a
            // mapping, which therefore cannot change in place.
            let mut written = Ok(());
            if before.is_some() {
                written = sqlx::query(
                    "DELETE FROM airflow.environment_instances WHERE environment_id = $1",
                )
                .bind(environment_id)
                .execute(&mut *tx)
                .await
                .map(drop);
            }
            if let (Ok(()), Some(id)) = (&written, target) {
                written = sqlx::query(
                    "INSERT INTO airflow.environment_instances \
                     (environment_id, instance_id, project_id) VALUES ($1, $2, $3)",
                )
                .bind(environment_id)
                .bind(id)
                .bind(project_id)
                .execute(&mut *tx)
                .await
                .map(drop);
            }
            if let Err(e) = written {
                return Err(self
                    .refused_mapping(e, "environment_id", environment_id)
                    .await);
            }
            let sides = [
                (action::AIRFLOW_INSTANCE_UNMAP, before),
                (action::AIRFLOW_INSTANCE_MAP, target),
            ];
            for (action, id) in sides {
                if let Some((id, name)) = id.and_then(|id| Some((id, name(id)?))) {
                    changed.push((action, id, name));
                }
            }
            sqlx::query(
                "UPDATE airflow.instances SET generation = generation + 1, next_at = now(), \
                 tries = 0 WHERE id = ANY($1)",
            )
            .bind(changed.iter().map(|(_, id, _)| *id).collect::<Vec<_>>())
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
        }
        tx.commit().await.map_err(internal)?;
        Ok(Mapped {
            instance,
            project_id,
            changed,
        })
    }
}

pub(crate) fn no_instance() -> AirflowError {
    egret_core::Error::NotFound("airflow instance".into()).into()
}
