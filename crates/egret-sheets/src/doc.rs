//! Workbook document validation (spec §5).

use serde_json::Value;

use crate::dto::{TabKind, ValidationError, WorkbookDoc};

/// Document limits from spec §5.
pub const MAX_TABS: usize = 20;
pub const MAX_COLUMNS_PER_TAB: usize = 500;
pub const MAX_DOC_BYTES: usize = 1_048_576;

/// The limits one save enforces. The tab count is a per-workspace setting
/// (`sheets.max_tabs`); the rest are fixed by spec §5.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub max_tabs: usize,
    pub max_columns_per_tab: usize,
    pub max_doc_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_tabs: MAX_TABS,
            max_columns_per_tab: MAX_COLUMNS_PER_TAB,
            max_doc_bytes: MAX_DOC_BYTES,
        }
    }
}

/// Filter operators admitted by spec §5.
const FILTER_OPS: &[&str] = &[
    "eq",
    "ne",
    "lt",
    "le",
    "gt",
    "ge",
    "in",
    "not_in",
    "contains",
    "starts_with",
    "is_null",
    "not_null",
    "between",
    "is_error",
];

fn valid_tab_key(key: &str) -> bool {
    (1..=16).contains(&key.len())
        && key
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

fn known_filter_op(op: &str) -> bool {
    FILTER_OPS.contains(&op)
}

/// Check filter operators on the raw JSON before typed deserialisation, so an unknown `op` is
/// reported with its exact field path rather than a generic serde error.
fn check_filter_ops(value: &Value) -> Result<(), ValidationError> {
    let Some(tabs) = value.get("tabs").and_then(Value::as_array) else {
        return Ok(());
    };
    for (ti, tab) in tabs.iter().enumerate() {
        let Some(filters) = tab.get("filters").and_then(Value::as_array) else {
            continue;
        };
        for (fi, filter) in filters.iter().enumerate() {
            let field = format!("tabs[{ti}].filters[{fi}].op");
            match filter.get("op").and_then(Value::as_str) {
                Some(op) if known_filter_op(op) => {}
                Some(op) => {
                    return Err(ValidationError::new(
                        field,
                        format!("unknown filter op `{op}`"),
                    ));
                }
                None => return Err(ValidationError::new(field, "missing filter op")),
            }
        }
    }
    Ok(())
}

/// Parse and validate a saved workbook document against the spec §5 limits.
pub fn parse(value: Value) -> Result<WorkbookDoc, ValidationError> {
    parse_with(value, &Limits::default())
}

/// [`parse`] with the calling workspace's limits (its `sheets.max_tabs`).
pub fn parse_with(value: Value, limits: &Limits) -> Result<WorkbookDoc, ValidationError> {
    check_filter_ops(&value)?;
    let doc: WorkbookDoc = serde_path_to_error::deserialize(value).map_err(|e| {
        let path = e.path().to_string();
        let field = if path == "." { "doc".to_string() } else { path };
        ValidationError::new(field, e.inner().to_string())
    })?;
    validate_with(&doc, limits)?;
    Ok(doc)
}

/// Validate a typed document against the spec §5 limits.
pub fn validate(doc: &WorkbookDoc) -> Result<(), ValidationError> {
    validate_with(doc, &Limits::default())
}

/// [`validate`] with the calling workspace's limits.
pub fn validate_with(doc: &WorkbookDoc, limits: &Limits) -> Result<(), ValidationError> {
    if doc.schema != 1 {
        return Err(ValidationError::new(
            "schema",
            format!("unsupported document schema {}", doc.schema),
        ));
    }
    if doc.tabs.len() > limits.max_tabs {
        return Err(ValidationError::new(
            "tabs",
            format!("at most {} tabs (got {})", limits.max_tabs, doc.tabs.len()),
        ));
    }
    for (i, tab) in doc.tabs.iter().enumerate() {
        if !valid_tab_key(&tab.key) {
            return Err(ValidationError::new(
                format!("tabs[{i}].key"),
                "tab key must match [a-z0-9]{1,16}",
            ));
        }
        match tab.kind {
            TabKind::Data if tab.source.is_none() => {
                return Err(ValidationError::new(
                    format!("tabs[{i}].source"),
                    "a data tab needs a source",
                ));
            }
            TabKind::Sheet if tab.source.is_some() => {
                return Err(ValidationError::new(
                    format!("tabs[{i}].source"),
                    "a sheet tab has no source",
                ));
            }
            TabKind::Sheet if !tab.calculated.is_empty() => {
                return Err(ValidationError::new(
                    format!("tabs[{i}].calculated"),
                    "calculated columns belong to data tabs",
                ));
            }
            TabKind::Data if tab.content.is_some() => {
                return Err(ValidationError::new(
                    format!("tabs[{i}].content"),
                    "content belongs to sheet tabs",
                ));
            }
            // S3 B1 froze the wire shape; the pivot/chart rules (spec §5) arrive with B4.
            // Until then such tabs are refused, so nothing saved now can break those rules.
            TabKind::Pivot | TabKind::Chart => {
                return Err(ValidationError::new(
                    format!("tabs[{i}].kind"),
                    "pivot and chart tabs are not available yet",
                ));
            }
            TabKind::Data | TabKind::Sheet if tab.viz.is_some() => {
                return Err(ValidationError::new(
                    format!("tabs[{i}].viz"),
                    "only pivot and chart tabs have a viz",
                ));
            }
            _ => {}
        }
        if tab.columns.len() > limits.max_columns_per_tab {
            return Err(ValidationError::new(
                format!("tabs[{i}].columns"),
                format!(
                    "at most {} columns per tab (got {})",
                    limits.max_columns_per_tab,
                    tab.columns.len()
                ),
            ));
        }
    }
    let mut seen = std::collections::HashSet::new();
    for (i, tab) in doc.tabs.iter().enumerate() {
        if !seen.insert(tab.key.as_str()) {
            return Err(ValidationError::new(
                format!("tabs[{i}].key"),
                format!("duplicate tab key `{}`", tab.key),
            ));
        }
    }
    if !doc.tabs.is_empty() && !doc.tabs.iter().any(|t| t.key == doc.active_tab) {
        return Err(ValidationError::new(
            "active_tab",
            format!("active_tab `{}` is not the key of any tab", doc.active_tab),
        ));
    }
    let bytes = serde_json::to_vec(doc)
        .map_err(|e| ValidationError::new("doc", format!("cannot serialise document: {e}")))?;
    if bytes.len() > limits.max_doc_bytes {
        return Err(ValidationError::new(
            "doc",
            format!("document exceeds 1 MiB ({} bytes)", bytes.len()),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dto::{FrozenConfig, SheetTab, TabKind, TabSource};
    use uuid::Uuid;

    fn tab(key: &str) -> SheetTab {
        SheetTab {
            key: key.into(),
            name: "Orders".into(),
            kind: TabKind::Data,
            source: Some(TabSource::Table {
                database_id: Uuid::nil(),
                catalog: "iceberg".into(),
                schema: "sales".into(),
                table: "orders".into(),
            }),
            calculated: Vec::new(),
            content: None,
            viz: None,
            columns: Vec::new(),
            order: Vec::new(),
            frozen: FrozenConfig::default(),
            sort: Vec::new(),
            filters: Vec::new(),
        }
    }

    #[test]
    fn tab_key_regex_matches_spec() {
        assert!(valid_tab_key("t1"));
        assert!(valid_tab_key("abcdef0123456789"));
        assert!(!valid_tab_key(""));
        assert!(!valid_tab_key("abcdef01234567890"));
        assert!(!valid_tab_key("T1"));
        assert!(!valid_tab_key("t-1"));
    }

    #[test]
    fn schema_must_be_one() {
        let doc = WorkbookDoc {
            schema: 2,
            tabs: vec![tab("t1")],
            active_tab: "t1".into(),
        };
        let err = validate(&doc).unwrap_err();
        assert_eq!(err.field, "schema");
    }
}
