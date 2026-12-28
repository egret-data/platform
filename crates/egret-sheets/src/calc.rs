//! Calculated columns on a data tab (S2 spec §4.3, §5, §6.5, §7): the tab's formulas compiled by
//! `egret_sheets_formula::compile_tab` into one relation every tab statement reads instead of
//! the bare source.
//!
//! The relation keeps the source columns, then three columns per calculated column `<id>`:
//!
//! * `<id>__v` — the value, `NULL` whenever the row holds an error;
//! * `<id>__e` — `NULL`, or the error as `CODE|reason|arg` (decoded into a fixed sentence, never
//!   engine text, spec §7.2);
//! * `<id>__s` — the sort rank: `0` value, `1` error, `2` blank, so a sort puts errors after
//!   values and before blanks in either direction (spec §4.3).
//!
//! Formula text reaches SQL only as bound parameters; [`CalcPlan::params`] bind the relation's
//! placeholders and come before any filter parameter (the relation is always the `FROM`).

use std::collections::{BTreeMap, HashMap, HashSet};

use egret_core::ColumnMeta as EngineColumn;
use egret_query_api::{Engine, Param};
use egret_sheets_formula::errors::decode;
use egret_sheets_formula::registry::{self, Category};
use egret_sheets_formula::{
    compile_tab, parse, CalcColumnDef, Column, ColumnSchema, Dialect, Expr, FormulaError,
    LookupTabInput, NowContext, ParseContext, SqlParam, SqlType, TabInput, ORD_COLUMN,
};
use sha2::{Digest, Sha256};

use crate::dto::{
    Cell, ColumnError, ColumnMeta, ColumnType, FormulaCheckResponse, FormulaKind, FormulaRef,
    RefTarget, SheetTab, SortDir, SortSpec, StaleKind, ValidationError,
};
use crate::seek::quote_ident;
use crate::stale::{skipped, Compiled};
use crate::window::{base_type, cell_for, column_type, is_orderable};

/// Alias of the derived table the calculated relation is read through.
const RELATION_ALIAS: &str = "__calc";

/// Another data tab a formula reads with `Tab[col]`, as the viewer sees it.
#[derive(Debug, Clone)]
pub struct LookupSource {
    pub name: String,
    /// The key of that tab: two data tabs may share a name, never a key.
    pub tab_key: String,
    /// `FROM` clause of that tab's source.
    pub from_clause: String,
    pub columns: Vec<EngineColumn>,
    /// The database that tab's source lives in (a lookup across databases is refused).
    pub database: String,
    /// Mask flag per column of `columns` (spec §6.5); empty when not needed.
    pub masked: Vec<Option<bool>>,
}

/// What [`plan`] compiles.
pub struct CalcInput<'a> {
    pub tab: &'a SheetTab,
    /// The tab's `FROM` clause (pinned form included).
    pub from_clause: &'a str,
    /// The source columns, as described for the viewer.
    pub columns: &'a [EngineColumn],
    /// The database the source lives in; lookups from another database are refused.
    pub database: &'a str,
    pub lookups: &'a [LookupSource],
    /// The engine the source runs on: formulas compile to Trino SQL only.
    pub engine: Engine,
    pub now: NowContext,
    /// The workspace's `sheets.max_calc_columns`: columns past it are not compiled.
    pub max_calc_columns: usize,
}

/// One calculated column of the plan, in doc order.
#[derive(Debug, Clone, PartialEq)]
pub struct CalcOut {
    pub id: String,
    pub name: String,
    pub formula: String,
    /// Engine type of `<id>__v`.
    pub engine_ty: String,
    /// Why every cell of the column is an error; `None` when it compiled.
    pub error: Option<FormulaError>,
    /// The id names a source column: sort, filters and summary keep meaning that column.
    pub shadowed: bool,
}

/// A tab's source with its calculated columns compiled in.
#[derive(Debug, Clone, PartialEq)]
pub struct CalcPlan {
    /// The relation to read `FROM`: the source itself when the tab has no calculated column.
    pub relation: String,
    /// Bound values of the relation's placeholders.
    pub params: Vec<Param>,
    /// The source columns, then `<id>__v`, `<id>__e`, `<id>__s` per calculated column.
    pub columns: Vec<EngineColumn>,
    /// How many of `columns` are source columns.
    pub n_source: usize,
    pub calcs: Vec<CalcOut>,
    /// SHA-256 of the compiled relation and its parameters; empty without calculated columns.
    /// Part of the boundary index key: a changed formula never reuses an old index.
    pub fingerprint: String,
}

pub fn value_alias(id: &str) -> String {
    format!("{id}__v")
}
pub fn error_alias(id: &str) -> String {
    format!("{id}__e")
}
pub fn rank_alias(id: &str) -> String {
    format!("{id}__s")
}

/// Engine type → formula type; `None` for types formulas cannot read (maps, arrays, …).
pub fn sql_type(engine_ty: &str) -> Option<SqlType> {
    let base = base_type(engine_ty);
    Some(match base.as_str() {
        "tinyint" | "smallint" | "integer" | "int" | "bigint" => SqlType::Bigint,
        "real" | "float" | "double" => SqlType::Double,
        "decimal" | "numeric" => {
            let inner = engine_ty
                .find('(')
                .and_then(|i| engine_ty[i + 1..].strip_suffix(')'))
                .unwrap_or("38,0");
            let mut parts = inner.split(',').map(|p| p.trim().parse::<u8>().ok());
            let p = parts.next().flatten().unwrap_or(38);
            let s = parts.next().flatten().unwrap_or(0);
            SqlType::Decimal { p, s }
        }
        "varchar" | "char" | "string" | "text" => SqlType::Varchar,
        "date" => SqlType::Date,
        "timestamp" => SqlType::Timestamp,
        "boolean" | "bool" => SqlType::Boolean,
        _ => return None,
    })
}

/// Formula type → the engine type name window cells and boundary literals are read with.
pub fn engine_type(ty: SqlType) -> String {
    match ty {
        SqlType::Bigint => "bigint".into(),
        SqlType::Double => "double".into(),
        SqlType::Decimal { p, s } => format!("decimal({p}, {s})"),
        SqlType::Varchar => "varchar".into(),
        SqlType::Date => "date".into(),
        SqlType::Timestamp => "timestamp(3)".into(),
        SqlType::Boolean => "boolean".into(),
    }
}

fn schema_of(columns: &[EngineColumn]) -> ColumnSchema {
    ColumnSchema::new(
        columns
            .iter()
            .filter_map(|c| sql_type(&c.ty).map(|ty| Column::new(c.name.clone(), ty)))
            .collect(),
    )
}

