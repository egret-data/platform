//! Workbook document validation (spec §5).

use serde_json::Value;

use crate::dto::{check_object_json, SheetObject, TabKind, ValidationError, WorkbookDoc};

/// Document limits from spec §5.
pub const MAX_TABS: usize = 20;
pub const MAX_COLUMNS_PER_TAB: usize = 500;
pub const MAX_DOC_BYTES: usize = 1_048_576;
/// What [`upgrade`] may add around one tab (its sheet, the object's place and a second name of
/// 31 characters): not counted against `max_doc_bytes`, or a schema-1 document near the limit
/// could not be saved any more once it is schema 2.
const OBJECT_ROOM_BYTES: usize = 512;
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

pub(crate) fn valid_tab_key(key: &str) -> bool {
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
        check_node_filter_ops(tab, &format!("tabs[{ti}]"))?;
        for (oi, obj) in tab
            .get("objects")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .enumerate()
        {
            check_node_filter_ops(obj, &format!("tabs[{ti}].objects[{oi}]"))?;
        }
    }
    Ok(())
}

fn check_node_filter_ops(node: &Value, at: &str) -> Result<(), ValidationError> {
    let Some(filters) = node.get("filters").and_then(Value::as_array) else {
        return Ok(());
    };
    for (fi, filter) in filters.iter().enumerate() {
        let field = format!("{at}.filters[{fi}].op");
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
    Ok(())
}

// ── S3: pivot and chart tabs (spec 2026-12-23 §5) ───────────────────────────

/// Largest serialised `viz.params` of one tab (64 KiB).
pub const MAX_VIZ_PARAMS_BYTES: usize = 64 * 1024;
/// Largest sheet range a chart reads.
pub const MAX_RANGE_CELLS: u64 = 10_000;

const VIZ_KEYS: &[&str] = &["source", "viz_type", "params", "filters"];
const RANGE_SOURCE_KEYS: &[&str] = &["tab", "range", "headers", "gone"];
const CELL_RANGE_KEYS: &[&str] = &["r0", "c0", "r1", "c1"];

fn unknown_key(obj: &Value, allowed: &[&str], at: &str) -> Result<(), ValidationError> {
    let Some(map) = obj.as_object() else {
        return Ok(());
    };
    match map.keys().find(|k| !allowed.contains(&k.as_str())) {
        Some(k) => Err(ValidationError::new(
            format!("{at}.{k}"),
            format!("unknown field `{k}`"),
        )),
        None => Ok(()),
    }
}

/// Unknown fields in a `viz` or a range source, on the raw JSON: serde would drop them, and a
/// misspelt `headers` would silently mean `true`.
fn check_viz_fields(value: &Value) -> Result<(), ValidationError> {
    let Some(tabs) = value.get("tabs").and_then(Value::as_array) else {
        return Ok(());
    };
    for (ti, tab) in tabs.iter().enumerate() {
        check_node_viz_fields(tab, &format!("tabs[{ti}]"))?;
        for (oi, obj) in tab
            .get("objects")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .enumerate()
        {
            check_node_viz_fields(obj, &format!("tabs[{ti}].objects[{oi}]"))?;
        }
    }
    Ok(())
}

fn check_node_viz_fields(node: &Value, base: &str) -> Result<(), ValidationError> {
    let Some(viz) = node.get("viz") else {
        return Ok(());
    };
    let at = format!("{base}.viz");
    unknown_key(viz, VIZ_KEYS, &at)?;
    if let Some(range) = viz.get("source").and_then(|s| s.get("range")) {
        let at = format!("{at}.source.range");
        unknown_key(range, RANGE_SOURCE_KEYS, &at)?;
        if let Some(cells) = range.get("range") {
            unknown_key(cells, CELL_RANGE_KEYS, &format!("{at}.range"))?;
        }
    }
    Ok(())
}

fn kind_word(kind: TabKind) -> &'static str {
    match kind {
        TabKind::Data => "a data tab",
        TabKind::Sheet => "a sheet tab",
        TabKind::Pivot => "a pivot tab",
        TabKind::Chart => "a chart tab",
    }
}

