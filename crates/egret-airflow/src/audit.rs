//! The audit event of a write to an Airflow instance.

use egret_audit::platform::{action, resource};
use egret_audit::{mutation_for, AuditEvent};
use egret_core::Principal;
use serde_json::json;
use uuid::Uuid;

use crate::AirflowErrorCode;

/// Who made the change.
#[derive(Debug, Clone, Copy)]
pub enum AirflowActor<'a> {
    Person(&'a Principal),
    /// The reconciler, on its own.
    System,
}

/// `action` is one of `egret_audit::platform::action::AIRFLOW_*`; `instance` is its id and name,
/// absent for a change that concerns none, such as Egret's own API key.
pub fn audit_event(
    actor: AirflowActor<'_>,
    action: &'static str,
    workspace_id: Option<Uuid>,
    instance: Option<(Uuid, &str)>,
) -> AuditEvent {
    let resource_type = if action == action::AIRFLOW_KEY_ROTATE {
        resource::AIRFLOW_KEY
    } else {
        resource::AIRFLOW_INSTANCE
    };
    let resource_id = instance.map(|(id, _)| id.to_string());
    let detail = match instance {
        Some((_, name)) => json!({ "name": name }),
        None => json!({}),
    };
    match actor {
        AirflowActor::Person(p) => {
            mutation_for(p, workspace_id, action, resource_type, resource_id, detail)
        }
        AirflowActor::System => AuditEvent::Mutation {
            actor: None,
            impersonator: None,
            workspace_id,
            action: action.into(),
            resource_type: resource_type.into(),
            resource_id,
            detail,
        },
    }
}

/// A write that was refused: the same action, with the code of the refusal in its detail.
pub(crate) fn refused(
    actor: AirflowActor<'_>,
    action: &'static str,
    workspace_id: Option<Uuid>,
    instance_id: Option<Uuid>,
    name: &str,
    code: AirflowErrorCode,
) -> AuditEvent {
    let mut event = audit_event(actor, action, workspace_id, None);
    if let AuditEvent::Mutation {
        resource_id,
        detail,
        ..
    } = &mut event
    {
        *resource_id = instance_id.map(|id| id.to_string());
        *detail = json!({ "name": name, "refused": code.as_str() });
    }
    event
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fields(e: AuditEvent) -> serde_json::Value {
        let AuditEvent::Mutation {
            actor,
            impersonator,
            workspace_id,
            action,
            resource_type,
            resource_id,
            detail,
        } = e
        else {
            panic!("not a mutation");
        };
        json!([
            actor,
            impersonator,
            workspace_id,
            action,
            resource_type,
            resource_id,
            detail
        ])
    }

    #[test]
    fn a_person_is_named_with_the_action_and_the_instance() {
        let user = egret_core::UserId(Uuid::new_v4());
        let p = Principal {
            user_id: user,
            email: "a@egret.test".into(),
            platform_roles: Vec::new(),
            permissions: Vec::new(),
            group_ids: Vec::new(),
            impersonator: None,
        };
        let (ws, id) = (Uuid::new_v4(), Uuid::new_v4());
        let event = audit_event(
            AirflowActor::Person(&p),
            action::AIRFLOW_INSTANCE_STOP,
            Some(ws),
            Some((id, "prod")),
        );
        assert_eq!(
            fields(event),
            json!([
                user.0,
                null,
                ws,
                "airflow_instance:stop",
                "airflow_instance",
                id.to_string(),
                { "name": "prod" },
            ])
        );
    }

    #[test]
    fn the_system_is_no_person_and_egrets_key_is_no_instance() {
        let event = audit_event(AirflowActor::System, action::AIRFLOW_KEY_ROTATE, None, None);
        assert_eq!(
            fields(event),
            json!([
                null,
                null,
                null,
                "airflow_key:rotate",
                "airflow_key",
                null,
                {}
            ])
        );
    }
}
