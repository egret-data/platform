//! What the writes record. None of them touches the cluster: they change the wanted state and
//! set `next_at`, and the reconciler does the rest.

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
        _ => return internal(e).into(),
    };
    AirflowError::Coded(code)
}

impl AirflowStore {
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
    /// Only a change of what is wanted, and every check, is a new generation.
    pub(crate) async fn want(
        &self,
        id: Uuid,
        desired: Option<AirflowDesired>,
    ) -> Result<AirflowInstance, AirflowError> {
        let row = sqlx::query(
            "UPDATE airflow.instances SET \
             generation = generation + CASE WHEN desired = $2 THEN 0 ELSE 1 END, \
             desired = COALESCE($2, desired), next_at = now(), tries = 0 \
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
    /// once the namespace is.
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
        sqlx::query("DELETE FROM airflow.environment_instances WHERE instance_id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
        let row = sqlx::query(
            "UPDATE airflow.instances SET desired = 'deleted', delete_data = $2, \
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

pub(crate) fn no_instance() -> AirflowError {
    egret_core::Error::NotFound("airflow instance".into()).into()
}
