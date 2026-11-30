//! `core.flow.PurgeFlows` (package #14a, Task 3): prune the old revision
//! history of live flows.
//!
//! For each flow the namespace (and optional `flowId`) names, the revisions
//! in `workflow.flow_versions` beyond the newest `behavior.keepAmount`
//! (default 1) are deleted; `behavior.before` instead deletes the revisions
//! created before an instant, still keeping the newest. It does not delete flows, trashed or otherwise, and does not use
//! `FlowRepo::purge`. Output (`PurgeFlows.java:131-138`) is `size`, the
//! number of revisions deleted.
//!
//! **A flow's live revision is never deleted**, by construction: the DELETE
//! ([`FlowRepo::prune_revisions`]) excludes the row `flows.live_version_id`
//! points at, whatever its number. A flow rolled back to an old revision
//! therefore keeps that one plus its newest `keepAmount`.
//!
//! # Where egret differs, on purpose
//!
//! - **`namespace` matches exactly.** Kestra's is a prefix
//!   (`findByNamespacePrefixWithSource`); `a.b` here does not reach `a.b.c`.
//!   `flowId` needs a `namespace`, as in Kestra.
//! - **`keepAmount` and `before` are exclusive**, as in `PurgeKV`'s `Version`
//!   behaviour (a refusal is the safe reading where the pinned schema is
//!   silent). `keepAmount` is 1 or more, as the schema's `minimum: 1`.
//!   `before` never deletes the newest revision either.
//! - **Only live (non-trashed) flows are walked**: a trashed flow's history
//!   is left for its permanent delete.
//! - **A flow with no live revision** (never published) keeps its newest
//!   `keepAmount` and loses the rest.

use chrono::{DateTime, Utc};
use egret_core::Result;
use egret_metastore::Db;
use serde::Deserialize;
use serde_json::Value;
use sqlx::PgPool;
use std::sync::Arc;

use super::super::{Handlers, Outcome, TaskHandler, TaskInput};
use crate::models::Property;
use crate::repo::{FlowRepo, ListFilter};
use crate::runners::RenderContext;

/// `io.kestra.plugin.core.flow.PurgeFlows`.
pub const TYPE_ID: &str = "io.kestra.plugin.core.flow.PurgeFlows";

/// Kestra's default `keepAmount`.
const DEFAULT_KEEP: i64 = 1;

/// `PurgeFlows.java`: `namespace`, `flowId` and `behavior`, each a
/// `Property<…>`.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Spec {
    namespace: Option<Property<String>>,
    #[serde(rename = "flowId")]
    flow_id: Option<Property<String>>,
    behavior: Option<Property<BehaviorSpec>>,
}

/// Kestra's `Version` behaviour (`behavior: {keepAmount | before}`).
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BehaviorSpec {
    #[serde(rename = "keepAmount", default)]
    keep_amount: Option<Value>,
    #[serde(default)]
    before: Option<Value>,
}

/// Register `PurgeFlows`, which needs the pool.
pub fn register(handlers: &mut Handlers, pool: PgPool) {
    handlers.add_publishable(Arc::new(PurgeFlows { pool }));
}

#[derive(Debug)]
pub struct PurgeFlows {
    pool: PgPool,
}

/// A rendered, validated spec.
#[derive(Debug)]
pub(crate) struct Plan {
    namespace: Option<String>,
    flow_id: Option<String>,
    keep: i64,
    before: Option<DateTime<Utc>>,
}

fn render<T: serde::de::DeserializeOwned>(
    p: &Option<Property<T>>,
    name: &str,
    cx: &RenderContext,
) -> std::result::Result<Option<T>, String> {
    p.as_ref()
        .map(|p| p.render(cx).map_err(|e| format!("`{name}`: {e}")))
        .transpose()
}