/// `SELECT *, row_number() OVER (…) AS "__ord" FROM <from>`: lookups keep the first duplicate by
/// `__ord`. The engine drops the window when no lookup reads it.
fn ordered_source(from: &str, columns: &[EngineColumn], sort: &[SortSpec]) -> String {
    let mut order: Vec<String> = Vec::new();
    let mut seen = HashSet::new();
    for s in sort {
        if let Some(c) = columns.iter().find(|c| c.name == s.column) {
            if is_orderable(&c.ty) && seen.insert(c.name.clone()) {
                let dir = if s.dir == SortDir::Desc {
                    "DESC"
                } else {
                    "ASC"
                };
                order.push(format!("{} {dir} NULLS LAST", quote_ident(&c.name)));
            }
        }
    }
    // The order of the rows on screen (`index::total_order`): the first match is the first seen.
    let names: Vec<String> = columns
        .iter()
        .filter(|c| is_orderable(&c.ty))
        .map(|c| c.name.clone())
        .collect();
    for name in crate::index::likely_keys_first(columns, &names) {
        if seen.insert(name.clone()) {
            order.push(format!("{} ASC NULLS LAST", quote_ident(&name)));
        }
    }
    format!(
        "SELECT *, row_number() OVER ({}) AS {} FROM {from}",
        if order.is_empty() {
            String::new()
        } else {
            format!("ORDER BY {}", order.join(", "))
        },
        quote_ident(ORD_COLUMN)
    )
}

fn over_limit() -> FormulaError {
    FormulaError::Unsupported {
        message: "This tab has more calculated columns than the workspace allows",
    }
}

/// Formulas compile to Trino SQL only: on any other engine every calculated column is this error.
pub const TRINO_ONLY: &str = "Calculated columns need a Trino connection";

fn trino_only_error() -> FormulaError {
    FormulaError::Unsupported {
        message: TRINO_ONLY,
    }
}

fn shadow_error() -> FormulaError {
    FormulaError::Unsupported {
        message: "A calculated column id cannot be the name of a source column",
    }
}

/// Compile `input.tab`'s calculated columns over its source.
pub fn plan(input: &CalcInput) -> CalcPlan {
    let tab = input.tab;
    let n_source = input.columns.len();
    if tab.calculated.is_empty() {
        return CalcPlan {
            relation: input.from_clause.to_string(),
            params: Vec::new(),
            columns: input.columns.to_vec(),
            n_source,
            calcs: Vec::new(),
            fingerprint: String::new(),
        };
    }
    if input.engine != Engine::Trino {
        return trino_only_plan(input);
    }
    let source_names: HashSet<&str> = input.columns.iter().map(|c| c.name.as_str()).collect();
    let limit = input.max_calc_columns.min(tab.calculated.len());
    let defs: Vec<CalcColumnDef> = tab.calculated[..limit]
        .iter()
        .map(|c| CalcColumnDef {
            id: c.id.clone(),
            name: c.name.clone(),
            formula: c.formula.clone(),
        })
        .collect();
    let schema = schema_of(input.columns);
    let lookup_schemas: Vec<(String, ColumnSchema)> = input
        .lookups
        .iter()
        .map(|l| {
            (
                ordered_source(&l.from_clause, &l.columns, &[]),
                schema_of(&l.columns),
            )
        })
        .collect();
    let lookups: Vec<LookupTabInput> = input
        .lookups
        .iter()
        .zip(&lookup_schemas)
        .map(|(l, (sql, schema))| LookupTabInput {
            name: &l.name,
            source_sql: sql,
            schema,
            database: &l.database,
        })
        .collect();
    let own = ordered_source(input.from_clause, input.columns, &tab.sort);
    let compiled = compile_tab(
        &TabInput {
            tab_name: &tab.name,
            database: input.database,
            source_sql: &own,
            schema: &schema,
            calculated: &defs,
            lookups: &lookups,
            now: input.now.clone(),
        },
        Dialect::Trino,
    );

    let mut select: Vec<String> = input.columns.iter().map(|c| quote_ident(&c.name)).collect();
    let mut params: Vec<Param> = compiled
        .params
        .iter()
        .map(|SqlParam::Text(t)| Param::Str(t.clone()))
        .collect();
    let mut tail_params: Vec<Param> = Vec::new();
    let mut columns = input.columns.to_vec();
    let mut calcs = Vec::with_capacity(tab.calculated.len());
    for (i, c) in tab.calculated.iter().enumerate() {
        let (v, e, s) = (
            quote_ident(&value_alias(&c.id)),
            quote_ident(&error_alias(&c.id)),
            quote_ident(&rank_alias(&c.id)),
        );
        let shadowed = source_names.contains(c.id.as_str());
        let mut error = None;
        let mut ty = SqlType::Varchar;
        if i >= limit {
            error = Some(over_limit());
        } else if let Some(col) = compiled.columns.iter().find(|x| x.id == c.id) {
            ty = col.ty;
        } else if let Some(b) = compiled.broken.iter().find(|x| x.id == c.id) {
            error = Some(b.error.clone());
        }
        if shadowed && error.is_none() {
            error = Some(shadow_error());
        }
        match &error {
            Some(err) if i >= limit || shadowed => {
                // Not in the compiled relation (or must not be read): every cell is the error.
                select.push(format!(
                    "CAST(NULL AS varchar) AS {v}, CAST(? AS varchar) AS {e}, 1 AS {s}"
                ));
                tail_params.push(Param::Str(err.encoded()));
            }
            _ => select.push(format!(
                "CASE WHEN {e} IS NULL THEN {v} END AS {v}, {e}, \
                 CASE WHEN {e} IS NOT NULL THEN 1 WHEN {v} IS NULL THEN 2 ELSE 0 END AS {s}"
            )),
        }
        let engine_ty = engine_type(ty);
        columns.push(EngineColumn {
            name: value_alias(&c.id),
            ty: engine_ty.clone(),
        });
        columns.push(EngineColumn {
            name: error_alias(&c.id),
            ty: "varchar".into(),
        });
        columns.push(EngineColumn {
            name: rank_alias(&c.id),
            ty: "integer".into(),
        });
        calcs.push(CalcOut {
            id: c.id.clone(),
            name: c.name.clone(),
            formula: c.formula.clone(),
            engine_ty,
            error,
            shadowed,
        });
    }
    // Placeholders in the select list come before those of the compiled relation in `FROM`.
    tail_params.append(&mut params);
    let params = tail_params;
    let relation = format!(
        "(SELECT {} FROM ({}) AS {}) AS {}",
        select.join(", "),
        compiled.sql,
        quote_ident("__k"),
        quote_ident(RELATION_ALIAS)
    );
    let fingerprint = fingerprint_of(&relation, &params);
    CalcPlan {
        relation,
        params,
        columns,
        n_source,
        calcs,
        fingerprint,
    }
}

