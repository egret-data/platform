//! Why a try is not possible: one function for `try-options` and for the request itself.

use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use egret_core::http::ApiError;
use egret_dbt_api::{codes, DbtTryRef, DbtTryRefusal};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::error::{DbtApiError, DbtHttpError};

/// What the refusals read, in the order they are asked.
#[derive(Debug, Clone)]
pub(crate) struct TryFacts {
    pub environment_name: String,
    pub production: bool,
    /// `disabled`, `not_mapped`, `stopped` or `blocked`.
    pub not_ready: Option<&'static str>,
    /// `dbt:deploy` and "request" on the environment's access list.
    pub may_request: bool,
    pub needs_approval: bool,
    pub frozen: bool,
    pub running_try: Option<DbtTryRef>,
    pub open_deployment: Option<(Uuid, DateTime<Utc>)>,
    pub dag_busy: bool,
    /// `None`: no check was named.
    pub check_passed: Option<bool>,
    /// `None`: no DAG was named.
    pub dag_known: Option<bool>,
}

fn answer(code: &str, message: impl Into<String>, details: Option<Value>) -> Option<DbtTryRefusal> {
    Some(DbtTryRefusal {
        code: code.into(),
        message: message.into(),
        details,
    })
}

/// The first refusal that applies.
pub(crate) fn refusal(f: &TryFacts) -> Option<DbtTryRefusal> {
    if f.production {
        return answer(
            codes::AIRFLOW_PRODUCTION_TRY,
            "a try never runs on production",
            None,
        );
    }
    if let Some(why) = f.not_ready {
        return answer(
            codes::AIRFLOW_NOT_READY,
            "this environment has no running Airflow instance",
            Some(json!({ "why": why })),
        );
    }
    if !f.may_request {
        let as_today = DbtHttpError::DeployNotAllowedInEnv(f.environment_name.clone());
        return answer(codes::DEPLOY_NOT_ALLOWED_IN_ENV, as_today.message(), None);
    }
    if f.needs_approval {
        return answer(
            codes::AIRFLOW_NEEDS_APPROVAL,
            "deployments to this environment need an approval, so a try is not possible",
            None,
        );
    }
    if f.frozen {
        return answer(
            codes::FREEZE_WINDOW,
            DbtHttpError::FreezeWindow.message(),
            None,
        );
    }
    if let Some(running) = &f.running_try {
        return answer(
            codes::AIRFLOW_TRY_RUNNING,
            "another try is running on this environment",
            Some(json!({ "try": running })),
        );
    }
    if let Some((id, since)) = f.open_deployment {
        return answer(
            codes::AIRFLOW_DEPLOY_OPEN,
            "a deployment to this environment is not finished",
            Some(json!({ "deployment_id": id, "since": since })),
        );
    }
    if f.dag_busy {
        return answer(
            codes::AIRFLOW_DAG_BUSY,
            "this DAG has a run in progress on this environment",
            None,
        );
    }
    if f.check_passed == Some(false) {
        return answer(
            codes::AIRFLOW_CHECK_NOT_PASSED,
            "the DAG files of this commit have not passed their check",
            None,
        );
    }
    if f.dag_known == Some(false) {
        return answer(
            codes::AIRFLOW_DAG_UNKNOWN,
            "this DAG is not in the checked commit",
            None,
        );
    }
    None
}

/// The refusal as the answer of the request.
pub(crate) fn error(r: DbtTryRefusal) -> DbtApiError {
    let (status, code) = match r.code.as_str() {
        codes::AIRFLOW_PRODUCTION_TRY => (422, codes::AIRFLOW_PRODUCTION_TRY),
        codes::AIRFLOW_NOT_READY => (422, codes::AIRFLOW_NOT_READY),
        codes::DEPLOY_NOT_ALLOWED_IN_ENV => (403, codes::DEPLOY_NOT_ALLOWED_IN_ENV),
        codes::AIRFLOW_NEEDS_APPROVAL => (409, codes::AIRFLOW_NEEDS_APPROVAL),
        codes::FREEZE_WINDOW => (423, codes::FREEZE_WINDOW),
        codes::AIRFLOW_TRY_RUNNING => (409, codes::AIRFLOW_TRY_RUNNING),
        codes::AIRFLOW_DEPLOY_OPEN => (409, codes::AIRFLOW_DEPLOY_OPEN),
        codes::AIRFLOW_DAG_BUSY => (409, codes::AIRFLOW_DAG_BUSY),
        codes::AIRFLOW_CHECK_NOT_PASSED => (422, codes::AIRFLOW_CHECK_NOT_PASSED),
        _ => (422, codes::AIRFLOW_DAG_UNKNOWN),
    };
    ApiError::Domain(DbtHttpError::Airflow {
        status: StatusCode::from_u16(status).unwrap_or(StatusCode::CONFLICT),
        code,
        message: r.message,
        details: r.details,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each fact alone, and with every later one: the earlier one wins.
    #[test]
    fn the_first_refusal_in_the_order_wins() {
        let clean = TryFacts {
            environment_name: "staging".into(),
            production: false,
            not_ready: None,
            may_request: true,
            needs_approval: false,
            frozen: false,
            running_try: None,
            open_deployment: None,
            dag_busy: false,
            check_passed: None,
            dag_known: None,
        };
        assert!(refusal(&clean).is_none());
        type Set = fn(&mut TryFacts);
        let table: [(&str, Set); 10] = [
            ("airflow_production_try", |f| f.production = true),
            ("airflow_not_ready", |f| f.not_ready = Some("disabled")),
            ("deploy_not_allowed_in_env", |f| f.may_request = false),
            ("airflow_needs_approval", |f| f.needs_approval = true),
            ("freeze_window", |f| f.frozen = true),
            ("airflow_try_running", |f| {
                f.running_try = Some(DbtTryRef {
                    id: Uuid::nil(),
                    dag_id: "d".into(),
                    commit: "c".into(),
                    started_by: None,
                    since: Utc::now(),
                })
            }),
            ("airflow_deploy_open", |f| {
                f.open_deployment = Some((Uuid::nil(), Utc::now()))
            }),
            ("airflow_dag_busy", |f| f.dag_busy = true),
            ("airflow_check_not_passed", |f| f.check_passed = Some(false)),
            ("airflow_dag_unknown", |f| f.dag_known = Some(false)),
        ];
        for (i, (code, set)) in table.iter().enumerate() {
            let mut alone = clean.clone();
            set(&mut alone);
            assert_eq!(refusal(&alone).expect(code).code, *code);
            for (_, later) in &table[i + 1..] {
                let mut both = alone.clone();
                later(&mut both);
                assert_eq!(refusal(&both).expect(code).code, *code);
            }
        }
    }
}