/// Every property rendered and validated. `Err` is the message of a FAILED run.
pub(crate) fn plan(spec: &Spec, cx: &RenderContext) -> std::result::Result<Plan, String> {
    let namespace = render(&spec.namespace, "namespace", cx)?;
    let flow_id = render(&spec.flow_id, "flowId", cx)?;
    if flow_id.is_some() && namespace.is_none() {
        return Err("`flowId` needs a `namespace`".to_string());
    }
    let b = render(&spec.behavior, "behavior", cx)?.unwrap_or_default();
    let keep = match b.keep_amount {
        None | Some(Value::Null) => None,
        Some(Value::Number(n)) if n.as_i64().is_some_and(|n| n >= 1) => n.as_i64(),
        Some(Value::String(s)) if s.trim().parse::<i64>().is_ok_and(|n| n >= 1) => {
            s.trim().parse().ok()
        }
        Some(other) => {
            return Err(format!(
                "`behavior.keepAmount` must be a whole number, 1 or more, and it is {other}"
            ))
        }
    };
    let before = match b.before {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(
            DateTime::parse_from_rfc3339(s.trim())
                .map(|t| t.with_timezone(&Utc))
                .map_err(|e| {
                    format!(
                        "`behavior.before` must be an ISO 8601 instant such as \
                         2025-01-01T00:00:00Z, and it is {s:?}: {e}"
                    )
                })?,
        ),
        Some(other) => {
            return Err(format!(
                "`behavior.before` must be an ISO 8601 instant such as 2025-01-01T00:00:00Z, \
                 and it is {other}"
            ))
        }
    };
    if keep.is_some() && before.is_some() {
        return Err("behavior: Cannot set both 'before' and 'keepAmount' properties".to_string());
    }
    Ok(Plan {
        namespace,
        flow_id,
        keep: keep.unwrap_or(DEFAULT_KEEP),
        before,
    })
}

#[async_trait::async_trait]
impl TaskHandler for PurgeFlows {
    fn type_id(&self) -> &'static str {
        TYPE_ID
    }

    async fn run(&self, task: &TaskInput) -> Result<Outcome> {
        let spec: Spec = match serde_json::from_value(task.spec.clone()) {
            Ok(s) => s,
            Err(e) => return Ok(Outcome::failed_with(format!("{TYPE_ID}: {e}"))),
        };
        let p = match plan(&spec, &task.render) {
            Ok(p) => p,
            Err(e) => return Ok(Outcome::failed_with(e)),
        };
        let repo = FlowRepo::new(Db {
            pool: self.pool.clone(),
        });
        let ws = task.workspace_id;
        let flows = repo
            .list(
                ws,
                &ListFilter {
                    namespace: p.namespace.clone(),
                    ..Default::default()
                },
            )
            .await?;
        let (mut size, mut walked) = (0u64, 0u64);
        for flow in flows
            .iter()
            .filter(|f| p.flow_id.as_deref().is_none_or(|id| f.flow_id == id))
        {
            walked += 1;
            // A database failure is infrastructure (`Err`, re-claimed); a
            // re-run prunes what is left, idempotently.
            size += repo.prune_revisions(ws, flow.id, p.keep, p.before).await?;
        }
        task.log
            .info(&format!(
                "pruned {size} revisions across {walked} flows, keeping the newest {} and each \
                 live revision",
                p.keep
            ))
            .await;
        Ok(Outcome::succeeded_with(serde_json::json!({ "size": size })))
    }

    /// Nothing to cancel: a re-run prunes what is left.
    async fn cancel(&self, _task: &TaskInput) -> Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn planned(v: serde_json::Value) -> std::result::Result<Plan, String> {
        let spec: Spec = serde_json::from_value(v).unwrap();
        plan(&spec, &RenderContext::new())
    }

    #[test]
    fn behavior_defaults_to_keeping_one_and_keep_amount_is_one_or_more() {
        assert_eq!(planned(serde_json::json!({})).unwrap().keep, 1);
        let p = planned(serde_json::json!({"behavior": {"keepAmount": 3}})).unwrap();
        assert_eq!((p.keep, p.before), (3, None));
        let e = planned(serde_json::json!({"behavior": {"keepAmount": 0}})).unwrap_err();
        assert!(e.contains("keepAmount"), "{e}");
        let e = planned(serde_json::json!({"behavior": {"keepAmount": -1}})).unwrap_err();
        assert!(e.contains("keepAmount"), "{e}");
    }

    #[test]
    fn before_is_an_instant_and_excludes_keep_amount() {
        let p =
            planned(serde_json::json!({"behavior": {"before": "2026-01-01T00:00:00Z"}})).unwrap();
        assert!(p.before.is_some() && p.keep == 1);
        let e = planned(serde_json::json!({"behavior": {"before": "soon"}})).unwrap_err();
        assert!(e.contains("behavior.before"), "{e}");
        let e = planned(
            serde_json::json!({"behavior": {"before": "2026-01-01T00:00:00Z", "keepAmount": 2}}),
        )
        .unwrap_err();
        assert!(e.contains("Cannot set both"), "{e}");
    }

    #[test]
    fn flow_id_needs_a_namespace() {
        let e = planned(serde_json::json!({"flowId": "f"})).unwrap_err();
        assert!(e.contains("namespace"), "{e}");
        assert!(planned(serde_json::json!({"namespace": "a", "flowId": "f"})).is_ok());
    }
}
