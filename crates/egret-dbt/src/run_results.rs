//! `run_results.json` joined to the `manifest.json` of the same run: one [`NodeResult`] per node
//! dbt built, tested or seeded. Pure parsing, no I/O; `history_store` writes the rows.
//!
//! Both files are written by dbt inside the pod, so they are untrusted: every field is read
//! defensively and a node that does not make sense is left out, never a failure of the run.

use chrono::{DateTime, Utc};
use serde_json::Value;

/// A node that has a row in the history (sources are measured by freshness, not built).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Model,
    Test,
    Seed,
    Snapshot,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Model => "model",
            Kind::Test => "test",
            Kind::Seed => "seed",
            Kind::Snapshot => "snapshot",
        }
    }

    fn of_unique_id(id: &str) -> Option<Kind> {
        match id.split('.').next()? {
            "model" => Some(Kind::Model),
            "test" => Some(Kind::Test),
            "seed" => Some(Kind::Seed),
            "snapshot" => Some(Kind::Snapshot),
            _ => None,
        }
    }
}

/// What the history stores of one node in one run.
#[derive(Debug, Clone, PartialEq)]
pub struct NodeResult {
    pub unique_id: String,
    pub name: String,
    pub kind: Kind,
    /// `success`, `error`, `skipped`, `warn`, `pass` or `fail`.
    pub status: &'static str,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    pub duration_s: Option<f64>,
    pub rows: Option<i64>,
    pub error_short: Option<String>,
    pub attached_node: Option<String>,
    pub column_name: Option<String>,
    pub test_type: Option<String>,
    /// A test: `error` or `warn`.
    pub severity: Option<&'static str>,
    pub failures: Option<i64>,
}

/// The longest error kept: one line, so the Health list stays a list.
const ERROR_MAX: usize = 200;

/// The status dbt wrote, mapped to the ones the history knows; `None` for one it does not.
fn status_of(raw: &str) -> Option<&'static str> {
    Some(match raw {
        "success" => "success",
        "error" | "runtime error" => "error",
        "skipped" => "skipped",
        "warn" | "partial success" => "warn",
        "pass" => "pass",
        "fail" => "fail",
        _ => return None,
    })
}

/// First line of a dbt message with every path (a word holding a `/`) taken out and cut to
/// [`ERROR_MAX`] characters. dbt names files in its errors; a path is not for the Health page.
pub fn short_error(message: &str) -> Option<String> {
    let line = message.lines().map(str::trim).find(|l| !l.is_empty())?;
    let cleaned: Vec<String> = line
        .split_whitespace()
        .map(|w| {
            if w.contains('/') || w.contains('\\') {
                // Keep the brackets around a path ("(models/x.sql)"), lose the path.
                let open = w.starts_with('(');
                let close = w.ends_with(')') || w.ends_with("),") || w.ends_with("):");
                format!(
                    "{}…{}",
                    if open { "(" } else { "" },
                    if close { ")" } else { "" }
                )
            } else {
                w.to_string()
            }
        })
        .collect();
    let mut out = cleaned.join(" ");
    if out.chars().count() > ERROR_MAX {
        out = out.chars().take(ERROR_MAX - 1).collect::<String>() + "…";
    }
    Some(out)
}

fn time(v: &Value) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(v.as_str()?)
        .ok()
        .map(|t| t.with_timezone(&Utc))
}

/// The tests of a manifest know the node they check: `attached_node` (dbt 1.6+), else the first
/// model, seed, snapshot or source the test depends on.
pub fn attached(node: &Value) -> Option<String> {
    if let Some(a) = node.get("attached_node").and_then(Value::as_str) {
        return Some(a.to_string());
    }
    node.pointer("/depends_on/nodes")?
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .find(|n| {
            ["model.", "seed.", "snapshot.", "source."]
                .iter()
                .any(|p| n.starts_with(p))
        })
        .map(str::to_string)
}