fn fingerprint_of(relation: &str, params: &[Param]) -> String {
    let mut h = Sha256::new();
    h.update(relation.as_bytes());
    for p in params {
        h.update(b"\0");
        h.update(format!("{p:?}").as_bytes());
    }
    hex::encode(h.finalize())
}

/// The plan of a tab with calculated columns on a non-Trino source: nothing is compiled (the
/// compiler speaks Trino only), every calculated column is [`TRINO_ONLY`] on every row, and the
/// source columns read through unchanged.
fn trino_only_plan(input: &CalcInput) -> CalcPlan {
    let err = trino_only_error();
    let mut select: Vec<String> = input.columns.iter().map(|c| quote_ident(&c.name)).collect();
    let mut params = Vec::new();
    let mut columns = input.columns.to_vec();
    let mut calcs = Vec::with_capacity(input.tab.calculated.len());
    let source_names: HashSet<&str> = input.columns.iter().map(|c| c.name.as_str()).collect();
    for c in &input.tab.calculated {
        let (v, e, s) = (
            quote_ident(&value_alias(&c.id)),
            quote_ident(&error_alias(&c.id)),
            quote_ident(&rank_alias(&c.id)),
        );
        select.push(format!(
            "CAST(NULL AS varchar) AS {v}, CAST(? AS varchar) AS {e}, 1 AS {s}"
        ));
        params.push(Param::Str(err.encoded()));
        let engine_ty = engine_type(SqlType::Varchar);
        for (name, ty) in [
            (value_alias(&c.id), engine_ty.clone()),
            (error_alias(&c.id), "varchar".to_string()),
            (rank_alias(&c.id), "integer".to_string()),
        ] {
            columns.push(EngineColumn { name, ty });
        }
        calcs.push(CalcOut {
            id: c.id.clone(),
            name: c.name.clone(),
            formula: c.formula.clone(),
            engine_ty,
            error: Some(err.clone()),
            shadowed: source_names.contains(c.id.as_str()),
        });
    }
    let relation = format!(
        "(SELECT {} FROM {}) AS {}",
        select.join(", "),
        input.from_clause,
        quote_ident(RELATION_ALIAS)
    );
    let fingerprint = fingerprint_of(&relation, &params);
    CalcPlan {
        relation,
        params,
        columns,
        n_source: input.columns.len(),
        calcs,
        fingerprint,
    }
}

impl CalcPlan {
    /// The plan of a tab without calculated columns: the source itself.
    pub fn bare(from_clause: &str, columns: &[EngineColumn]) -> Self {
        CalcPlan {
            relation: from_clause.to_string(),
            params: Vec::new(),
            columns: columns.to_vec(),
            n_source: columns.len(),
            calcs: Vec::new(),
            fingerprint: String::new(),
        }
    }

    pub fn has_calc(&self) -> bool {
        !self.calcs.is_empty()
    }

    pub fn source_columns(&self) -> &[EngineColumn] {
        &self.columns[..self.n_source]
    }

    /// The calculated column `id` that sort, filters and summary may name.
    pub fn calc(&self, id: &str) -> Option<&CalcOut> {
        self.calcs.iter().find(|c| c.id == id && !c.shadowed)
    }

    /// Calculated column id → cell type, for filters.
    pub fn calc_types(&self) -> HashMap<String, ColumnType> {
        self.calcs
            .iter()
            .filter(|c| !c.shadowed)
            .map(|c| (c.id.clone(), column_type(&c.engine_ty)))
            .collect()
    }

    /// The tab's sort with each calculated column expanded to `(<id>__s, <id>__v)`; every
    /// column checked here so errors name the tab's own `sort[i]`. A key naming neither a
    /// source nor a calculated column is skipped and reported in `stale` (S4 spec §4.7); a
    /// source column whose type has no order is still a 400.
    pub fn compile_sort(
        &self,
        sort: &[SortSpec],
    ) -> Result<Compiled<Vec<SortSpec>>, ValidationError> {
        let mut out = Vec::with_capacity(sort.len());
        let mut stale = Vec::new();
        for (i, s) in sort.iter().enumerate() {
            if let Some(src) = self.source_columns().iter().find(|c| c.name == s.column) {
                if !is_orderable(&src.ty) {
                    return Err(ValidationError::new(
                        format!("sort[{i}].column"),
                        format!(
                            "column {:?} cannot be sorted: its type has no order",
                            s.column
                        ),
                    ));
                }
                out.push(s.clone());
            } else if let Some(c) = self.calc(&s.column) {
                out.push(SortSpec {
                    column: rank_alias(&c.id),
                    dir: SortDir::Asc,
                });
                out.push(SortSpec {
                    column: value_alias(&c.id),
                    dir: s.dir,
                });
            } else {
                stale.push(skipped(StaleKind::Sort, &s.column, i));
            }
        }
        Ok(Compiled { value: out, stale })
    }

    /// The columns [`crate::index::sort_keys`] may order by: the source columns (the
    /// tie-breaker) plus the calculated columns the expanded sort names.
    pub fn sortable_names(&self, expanded: &[SortSpec]) -> Vec<String> {
        let mut names: Vec<String> = self
            .source_columns()
            .iter()
            .map(|c| c.name.clone())
            .collect();
        for s in expanded {
            if !names.contains(&s.column) {
                names.push(s.column.clone());
            }
        }
        names
    }

    /// The relation column a summary over `column` aggregates.
    pub fn summary_column(&self, column: &str) -> String {
        match self.calc(column) {
            Some(c) if !self.source_columns().iter().any(|s| s.name == column) => {
                value_alias(&c.id)
            }
            _ => column.to_string(),
        }
    }

    /// The relation column Ctrl+Arrow reads for `column`: a formula cell is never empty, so a
    /// calculated column reads its rank (never NULL).
    pub fn edge_column(&self, column: &str) -> String {
        match self.calc(column) {
            Some(c) if !self.source_columns().iter().any(|s| s.name == column) => rank_alias(&c.id),
            _ => column.to_string(),
        }
    }

    /// One relation row as window cells: the source cells, then one cell per calculated column.
    pub fn row_cells(&self, row: &[serde_json::Value]) -> Vec<Cell> {
        let null = serde_json::Value::Null;
        let mut cells: Vec<Cell> = self
            .source_columns()
            .iter()
            .enumerate()
            .map(|(i, c)| cell_for(&c.ty, row.get(i).unwrap_or(&null)))
            .collect();
        for (k, c) in self.calcs.iter().enumerate() {
            let at = self.n_source + 3 * k;
            let e = row.get(at + 1).unwrap_or(&null);
            cells.push(if e.is_null() {
                cell_for(&c.engine_ty, row.get(at).unwrap_or(&null))
            } else {
                error_cell(e)
            });
        }
        cells
    }

