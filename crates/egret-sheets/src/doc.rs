//! Workbook document validation (spec §5).

use serde_json::Value;

use crate::dto::{TabKind, ValidationError, WorkbookDoc};

/// Document limits from spec §5.
pub const MAX_TABS: usize = 20;
pub const MAX_COLUMNS_PER_TAB: usize = 500;
pub const MAX_DOC_BYTES: usize = 1_048_576;
/// Calculated columns per data tab (S2 spec §5, `sheets.max_calc_columns`).
pub const MAX_CALC_COLUMNS: usize = 50;

/// The limits one save enforces. The tab count and the calculated columns per data tab are
/// per-workspace settings (`sheets.max_tabs`, `sheets.max_calc_columns`); the rest are fixed
/// by spec §5.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub max_tabs: usize,
    pub max_columns_per_tab: usize,
    pub max_doc_bytes: usize,
    pub max_calc_columns: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_tabs: MAX_TABS,
            max_columns_per_tab: MAX_COLUMNS_PER_TAB,
            max_doc_bytes: MAX_DOC_BYTES,
            max_calc_columns: MAX_CALC_COLUMNS,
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

/// Sheet-tab name rules (spec §4.1), worded as the F4 tab strip words them. Sheet tabs name
/// IronCalc sheets, so a name must fit there; data tabs (S1 docs) keep the names they have,
/// but no sheet tab may share one in any case.
fn validate_tab_names(tabs: &[crate::dto::SheetTab]) -> Result<(), ValidationError> {
    use crate::sheet::model::{FORBIDDEN_TAB_CHARS, MAX_TAB_NAME};
    use unicode_normalization::UnicodeNormalization;

    let folded: Vec<String> = tabs
        .iter()
        .map(|t| t.name.trim().nfc().collect::<String>().to_lowercase())
        .collect();
    for (i, tab) in tabs.iter().enumerate() {
        let field = format!("tabs[{i}].name");
        let is_sheet = tab.kind == TabKind::Sheet;
        if is_sheet {
            let trimmed = tab.name.trim();
            if trimmed.is_empty() {
                return Err(ValidationError::new(field, "Type a name for the tab."));
            }
            if trimmed.nfc().count() > MAX_TAB_NAME {
                return Err(ValidationError::new(
                    field,
                    format!("A tab name can be at most {MAX_TAB_NAME} characters."),
                ));
            }
            if trimmed.contains(FORBIDDEN_TAB_CHARS) {
                return Err(ValidationError::new(
                    field,
                    "A tab name can't contain any of these characters: [ ] : * ? / \\",
                ));
            }
            if trimmed.starts_with("__") {
                return Err(ValidationError::new(
                    field,
                    "A tab name can't start with two underscores (__).",
                ));
            }
        }
        let clash = (0..i)
            .find(|&j| folded[j] == folded[i] && (is_sheet || tabs[j].kind == TabKind::Sheet));
        if let Some(j) = clash {
            return Err(ValidationError::new(
                field,
                format!(
                    "Another tab is already called “{}”. Choose a different name.",
                    tabs[j].name
                ),
            ));
        }
    }
    Ok(())
}

/// The calculated-column limit for a save that replaces `previous` (S2 QA S4): a data tab over
/// `max` passes when it existed in `previous` and the save reduces its count, or keeps the
/// count with the same formulas in the same order (a workbook, tab or column rename). Adding a
/// calculated column, or rewriting a formula, while over the limit is refused, as is a new data
/// tab over it. Under the limit nothing is checked here.
pub fn check_calc_columns(
    doc: &WorkbookDoc,
    previous: Option<&WorkbookDoc>,
    max: usize,
) -> Result<(), ValidationError> {
    for (i, tab) in doc.tabs.iter().enumerate() {
        let n = tab.calculated.len();
        if n <= max {
            continue;
        }
        let before = previous.and_then(|p| {
            p.tabs
                .iter()
                .find(|o| o.key == tab.key && o.kind == TabKind::Data)
        });
        let kept = before.is_some_and(|o| {
            n < o.calculated.len()
                || (n == o.calculated.len()
                    && tab
                        .calculated
                        .iter()
                        .zip(&o.calculated)
                        .all(|(a, b)| a.formula == b.formula))
        });
        if !kept {
            return Err(ValidationError::new(
                format!("tabs[{i}].calculated"),
                format!("at most {max} calculated columns per tab (got {n})"),
            ));
        }
    }
    Ok(())
}

/// Longest formula a calculated column may hold (characters).
pub const MAX_FORMULA_CHARS: usize = 8192;

