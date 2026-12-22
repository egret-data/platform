//! Workbook document validation (spec §5).

use serde_json::Value;

use crate::dto::{ValidationError, WorkbookDoc};

/// Document limits from spec §5.
pub const MAX_TABS: usize = 20;
pub const MAX_COLUMNS_PER_TAB: usize = 500;
pub const MAX_DOC_BYTES: usize = 1_048_576;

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

/// Parse and validate a saved workbook document. Every save runs this function.
pub fn parse(value: Value) -> Result<WorkbookDoc, ValidationError> {
    check_filter_ops(&value)?;
    let doc: WorkbookDoc = serde_path_to_error::deserialize(value).map_err(|e| {
        let path = e.path().to_string();
        let field = if path == "." { "doc".to_string() } else { path };
        ValidationError::new(field, e.inner().to_string())
    })?;
    validate(&doc)?;
    Ok(doc)
}

/// Validate a typed document against the spec §5 limits.
pub fn validate(doc: &WorkbookDoc) -> Result<(), ValidationError> {
    if doc.schema != 1 {
        return Err(ValidationError::new(
            "schema",
            format!("unsupported document schema {}", doc.schema),
        ));
    }
    if doc.tabs.len() > MAX_TABS {
        return Err(ValidationError::new(
            "tabs",
            format!("at most {MAX_TABS} tabs (got {})", doc.tabs.len()),
        ));
    }
    for (i, tab) in doc.tabs.iter().enumerate() {
        if !valid_tab_key(&tab.key) {
            return Err(ValidationError::new(
                format!("tabs[{i}].key"),
                "tab key must match [a-z0-9]{1,16}",
            ));
        }
        if tab.columns.len() > MAX_COLUMNS_PER_TAB {
            return Err(ValidationError::new(
                format!("tabs[{i}].columns"),
                format!(
                    "at most {MAX_COLUMNS_PER_TAB} columns per tab (got {})",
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
    if bytes.len() > MAX_DOC_BYTES {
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
            source: TabSource::Table {
                database_id: Uuid::nil(),
                catalog: "iceberg".into(),
                schema: "sales".into(),
                table: "orders".into(),
            },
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