    /// Column metadata for the open response: source columns, then calculated ones.
    pub fn open_columns(
        &self,
        tab: &SheetTab,
        source_masked: &[Option<bool>],
        lookups: &[LookupSource],
    ) -> Vec<ColumnMeta> {
        let mut out = crate::window::open_columns(self.source_columns(), tab, source_masked);
        let masked = masked_flags(tab, self.source_columns(), source_masked, lookups);
        for (c, m) in self.calcs.iter().zip(masked) {
            out.push(ColumnMeta {
                id: c.id.clone(),
                title: c.name.clone(),
                ty: column_type(&c.engine_ty),
                key: false,
                masked: m,
                calc: true,
                formula: Some(c.formula.clone()),
                error: c.error.as_ref().map(|e| ColumnError {
                    code: e.code().as_str().to_string(),
                    message: error_message(e),
                }),
            });
        }
        out
    }
}

/// The plain sentence for a compile error (fixed table, spec §7.2).
pub fn error_message(e: &FormulaError) -> String {
    match e {
        FormulaError::WrongArgs { .. } => e.to_string(),
        other => other.reason().message(other.arg()),
    }
}

/// An `e` value as a cell: the code and its fixed sentence. Anything that is not our encoding
/// (it never should be) is `#VALUE!` with no sentence: engine text never reaches the client.
pub fn error_cell(e: &serde_json::Value) -> Cell {
    match e.as_str().and_then(decode) {
        Some((code, reason, arg)) => Cell::E {
            v: code.as_str().to_string(),
            m: reason.map(|r| r.message(&arg)),
        },
        None => Cell::E {
            v: "#VALUE!".into(),
            m: None,
        },
    }
}

fn key(name: &str) -> String {
    name.trim().to_lowercase()
}

/// Spec §6.5, per calculated column in doc order: `true` when any column it reads (directly, or
/// through other calculated columns and lookups) is masked, else `null` when any is unknown, else
/// `false`. A formula that does not parse is `null`.
pub fn masked_flags(
    tab: &SheetTab,
    source: &[EngineColumn],
    source_masked: &[Option<bool>],
    lookups: &[LookupSource],
) -> Vec<Option<bool>> {
    let schema = schema_of(source);
    let mut parse_schema = schema.clone();
    for c in &tab.calculated {
        if parse_schema.find(&c.name).is_none() {
            parse_schema
                .columns
                .push(Column::new(c.name.clone(), SqlType::Varchar));
        }
    }
    let lookup_schemas: Vec<ColumnSchema> = lookups.iter().map(|l| schema_of(&l.columns)).collect();
    let mut tables: Vec<(&str, &ColumnSchema)> = vec![(tab.name.as_str(), &parse_schema)];
    tables.extend(
        lookups
            .iter()
            .zip(&lookup_schemas)
            .map(|(l, s)| (l.name.as_str(), s)),
    );
    let ctx = ParseContext {
        schema: &parse_schema,
        tables: &tables,
    };
    let own = key(&tab.name);
    let source_flag = |name: &str| -> Option<bool> {
        source
            .iter()
            .position(|c| key(&c.name) == key(name))
            .map(|i| source_masked.get(i).copied().flatten())
            .unwrap_or(None)
    };
    let calc_index: HashMap<String, usize> = tab
        .calculated
        .iter()
        .enumerate()
        .map(|(i, c)| (key(&c.name), i))
        .collect();
    // Per column: the flags it reads directly, and the calculated columns it reads.
    let mut direct: Vec<Vec<Option<bool>>> = vec![Vec::new(); tab.calculated.len()];
    let mut edges: Vec<Vec<usize>> = vec![Vec::new(); tab.calculated.len()];
    for (i, c) in tab.calculated.iter().enumerate() {
        let ast = match parse(&c.formula, &ctx) {
            Ok(a) => a,
            Err(_) => {
                direct[i].push(None);
                continue;
            }
        };
        for r in &ast.refs {
            let own_tab = r.tab.as_deref().is_none_or(|t| key(t) == own);
            if own_tab {
                if source.iter().any(|s| key(&s.name) == key(&r.column)) {
                    direct[i].push(source_flag(&r.column));
                } else if let Some(&j) = calc_index.get(&key(&r.column)) {
                    edges[i].push(j);
                } else {
                    direct[i].push(None);
                }
            } else {
                let tab_name = r.tab.as_deref().unwrap_or_default();
                let flag = lookups
                    .iter()
                    .find(|l| key(&l.name) == key(tab_name))
                    .and_then(|l| {
                        l.columns
                            .iter()
                            .position(|c| key(&c.name) == key(&r.column))
                            .map(|p| l.masked.get(p).copied().flatten())
                    })
                    .unwrap_or(None);
                direct[i].push(flag);
            }
        }
    }
    (0..tab.calculated.len())
        .map(|i| {
            let mut seen = vec![false; tab.calculated.len()];
            let mut stack = vec![i];
            let mut flags: Vec<Option<bool>> = Vec::new();
            while let Some(j) = stack.pop() {
                if std::mem::replace(&mut seen[j], true) {
                    continue;
                }
                flags.extend(direct[j].iter().copied());
                stack.extend(edges[j].iter().copied());
            }
            combine(&flags)
        })
        .collect()
}

fn combine(flags: &[Option<bool>]) -> Option<bool> {
    if flags.contains(&Some(true)) {
        Some(true)
    } else if flags.contains(&None) {
        None
    } else {
        Some(false)
    }
}

/// UTF-16 span of the character range `[start, end)` of `formula`.
fn char_span(formula: &str, start: usize, end: usize) -> (u32, u32) {
    let byte = |c: usize| {
        formula
            .char_indices()
            .nth(c)
            .map_or(formula.len(), |(b, _)| b)
    };
    let (b0, b1) = (byte(start), byte(end.max(start)));
    crate::dto::utf16_span(formula, b0..b1)
}