fn valid_calc_id(id: &str) -> bool {
    id.strip_prefix("c_").is_some_and(|rest| {
        (1..=30).contains(&rest.len())
            && rest
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    })
}

/// Calculated column ids, names and formulas (S2 spec §5): an id matches `c_[a-z0-9_]{1,30}`
/// and is unique; a name is not blank and, trimmed and case-folded, names no other calculated
/// column and no source column the tab lists; a formula starts with `=`.
fn validate_calc(i: usize, tab: &crate::dto::SheetTab) -> Result<(), ValidationError> {
    let fold = |s: &str| s.trim().to_lowercase();
    let source: std::collections::HashSet<String> = tab
        .columns
        .iter()
        .map(|c| c.id.as_str())
        .chain(tab.order.iter().map(String::as_str))
        .filter(|id| !tab.calculated.iter().any(|c| c.id == *id))
        .map(fold)
        .collect();
    let mut ids = std::collections::HashSet::new();
    let mut names = std::collections::HashSet::new();
    for (j, c) in tab.calculated.iter().enumerate() {
        let at = |f: &str| format!("tabs[{i}].calculated[{j}].{f}");
        if !valid_calc_id(&c.id) {
            return Err(ValidationError::new(
                at("id"),
                "a calculated column id must match c_[a-z0-9_]{1,30}",
            ));
        }
        if !ids.insert(c.id.as_str()) {
            return Err(ValidationError::new(
                at("id"),
                format!("duplicate calculated column id `{}`", c.id),
            ));
        }
        let name = fold(&c.name);
        if name.is_empty() {
            return Err(ValidationError::new(
                at("name"),
                "a calculated column needs a name",
            ));
        }
        if source.contains(&name) || !names.insert(name) {
            return Err(ValidationError::new(
                at("name"),
                format!("another column is already named `{}`", c.name.trim()),
            ));
        }
        if !c.formula.starts_with('=') {
            return Err(ValidationError::new(
                at("formula"),
                "a formula starts with `=`",
            ));
        }
        if c.formula.chars().count() > MAX_FORMULA_CHARS {
            return Err(ValidationError::new(
                at("formula"),
                format!("a formula is at most {MAX_FORMULA_CHARS} characters"),
            ));
        }
    }
    Ok(())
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
            _ => {}
        }
        if tab.calculated.len() > limits.max_calc_columns {
            return Err(ValidationError::new(
                format!("tabs[{i}].calculated"),
                format!(
                    "at most {} calculated columns per tab (got {})",
                    limits.max_calc_columns,
                    tab.calculated.len()
                ),
            ));
        }
        validate_calc(i, tab)?;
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
    validate_tab_names(&doc.tabs)?;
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
            columns: Vec::new(),
            order: Vec::new(),
            frozen: FrozenConfig::default(),
            sort: Vec::new(),
            filters: Vec::new(),
        }
    }

    fn calc_doc(formulas: &[&str]) -> WorkbookDoc {
        let mut t = tab("d");
        t.calculated = formulas
            .iter()
            .enumerate()
            .map(|(i, f)| crate::dto::CalcColumn {
                id: format!("c{i}"),
                name: format!("C{i}"),
                formula: (*f).into(),
            })
            .collect();
        WorkbookDoc {
            schema: 1,
            tabs: vec![t],
            active_tab: "d".into(),
        }
    }

    #[test]
    fn calc_columns_over_a_lowered_limit_pass_only_when_kept_or_reduced() {
        let prev = calc_doc(&["=1", "=2", "=3"]);
        let check = |d: &WorkbookDoc, p: Option<&WorkbookDoc>| check_calc_columns(d, p, 1);
        assert!(check(&calc_doc(&["=1"]), None).is_ok(), "at the limit");
        assert!(check(&prev, Some(&prev)).is_ok(), "same count and formulas");
        let mut renamed = prev.clone();
        renamed.tabs[0].calculated[2].name = "Margin".into();
        assert!(check(&renamed, Some(&prev)).is_ok(), "column rename");
        assert!(
            check(&calc_doc(&["=9", "=2"]), Some(&prev)).is_ok(),
            "reduced"
        );
        let err = check(&calc_doc(&["=1", "=2", "=4"]), Some(&prev)).unwrap_err();
        assert_eq!(err.field, "tabs[0].calculated");
        assert!(check(&calc_doc(&["=1", "=2", "=3", "=4"]), Some(&prev)).is_err());
        assert!(
            check(&prev, None).is_err(),
            "a new workbook has nothing to keep"
        );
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