/// Keys of `viz.params`.
const PARAMS_KEYS: &[&str] = &["version", "spec", "settings"];
/// Fields of `egret_bi::chartquery::QuerySpec`.
const SPEC_KEYS: &[&str] = &[
    "metrics",
    "dimensions",
    "columns",
    "filters",
    "orderby",
    "row_limit",
    "rollup_groups",
    "temporal_units",
    "boxplot",
];

/// Refuses a key of the object `v` outside `known`. A non-object is left to `chartparams`.
fn check_known_keys(
    field: &str,
    v: &Value,
    known: &[&str],
    what: &str,
) -> Result<(), ValidationError> {
    let Some(obj) = v.as_object() else {
        return Ok(());
    };
    match obj.keys().find(|k| !known.contains(&k.as_str())) {
        None => Ok(()),
        Some(k) => Err(ValidationError::new(
            field.to_string(),
            format!("{what} has an unknown key {k:?}"),
        )),
    }
}

/// The shape of `viz.params` (spec §5): Explore's `chartparams::validate` (version 2, a query
/// `spec`, a `settings` object), plus the Sheets rules that `spec.filters` is `[]` (filters
/// live in `viz.filters`, bound) and the whole is at most 64 KiB serialised. Field references
/// are not checked here: a source column can disappear after the save (§6.3).
fn check_viz_params(at: &str, viz_type: &str, params: &Value) -> Result<(), ValidationError> {
    let at = format!("{at}.params");
    match params.get("spec").and_then(|s| s.get("filters")) {
        None => {}
        Some(Value::Array(f)) if f.is_empty() => {}
        Some(_) => {
            return Err(ValidationError::new(
                format!("{at}.spec.filters"),
                "params.spec.filters must be empty; a pivot or chart filters with viz.filters",
            ));
        }
    }
    // `chartparams::validate` (Explore) ignores unknown keys; a workbook refuses them so a typo
    // never saves silently (QA B4 S4).
    check_known_keys(&at, params, PARAMS_KEYS, "params")?;
    if let Some(spec) = params.get("spec") {
        check_known_keys(&format!("{at}.spec"), spec, SPEC_KEYS, "params.spec")?;
    }
    if let Err(e) = egret_bi::chartparams::validate(viz_type, params) {
        let msg = match e {
            egret_bi::BiError::BadRequest(m) => m,
            other => other.to_string(),
        };
        // Point at the part `chartparams` names ("params.version …", "params.spec …").
        let field = ["version", "spec", "settings"]
            .into_iter()
            .find(|part| msg.starts_with(&format!("params.{part}")))
            .map_or_else(|| at.clone(), |part| format!("{at}.{part}"));
        return Err(ValidationError::new(field, msg));
    }
    let bytes = serde_json::to_vec(params).map_or(usize::MAX, |b| b.len());
    if bytes > MAX_VIZ_PARAMS_BYTES {
        return Err(ValidationError::new(
            at,
            format!("params are at most 64 KB per tab (got {bytes} bytes)"),
        ));
    }
    Ok(())
}

/// Pivot and chart tab rules (S3 spec §5). A source naming a tab the document no longer has is
/// a delete of a tab a pivot or chart uses: refused at `tabs`, naming the dependent.
pub fn check_viz_tabs(doc: &WorkbookDoc) -> Result<(), ValidationError> {
    for (i, tab) in doc.tabs.iter().enumerate() {
        let at = format!("tabs[{i}].viz");
        let is_pivot = match tab.kind {
            TabKind::Data | TabKind::Sheet => {
                if tab.viz.is_some() {
                    return Err(ValidationError::new(
                        at,
                        "only pivot and chart tabs have a viz",
                    ));
                }
                continue;
            }
            TabKind::Pivot => true,
            TabKind::Chart => false,
        };
        let what = if is_pivot {
            "a pivot tab"
        } else {
            "a chart tab"
        };
        let Some(viz) = tab.viz.as_ref() else {
            return Err(ValidationError::new(at, format!("{what} needs a viz")));
        };
        let data_fields = [
            ("source", tab.source.is_some()),
            ("calculated", !tab.calculated.is_empty()),
            ("content", tab.content.is_some()),
            ("columns", !tab.columns.is_empty()),
            ("order", !tab.order.is_empty()),
            ("sort", !tab.sort.is_empty()),
            ("filters", !tab.filters.is_empty()),
        ];
        if let Some((field, _)) = data_fields.iter().find(|(_, set)| *set) {
            return Err(ValidationError::new(
                format!("tabs[{i}].{field}"),
                format!("{what} has no {field}"),
            ));
        }

        let kind_of = |key: &str| doc.tabs.iter().find(|t| t.key == key).map(|t| t.kind);
        check_viz_node(&at, &tab.name, is_pivot, viz, &kind_of)?;
    }
    Ok(())
}