/// What `POST …/formula/check` answers for a calculated column of `tab`: compiled (never run)
/// with the tab's other calculated columns, so its type, kind, references and first error are
/// what saving it would give.
pub fn check_data(input: &CalcInput, formula: &str) -> FormulaCheckResponse {
    const CHECK_ID: &str = "c__check";
    let tab = input.tab;
    let mut probe = tab.clone();
    let check_name = "\u{1}check";
    probe.calculated.push(crate::dto::CalcColumn {
        id: CHECK_ID.into(),
        name: check_name.into(),
        formula: formula.to_string(),
    });
    let plan = plan(&CalcInput {
        tab: &probe,
        from_clause: input.from_clause,
        columns: input.columns,
        database: input.database,
        lookups: input.lookups,
        engine: input.engine,
        now: input.now.clone(),
        max_calc_columns: usize::MAX,
    });
    let out = plan.calcs.last().expect("the probe column");

    // References and kind come from the parse.
    let schema = schema_of(input.columns);
    let mut parse_schema = schema.clone();
    for c in &tab.calculated {
        if parse_schema.find(&c.name).is_none() {
            parse_schema
                .columns
                .push(Column::new(c.name.clone(), SqlType::Varchar));
        }
    }
    let lookup_schemas: Vec<ColumnSchema> = input
        .lookups
        .iter()
        .map(|l| schema_of(&l.columns))
        .collect();
    let mut tables: Vec<(&str, &ColumnSchema)> = vec![(tab.name.as_str(), &parse_schema)];
    tables.extend(
        input
            .lookups
            .iter()
            .zip(&lookup_schemas)
            .map(|(l, s)| (l.name.as_str(), s)),
    );
    let ctx = ParseContext {
        schema: &parse_schema,
        tables: &tables,
    };
    let mut refs = Vec::new();
    let mut kind = None;
    if let Ok(ast) = parse(formula, &ctx) {
        for r in &ast.refs {
            let (start, end) = char_span(formula, r.start, r.end);
            let text: String = formula
                .chars()
                .skip(r.start)
                .take(r.end - r.start)
                .collect();
            refs.push(FormulaRef {
                text,
                start,
                end,
                target: if r.tab.is_some() {
                    RefTarget::TabColumn
                } else {
                    RefTarget::Column
                },
                tab: r.tab.clone(),
            });
        }
        let mut lookup = false;
        ast.root.walk(&mut |e| {
            if let Expr::Call { func, .. } = e {
                if registry::lookup(func).is_some_and(|d| d.category == Category::Lookup) {
                    lookup = true;
                }
            }
        });
        kind = Some(if lookup {
            FormulaKind::Lookup
        } else if ast.refs.iter().any(|r| r.whole_column) {
            FormulaKind::Aggregate
        } else {
            FormulaKind::Row
        });
    }
    match &out.error {
        None => FormulaCheckResponse {
            ok: true,
            kind,
            ty: Some(column_type(&out.engine_ty)),
            refs,
            error: None,
        },
        Some(e) => {
            let (start, end) = match e.span() {
                Some((s, t)) => char_span(formula, s, t),
                None => crate::dto::utf16_span(formula, 0..formula.len()),
            };
            FormulaCheckResponse {
                ok: false,
                kind,
                ty: None,
                refs,
                error: Some(crate::dto::FormulaError {
                    code: e.code().as_str().to_string(),
                    message: error_message(e),
                    start,
                    end,
                }),
            }
        }
    }
}

/// A sheet-tab formula check (the sheet evaluator owns the full answer): the function names are
/// checked against the published list; references and type are left to the evaluator.
pub fn check_sheet(formula: &str) -> FormulaCheckResponse {
    let ok = |error: Option<crate::dto::FormulaError>| FormulaCheckResponse {
        ok: error.is_none(),
        kind: Some(FormulaKind::Cell),
        ty: None,
        refs: Vec::new(),
        error,
    };
    if !formula.starts_with('=') {
        return ok(Some(crate::dto::FormulaError {
            code: "#NAME?".into(),
            message: "This formula is not valid".into(),
            start: 0,
            end: crate::dto::utf16_span(formula, 0..formula.len()).1,
        }));
    }
    let chars: Vec<(usize, char)> = formula.char_indices().collect();
    let mut i = 1;
    let mut in_str = false;
    while i < chars.len() {
        let (b, ch) = chars[i];
        if in_str {
            if ch == '"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        if ch == '"' {
            in_str = true;
            i += 1;
            continue;
        }
        if ch.is_ascii_alphabetic() || ch == '_' {
            let start = b;
            let mut j = i;
            while j < chars.len()
                && (chars[j].1.is_ascii_alphanumeric() || matches!(chars[j].1, '_' | '.'))
            {
                j += 1;
            }
            let end = chars.get(j).map_or(formula.len(), |(b, _)| *b);
            if chars.get(j).is_some_and(|(_, c)| *c == '(') {
                let name = formula[start..end].to_ascii_uppercase();
                if !registry::is_published(&name, registry::Path::Sheet) {
                    let (s, e) = crate::dto::utf16_span(formula, start..end);
                    return ok(Some(crate::dto::FormulaError {
                        code: "#NAME?".into(),
                        message: format!("Egret does not support {name} yet"),
                        start: s,
                        end: e,
                    }));
                }
            }
            i = j.max(i + 1);
            continue;
        }
        i += 1;
    }
    ok(None)
}

/// Other data tabs whose name a formula of `tab` mentions: the lookups it may read.
pub fn lookup_tab_names<'a>(tab: &SheetTab, tabs: &'a [SheetTab]) -> Vec<&'a SheetTab> {
    let text: String = tab
        .calculated
        .iter()
        .map(|c| c.formula.to_lowercase())
        .collect::<Vec<_>>()
        .join("\n");
    tabs.iter()
        .filter(|t| t.key != tab.key && t.kind == crate::dto::TabKind::Data)
        .filter(|t| !t.name.trim().is_empty() && text.contains(&t.name.trim().to_lowercase()))
        .collect()
}

/// The instant `NOW()`/`TODAY()` read for a request. A session reads its open time, so its
/// boundary index keeps one key for the whole session. Without a session (an unpinned tab) it is
/// the start of the current policy bucket ([`crate::index::POLICY_TTL_SECS`]): the index key
/// already changes with that bucket, so a volatile formula no longer changes the calc
/// fingerprint (and rebuilds the index) every minute.
pub fn now_for(
    session_issued_at: Option<chrono::DateTime<chrono::Utc>>,
    now: chrono::DateTime<chrono::Utc>,
) -> chrono::DateTime<chrono::Utc> {
    use crate::index::POLICY_TTL_SECS;
    session_issued_at.unwrap_or_else(|| {
        let start = now.timestamp().div_euclid(POLICY_TTL_SECS) * POLICY_TTL_SECS;
        chrono::DateTime::from_timestamp(start, 0).unwrap_or(now)
    })
}

/// `NOW()`/`TODAY()` read time: the session's open time (or now), to the minute, UTC.
pub fn now_context(at: chrono::DateTime<chrono::Utc>) -> NowContext {
    NowContext {
        local_now: at.format("%Y-%m-%d %H:%M:00").to_string(),
    }
}

