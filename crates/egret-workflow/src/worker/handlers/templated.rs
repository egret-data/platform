//! `core.templating.TemplatedTask` (package #14b, Task 1): render a YAML
//! `spec` string, parse it as ONE task, and run that task through the same
//! registry.
//!
//! Kestra (`TemplatedTask.java:55-85`): `render(spec)`, `readValue(.., Task)`,
//! reject a nested `TemplatedTask`, run it when it is a `RunnableTask` and
//! otherwise throw. Every one of those failures is a FAILED run here too,
//! never a worker `Err`.
//!
//! # Where egret differs, on purpose
//!
//! - **The inner `id` is optional.** `models::Task` requires one; Kestra's
//!   parse does not. A synthetic `id` (the outer task's) is injected before
//!   the parse, and the inner `TaskInput` keeps the outer `task_id`.
//! - **"Runnable" is egret's own test:** a leaf task (not a flowable) that is
//!   not executor-level and has a handler in the registry that runs us.
//!   Kestra lumps flowables and executor-level tasks into one message; so do
//!   we. An unknown type parses as a leaf, so the registry is asked
//!   ([`Registry::has_handler`]) and a miss is a FAILED run, not the
//!   `NoHandler` `Err` that would abort the tick.
//!
//! Pass 1 renders the `spec` string here, against the task's render scope;
//! pass 2 is the inner handler rendering its own properties, over the same
//! scope, which the child [`TaskInput`] carries unchanged.

use std::sync::{Arc, OnceLock, Weak};

use egret_core::Result;
use serde::Deserialize;

use super::super::{Handlers, Outcome, Registry, TaskHandler, TaskInput};
use crate::models::{Task, TaskKind};
use crate::runners::render_str;

/// `io.kestra.plugin.core.templating.TemplatedTask`.
pub const TYPE_ID: &str = "io.kestra.plugin.core.templating.TemplatedTask";

/// `TemplatedTask.java:60`: one `Property<String> spec`.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Spec {
    spec: Option<serde_json::Value>,
}

/// Register `TemplatedTask`. It dispatches through the registry the handlers
/// end up in, which [`Handlers::into_registry`] binds.
pub fn register(handlers: &mut Handlers) {
    let handler = Templated {
        registry: handlers.late_registry(),
    };
    handlers.add_publishable(Arc::new(handler));
}

/// Why a rendered spec cannot be run, each a FAILED run.
#[derive(Debug)]
enum DeriveErr {
    Parse(String),
    Nested,
    NotRunnable,
}

pub struct Templated {
    /// Set once the registry exists. A test that builds its own
    /// `Arc<dyn Registry>` sets it itself.
    pub registry: Arc<OnceLock<Weak<dyn Registry>>>,
}