/// The rules of one pivot or chart (tab or object): its source resolves through `kind_of` to the
/// right kind, its type and params are valid. `at` is the path of the `viz`; `name` the owner.
pub(crate) fn check_viz_node(
    at: &str,
    name: &str,
    is_pivot: bool,
    viz: &crate::dto::SheetViz,
    kind_of: &dyn Fn(&str) -> Option<TabKind>,
) -> Result<(), ValidationError> {
    use crate::dto::VizSource;
    let (key, want, cells) = match &viz.source {
        VizSource::Tab(k) => (k, TabKind::Data, None),
        VizSource::Pivot(k) => (k, TabKind::Pivot, None),
        VizSource::Range(r) => (&r.tab, TabKind::Sheet, Some(r.range)),
    };
    let source_at = format!("{at}.source");
    if is_pivot && want != TabKind::Data {
        return Err(ValidationError::new(source_at, "a pivot reads a data tab"));
    }
    // Cells that are gone need no sheet: it may be deleted like any other.
    let gone = matches!(&viz.source, VizSource::Range(r) if r.gone);
    let found = if gone { Some(want) } else { kind_of(key) };
    let Some(found) = found else {
        return Err(ValidationError::new(
            "tabs",
            format!("{name} uses this tab"),
        ));
    };
    if found != want {
        return Err(ValidationError::new(
            source_at,
            format!(
                "`{key}` is {}; this source needs {}",
                kind_word(found),
                kind_word(want)
            ),
        ));
    }
    if let Some(r) = cells {
        let rows = u64::from(r.r1).checked_sub(u64::from(r.r0));
        let cols = u64::from(r.c1).checked_sub(u64::from(r.c0));
        let n = rows.zip(cols).map(|(a, b)| (a + 1).saturating_mul(b + 1));
        match n {
            Some(n) if n <= MAX_RANGE_CELLS => {}
            Some(n) => {
                return Err(ValidationError::new(
                    format!("{source_at}.range"),
                    format!("a chart range is at most 10,000 cells (got {n})"),
                ));
            }
            None => {
                return Err(ValidationError::new(
                    format!("{source_at}.range"),
                    "a range starts at its top-left cell",
                ));
            }
        }
    }

    let type_ok = if is_pivot {
        viz.viz_type == crate::viz::PIVOT_TYPE
    } else {
        crate::viz::CHART_TYPES.contains(&viz.viz_type.as_str())
    };
    if !type_ok {
        let need = if is_pivot {
            "a pivot tab's viz_type is pivot_table".to_string()
        } else {
            format!("unknown chart type `{}`", viz.viz_type)
        };
        return Err(ValidationError::new(format!("{at}.viz_type"), need));
    }
    // A chart on a pivot takes the pivot's filters; its own must stay empty (§5).
    if want == TabKind::Pivot && !viz.filters.is_empty() {
        return Err(ValidationError::new(
            format!("{at}.filters"),
            "a chart on a pivot uses the pivot's filters",
        ));
    }
    check_viz_params(at, &viz.viz_type, &viz.params)?;
    Ok(())
}

/// Parse and validate a saved workbook document against the spec §5 limits.
pub fn parse(value: Value) -> Result<WorkbookDoc, ValidationError> {
    parse_with(value, &Limits::default())
}

/// [`parse`] with the calling workspace's limits (its `sheets.max_tabs`).
pub fn parse_with(value: Value, limits: &Limits) -> Result<WorkbookDoc, ValidationError> {
    check_filter_ops(&value)?;
    check_viz_fields(&value)?;
    check_object_literals(&value)?;
    let doc: WorkbookDoc = serde_path_to_error::deserialize(value).map_err(|e| {
        let path = e.path().to_string();
        let field = if path == "." { "doc".to_string() } else { path };
        ValidationError::new(field, e.inner().to_string())
    })?;
    validate_with(&doc, limits)?;
    Ok(doc)
}