/// Rewrites calculated-column formulas for renames in `doc` against `previous` (spec §4.1):
/// a renamed calculated column (same id, new name) in its own tab's formulas and in other tabs'
/// `Tab[Name]` references, and a renamed data tab in every `Tab[…]` reference.
pub fn rename_in_calc_formulas(
    doc: &mut crate::dto::WorkbookDoc,
    previous: &crate::dto::WorkbookDoc,
) {
    // Every calculated-column owner: a tab, or a table object of a sheet (G2: keyed by its id).
    let before = calc_owners(previous);
    let now = calc_owners(doc);
    // Column renames, per owner key: old name → new name.
    let mut col_renames: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    for o in &now {
        let Some(old) = before.iter().find(|b| b.key == o.key) else {
            continue;
        };
        for c in &o.calculated {
            if let Some(oc) = old.calculated.iter().find(|x| x.id == c.id) {
                if oc.name != c.name {
                    col_renames
                        .entry(o.key.clone())
                        .or_default()
                        .push((oc.name.clone(), c.name.clone()));
                }
            }
        }
    }
    // Renames: old name → new name (data tabs and table objects only).
    let tab_renames: Vec<(String, String, String)> = now
        .iter()
        .filter_map(|t| {
            let o = before.iter().find(|o| o.key == t.key)?;
            (o.name != t.name && t.referable)
                .then(|| (t.key.clone(), o.name.clone(), t.name.clone()))
        })
        .collect();
    if col_renames.is_empty() && tab_renames.is_empty() {
        return;
    }
    // Old names, to match `Tab[col]` written before this save. A table object wins over a host
    // sheet of the same name: `Orders[Col]` reads the table (the migrated pair shares a name).
    let mut old_names: HashMap<String, String> = HashMap::new();
    for o in before.iter().filter(|o| !o.referable) {
        old_names.insert(key(&o.name), o.key.clone());
    }
    for o in before.iter().filter(|o| o.referable) {
        old_names.insert(key(&o.name), o.key.clone());
    }
    let new_names: HashMap<String, String> = now
        .iter()
        .map(|t| (t.key.clone(), t.name.clone()))
        .collect();
    let rewrite_one = |own_key: &str, formula: &str| -> String {
        rewrite_refs(formula, |tab_ref, col| {
            // Which owner (by key) the reference reads, in the previous doc's names.
            let target = match tab_ref {
                None => Some(own_key.to_string()),
                Some(t) => old_names.get(&key(t)).cloned(),
            };
            let target = target?;
            let new_col = col_renames.get(&target).and_then(|r| {
                r.iter()
                    .find(|(old, _)| key(old) == key(col))
                    .map(|(_, new)| new.clone())
            });
            let new_tab = match tab_ref {
                None => None,
                Some(t) => {
                    let renamed = tab_renames.iter().any(|(k, _, _)| *k == target);
                    Some(if renamed {
                        new_names
                            .get(&target)
                            .cloned()
                            .unwrap_or_else(|| t.to_string())
                    } else {
                        t.to_string()
                    })
                }
            };
            let tab_changed = match (tab_ref, &new_tab) {
                (Some(old), Some(new)) => old != new,
                _ => false,
            };
            if new_col.is_none() && !tab_changed {
                return None;
            }
            Some((new_tab, new_col.unwrap_or_else(|| col.to_string())))
        })
    };
    for tab in doc.tabs.iter_mut() {
        let own = tab.key.clone();
        for c in tab.calculated.iter_mut() {
            c.formula = rewrite_one(&own, &c.formula);
        }
        for obj in tab.objects.iter_mut() {
            if let crate::dto::SheetObject::Table { id, calculated, .. } = obj {
                for c in calculated.iter_mut() {
                    c.formula = rewrite_one(id, &c.formula);
                }
            }
        }
    }
}

/// A place calculated columns live: a tab, or a table object (its id as the key). `referable`
/// marks what `Tab[Col]` can name: a data tab or a table object.
struct CalcOwner {
    key: String,
    name: String,
    referable: bool,
    calculated: Vec<crate::dto::CalcColumn>,
}

fn calc_owners(doc: &crate::dto::WorkbookDoc) -> Vec<CalcOwner> {
    let mut out = Vec::new();
    for t in &doc.tabs {
        out.push(CalcOwner {
            key: t.key.clone(),
            name: t.name.clone(),
            referable: t.kind == crate::dto::TabKind::Data,
            calculated: t.calculated.clone(),
        });
        for obj in &t.objects {
            if let crate::dto::SheetObject::Table {
                id,
                name,
                calculated,
                ..
            } = obj
            {
                out.push(CalcOwner {
                    key: id.clone(),
                    name: name.clone(),
                    referable: true,
                    calculated: calculated.clone(),
                });
            }
        }
    }
    out
}

/// A tab name as written before `[`: bare when it is a plain identifier, else `'quoted'`.
fn tab_text(name: &str) -> String {
    let plain = name
        .chars()
        .next()
        .is_some_and(|c| c.is_alphabetic() || c == '_')
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '.');
    if plain {
        name.to_string()
    } else {
        format!("'{}'", name.replace('\'', "''"))
    }
}

/// A column name inside `[...]`: Excel escapes `[`, `]`, `#` and `'` with `'`.
fn col_text(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for ch in name.chars() {
        if matches!(ch, '[' | ']' | '#' | '\'') {
            out.push('\'');
        }
        out.push(ch);
    }
    out
}