impl Templated {
    /// The inner [`TaskInput`] a rendered `spec` describes: the outer input
    /// with ONLY `type_id` and `spec` replaced. Shared by `run` and by
    /// `cancel`/`release` (through `resolve_child`).
    fn derive_inner(
        &self,
        task: &TaskInput,
        rendered: &str,
    ) -> std::result::Result<TaskInput, DeriveErr> {
        let mut map: serde_json::Map<String, serde_json::Value> =
            serde_norway::from_str(rendered).map_err(|e| DeriveErr::Parse(e.to_string()))?;
        // `models::Task` requires an `id`, Kestra does not; the parsed one is
        // never used.
        map.entry("id")
            .or_insert_with(|| serde_json::Value::String(task.task_id.clone()));
        let inner: Task = serde_json::from_value(serde_json::Value::Object(map))
            .map_err(|e| DeriveErr::Parse(e.to_string()))?;
        if inner.r#type == TYPE_ID {
            return Err(DeriveErr::Nested);
        }
        let TaskKind::Leaf { spec } = inner.kind else {
            return Err(DeriveErr::NotRunnable);
        };
        if crate::spec::registry::executor_level(&inner.r#type) {
            return Err(DeriveErr::NotRunnable);
        }
        let mut child = task.clone();
        child.type_id = inner.r#type;
        child.spec = spec;
        Ok(child)
    }

    /// The registry and inner input for `cancel` / `release`, or `None`
    /// (logged) when the spec cannot be re-resolved.
    fn resolve_child(
        &self,
        task: &TaskInput,
        what: &str,
    ) -> Option<(Arc<dyn Registry>, TaskInput)> {
        let reg = self.registry.get().and_then(Weak::upgrade)?;
        let child = Self::render_spec(task)
            .ok()
            .and_then(|rendered| self.derive_inner(task, &rendered).ok());
        if child.is_none() {
            // debug, not warn: release() runs after every TemplatedTask, so an
            // already-failed (unresolvable) spec would otherwise re-log a known
            // failure as a warning on a normal path.
            tracing::debug!(run = %task.run_id, "TemplatedTask {what}: could not re-resolve inner task");
        }
        Some((reg, child?))
    }

    fn render_spec(task: &TaskInput) -> std::result::Result<String, String> {
        let spec: Spec = serde_json::from_value(task.spec.clone()).map_err(|e| e.to_string())?;
        let Some(serde_json::Value::String(text)) = spec.spec else {
            return Err("spec: must be a string".into());
        };
        render_str(&text, &task.render).map_err(|e| e.to_string())
    }
}

#[async_trait::async_trait]
impl TaskHandler for Templated {
    fn type_id(&self) -> &'static str {
        TYPE_ID
    }

    async fn run(&self, task: &TaskInput) -> Result<Outcome> {
        let rendered = match Self::render_spec(task) {
            Ok(s) => s,
            Err(e) => return Ok(Outcome::failed_with(format!("could not render spec: {e}"))),
        };
        let Some(reg) = self.registry.get().and_then(Weak::upgrade) else {
            return Ok(Outcome::failed_with("the task registry is unavailable"));
        };
        let child = match self.derive_inner(task, &rendered) {
            Ok(c) => c,
            Err(DeriveErr::Parse(e)) => {
                return Ok(Outcome::failed_with(format!(
                    "could not parse the templated task spec: {e}"
                )))
            }
            Err(DeriveErr::Nested) => {
                return Ok(Outcome::failed_with(
                    "the templated task cannot itself be a TemplatedTask",
                ))
            }
            Err(DeriveErr::NotRunnable) => {
                return Ok(Outcome::failed_with(
                    "the templated task must be a runnable task",
                ))
            }
        };
        // An unknown type parses as a leaf, so this is the only catch for it;
        // dispatching it would be a `NoHandler` `Err` that aborts the tick.
        if !reg.has_handler(&child.type_id) {
            return Ok(Outcome::failed_with(format!(
                "no task handler for type '{}'",
                child.type_id
            )));
        }
        reg.run(&child).await
    }

    /// Forward to the inner task, re-derived from the same input. Any failure
    /// to re-resolve is a logged no-op: a cancel `Err` must not fail the run.
    async fn cancel(&self, task: &TaskInput) -> Result<()> {
        let Some((reg, child)) = self.resolve_child(task, "cancel") else {
            return Ok(());
        };
        // The child keeps the outer `(run_id, attempt)`, so the inner handler
        // names (and stops) the same external resource it started.
        if let Err(e) = reg.cancel(&child).await {
            tracing::warn!(run = %task.run_id, "TemplatedTask inner cancel: {e}");
        }
        Ok(())
    }

    /// Forward to the inner task so a handler that holds an external resource
    /// (a container, a pod) frees it; `claim::run_one` calls this on the outer.
    async fn release(&self, task: &TaskInput) -> Result<()> {
        let Some((reg, child)) = self.resolve_child(task, "release") else {
            return Ok(());
        };
        if let Err(e) = reg.release(&child).await {
            tracing::warn!(run = %task.run_id, "TemplatedTask inner release: {e}");
        }
        Ok(())
    }
}