/// The shape of every sheet object, naming the failing field (serde loses the path inside an
/// internally tagged enum).
fn check_object_literals(value: &Value) -> Result<(), ValidationError> {
    let Some(tabs) = value.get("tabs").and_then(Value::as_array) else {
        return Ok(());
    };
    for (ti, tab) in tabs.iter().enumerate() {
        for (oi, obj) in tab
            .get("objects")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .enumerate()
        {
            check_object_json(obj, &format!("tabs[{ti}].objects[{oi}]"))?;
        }
    }
    Ok(())
}

/// Sheet-tab name rules (spec §4.1), worded as the F4 tab strip words them. Sheet tabs name
/// IronCalc sheets, so a name must fit there; data tabs (S1 docs) keep the names they have,
/// but no sheet tab may share one in any case.
fn validate_tab_names(tabs: &[crate::dto::SheetTab]) -> Result<(), ValidationError> {
    use crate::sheet::model::{fold_tab_name, tab_name_problem};

    let folded: Vec<String> = tabs.iter().map(|t| fold_tab_name(&t.name)).collect();
    for (i, tab) in tabs.iter().enumerate() {
        let field = format!("tabs[{i}].name");
        let is_sheet = tab.kind == TabKind::Sheet;
        if is_sheet {
            if let Some(problem) = tab_name_problem(&tab.name) {
                return Err(ValidationError::new(field, problem));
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
    // The calculated columns a data tab (schema 1) or a table object (schema 2) had under `id`.
    let before = |id: &str| -> Option<&[crate::dto::CalcColumn]> {
        let p = previous?;
        p.tabs
            .iter()
            .find(|o| o.key == id && o.kind == TabKind::Data)
            .map(|o| o.calculated.as_slice())
            .or_else(|| {
                p.tabs
                    .iter()
                    .flat_map(|t| &t.objects)
                    .find_map(|o| match o {
                        SheetObject::Table {
                            id: oid,
                            calculated,
                            ..
                        } if oid == id => Some(calculated.as_slice()),
                        _ => None,
                    })
            })
    };
    let check = |at: String, id: &str, now: &[crate::dto::CalcColumn]| {
        let n = now.len();
        if n <= max {
            return Ok(());
        }
        let kept = before(id).is_some_and(|o| {
            n < o.len() || (n == o.len() && now.iter().zip(o).all(|(a, b)| a.formula == b.formula))
        });
        if kept {
            Ok(())
        } else {
            Err(ValidationError::new(
                at,
                format!("at most {max} calculated columns per tab (got {n})"),
            ))
        }
    };
    for (i, tab) in doc.tabs.iter().enumerate() {
        check(format!("tabs[{i}].calculated"), &tab.key, &tab.calculated)?;
        for (j, obj) in tab.objects.iter().enumerate() {
            if let SheetObject::Table { id, calculated, .. } = obj {
                check(format!("tabs[{i}].objects[{j}].calculated"), id, calculated)?;
            }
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
    validate_calc_columns(
        &format!("tabs[{i}]"),
        &tab.columns,
        &tab.order,
        &tab.calculated,
    )
}

/// [`validate_calc`] for the parts of a data tab or a table object; `at` is its path.
pub(crate) fn validate_calc_columns(
    at_base: &str,
    columns: &[crate::dto::TabColumn],
    order: &[String],
    calculated: &[crate::dto::CalcColumn],
) -> Result<(), ValidationError> {
    let fold = |s: &str| s.trim().to_lowercase();
    let source: std::collections::HashSet<String> = columns
        .iter()
        .map(|c| c.id.as_str())
        .chain(order.iter().map(String::as_str))
        .filter(|id| !calculated.iter().any(|c| c.id == *id))
        .map(fold)
        .collect();
    let mut ids = std::collections::HashSet::new();
    let mut names = std::collections::HashSet::new();
    for (j, c) in calculated.iter().enumerate() {
        let at = |f: &str| format!("{at_base}.calculated[{j}].{f}");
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
    if !(1..=2).contains(&doc.schema) {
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
        if doc.schema == 2 && tab.kind != TabKind::Sheet {
            return Err(ValidationError::new(
                format!("tabs[{i}].kind"),
                "a schema-2 document has only sheet tabs; tables, pivots and charts are objects",
            ));
        }
        if doc.schema == 1 && !tab.objects.is_empty() {
            return Err(ValidationError::new(
                format!("tabs[{i}].objects"),
                "objects need a schema-2 document",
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
            // Pivot and chart tabs: `check_viz_tabs` below.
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
    check_viz_tabs(doc)?;
    if doc.schema == 2 {
        crate::sheet::objects::validate_objects(doc, limits)?;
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
    let objects: usize = doc.tabs.iter().map(|t| t.objects.len()).sum();
    if bytes.len() > limits.max_doc_bytes + objects * OBJECT_ROOM_BYTES {
        return Err(ValidationError::new(
            "doc",
            format!("document exceeds 1 MiB ({} bytes)", bytes.len()),
        ));
    }
    Ok(())
}

/// A tab name fit for a sheet tab: forbidden characters become `_`, cut to the limit, never
/// empty or starting with `__` or an apostrophe.
fn sanitise_tab_name(name: &str) -> String {
    use crate::sheet::model::{canonical_tab_name, FORBIDDEN_TAB_CHARS, MAX_TAB_NAME};
    let mut n: String = canonical_tab_name(name)
        .chars()
        .map(|c| {
            if FORBIDDEN_TAB_CHARS.contains(&c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    n = n.trim_matches('\'').to_string();
    while n.starts_with("__") {
        n.remove(0);
    }
    let mut n: String = n.chars().take(MAX_TAB_NAME).collect();
    if n.trim().is_empty() {
        n = "Sheet".into();
    }
    n
}

/// `base`, or `base (2)`, `base (3)`, … when its folded form is taken; the result fits the
/// name limit and is added to `taken`.
pub(crate) fn unique_tab_name(base: &str, taken: &mut Vec<String>) -> String {
    use crate::sheet::model::{fold_tab_name, MAX_TAB_NAME};
    let mut candidate = base.to_string();
    let mut n = 2u32;
    while taken.contains(&fold_tab_name(&candidate)) {
        let suffix = format!(" ({n})");
        let keep = MAX_TAB_NAME.saturating_sub(suffix.chars().count());
        candidate = format!("{}{suffix}", base.chars().take(keep).collect::<String>());
        n += 1;
    }
    taken.push(fold_tab_name(&candidate));
    candidate
}

/// Takes the tables' conditional formatting rules out of a document on its way to a client (G7b).
///
/// A rule names columns and holds typed values, and a reader of the workbook may be refused the
/// table's source. So no document that is sent has them, whoever asks: an [`ObjectHeader`] does,
/// for those who can read the source.
///
/// [`ObjectHeader`]: crate::dto::ObjectHeader
pub(crate) fn without_table_rules(doc: &mut WorkbookDoc) {
    for o in doc.tabs.iter_mut().flat_map(|t| &mut t.objects) {
        drop_table_rules(o);
    }
}

/// [`without_table_rules`] of one object.
pub(crate) fn drop_table_rules(object: &mut crate::dto::SheetObject) {
    if let crate::dto::SheetObject::Table { cond_formats, .. } = object {
        cond_formats.clear();
    }
}

/// A table that comes in without rules keeps those `stored` has for its id: the sender was never
/// told of them ([`without_table_rules`]). `cond_delete` removes one. The tables in `forget` lose
/// theirs.
pub(crate) fn keep_table_rules(doc: &mut WorkbookDoc, stored: &WorkbookDoc, forget: &[String]) {
    use crate::dto::SheetObject::Table;
    for o in doc.tabs.iter_mut().flat_map(|t| &mut t.objects) {
        let Table {
            id, cond_formats, ..
        } = o
        else {
            continue;
        };
        if cond_formats.is_empty() && !forget.contains(id) {
            *cond_formats = crate::cond_view::rules_of(stored, id).to_vec();
        }
    }
}

/// Upgrade a schema-1 document to schema 2 (G2 T3): every data, pivot and chart tab becomes a
/// sheet tab (a new host key) holding one object whose id is the old tab key. Pure and
/// deterministic: the same input gives the same bytes, and a schema-2 document is returned
/// as is.
pub fn upgrade(doc: WorkbookDoc) -> WorkbookDoc {
    use crate::dto::{Anchor, ChartPx, SheetTab, TableSize};
    use crate::sheet::model::fold_tab_name;
    use crate::sheet::objects::fresh_key;
    if doc.schema != 1 {
        return doc;
    }
    let mut keys: Vec<String> = doc.tabs.iter().map(|t| t.key.clone()).collect();
    let mut names: Vec<String> = doc
        .tabs
        .iter()
        .filter(|t| t.kind == TabKind::Sheet)
        .map(|t| fold_tab_name(&t.name))
        .collect();
    let mut active = doc.active_tab.clone();
    let mut tabs = Vec::with_capacity(doc.tabs.len());
    for tab in doc.tabs {
        if tab.kind == TabKind::Sheet {
            tabs.push(tab);
            continue;
        }
        let host = fresh_key(&keys);
        keys.push(host.clone());
        let name = unique_tab_name(&sanitise_tab_name(&tab.name), &mut names);
        if active == tab.key {
            active = host.clone();
        }
        let id = tab.key.clone();
        let origin = Anchor { r: 0, c: 0 };
        let object = match tab.kind {
            TabKind::Data => {
                let shown = tab.columns.iter().filter(|c| !c.hidden).count();
                SheetObject::Table {
                    id,
                    name: name.clone(),
                    anchor: origin,
                    size: TableSize {
                        rows: 15,
                        cols: shown.max(1) as u32,
                    },
                    fill_sheet: true,
                    source: tab.source.expect("a data tab has a source"),
                    columns: tab.columns,
                    order: tab.order,
                    sort: tab.sort,
                    filters: tab.filters,
                    calculated: tab.calculated,
                    frozen: tab.frozen,
                    styles: None,
                    cond_formats: Vec::new(),
                }
            }
            TabKind::Pivot => SheetObject::Pivot {
                id,
                name: name.clone(),
                anchor: origin,
                viz: tab.viz.expect("a pivot tab has a viz"),
                styles: Vec::new(),
            },
            _ => SheetObject::Chart {
                id,
                name: name.clone(),
                anchor: Anchor { r: 1, c: 1 },
                px: ChartPx { w: 640, h: 360 },
                fill_sheet: false,
                home: None,
                viz: tab.viz.expect("a chart tab has a viz"),
            },
        };
        tabs.push(SheetTab {
            key: host,
            name,
            kind: TabKind::Sheet,
            source: None,
            calculated: Vec::new(),
            content: None,
            columns: Vec::new(),
            order: Vec::new(),
            frozen: Default::default(),
            sort: Vec::new(),
            filters: Vec::new(),
            viz: None,
            objects: vec![object],
        });
    }
    WorkbookDoc {
        schema: 2,
        tabs,
        active_tab: active,
    }
}

/// Every data source of the document in order, each as a data tab: schema-1 data tabs and the
/// table objects of schema-2 sheets (keyed by object id).
pub fn data_sources(doc: &WorkbookDoc) -> Vec<crate::dto::SheetTab> {
    let mut out = Vec::new();
    for tab in &doc.tabs {
        if tab.kind == TabKind::Data {
            out.push(tab.clone());
        }
        for obj in &tab.objects {
            if matches!(obj, SheetObject::Table { .. }) {
                out.push(SourceRef::Table { host: tab, obj }.to_data_tab());
            }
        }
    }
    out
}

/// What a source id names (G2 T4): a schema-1 data tab, or a table object of a schema-2 sheet.
/// A host sheet key is neither: it never resolves as the table inside it.
#[derive(Debug, Clone, Copy)]
pub enum SourceRef<'a> {
    DataTab(&'a crate::dto::SheetTab),
    Table {
        host: &'a crate::dto::SheetTab,
        obj: &'a SheetObject,
    },
}

impl SourceRef<'_> {
    /// The source as a data tab keyed by its id, so the window, count, summary and edge code
    /// reads a table object exactly as it read a schema-1 data tab.
    pub fn to_data_tab(&self) -> crate::dto::SheetTab {
        match self {
            SourceRef::DataTab(t) => (*t).clone(),
            SourceRef::Table { obj, .. } => match obj {
                SheetObject::Table {
                    id,
                    name,
                    source,
                    columns,
                    order,
                    sort,
                    filters,
                    calculated,
                    frozen,
                    ..
                } => crate::dto::SheetTab {
                    key: id.clone(),
                    name: name.clone(),
                    kind: TabKind::Data,
                    source: Some(source.clone()),
                    calculated: calculated.clone(),
                    content: None,
                    columns: columns.clone(),
                    order: order.clone(),
                    frozen: frozen.clone(),
                    sort: sort.clone(),
                    filters: filters.clone(),
                    viz: None,
                    objects: Vec::new(),
                },
                _ => unreachable!("SourceRef::Table holds a table object"),
            },
        }
    }
}

/// The data source `id` names: a data tab by key, or a table object by id.
pub fn resolve_source<'a>(doc: &'a WorkbookDoc, id: &str) -> Option<SourceRef<'a>> {
    for tab in &doc.tabs {
        if tab.key == id && tab.kind == TabKind::Data {
            return Some(SourceRef::DataTab(tab));
        }
        for obj in &tab.objects {
            if matches!(obj, SheetObject::Table { .. }) && obj.id() == id {
                return Some(SourceRef::Table { host: tab, obj });
            }
        }
    }
    None
}

/// The viz `id` names, with the tab that holds it: a pivot or chart tab by key, or a pivot or
/// chart object by id (its host sheet).
pub fn resolve_viz<'a>(
    doc: &'a WorkbookDoc,
    id: &str,
) -> Option<(&'a crate::dto::SheetTab, &'a crate::dto::SheetViz)> {
    for tab in &doc.tabs {
        if tab.key == id && matches!(tab.kind, TabKind::Pivot | TabKind::Chart) {
            return tab.viz.as_ref().map(|v| (tab, v));
        }
        for obj in &tab.objects {
            if obj.id() == id {
                return match obj {
                    SheetObject::Pivot { viz, .. } | SheetObject::Chart { viz, .. } => {
                        Some((tab, viz))
                    }
                    SheetObject::Table { .. } => None,
                };
            }
        }
    }
    None
}

/// Any tab by key, or else a table, pivot or chart object by id as a tab of its own kind
/// (key = the object id), for the routes that name a tab in their path.
pub fn resolve_tab<'a>(
    doc: &'a WorkbookDoc,
    key: &str,
) -> Option<std::borrow::Cow<'a, crate::dto::SheetTab>> {
    use std::borrow::Cow;
    if let Some(t) = doc.tabs.iter().find(|t| t.key == key) {
        return Some(Cow::Borrowed(t));
    }
    if let Some(src) = resolve_source(doc, key) {
        return Some(Cow::Owned(src.to_data_tab()));
    }
    let (host, viz) = resolve_viz(doc, key)?;
    let obj = host.objects.iter().find(|o| o.id() == key)?;
    let kind = match obj {
        SheetObject::Pivot { .. } => TabKind::Pivot,
        _ => TabKind::Chart,
    };
    Some(Cow::Owned(crate::dto::SheetTab {
        key: key.to_string(),
        name: obj.name().to_string(),
        kind,
        source: None,
        calculated: Vec::new(),
        content: None,
        columns: Vec::new(),
        order: Vec::new(),
        frozen: Default::default(),
        sort: Vec::new(),
        filters: Vec::new(),
        viz: Some(viz.clone()),
        objects: Vec::new(),
    }))
}

#[cfg(test)]
mod tests {
    /// Drift guard: `SPEC_KEYS` is exactly the field set of `QuerySpec` (its OpenAPI schema).
    #[test]
    fn spec_keys_mirror_query_spec() {
        use utoipa::PartialSchema;
        let schema = serde_json::to_value(egret_bi::chartquery::QuerySpec::schema()).unwrap();
        let mut fields: Vec<&str> = schema["properties"]
            .as_object()
            .expect("QuerySpec schema has properties")
            .keys()
            .map(String::as_str)
            .collect();
        fields.sort_unstable();
        let mut keys = super::SPEC_KEYS.to_vec();
        keys.sort_unstable();
        assert_eq!(keys, fields);
    }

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
            objects: Vec::new(),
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
    fn schema_must_be_one_or_two() {
        let doc = WorkbookDoc {
            schema: 3,
            tabs: vec![tab("t1")],
            active_tab: "t1".into(),
        };
        let err = validate(&doc).unwrap_err();
        assert_eq!(err.field, "schema");
    }
}