fn unescape_col(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c == '\'' {
            if let Some(n) = chars.next() {
                out.push(n);
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Rewrite the structured references of `formula`: `[@Col]`, `[Col]`, `[@[Col]]`, `Tab[Col]`,
/// `'Tab'[Col]`. `f(tab, col)` returns the new `(tab, col)`, or `None` to keep the reference as
/// written. Text inside string literals is never touched.
pub fn rewrite_refs(
    formula: &str,
    mut f: impl FnMut(Option<&str>, &str) -> Option<(Option<String>, String)>,
) -> String {
    let chars: Vec<char> = formula.chars().collect();
    let mut out = String::with_capacity(formula.len());
    let mut i = 0;
    // Scan `[ ... ]` from `chars[at] == '['`, honouring `'` escapes and one nested `[...]`
    // (`[@[Col]]`); returns the index past the closing `]`.
    let close = |at: usize| -> Option<usize> {
        let mut j = at + 1;
        let mut depth = 1;
        while j < chars.len() {
            match chars[j] {
                '\'' => j += 2,
                '[' => {
                    depth += 1;
                    j += 1;
                }
                ']' => {
                    depth -= 1;
                    j += 1;
                    if depth == 0 {
                        return Some(j);
                    }
                }
                _ => j += 1,
            }
        }
        None
    };
    while i < chars.len() {
        let ch = chars[i];
        if ch == '"' {
            // String literal: copy through, `""` is an escaped quote.
            out.push(ch);
            i += 1;
            while i < chars.len() {
                out.push(chars[i]);
                if chars[i] == '"' {
                    if chars.get(i + 1) == Some(&'"') {
                        out.push('"');
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        // A tab name before `[`: bare identifier or `'quoted'`.
        let mut tab: Option<(String, usize)> = None;
        if ch == '\'' {
            let mut j = i + 1;
            let mut name = String::new();
            while j < chars.len() {
                if chars[j] == '\'' {
                    if chars.get(j + 1) == Some(&'\'') {
                        name.push('\'');
                        j += 2;
                        continue;
                    }
                    break;
                }
                name.push(chars[j]);
                j += 1;
            }
            if chars.get(j + 1) == Some(&'[') {
                tab = Some((name, j + 1));
            }
        } else if (ch.is_alphabetic() || ch == '_')
            && (i == 0
                || !(chars[i - 1].is_alphanumeric() || chars[i - 1] == '_' || chars[i - 1] == '.'))
        {
            let mut j = i;
            while j < chars.len()
                && (chars[j].is_alphanumeric() || chars[j] == '_' || chars[j] == '.')
            {
                j += 1;
            }
            if chars.get(j) == Some(&'[') {
                tab = Some((chars[i..j].iter().collect(), j));
            } else {
                out.extend(&chars[i..j]);
                i = j;
                continue;
            }
        }
        let bracket_at = match &tab {
            Some((_, at)) => *at,
            None if ch == '[' => i,
            None => {
                out.push(ch);
                i += 1;
                continue;
            }
        };
        let Some(end) = close(bracket_at) else {
            out.extend(&chars[i..]);
            break;
        };
        let inner: String = chars[bracket_at + 1..end - 1].iter().collect();
        // `@Col`, `@[Col]`, `Col`.
        let (at_sign, body) = match inner.strip_prefix('@') {
            Some(rest) => (true, rest.to_string()),
            None => (false, inner.clone()),
        };
        let (nested, raw_col) = match body.strip_prefix('[').and_then(|b| b.strip_suffix(']')) {
            Some(c) => (true, c.to_string()),
            None => (false, body),
        };
        let col = unescape_col(&raw_col);
        let tab_name = tab.as_ref().map(|(n, _)| n.as_str());
        match f(tab_name, &col) {
            None => out.extend(&chars[i..end]),
            Some((new_tab, new_col)) => {
                if let Some(t) = &new_tab {
                    out.push_str(&tab_text(t));
                }
                out.push('[');
                if at_sign {
                    out.push('@');
                }
                if nested {
                    out.push('[');
                }
                out.push_str(&col_text(&new_col));
                if nested {
                    out.push(']');
                }
                out.push(']');
            }
        }
        i = end;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dto::{CalcColumn, FrozenConfig, TabKind, TabSource};
    use serde_json::json;
    use uuid::Uuid;

    fn ec(name: &str, ty: &str) -> EngineColumn {
        EngineColumn {
            name: name.into(),
            ty: ty.into(),
        }
    }

    fn tab(name: &str, calcs: &[(&str, &str, &str)]) -> SheetTab {
        SheetTab {
            key: "t1".into(),
            name: name.into(),
            kind: TabKind::Data,
            source: Some(TabSource::Table {
                database_id: Uuid::nil(),
                catalog: "iceberg".into(),
                schema: "sales".into(),
                table: "orders".into(),
            }),
            calculated: calcs
                .iter()
                .map(|(id, name, formula)| CalcColumn {
                    id: (*id).into(),
                    name: (*name).into(),
                    formula: (*formula).into(),
                })
                .collect(),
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

    fn cols() -> Vec<EngineColumn> {
        vec![
            ec("amount", "decimal(12, 2)"),
            ec("name", "varchar"),
            ec("ssn", "varchar"),
        ]
    }

    fn input<'a>(
        t: &'a SheetTab,
        c: &'a [EngineColumn],
        lookups: &'a [LookupSource],
    ) -> CalcInput<'a> {
        CalcInput {
            tab: t,
            from_clause: "\"iceberg\".\"sales\".\"orders\"",
            columns: c,
            database: "db",
            lookups,
            engine: Engine::Trino,
            now: now_context(chrono::DateTime::UNIX_EPOCH),
            max_calc_columns: 50,
        }
    }

    /// A lookup answers its first match: the first one the person sees, so the same order as the
    /// rows on screen.
    #[test]
    fn a_lookup_meets_the_rows_in_the_order_of_the_screen() {
        let columns: Vec<EngineColumn> =
            [("note", "varchar"), ("order_id", "bigint"), ("m", "json")]
                .into_iter()
                .map(|(name, ty)| EngineColumn {
                    name: name.into(),
                    ty: ty.into(),
                })
                .collect();
        let names: Vec<String> = columns.iter().map(|c| c.name.clone()).collect();
        for sort in [
            vec![],
            vec![SortSpec {
                column: "note".into(),
                dir: SortDir::Desc,
            }],
        ] {
            let screen =
                crate::index::total_order(&sort, None, &columns, &names, &["m".to_string()])
                    .unwrap();
            let order = crate::seek::order_by_clause(&screen);
            let sql = ordered_source("t", &columns, &sort);
            assert!(sql.contains(&format!("OVER (ORDER BY {order})")), "{sql}");
        }
    }

    #[test]
    fn masked_follows_dependencies_transitively_and_through_lookups() {
        let other = LookupSource {
            name: "People".into(),
            tab_key: "t9".into(),
            from_clause: "p".into(),
            columns: vec![ec("id", "bigint"), ec("salary", "bigint")],
            database: "db".into(),
            masked: vec![Some(false), Some(true)],
        };
        let t = tab(
            "Orders",
            &[
                ("c_a", "A", "=[@ssn]&\"x\""),
                ("c_b", "B", "=[@A]&[@name]"),
                ("c_c", "C", "=[@amount]*2"),
                ("c_d", "D", "=[@name]"),
                ("c_e", "E", "=SUM(People[salary])"),
                ("c_f", "F", "=1+"),
                ("c_g", "G", "=1"),
            ],
        );
        let flags = masked_flags(
            &t,
            &cols(),
            &[Some(false), None, Some(true)],
            std::slice::from_ref(&other),
        );
        assert_eq!(
            flags,
            vec![
                Some(true),
                Some(true),
                Some(false),
                None,
                Some(true),
                None,
                Some(false)
            ]
        );
    }

    #[test]
    fn error_cells_use_the_fixed_sentences_only() {
        assert_eq!(
            error_cell(&json!("#DIV/0!|div_zero|amount")),
            Cell::E {
                v: "#DIV/0!".into(),
                m: Some("Division by zero: amount is 0".into())
            }
        );
        assert_eq!(
            error_cell(&json!("#N/A")),
            Cell::E {
                v: "#N/A".into(),
                m: None
            }
        );
        assert_eq!(
            error_cell(&json!("Query failed: line 1:8: secret_col")),
            Cell::E {
                v: "#VALUE!".into(),
                m: None
            }
        );
    }

    #[test]
    fn a_calc_sort_expands_to_rank_then_value_and_names_the_tabs_field() {
        let t = tab("Orders", &[("c_net", "Net", "=[@amount]*2")]);
        let c = cols();
        let p = plan(&input(&t, &c, &[]));
        let sort = vec![
            SortSpec {
                column: "name".into(),
                dir: SortDir::Asc,
            },
            SortSpec {
                column: "c_net".into(),
                dir: SortDir::Desc,
            },
        ];
        let out = p.compile_sort(&sort).unwrap().value;
        let cols: Vec<(&str, SortDir)> = out.iter().map(|s| (s.column.as_str(), s.dir)).collect();
        assert_eq!(
            cols,
            vec![
                ("name", SortDir::Asc),
                ("c_net__s", SortDir::Asc),
                ("c_net__v", SortDir::Desc)
            ]
        );
        let bad = vec![
            sort[0].clone(),
            SortSpec {
                column: "c_zz".into(),
                dir: SortDir::Asc,
            },
        ];
        // An unknown key is skipped and reported, not a 400 (S4 spec §4.7).
        let out = p.compile_sort(&bad).unwrap();
        assert_eq!(out.value, vec![sort[0].clone()]);
        let stale: Vec<_> = out
            .stale
            .iter()
            .map(|r| (r.kind, r.column.as_str(), r.index))
            .collect();
        assert_eq!(stale, vec![(StaleKind::Sort, "c_zz", Some(1))]);
    }

    #[test]
    fn the_relation_binds_formula_text_and_keeps_engine_text_out() {
        let t = tab(
            "Orders",
            &[
                ("c_x", "X", "=IF([@name]=\"'; DROP TABLE t; --\",1,0)"),
                ("c_bad", "Bad", "=[@nope]"),
            ],
        );
        let c = cols();
        let p = plan(&input(&t, &c, &[]));
        assert!(!p.relation.contains("DROP"), "{}", p.relation);
        assert!(p.params.contains(&Param::Str("'; DROP TABLE t; --".into())));
        assert_eq!(p.relation.matches('?').count(), p.params.len());
        assert_eq!(p.calcs[1].error.as_ref().unwrap().code().as_str(), "#REF!");
        assert!(!p.fingerprint.is_empty());
        let names: Vec<&str> = p.columns.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(
            &names[3..],
            &["c_x__v", "c_x__e", "c_x__s", "c_bad__v", "c_bad__e", "c_bad__s"]
        );
    }

    #[test]
    fn columns_past_the_workspace_limit_are_errors_not_compiled() {
        let t = tab("Orders", &[("c_a", "A", "=1"), ("c_b", "B", "=2")]);
        let c = cols();
        let mut i = input(&t, &c, &[]);
        i.max_calc_columns = 1;
        let p = plan(&i);
        assert!(p.calcs[0].error.is_none());
        assert_eq!(
            p.calcs[1].error.as_ref().unwrap().code().as_str(),
            "#VALUE!"
        );
        assert_eq!(p.relation.matches('?').count(), p.params.len());
    }

    #[test]
    fn a_non_trino_source_errors_every_calc_column_without_trino_sql() {
        let t = tab(
            "Orders",
            &[("c_a", "A", "=[@amount]*2"), ("c_b", "B", "=NOW()")],
        );
        let c = cols();
        let mut i = input(&t, &c, &[]);
        i.engine = Engine::StarRocks;
        let p = plan(&i);
        assert_eq!(p.calcs.len(), 2);
        for out in &p.calcs {
            let e = out
                .error
                .as_ref()
                .expect("a calc column on StarRocks is an error");
            assert_eq!(
                error_message(e),
                "Calculated columns need a Trino connection"
            );
            assert_eq!(e.code().as_str(), "#VALUE!");
        }
        // Nothing Trino-specific was compiled: no lookup window, no formula SQL.
        assert!(!p.relation.contains("row_number()"), "{}", p.relation);
        assert!(!p.relation.contains("__k"), "{}", p.relation);
        assert_eq!(p.relation.matches('?').count(), p.params.len());
        let r = check_data(&i, "=[@amount]+1");
        assert!(!r.ok);
        assert_eq!(
            r.error.unwrap().message,
            "Calculated columns need a Trino connection"
        );
        // The same tab on Trino compiles.
        i.engine = Engine::Trino;
        assert!(plan(&i).calcs[0].error.is_none());
    }

    #[test]
    fn now_is_the_session_open_time_or_the_policy_bucket_without_one() {
        use crate::index::POLICY_TTL_SECS;
        let t = tab(
            "Orders",
            &[("c_d", "D", "=TODAY()-1"), ("c_n", "N", "=NOW()")],
        );
        let c = cols();
        let at = |s: i64| chrono::DateTime::from_timestamp(s, 0).unwrap();
        let base = 1_800_000_000 / POLICY_TTL_SECS * POLICY_TTL_SECS;
        let fp = |now| {
            let mut i = input(&t, &c, &[]);
            i.now = now_context(now);
            plan(&i).fingerprint
        };
        // No session: requests minutes apart in one policy bucket read one NOW(), so the
        // boundary index (keyed by that bucket already) is not rebuilt every minute.
        assert_eq!(
            fp(now_for(None, at(base + 60))),
            fp(now_for(None, at(base + POLICY_TTL_SECS - 1)))
        );
        assert_ne!(
            fp(now_for(None, at(base + 60))),
            fp(now_for(None, at(base + POLICY_TTL_SECS + 60)))
        );
        // A session reads its open time, whatever the request time.
        assert_eq!(now_for(Some(at(base + 7)), at(base + 5_000)), at(base + 7));
    }

    #[test]
    fn a_formula_change_changes_the_fingerprint() {
        let c = cols();
        let a = plan(&input(
            &tab("Orders", &[("c_a", "A", "=[@amount]*2")]),
            &c,
            &[],
        ));
        let b = plan(&input(
            &tab("Orders", &[("c_a", "A", "=[@amount]*3")]),
            &c,
            &[],
        ));
        assert_ne!(a.fingerprint, b.fingerprint);
        let none = plan(&input(&tab("Orders", &[]), &c, &[]));
        assert!(none.fingerprint.is_empty());
        assert_eq!(none.relation, "\"iceberg\".\"sales\".\"orders\"");
    }

    #[test]
    fn rewrite_refs_skips_strings_and_quotes_tab_names() {
        let out = rewrite_refs(
            "=[@Net]+[Net]+[@[Net]]+Orders[Net]+LEN(\"[@Net]\")",
            |t, c| {
                (c == "Net").then(|| (t.map(|_| "Sales 2026".to_string()), "Margin".to_string()))
            },
        );
        assert_eq!(
            out,
            "=[@Margin]+[Margin]+[@[Margin]]+'Sales 2026'[Margin]+LEN(\"[@Net]\")"
        );
        let same = rewrite_refs("=ABS([@x])", |_, _| None);
        assert_eq!(same, "=ABS([@x])");
    }
}