/// The nodes of one run. `manifest` may be absent (a pod that did not leave one): the results
/// are then kept without what only the manifest knows (the model a test checks, its column).
pub fn parse(run_results: &[u8], manifest: Option<&[u8]>) -> Vec<NodeResult> {
    let Ok(rr) = serde_json::from_slice::<Value>(run_results) else {
        return Vec::new();
    };
    let manifest: Option<Value> = manifest.and_then(|m| serde_json::from_slice(m).ok());
    let Some(results) = rr.get("results").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for r in results {
        let Some(unique_id) = r.get("unique_id").and_then(Value::as_str) else {
            continue;
        };
        let (Some(kind), Some(status)) = (
            Kind::of_unique_id(unique_id),
            r.get("status").and_then(Value::as_str).and_then(status_of),
        ) else {
            continue;
        };
        let node = manifest
            .as_ref()
            .and_then(|m| m.pointer("/nodes"))
            .and_then(|n| n.get(unique_id));
        let name = node
            .and_then(|n| n.get("name"))
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| unique_id.split('.').nth(2).unwrap_or(unique_id).to_string());
        // Timing: `compile` then `execute`; the node ran from the first start to the last end.
        let timing = r.get("timing").and_then(Value::as_array);
        let started_at = timing
            .into_iter()
            .flatten()
            .filter_map(|t| time(&t["started_at"]))
            .min();
        let finished_at = timing
            .into_iter()
            .flatten()
            .filter_map(|t| time(&t["completed_at"]))
            .max();
        let duration_s = r
            .get("execution_time")
            .and_then(Value::as_f64)
            .filter(|d| d.is_finite() && *d >= 0.0);
        let rows = r
            .pointer("/adapter_response/rows_affected")
            .and_then(Value::as_i64)
            .filter(|n| *n >= 0);
        let failing = matches!(status, "error" | "fail" | "warn");
        let error_short = if failing {
            r.get("message")
                .and_then(Value::as_str)
                .and_then(short_error)
        } else {
            None
        };
        let is_test = kind == Kind::Test;
        let (attached_node, column_name, test_type, severity) = if is_test {
            let n = node;
            (
                n.and_then(attached),
                n.and_then(|n| n.get("column_name"))
                    .and_then(Value::as_str)
                    .map(str::to_string),
                Some(
                    n.and_then(|n| n.pointer("/test_metadata/name"))
                        .and_then(Value::as_str)
                        .map(str::to_string)
                        .unwrap_or_else(|| "singular".to_string()),
                ),
                Some(
                    match n
                        .and_then(|n| n.pointer("/config/severity"))
                        .and_then(Value::as_str)
                        .map(str::to_ascii_lowercase)
                        .as_deref()
                    {
                        Some("warn") => "warn",
                        _ => "error",
                    },
                ),
            )
        } else {
            (None, None, None, None)
        };
        out.push(NodeResult {
            unique_id: unique_id.to_string(),
            name,
            kind,
            status,
            started_at,
            finished_at,
            duration_s,
            rows,
            error_short,
            attached_node,
            column_name,
            test_type,
            severity,
            failures: if is_test {
                r.get("failures")
                    .and_then(Value::as_i64)
                    .filter(|n| *n >= 0)
            } else {
                None
            },
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn rr(results: Value) -> Vec<u8> {
        json!({"results": results}).to_string().into_bytes()
    }

    #[test]
    fn a_model_and_its_column_test_are_joined_to_the_manifest() {
        let run = rr(json!([
            {"unique_id": "model.shop.orders", "status": "success", "execution_time": 2.5,
             "adapter_response": {"rows_affected": 42},
             "timing": [
                {"name": "compile", "started_at": "2026-12-10T10:00:00Z", "completed_at": "2026-12-10T10:00:01Z"},
                {"name": "execute", "started_at": "2026-12-10T10:00:01Z", "completed_at": "2026-12-10T10:00:03Z"}]},
            {"unique_id": "test.shop.not_null_orders_id.abc", "status": "fail", "failures": 3,
             "message": "Got 3 results, configured to fail if != 0", "execution_time": 0.5},
        ]));
        let manifest = json!({"nodes": {
            "model.shop.orders": {"name": "orders"},
            "test.shop.not_null_orders_id.abc": {
                "name": "not_null_orders_id", "column_name": "id",
                "attached_node": "model.shop.orders",
                "test_metadata": {"name": "not_null"}, "config": {"severity": "WARN"}}
        }})
        .to_string();
        let got = parse(&run, Some(manifest.as_bytes()));
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].name, "orders");
        assert_eq!(got[0].rows, Some(42));
        assert_eq!(got[0].duration_s, Some(2.5));
        assert_eq!(
            got[0].finished_at.unwrap().to_rfc3339(),
            "2026-12-10T10:00:03+00:00"
        );
        let t = &got[1];
        assert_eq!(t.kind, Kind::Test);
        assert_eq!(t.status, "fail");
        assert_eq!(t.failures, Some(3));
        assert_eq!(t.attached_node.as_deref(), Some("model.shop.orders"));
        assert_eq!(t.column_name.as_deref(), Some("id"));
        assert_eq!(t.test_type.as_deref(), Some("not_null"));
        assert_eq!(t.severity, Some("warn"));
        assert_eq!(
            t.error_short.as_deref(),
            Some("Got 3 results, configured to fail if != 0")
        );
    }

    #[test]
    fn an_older_manifest_names_the_checked_model_by_what_the_test_depends_on() {
        let run = rr(json!([{"unique_id": "test.shop.t.1", "status": "pass"}]));
        let manifest = json!({"nodes": {"test.shop.t.1": {
            "name": "t", "depends_on": {"nodes": ["macro.dbt.test_x", "model.shop.orders"]}}}})
        .to_string();
        let got = parse(&run, Some(manifest.as_bytes()));
        assert_eq!(got[0].attached_node.as_deref(), Some("model.shop.orders"));
        assert_eq!(got[0].test_type.as_deref(), Some("singular"));
        assert_eq!(got[0].severity, Some("error"));
    }

    #[test]
    fn nodes_that_are_not_history_and_odd_statuses_are_left_out() {
        let run = rr(json!([
            {"unique_id": "operation.shop.on-run-end", "status": "success"},
            {"unique_id": "model.shop.a", "status": "mystery"},
            {"unique_id": "model.shop.b", "status": "partial success"},
            {"unique_id": "seed.shop.c", "status": "runtime error", "message": "boom"},
            {"status": "success"},
        ]));
        let got = parse(&run, None);
        assert_eq!(got.len(), 2);
        assert_eq!((got[0].name.as_str(), got[0].status), ("b", "warn"));
        assert_eq!((got[1].kind, got[1].status), (Kind::Seed, "error"));
        assert_eq!(got[1].error_short.as_deref(), Some("boom"));
    }

    #[test]
    fn garbage_is_no_results_not_a_failure() {
        assert!(parse(b"not json", None).is_empty());
        assert!(parse(b"{}", None).is_empty());
        assert!(parse(br#"{"results":3}"#, Some(b"also not json")).is_empty());
    }

    #[test]
    fn an_error_is_one_line_without_paths_and_cut() {
        let e = short_error(
            "\n  Database Error in model orders (models/staging/orders.sql)\n  more lines",
        )
        .unwrap();
        assert_eq!(e, "Database Error in model orders (…)");
        assert_eq!(
            short_error("failed reading /var/run/secret/x now").unwrap(),
            "failed reading … now"
        );
        let long = short_error(&"word ".repeat(100)).unwrap();
        assert_eq!(long.chars().count(), 200);
        assert!(long.ends_with('…'));
        assert_eq!(short_error("  \n "), None);
    }
}
