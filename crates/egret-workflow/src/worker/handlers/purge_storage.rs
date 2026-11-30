//! `core.storage.PurgeStorage` (package #14a, Task 2): delete the stored
//! files of executions by their last-modified time.
//!
//! The scan is built here from the file store's own listing, not from
//! `storage::prune`, which is a retention pruner over the whole workspace (no
//! namespace or flow, no file-time window, no dry run). The objects under the
//! namespace's (or the flow's) prefix are listed, each is read back as an
//! execution file ([`uri::parse`], so a namespace file, a key-value entry or
//! anything else under the prefix is never touched), and the ones whose
//! `last_modified` is in `[startDate, endDate]` are deleted by key.
//!
//! Output (`PurgeStorage.java:149-167`): `scannedCount` is the executions
//! whose files were scanned, `purgedCount` the executions with at least one
//! file in the window, `deletedFilesCount` the objects deleted, always 0 on a
//! dry run. `dryRun` defaults to **true**, as Kestra's does.
//!
//! # Where egret differs, on purpose
//!
//! - **Both ends of the window are inclusive.** A file whose store reports no
//!   readable last-modified time is scanned but never in the window, so it is
//!   kept (an age the store does not say is not old).
//! - **`namespace` takes the sub-namespaces with it** (`a.b` scans `a.b` and
//!   `a.b.c`, never `a.bc`); `flowId` needs a `namespace` and names one flow
//!   of exactly that namespace.
//! - **Only the objects go.** The execution rows and their `execution_files`
//!   index rows stay, so a read of a purged file reports it missing.
//! - **A store failure fails the run**, after the objects it had already
//!   deleted: a re-run lists what is left.

use egret_core::Result;
use serde::Deserialize;
use std::collections::BTreeSet;
use std::sync::Arc;
use uuid::Uuid;

use super::super::{Handlers, Outcome, TaskHandler, TaskInput};
use crate::models::Property;
use crate::runners::RenderContext;
use crate::storage::prune::parse_last_modified;
use crate::storage::{uri, FileStore};

/// `io.kestra.plugin.core.storage.PurgeStorage`.
pub const TYPE_ID: &str = "io.kestra.plugin.core.storage.PurgeStorage";

/// `PurgeStorage.java:70-110`, every property a `Property<…>`.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Spec {
    namespace: Option<Property<String>>,
    #[serde(rename = "flowId")]
    flow_id: Option<Property<String>>,
    #[serde(rename = "startDate")]
    start_date: Option<Property<String>>,
    #[serde(rename = "endDate")]
    end_date: Option<Property<String>>,
    #[serde(rename = "dryRun")]
    dry_run: Option<Property<bool>>,
}

/// Register `PurgeStorage`, which needs the file store.
pub fn register(handlers: &mut Handlers, files: Option<Arc<FileStore>>) {
    handlers.add_publishable(Arc::new(PurgeStorage { files }));
}

#[derive(Debug)]
pub struct PurgeStorage {
    files: Option<Arc<FileStore>>,
}

/// A rendered, validated spec.
#[derive(Debug)]
pub(crate) struct Plan {
    /// The namespace as a URI path (`a/b`) and the flow's slug.
    ns_path: Option<String>,
    flow_slug: Option<String>,
    start: Option<chrono::DateTime<chrono::Utc>>,
    end: chrono::DateTime<chrono::Utc>,
    dry_run: bool,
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

/// Java's `ZonedDateTime.parse`, as `TypeConverter.toZonedDateTime` reads a
/// rendered date: RFC 3339, with an optional trailing `[Region/City]`.
fn parse_date(s: &str, name: &str) -> std::result::Result<chrono::DateTime<chrono::Utc>, String> {
    let t = s.trim();
    let t = match (t.ends_with(']'), t.rfind('[')) {
        (true, Some(i)) => &t[..i],
        _ => t,
    };
    chrono::DateTime::parse_from_rfc3339(t)
        .map(|d| d.with_timezone(&chrono::Utc))
        .map_err(|e| {
            format!(
                "`{name}` must be an ISO 8601 date-time such as 2025-01-01T00:00:00Z, and it is \
                 {s:?}: {e}"
            )
        })
}

/// Every property rendered and validated, without a store. `Err` is the
/// message of a FAILED run.
pub(crate) fn plan(spec: &Spec, cx: &RenderContext) -> std::result::Result<Plan, String> {
    let namespace = render(&spec.namespace, "namespace", cx)?;
    let flow = render(&spec.flow_id, "flowId", cx)?;
    if flow.is_some() && namespace.is_none() {
        return Err("`flowId` needs a `namespace`".to_string());
    }
    let start = render(&spec.start_date, "startDate", cx)?
        .map(|s| parse_date(&s, "startDate"))
        .transpose()?;
    let end = match render(&spec.end_date, "endDate", cx)? {
        Some(s) => parse_date(&s, "endDate")?,
        None => return Err("`endDate` must not be null".to_string()),
    };
    let dry_run = render(&spec.dry_run, "dryRun", cx)?.unwrap_or(true);
    Ok(Plan {
        ns_path: namespace.as_deref().map(uri::namespace_as_path),
        flow_slug: flow.as_deref().map(uri::slugify_str),
        start,
        end,
        dry_run,
    })
}

impl Plan {
    /// The key prefix, under the workspace's root, that holds every file the
    /// plan can match; ends with `/` so `a/b` never lists `a/bc`.
    fn key_prefix(&self, root: &str) -> String {
        match (&self.ns_path, &self.flow_slug) {
            (Some(ns), Some(flow)) => format!("{root}{ns}/{flow}/executions/"),
            (Some(ns), None) => format!("{root}{ns}/"),
            _ => root.to_string(),
        }
    }

    /// Whether `u`'s execution is in the namespace/flow the plan names.
    fn in_scope(&self, u: &uri::ExecUri) -> bool {
        match (&self.ns_path, &self.flow_slug) {
            (Some(ns), Some(flow)) => &u.ns_path == ns && &u.flow_slug == flow,
            (Some(ns), None) => {
                &u.ns_path == ns
                    || u.ns_path
                        .strip_prefix(ns.as_str())
                        .is_some_and(|rest| rest.starts_with('/'))
            }
            _ => true,
        }
    }

    fn in_window(&self, t: chrono::DateTime<chrono::Utc>) -> bool {
        t <= self.end && self.start.is_none_or(|s| t >= s)
    }
}

/// What a purge counted, in the task's output shape.
#[derive(Debug, Default)]
struct Counts {
    scanned: usize,
    purged: usize,
    deleted: u64,
}

impl Counts {
    fn output(&self) -> serde_json::Value {
        serde_json::json!({
            "scannedCount": self.scanned,
            "purgedCount": self.purged,
            "deletedFilesCount": self.deleted,
        })
    }
}

fn store_err(what: &str, e: impl std::fmt::Display) -> egret_core::Error {
    egret_core::Error::Internal(anyhow::anyhow!("{TYPE_ID}: {what}: {e}"))
}

async fn purge(fs: &FileStore, workspace: Uuid, p: &Plan) -> Result<Counts> {
    let root = format!("{}{}/", fs.prefix, workspace.hyphenated());
    let key_prefix = p.key_prefix(&root);
    let listing = fs
        .store
        .list(&key_prefix, None)
        .await
        .map_err(|e| store_err("listing the stored files failed", e))?;
    let mut scanned: BTreeSet<Uuid> = BTreeSet::new();
    let mut purged: BTreeSet<Uuid> = BTreeSet::new();
    let mut doomed: Vec<&str> = Vec::new();
    for o in &listing.objects {
        if !o.key.starts_with(&key_prefix) {
            continue;
        }
        let Some(path) = o.key.strip_prefix(&root) else {
            continue;
        };
        let u = format!("{}{path}", uri::SCHEME_PREFIX);
        let Ok(parsed) = uri::parse(&u) else { continue };
        if parsed.to_uri() != u || !p.in_scope(&parsed) {
            continue;
        }
        scanned.insert(parsed.execution);
        let in_window = o
            .last_modified
            .as_deref()
            .and_then(parse_last_modified)
            .is_some_and(|t| p.in_window(t));
        if in_window {
            purged.insert(parsed.execution);
            doomed.push(&o.key);
        }
    }
    let mut counts = Counts {
        scanned: scanned.len(),
        purged: purged.len(),
        deleted: 0,
    };
    if p.dry_run {
        return Ok(counts);
    }
    for key in doomed {
        fs.store
            .delete(&format!("s3://{}/{key}", fs.bucket))
            .await
            .map_err(|e| store_err(&format!("deleting {key} failed"), e))?;
        counts.deleted += 1;
    }
    Ok(counts)
}

#[async_trait::async_trait]
impl TaskHandler for PurgeStorage {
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
        let Some(fs) = self.files.as_deref() else {
            return Ok(Outcome::failed_with(format!(
                "{TYPE_ID}: no file store is configured, so there is no stored file to purge"
            )));
        };
        let counts = purge(fs, task.workspace_id, &p).await?;
        task.log
            .info(&format!(
                "{}: scanned {} executions, {} with files in the window, deleted {} files",
                if p.dry_run { "dry run" } else { "purged" },
                counts.scanned,
                counts.purged,
                counts.deleted
            ))
            .await;
        Ok(Outcome::succeeded_with(counts.output()))
    }

    /// Nothing to cancel: a re-run lists what is left.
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

    const END: &str = "2026-10-18T10:00:00Z";

    #[test]
    fn end_date_is_required_and_dates_must_parse() {
        assert!(planned(serde_json::json!({}))
            .unwrap_err()
            .contains("endDate"));
        let e = planned(serde_json::json!({"endDate": "tomorrow"})).unwrap_err();
        assert!(e.contains("`endDate`"), "{e}");
        let e = planned(serde_json::json!({"endDate": END, "startDate": "x"})).unwrap_err();
        assert!(e.contains("`startDate`"), "{e}");
    }

    #[test]
    fn dry_run_defaults_to_true_and_flow_id_needs_a_namespace() {
        assert!(
            planned(serde_json::json!({"endDate": END}))
                .unwrap()
                .dry_run
        );
        let p = planned(serde_json::json!({"endDate": END, "dryRun": false})).unwrap();
        assert!(!p.dry_run);
        let e = planned(serde_json::json!({"endDate": END, "flowId": "f"})).unwrap_err();
        assert!(e.contains("namespace"), "{e}");
    }

    #[test]
    fn the_scope_is_the_namespace_and_its_children_never_a_sibling() {
        let p = planned(serde_json::json!({"endDate": END, "namespace": "a.b"})).unwrap();
        let u = |ns: &str, flow: &str| uri::ExecUri {
            ns_path: ns.into(),
            flow_slug: flow.into(),
            execution: Uuid::nil(),
            tail: uri::Tail::Execution { file: "x".into() },
        };
        assert!(p.in_scope(&u("a/b", "f")) && p.in_scope(&u("a/b/c", "f")));
        assert!(!p.in_scope(&u("a/bc", "f")) && !p.in_scope(&u("a", "b")));
        let p =
            planned(serde_json::json!({"endDate": END, "namespace": "a.b", "flowId": "My_Flow"}))
                .unwrap();
        assert!(p.in_scope(&u("a/b", "my-flow")));
        assert!(!p.in_scope(&u("a/b/c", "my-flow")) && !p.in_scope(&u("a/b", "other")));
    }
}
