//! Data-tab compiler (spec §4.3): a tab's calculated columns → one `SELECT`.
//!
//! * Calculated columns form a DAG by name. Columns are layered by their deepest dependency; layer `k` is a
//!   `SELECT t.*, <its columns> FROM (<layer k-1>) t <joins>`, so a column reads the `"<id>__v"` / `"<id>__e"`
//!   aliases of the layers below through the ordinary row compiler. Cycles and layers beyond [`MAX_LAYERS`] are
//!   broken columns: they keep their aliases (every cell an error) and never fail the tab.
//! * Whole-column aggregates in a row formula (`SUM(Sales[Revenue])`) are window aggregates over the layer below
//!   (`OVER ()`), or a one-row aggregate joined in when the column belongs to another tab.
//! * Conditional aggregates are a one-row aggregate `LEFT JOIN`ed in when every criterion is the same for every
//!   row, and a grouped join on the criterion's value when it reads the row (see [`crate::criteria`]). A
//!   criterion other than a bare `[@col]` is materialised as a column first (see [`Stage`]).
//! * Lookups are a `LEFT JOIN` on a normalised key, keeping the first duplicate by `__ord` (see
//!   [`crate::lookup`]).
//!
//! Text enters the SQL only as bound parameters (see [`crate::params`]); identifiers only through
//! [`Frag::ident`].

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use crate::ast::{Ast, Expr};
use crate::compile_row::{compile_frag, merge, num, own_error, paren, Compiler, Val, E_DIV_ZERO};
use crate::criteria;
use crate::dag;
use crate::errors::{FormulaError, Limit};
use crate::params::{Frag, SqlParam};
use crate::parse::{parse, ParseContext};
use crate::sql;
use crate::{Column, ColumnSchema, NowContext, SqlType};

/// Layers a tab may nest. Trino plans every layer; a chain this deep is a mistake, not a model.
pub const MAX_LAYERS: usize = 64;

/// The most SQL a whole tab may take. Each layer is one CTE that later layers read by name, so a tab grows
/// linearly with its columns; a column that would push the tab past this is broken, the rest keep working.
pub const MAX_TAB_SQL_BYTES: usize = 2 * 1024 * 1024;

/// Most source rows a correlated criterion (an operator or wildcard read from a cell) is evaluated over: it
/// compares every row with every source row. Above it the column answers `too_many_rows`.
pub const MAX_CORRELATED_SOURCE_ROWS: usize = 50_000;

/// Most (criterion, source row) pairs a correlated criterion may compare: distinct criteria times source rows,
/// or rows times source rows when the criterion reads a join. The work is quadratic; on the demo Trino QA
/// measured 1M pairs at 1.5 s and 4M at 4.1 s (about 0.9 s per extra million), so 10M is about 10 s.
/// Above it the column answers `too_many_rows`.
pub const MAX_CORRELATED_PAIRS: u64 = 10_000_000;

/// The limits [`compile_tab`] applies. Public so tests can use small ones; production uses the defaults.
#[derive(Debug, Clone, Copy)]
pub struct TabLimits {
    pub tab_bytes: usize,
    pub correlated_rows: usize,
    pub correlated_pairs: u64,
}

impl Default for TabLimits {
    fn default() -> Self {
        TabLimits {
            tab_bytes: MAX_TAB_SQL_BYTES,
            correlated_rows: MAX_CORRELATED_SOURCE_ROWS,
            correlated_pairs: MAX_CORRELATED_PAIRS,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    Trino,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalcColumnDef {
    pub id: String,
    pub name: String,
    pub formula: String,
}

/// Another data tab a formula may read with `Tab[col]`.
pub struct LookupTabInput<'a> {
    pub name: &'a str,
    /// Pinned source of that tab; must expose the order column [`crate::ORD_COLUMN`] for lookups.
    pub source_sql: &'a str,
    pub schema: &'a ColumnSchema,
    pub database: &'a str,
}

pub struct TabInput<'a> {
    /// The tab's own name: `Sales[Revenue]` with this name is a column of the current tab.
    pub tab_name: &'a str,
    pub database: &'a str,
    pub source_sql: &'a str,
    pub schema: &'a ColumnSchema,
    pub calculated: &'a [CalcColumnDef],
    pub lookups: &'a [LookupTabInput<'a>],
    pub now: NowContext,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledTabColumn {
    pub id: String,
    pub ty: SqlType,
    pub v_alias: String,
    pub e_alias: String,
    /// Columns this one reads (`[@col]` and `Tab[col]` of its own tab), canonical names, first-use order.
    pub deps: Vec<String>,
}

impl CompiledTabColumn {
    /// Filter on errors: `e IS NOT NULL` (filters on the value use `v_alias`).
    pub fn is_error_sql(&self) -> String {
        format!("{} IS NOT NULL", crate::trino::q_ident(&self.e_alias))
    }

    /// `ORDER BY` key: values, then errors, then blanks (Excel), then by value.
    pub fn sort_key_sql(&self) -> String {
        let e = crate::trino::q_ident(&self.e_alias);
        let v = crate::trino::q_ident(&self.v_alias);
        format!("CASE WHEN {e} IS NOT NULL THEN 1 WHEN {v} IS NULL THEN 2 ELSE 0 END, {v}")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrokenColumn {
    pub id: String,
    pub error: FormulaError,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CompiledTab {
    pub sql: String,
    pub params: Vec<SqlParam>,
    pub columns: Vec<CompiledTabColumn>,
    pub broken: Vec<BrokenColumn>,
}

// ---------------------------------------------------------------------------------------------------------------
// Compile context
// ---------------------------------------------------------------------------------------------------------------

/// A join a column asked for, rendered once its layer is done (lookups gain return columns as columns ask).
pub(crate) enum Join {
    /// `LEFT JOIN (<body>) alias ON TRUE`: a one-row aggregate.
    Agg {
        alias: String,
        key: String,
        body: Frag,
    },
    /// `LEFT JOIN (SELECT <keys>, <aggregates> ... GROUP BY <keys>) alias ON <on>`: conditional aggregates whose
    /// criteria read the row, grouped once by the criteria's value instead of once per row.
    Grouped {
        alias: String,
        key: String,
        body: Frag,
        on: Frag,
    },
    Lookup {
        alias: String,
        key: String,
        source: String,
        key_cell: String,
        key_norm: KeyNorm,
        outer: Frag,
        returns: Vec<String>,
    },
}

/// How a lookup key is normalised so both sides compare equal the way Excel does.
#[derive(Clone, Copy)]
pub(crate) enum KeyNorm {
    Number(SqlType),
    Text,
    Bool,
}

impl KeyNorm {
    pub(crate) fn apply(self, x: &Frag) -> Frag {
        match self {
            KeyNorm::Number(ty) => criteria::number_of(x, ty).expect("numeric key"),
            KeyNorm::Text => sql!["UPPER(", x, ")"],
            KeyNorm::Bool => x.clone(),
        }
    }
}

/// What the compiler of one layer knows about the tab.
pub(crate) struct TabCtx<'a> {
    pub(crate) input: &'a TabInput<'a>,
    /// The layer below: the relation columns of calculated columns are read from.
    pub(crate) prev: Frag,
    pub(crate) joins: RefCell<Vec<Join>>,
    pub(crate) correlated_rows: usize,
    pub(crate) correlated_pairs: u64,
    /// Prefixes join aliases: a criterion compiled into a [`Stage`] has its own joins.
    pub(crate) prefix: String,
    /// Criteria materialised as columns before the layer's joins, in order (see [`Stage`]).
    pub(crate) stages: RefCell<Vec<Stage>>,
    /// Numbers the materialised criteria of the whole tab, nested ones included.
    pub(crate) counter: Rc<Cell<usize>>,
}

/// A row criterion computed as a column (`"__crit<n>v"` / `"__crit<n>e"`) in a subquery over the layer's
/// relation, so the join that compares it reads a plain column. Trino rejects window functions in a join's ON
/// clause, and a long criterion inlined into a join filter overflows its generated method ("Method too large").
#[derive(Clone)]
pub(crate) struct Stage {
    /// `<expr> AS "__crit<n>v"[, <expr> AS "__crit<n>e"]`.
    cols: Frag,
    /// The joins the criterion itself needs, rendered.
    joins: Frag,
    /// Criteria nested inside this one, materialised first.
    stages: Vec<Stage>,
}

/// `base` (a relation usable as `<x> t`) with each stage applied in order.
pub(crate) fn wrap(base: Frag, stages: &[Stage]) -> Frag {
    let mut rel = base;
    for s in stages {
        let inner = wrap(rel, &s.stages);
        rel = sql![
            "(SELECT t.*, ",
            s.cols.clone(),
            " FROM ",
            inner,
            " t",
            s.joins.clone(),
            ")"
        ];
    }
    rel
}

impl TabCtx<'_> {
    pub(crate) fn alias(&self) -> String {
        format!("{}j{}", self.prefix, self.joins.borrow().len() + 1)
    }

    /// Bytes the joins and stages add to the layer.
    fn footprint(&self) -> usize {
        self.render().len() + wrap(Frag::new(), &self.stages.borrow()).len()
    }

    pub(crate) fn source(&self) -> Frag {
        Frag::trusted(self.input.source_sql.to_string())
    }

    fn render(&self) -> Frag {
        let mut out = Frag::new();
        for j in self.joins.borrow().iter() {
            out.push(" ");
            match j {
                Join::Agg { alias, body, .. } => {
                    out.push(sql![
                        "LEFT JOIN (",
                        body,
                        ") ",
                        Frag::trusted(alias.clone()),
                        " ON TRUE"
                    ]);
                }
                Join::Grouped {
                    alias, body, on, ..
                } => {
                    out.push(sql![
                        "LEFT JOIN (",
                        body,
                        ") ",
                        Frag::trusted(alias.clone()),
                        " ON ",
                        on
                    ]);
                }
                Join::Lookup {
                    alias,
                    source,
                    key_cell,
                    key_norm,
                    outer,
                    returns,
                    ..
                } => {
                    let l_key = sql!["l.", Frag::ident(key_cell)];
                    let norm = key_norm.apply(&l_key);
                    let mut cols = Vec::new();
                    let mut inner_cols = Vec::new();
                    for (i, r) in returns.iter().enumerate() {
                        let a = format!("r{i}");
                        inner_cols.push(sql![", l.", Frag::ident(r), " AS ", Frag::ident(&a)]);
                        cols.push(sql![", ", Frag::ident(&a)]);
                    }
                    out.push(sql![
                        "LEFT JOIN (SELECT \"__k\", 1 AS \"__m\"",
                        Frag::join(&cols, ""),
                        " FROM (SELECT ",
                        &norm,
                        " AS \"__k\", ROW_NUMBER() OVER (PARTITION BY ",
                        &norm,
                        " ORDER BY l.",
                        Frag::ident(crate::ORD_COLUMN),
                        ") AS \"__rn\"",
                        Frag::join(&inner_cols, ""),
                        " FROM (",
                        Frag::trusted(source.clone()),
                        ") l) WHERE \"__rn\" = 1) ",
                        Frag::trusted(alias.clone()),
                        " ON ",
                        Frag::trusted(alias.clone()),
                        ".\"__k\" = ",
                        outer
                    ]);
                }
            }
        }
        out
    }
}

const E_TOO_MANY_ROWS: &str = "#VALUE!|too_many_rows|";

/// The error of the first failing row by `__ord` (Excel reports the first error in range order), or any one of
/// them when the tab has no order column.
fn first_error(ctx: &TabCtx<'_>, e: &Frag) -> Frag {
    if ctx.input.schema.find(crate::ORD_COLUMN).is_some() {
        sql![
            "MIN_BY(",
            e,
            ", CASE WHEN ",
            e,
            " IS NOT NULL THEN ",
            qa("s", crate::ORD_COLUMN),
            " END)"
        ]
    } else {
        sql!["MIN(", e, ")"]
    }
}

/// True when a criterion built in the formula starts with an operator or holds a wildcard: its value is never a
/// plain equality, whatever the cells hold.
fn has_literal_operator(e: &Expr) -> bool {
    let mut found = false;
    e.walk(&mut |x| {
        if let Expr::Text(t) = x {
            found |= t.contains(['*', '?', '~']);
        }
    });
    let mut lead = e;
    while let Expr::Binary {
        op: crate::ast::BinOp::Concat,
        left,
        ..
    } = lead
    {
        lead = left;
    }
    if let Expr::Text(t) = lead {
        found |= t.starts_with(['<', '>', '=']);
    }
    found
}

/// `alias."name"`.
pub(crate) fn qa(alias: &str, name: &str) -> Frag {
    sql![Frag::trusted(alias.to_string()), ".", Frag::ident(name)]
}

/// A column of the current tab or of another one, as a formula range.
pub(crate) struct Range {
    pub(crate) own: bool,
    pub(crate) tab: String,
    pub(crate) col: Column,
}

impl Compiler<'_> {
    pub(crate) fn tab_ctx(&self) -> Option<&TabCtx<'_>> {
        self.tab
    }

    /// Resolves `Tab[col]`. `func` names the function for messages.
    pub(crate) fn range(&self, e: &Expr, func: &str) -> Result<Range, FormulaError> {
        let ctx = self.tab.ok_or_else(|| FormulaError::NeedsAggregate {
            func: func.to_string(),
        })?;
        let Expr::TableCol { tab, col } = e else {
            return Err(FormulaError::NeedsAggregate {
                func: func.to_string(),
            });
        };
        if tab.eq_ignore_ascii_case(ctx.input.tab_name)
            || tab.to_lowercase() == ctx.input.tab_name.to_lowercase()
        {
            let c = self
                .schema
                .find(col)
                .ok_or_else(|| FormulaError::UnknownColumn {
                    name: col.clone(),
                    start: 0,
                    end: 0,
                })?;
            return Ok(Range {
                own: true,
                tab: ctx.input.tab_name.to_string(),
                col: c.clone(),
            });
        }
        let lk = ctx
            .input
            .lookups
            .iter()
            .find(|l| l.name.to_lowercase() == tab.to_lowercase())
            .ok_or_else(|| FormulaError::UnknownTab {
                name: tab.clone(),
                start: 0,
                end: 0,
            })?;
        if lk.database != ctx.input.database {
            return Err(FormulaError::Unsupported {
                message: "Lookups work between data tabs on the same database",
            });
        }
        let c = lk
            .schema
            .find(col)
            .ok_or_else(|| FormulaError::UnknownColumn {
                name: col.clone(),
                start: 0,
                end: 0,
            })?;
        Ok(Range {
            own: false,
            tab: lk.name.to_string(),
            col: c.clone(),
        })
    }

    /// The source of another tab, by canonical name.
    pub(crate) fn other_source(&self, tab: &str) -> Frag {
        let ctx = self.tab.expect("tab context");
        let lk = ctx
            .input
            .lookups
            .iter()
            .find(|l| l.name == tab)
            .expect("range resolved against lookups");
        Frag::trusted(lk.source_sql.to_string())
    }

    /// Entry point from the row compiler for functions that need the tab. `None` = not one of them.
    pub(crate) fn tab_call(
        &self,
        name: &'static str,
        args: &[Expr],
    ) -> Option<Result<Val, FormulaError>> {
        let has_col = args.iter().any(|a| matches!(a, Expr::TableCol { .. }));
        match name {
            "COUNT" | "COUNTA" => Some(self.aggregate(name, args)),
            "SUM" | "AVERAGE" | "MIN" | "MAX" if has_col => Some(self.aggregate(name, args)),
            "SUMIF" | "SUMIFS" | "COUNTIF" | "COUNTIFS" | "AVERAGEIF" | "AVERAGEIFS" | "MINIFS"
            | "MAXIFS"
                if self.tab.is_some() =>
            {
                Some(self.conditional(name, args))
            }
            "XLOOKUP" | "INDEX" | "MATCH" | "VLOOKUP" if self.tab.is_some() => {
                Some(self.lookup_call(name, args))
            }
            _ => None,
        }
    }

    // -------------------------------------------------------------------------------------------------------
    // Whole-column aggregates
    // -------------------------------------------------------------------------------------------------------

    /// One aggregate over a range. Own tab: a window over the layer below. Another tab: a one-row join.
    fn tab_has_ord(&self) -> bool {
        let ctx = self.tab.expect("tab context");
        ctx.input.schema.find(crate::ORD_COLUMN).is_some()
    }

    fn column_agg(&self, r: &Range, kind: &'static str, arg: impl Fn(&str) -> Frag) -> Frag {
        let ctx = self.tab.expect("tab context");
        if r.own {
            return sql![kind, "(", arg("t"), ") OVER ()"];
        }
        let inner = arg("s");
        let key = format!("agg|{}|{}|{}", r.tab, kind, inner.sql());
        for j in ctx.joins.borrow().iter() {
            if let Join::Agg { alias, key: k, .. } = j {
                if *k == key {
                    return qa(alias, "a");
                }
            }
        }
        let alias = ctx.alias();
        let body = sql![
            "SELECT ",
            kind,
            "(",
            inner,
            ") AS \"a\" FROM (",
            self.other_source(&r.tab),
            ") s"
        ];
        ctx.joins.borrow_mut().push(Join::Agg {
            alias: alias.clone(),
            key,
            body,
        });
        qa(&alias, "a")
    }

    fn aggregate(&self, name: &'static str, args: &[Expr]) -> Result<Val, FormulaError> {
        let mut errs: Vec<Option<Frag>> = Vec::new();
        // For each argument: (value part, count part, min/max candidate).
        let mut sums: Vec<Frag> = Vec::new();
        let mut counts: Vec<Frag> = Vec::new(); // BIGINT
        let mut cands: Vec<Frag> = Vec::new(); // DOUBLE, may be NULL for an empty column
        let mut scalar_cands: Vec<Frag> = Vec::new();
        for a in args {
            if let Expr::TableCol { .. } = a {
                let r = self.range(a, name)?;
                let cell = |al: &str| qa(al, r.col.sql_name());
                let nx = |al: &str| criteria::number_of(&cell(al), r.col.ty);
                let ty = r.col.ty;
                let _ = ty;
                let sum = match nx("t") {
                    Some(_) => sql![
                        "COALESCE(",
                        self.column_agg(&r, "SUM", |al| nx(al).expect("numeric")),
                        ", 0.0)"
                    ],
                    None => Frag::lit("0.0"),
                };
                let cnt = match nx("t") {
                    Some(_) => sql![
                        "CAST(",
                        self.column_agg(&r, "COUNT", |al| nx(al).expect("numeric")),
                        " AS BIGINT)"
                    ],
                    None => Frag::lit("CAST(0 AS BIGINT)"),
                };
                match name {
                    "COUNT" => counts.push(cnt),
                    // An error cell is not empty: COUNTA counts it.
                    "COUNTA" => counts.push(sql![
                        "CAST(",
                        match &r.col.error_column {
                            Some(ec) => {
                                let ec = ec.clone();
                                let name = r.col.sql_name().to_string();
                                self.column_agg(&r, "COUNT", move |al| {
                                    sql![
                                        "CASE WHEN ",
                                        qa(al, &name),
                                        " IS NOT NULL OR ",
                                        qa(al, &ec),
                                        " IS NOT NULL THEN 1 END"
                                    ]
                                })
                            }
                            None => self.column_agg(&r, "COUNT", cell),
                        },
                        " AS BIGINT)"
                    ]),
                    "SUM" => sums.push(sum),
                    "AVERAGE" => {
                        sums.push(sum);
                        counts.push(cnt);
                    }
                    _ => {
                        if nx("t").is_some() {
                            cands.push(self.column_agg(
                                &r,
                                if name == "MIN" { "MIN" } else { "MAX" },
                                |al| nx(al).expect("numeric"),
                            ));
                        }
                    }
                }
                if matches!(name, "SUM" | "AVERAGE" | "MIN" | "MAX") && r.own {
                    if let Some(ec) = &r.col.error_column {
                        // The first error in row order (`__ord`), as Excel reports it, not the smallest text.
                        let e = qa("t", ec);
                        errs.push(Some(if self.tab_has_ord() {
                            sql![
                                "MIN_BY(",
                                e.clone(),
                                ", CASE WHEN ",
                                e,
                                " IS NOT NULL THEN ",
                                qa("t", crate::ORD_COLUMN),
                                " END) OVER ()"
                            ]
                        } else {
                            self.column_agg(&r, "MIN", |al| qa(al, ec))
                        }));
                    }
                }
            } else {
                let x = self.expr(a)?;
                match name {
                    "COUNT" => counts.push(match x.ty {
                        SqlType::Varchar | SqlType::Boolean => Frag::lit("0"),
                        _ => sql!["CASE WHEN (", &x.v, ") IS NULL THEN 0 ELSE 1 END"],
                    }),
                    "COUNTA" => {
                        counts.push(sql!["CASE WHEN (", &x.v, ") IS NULL THEN 0 ELSE 1 END"])
                    }
                    _ => {
                        let (n, own) = num(&x);
                        errs.push(x.e.clone());
                        errs.push(own);
                        // A blank scalar is skipped by AVERAGE/MIN/MAX (a NULL candidate), not read as 0.
                        let skip_blank = |n: Frag| {
                            sql!["CASE WHEN (", &x.v, ") IS NULL THEN NULL ELSE ", n, " END"]
                        };
                        match name {
                            "SUM" => sums.push(n),
                            "AVERAGE" => {
                                sums.push(n);
                                counts.push(sql![
                                    "CASE WHEN (",
                                    &x.v,
                                    ") IS NULL THEN 0 ELSE 1 END"
                                ]);
                            }
                            _ => scalar_cands.push(skip_blank(sql!["CAST(", n, " AS DOUBLE)"])),
                        }
                    }
                }
                if matches!(name, "COUNT" | "COUNTA") {
                    errs.push(None);
                }
            }
        }
        let join_plus = |parts: &[Frag], empty: &'static str| -> Frag {
            if parts.is_empty() {
                Frag::lit(empty)
            } else {
                sql![
                    "(",
                    Frag::join(&parts.iter().map(paren).collect::<Vec<_>>(), " + "),
                    ")"
                ]
            }
        };
        match name {
            "SUM" => Ok(Val {
                v: join_plus(&sums, "0.0"),
                e: merge(errs),
                ty: SqlType::Double,
            }),
            "COUNT" | "COUNTA" => Ok(Val {
                v: sql!["CAST(", join_plus(&counts, "0"), " AS BIGINT)"],
                e: None,
                ty: SqlType::Bigint,
            }),
            "AVERAGE" => {
                let total = join_plus(&counts, "0");
                let zero = sql!["(", total.clone(), ") = 0"];
                errs.push(Some(own_error(zero.clone(), E_DIV_ZERO)));
                Ok(Val {
                    v: sql![
                        "CASE WHEN ",
                        zero,
                        " THEN 0.0 ELSE (",
                        join_plus(&sums, "0.0"),
                        " / CAST(",
                        total,
                        " AS DOUBLE)) END"
                    ],
                    e: merge(errs),
                    ty: SqlType::Double,
                })
            }
            _ => {
                let pick = if name == "MIN" {
                    "ARRAY_MIN"
                } else {
                    "ARRAY_MAX"
                };
                // Blank scalars and empty columns are NULL candidates and are skipped; nothing left gives 0.
                let mut all: Vec<Frag> = scalar_cands;
                all.extend(cands.iter().map(|c| sql!["CAST(", c, " AS DOUBLE)"]));
                let v = if all.is_empty() {
                    // Only text columns: nothing numeric to pick from, Excel gives 0.
                    Frag::lit("0.0")
                } else {
                    sql![
                        "COALESCE(",
                        pick,
                        "(FILTER(ARRAY[",
                        Frag::join(&all, ", "),
                        "], x -> x IS NOT NULL)), 0.0)"
                    ]
                };
                Ok(Val {
                    v,
                    e: merge(errs),
                    ty: SqlType::Double,
                })
            }
        }
    }

    // -------------------------------------------------------------------------------------------------------
    // Conditional aggregates
    // -------------------------------------------------------------------------------------------------------

    /// A grouped aggregate joined on `on_for(alias)`, once per distinct body and condition; returns its alias.
    fn join_grouped(&self, body: Frag, on_for: impl Fn(&str) -> Frag) -> String {
        let ctx = self.tab.expect("tab context");
        let probe = on_for("@");
        let key = format!(
            "grp|{}|{:?}|{}|{:?}",
            body.sql(),
            body.params(),
            probe.sql(),
            probe.params()
        );
        let existing = ctx.joins.borrow().iter().find_map(|j| match j {
            Join::Grouped { alias, key: k, .. } if *k == key => Some(alias.clone()),
            _ => None,
        });
        existing.unwrap_or_else(|| {
            let alias = ctx.alias();
            let on = on_for(&alias);
            ctx.joins.borrow_mut().push(Join::Grouped {
                alias: alias.clone(),
                key,
                body,
                on,
            });
            alias
        })
    }

    /// A one-row aggregate joined in once per distinct `key`; returns its alias.
    fn join_agg(&self, key: String, body: Frag) -> String {
        let ctx = self.tab.expect("tab context");
        let key = format!("agg|{key}|{:?}", body.params());
        let existing = ctx.joins.borrow().iter().find_map(|j| match j {
            Join::Agg { alias, key: k, .. } if *k == key => Some(alias.clone()),
            _ => None,
        });
        existing.unwrap_or_else(|| {
            let alias = ctx.alias();
            ctx.joins.borrow_mut().push(Join::Agg {
                alias: alias.clone(),
                key,
                body,
            });
            alias
        })
    }

    /// Compiles a criterion into a [`Stage`] of its own (its joins and nested criteria go with it) and returns
    /// it as a column of the layer's relation.
    fn materialise(&self, e: &Expr) -> Result<(Val, Stage), FormulaError> {
        let ctx = self.tab.expect("tab context");
        let n = ctx.counter.get();
        ctx.counter.set(n + 1);
        let child = TabCtx {
            input: ctx.input,
            prev: ctx.prev.clone(),
            joins: RefCell::new(Vec::new()),
            correlated_rows: ctx.correlated_rows,
            correlated_pairs: ctx.correlated_pairs,
            prefix: format!("x{n}"),
            stages: RefCell::new(Vec::new()),
            counter: ctx.counter.clone(),
        };
        let raw = Compiler {
            schema: self.schema,
            now: self.now,
            tab: Some(&child),
        }
        .expr(e)?;
        let (vn, en) = (format!("__crit{n}v"), format!("__crit{n}e"));
        let mut cols = sql![&raw.v, " AS ", Frag::ident(&vn)];
        if let Some(err) = &raw.e {
            cols.push(sql![", ", err, " AS ", Frag::ident(&en)]);
        }
        let stage = Stage {
            cols,
            joins: child.render(),
            stages: child.stages.take(),
        };
        let val = Val {
            v: qa("t", &vn),
            e: raw.e.as_ref().map(|_| qa("t", &en)),
            ty: raw.ty,
        };
        Ok((val, stage))
    }

    fn conditional(&self, name: &'static str, args: &[Expr]) -> Result<Val, FormulaError> {
        let ctx = self.tab.expect("tab context");
        let wrong = |min: usize, max: Option<usize>| FormulaError::WrongArgs {
            func: name.to_string(),
            min,
            max,
            got: args.len(),
        };
        // (criteria range, criterion) pairs and the range being aggregated.
        let (target, pairs): (Option<&Expr>, Vec<(&Expr, &Expr)>) = match name {
            "SUMIF" | "AVERAGEIF" => {
                if !(2..=3).contains(&args.len()) {
                    return Err(wrong(2, Some(3)));
                }
                (
                    Some(args.get(2).unwrap_or(&args[0])),
                    vec![(&args[0], &args[1])],
                )
            }
            "COUNTIF" => {
                if args.len() != 2 {
                    return Err(wrong(2, Some(2)));
                }
                (None, vec![(&args[0], &args[1])])
            }
            "COUNTIFS" => {
                if args.len() < 2 || !args.len().is_multiple_of(2) {
                    return Err(wrong(2, None));
                }
                (None, args.chunks(2).map(|c| (&c[0], &c[1])).collect())
            }
            _ => {
                if args.len() < 3 || args.len().is_multiple_of(2) {
                    return Err(wrong(3, None));
                }
                (
                    Some(&args[0]),
                    args[1..].chunks(2).map(|c| (&c[0], &c[1])).collect(),
                )
            }
        };
        let target_range = target.map(|t| self.range(t, name)).transpose()?;
        let mut ranges = Vec::new();
        for (r, _) in &pairs {
            ranges.push(self.range(r, name)?);
        }
        let first = ranges.first().expect("at least one criterion");
        let same = |x: &Range| x.own == first.own && x.tab == first.tab;
        if !ranges.iter().all(same) || target_range.as_ref().is_some_and(|t| !same(t)) {
            return Err(FormulaError::Type {
                message: "All ranges of one function must come from the same tab",
            });
        }
        let own = first.own;
        // The relation the aggregate reads: the source, unless a calculated column is involved.
        let calc_involved = ranges
            .iter()
            .chain(target_range.iter())
            .any(|r| r.col.alias.is_some());
        let rel = if !own {
            self.other_source(&first.tab)
        } else if calc_involved {
            ctx.prev.clone()
        } else {
            ctx.source()
        };

        let mut errs: Vec<Option<Frag>> = Vec::new();
        let mut preds: Vec<Frag> = Vec::new();
        let mut const_preds: Vec<Frag> = Vec::new();
        // The row-dependent criteria: (value, the column it is matched against).
        let mut row_crits: Vec<(Val, Column)> = Vec::new();
        let mut static_special = false;
        // The criteria this call materialised, in order: the distinct criteria are read over them.
        let mut local_stages: Vec<Stage> = Vec::new();
        for ((_, crit), r) in pairs.iter().zip(&ranges) {
            let cell = qa("s", r.col.sql_name());
            let pred = match crit {
                Expr::Text(s) => {
                    criteria::literal_predicate(&cell, r.col.ty, &criteria::parse_text(s))
                }
                Expr::Number(n) => {
                    criteria::literal_predicate(&cell, r.col.ty, &criteria::from_number(*n))
                }
                Expr::Bool(b) => {
                    criteria::literal_predicate(&cell, r.col.ty, &criteria::from_bool(*b))
                }
                Expr::Blank => {
                    criteria::literal_predicate(&cell, r.col.ty, &criteria::from_number(0.0))
                }
                other => {
                    let mut reads_row = false;
                    let mut reads_tab = false;
                    other.walk(&mut |x| {
                        reads_row |= matches!(x, Expr::RowCol(_));
                        reads_tab |= matches!(x, Expr::TableCol { .. });
                    });
                    // A bare `[@col]` is already a column. Anything else that reads the row or another range
                    // (an aggregate is a window or a join) is materialised first and compared as a column.
                    let materialise = !matches!(other, Expr::RowCol(_)) && (reads_row || reads_tab);
                    let reads_row = reads_row || materialise;
                    let cv = if materialise {
                        let stage = self.materialise(other)?;
                        local_stages.push(stage.1.clone());
                        ctx.stages.borrow_mut().push(stage.1);
                        stage.0
                    } else {
                        self.expr(other)?
                    };
                    errs.push(cv.e.clone());
                    let pred = criteria::runtime_predicate(&cell, r.col.ty, &cv);
                    if reads_row {
                        static_special |= has_literal_operator(other);
                        row_crits.push((cv, r.col.clone()));
                        preds.push(pred);
                        continue;
                    }
                    pred
                }
            };
            const_preds.push(pred.clone());
            preds.push(pred);
        }
        let row_dependent = !row_crits.is_empty();
        let where_ = Frag::join(&preds, " AND ");

        let target_col = target_range.as_ref().map(|t| &t.col);
        let nx = target_col.and_then(|c| criteria::number_of(&qa("s", c.sql_name()), c.ty));
        let err_col = target_col.and_then(|c| c.error_column.clone());
        let (agg, ty): (Frag, SqlType) = match name {
            "COUNTIF" | "COUNTIFS" => (Frag::lit("COUNT(*)"), SqlType::Bigint),
            "SUMIF" | "SUMIFS" => (
                match &nx {
                    Some(x) => sql!["COALESCE(SUM(", x, "), 0.0)"],
                    None => Frag::lit("0.0"),
                },
                SqlType::Double,
            ),
            "AVERAGEIF" | "AVERAGEIFS" => (
                match &nx {
                    Some(x) => sql!["AVG(", x, ")"],
                    None => Frag::lit("CAST(NULL AS DOUBLE)"),
                },
                SqlType::Double,
            ),
            _ => {
                let f = if name == "MINIFS" { "MIN" } else { "MAX" };
                (
                    match &nx {
                        Some(x) => sql!["COALESCE(", f, "(", x, "), 0.0)"],
                        None => Frag::lit("0.0"),
                    },
                    SqlType::Double,
                )
            }
        };
        let averaging = matches!(name, "AVERAGEIF" | "AVERAGEIFS");
        let count_of_numbers = match &nx {
            Some(x) => sql!["COUNT(", x, ")"],
            None => Frag::lit("CAST(0 AS BIGINT)"),
        };
        // An error in a matching row of the aggregated column is the aggregate's error: the first one by row
        // order, like the whole-column aggregates.
        let err_agg = err_col
            .as_ref()
            .filter(|_| {
                target_range.as_ref().is_some_and(|t| t.own)
                    && name != "COUNTIF"
                    && name != "COUNTIFS"
            })
            .map(|c| first_error(ctx, &qa("s", c)));
        let from_where = |select: Frag, rel: &Frag, wh: &Frag| -> Frag {
            sql![
                "SELECT ",
                select,
                " FROM (",
                rel.clone(),
                ") s WHERE ",
                wh.clone()
            ]
        };
        let zero = if matches!(name, "COUNTIF" | "COUNTIFS") {
            Frag::lit("CAST(0 AS BIGINT)")
        } else {
            Frag::lit("0.0")
        };

        let (v, avg_zero, own_err): (Frag, Option<Frag>, Option<Frag>);
        if row_dependent {
            // Plain equality criteria (the usual `[@Key]`): one `GROUP BY` of the source joined on the
            // criterion's value. Operators and wildcards read from a cell cannot be keyed: they are evaluated
            // once per *distinct* such value (an uncorrelated cross join, empty when no row has one) over at
            // most `correlated_rows` source rows and `correlated_pairs` (criterion, source row) pairs. Criteria that cannot be keyed at all take that form for
            // every row.
            let eligible = !static_special
                && row_crits
                    .iter()
                    .all(|(cv, _)| criteria::crit_key(cv).is_some());
            let special: Option<Frag> = {
                let parts: Vec<Frag> = row_crits
                    .iter()
                    .filter(|(cv, _)| cv.ty == SqlType::Varchar)
                    .map(|(cv, _)| criteria::is_special_text(&cv.v))
                    .collect();
                (!parts.is_empty()).then(|| sql!["(", Frag::join(&parts, " OR "), ")"])
            };
            let cap = Frag::trusted(ctx.correlated_rows.to_string());
            // A DOUBLE: the product of two counts must not overflow BIGINT, and a test may pass `u64::MAX`.
            let pair_cap = Frag::trusted(format!("{}E0", ctx.correlated_pairs));
            let need_slow = !eligible || special.is_some();
            let kcols: Vec<String> = (0..row_crits.len()).map(|i| format!("__k{i}")).collect();
            // The distinct criteria the cross join compares (when the criteria read no other join).
            let distinct = {
                let distinct_select = Frag::join(
                    &row_crits
                        .iter()
                        .zip(&kcols)
                        .map(|((cv, _), k)| sql![&cv.v, " AS ", Frag::ident(k)])
                        .collect::<Vec<_>>(),
                    ", ",
                );
                let only_special = match (&special, eligible) {
                    (Some(sp), true) => sql![" WHERE ", sp],
                    _ => Frag::new(),
                };
                sql![
                    "SELECT DISTINCT ",
                    distinct_select,
                    " FROM ",
                    wrap(sql!["(", ctx.prev.clone(), ")"], &local_stages),
                    " t",
                    only_special
                ]
            };
            // The work is (distinct criteria) x (source rows).
            let crits_body = sql!["SELECT COUNT(*) AS \"a\" FROM (", distinct.clone(), ") d"];
            let counts = need_slow.then(|| {
                let rows = self.join_agg(
                    format!("rows|{}", rel.sql()),
                    sql!["SELECT COUNT(*) AS \"a\" FROM (", rel.clone(), ") s"],
                );
                let crits = self.join_agg(
                    format!("crits|{}|{:?}", crits_body.sql(), crits_body.params()),
                    crits_body,
                );
                (rows, crits)
            });
            let too_many = counts
                .as_ref()
                .map(|(r, c)| {
                    sql![
                        "(",
                        qa(r, "a"),
                        " > ",
                        &cap,
                        " OR CAST(",
                        qa(r, "a"),
                        " AS DOUBLE) * ",
                        qa(c, "a"),
                        " > ",
                        &pair_cap,
                        ")"
                    ]
                })
                .unwrap_or_default();
            // (value, "no row matched" test, error) of the slow form.
            let slow: Option<(Frag, Option<Frag>, Option<Frag>)> = if !need_slow {
                None
            } else {
                // The criteria again, over the distinct values `c."__k<i>"`, in the order of the pairs.
                let mut slow_preds = const_preds.clone();
                for ((cv, col), k) in row_crits.iter().zip(&kcols) {
                    let val = Val {
                        v: qa("c", k),
                        e: None,
                        ty: cv.ty,
                    };
                    slow_preds.push(criteria::runtime_predicate(
                        &qa("s", col.sql_name()),
                        col.ty,
                        &val,
                    ));
                }
                let wh = if slow_preds.is_empty() {
                    Frag::lit("TRUE")
                } else {
                    Frag::join(&slow_preds, " AND ")
                };
                let mut select =
                    Frag::join(&kcols.iter().map(|k| qa("c", k)).collect::<Vec<_>>(), ", ");
                select.push(sql![", ", agg.clone(), " AS \"a\""]);
                if averaging {
                    select.push(sql![", ", count_of_numbers.clone(), " AS \"n\""]);
                }
                if let Some(e) = &err_agg {
                    select.push(sql![", ", e.clone(), " AS \"e\""]);
                }
                let group = Frag::join(&kcols.iter().map(|k| qa("c", k)).collect::<Vec<_>>(), ", ");
                let body = sql![
                    "SELECT ",
                    select,
                    " FROM (",
                    distinct.clone(),
                    ") c CROSS JOIN (SELECT * FROM (",
                    rel.clone(),
                    ") s0 WHERE (SELECT COUNT(*) FROM (",
                    rel.clone(),
                    ") s1) <= ",
                    &cap,
                    " AND CAST((SELECT COUNT(*) FROM (",
                    rel.clone(),
                    ") s2) AS DOUBLE) * (SELECT COUNT(*) FROM (",
                    distinct,
                    ") d) <= ",
                    &pair_cap,
                    ") s WHERE ",
                    wh,
                    " GROUP BY ",
                    group
                ];
                let on_for = |alias: &str| {
                    Frag::join(
                        &row_crits
                            .iter()
                            .zip(&kcols)
                            .map(|((cv, _), k)| sql![qa(alias, k), " IS NOT DISTINCT FROM ", &cv.v])
                            .collect::<Vec<_>>(),
                        " AND ",
                    )
                };
                let alias = self.join_grouped(body, on_for);
                Some((
                    sql!["COALESCE(", qa(&alias, "a"), ", ", zero.clone(), ")"],
                    averaging.then(|| sql!["COALESCE(", qa(&alias, "n"), ", 0) = 0"]),
                    err_agg.as_ref().map(|_| qa(&alias, "e")),
                ))
            };
            let fast: Option<(Frag, Option<Frag>, Option<Frag>)> = if eligible {
                let mut keys = Vec::new();
                for (i, (_, col)) in row_crits.iter().enumerate() {
                    let (st, sn) = criteria::cell_key(&qa("s", col.sql_name()), col.ty);
                    keys.push(sql![st, " AS ", Frag::ident(&format!("__kt{i}"))]);
                    keys.push(sql![sn, " AS ", Frag::ident(&format!("__kn{i}"))]);
                }
                let mut select = Frag::join(&keys, ", ");
                select.push(sql![", ", agg, " AS \"a\""]);
                if averaging {
                    select.push(sql![", ", count_of_numbers, " AS \"n\""]);
                }
                if let Some(e) = &err_agg {
                    select.push(sql![", ", e.clone(), " AS \"e\""]);
                }
                let cols = Frag::join(
                    &(1..=keys.len())
                        .map(|k| Frag::trusted(k.to_string()))
                        .collect::<Vec<_>>(),
                    ", ",
                );
                let wh = if const_preds.is_empty() {
                    Frag::lit("TRUE")
                } else {
                    Frag::join(&const_preds, " AND ")
                };
                let body = sql![from_where(select, &rel, &wh), " GROUP BY ", cols];
                let on_for = |alias: &str| {
                    let mut ons = Vec::new();
                    for (i, (cv, _)) in row_crits.iter().enumerate() {
                        let (ct, cn) = criteria::crit_key(cv).expect("eligible");
                        ons.push(sql![qa(alias, &format!("__kt{i}")), " = ", ct]);
                        ons.push(sql![qa(alias, &format!("__kn{i}")), " = ", cn]);
                    }
                    Frag::join(&ons, " AND ")
                };
                let alias = self.join_grouped(body, on_for);
                Some((
                    sql!["COALESCE(", qa(&alias, "a"), ", ", zero.clone(), ")"],
                    averaging.then(|| sql!["COALESCE(", qa(&alias, "n"), ", 0) = 0"]),
                    err_agg.as_ref().map(|_| qa(&alias, "e")),
                ))
            } else {
                None
            };
            let pick = |sp: &Frag, slow: Frag, fast: Frag| {
                sql!["CASE WHEN ", sp, " THEN ", slow, " ELSE ", fast, " END"]
            };
            match (slow, fast) {
                (Some((sv, sz, se)), Some((fv, fz, fe))) => {
                    let sp = special.as_ref().expect("both forms need a test");
                    v = pick(sp, sv, fv);
                    avg_zero = sz.zip(fz).map(|(a, b)| pick(sp, a, b));
                    own_err = se.zip(fe).map(|(a, b)| pick(sp, a, b));
                    errs.push(Some(own_error(
                        sql![sp, " AND ", &too_many],
                        E_TOO_MANY_ROWS,
                    )));
                }
                (Some((sv, sz, se)), None) => {
                    v = sv;
                    avg_zero = sz;
                    own_err = se;
                    errs.push(Some(own_error(too_many, E_TOO_MANY_ROWS)));
                }
                (None, Some((fv, fz, fe))) => {
                    v = fv;
                    avg_zero = fz;
                    own_err = fe;
                }
                (None, None) => {
                    unreachable!("a row-dependent criterion takes one form or the other")
                }
            }
        } else {
            // The same for every row: one aggregate, joined in.
            let alias = ctx.alias();
            let mut select = sql![agg, " AS \"a\""];
            if averaging {
                select.push(sql![", ", count_of_numbers, " AS \"n\""]);
            }
            if let Some(e) = &err_agg {
                select.push(sql![", ", e.clone(), " AS \"e\""]);
            }
            let body = from_where(select, &rel, &where_);
            let key = format!("cond|{}|{:?}", body.sql(), body.params());
            let existing = ctx.joins.borrow().iter().find_map(|j| match j {
                Join::Agg { alias, key: k, .. } if *k == key => Some(alias.clone()),
                _ => None,
            });
            let alias = match existing {
                Some(a) => a,
                None => {
                    ctx.joins.borrow_mut().push(Join::Agg {
                        alias: alias.clone(),
                        key,
                        body,
                    });
                    alias
                }
            };
            v = if averaging {
                sql!["COALESCE(", qa(&alias, "a"), ", 0.0)"]
            } else {
                qa(&alias, "a")
            };
            avg_zero = averaging.then(|| sql![qa(&alias, "n"), " = 0"]);
            own_err = err_agg.map(|_| qa(&alias, "e"));
        }
        errs.push(own_err);
        if let Some(z) = avg_zero {
            errs.push(Some(own_error(z, E_DIV_ZERO)));
        }
        Ok(Val {
            v,
            e: merge(errs),
            ty,
        })
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Compiling a tab
// ---------------------------------------------------------------------------------------------------------------

fn name_key(s: &str) -> String {
    s.trim().to_lowercase()
}

fn error_frag(e: &FormulaError) -> Frag {
    Frag::param(e.encoded())
}

fn calc_column(def: &CalcColumnDef, ty: SqlType) -> Column {
    Column {
        name: def.name.clone(),
        ty,
        error_column: Some(format!("{}__e", def.id)),
        alias: Some(format!("{}__v", def.id)),
    }
}

enum Outcome {
    Compiled {
        v: Frag,
        e: Frag,
        ty: SqlType,
        deps: Vec<String>,
    },
    Broken(FormulaError),
}

pub fn compile_tab(input: &TabInput, dialect: Dialect) -> CompiledTab {
    compile_tab_with_limits(input, dialect, TabLimits::default())
}

fn layer_name(k: usize) -> String {
    format!("__layer{k}")
}

pub fn compile_tab_with_limits(
    input: &TabInput,
    _dialect: Dialect,
    limits: TabLimits,
) -> CompiledTab {
    let defs = input.calculated;
    let n = defs.len();

    // Names: calculated columns may not repeat or shadow a source column.
    let mut by_name: HashMap<String, usize> = HashMap::new();
    let mut preset: Vec<Option<FormulaError>> = vec![None; n];
    for (i, d) in defs.iter().enumerate() {
        let key = name_key(&d.name);
        if input.schema.find(&d.name).is_some() || by_name.contains_key(&key) {
            preset[i] = Some(FormulaError::Type {
                message: "A calculated column cannot share its name with another column",
            });
        } else {
            by_name.insert(key, i);
        }
    }

    // Parse against names only: types are not known until the layers below are compiled.
    let mut parse_schema = input.schema.clone();
    for (i, d) in defs.iter().enumerate() {
        if preset[i].is_none() {
            parse_schema
                .columns
                .push(Column::new(d.name.clone(), SqlType::Varchar));
        }
    }
    let mut tables: Vec<(&str, &ColumnSchema)> = vec![(input.tab_name, &parse_schema)];
    tables.extend(input.lookups.iter().map(|l| (l.name, l.schema)));
    let ctx = ParseContext {
        schema: &parse_schema,
        tables: &tables,
    };
    let asts: Vec<Option<Result<Ast, FormulaError>>> = defs
        .iter()
        .enumerate()
        .map(|(i, d)| preset[i].is_none().then(|| parse(&d.formula, &ctx)))
        .collect();

    // Dependencies between calculated columns.
    let own_name = name_key(input.tab_name);
    let deps: Vec<Vec<usize>> = asts
        .iter()
        .map(|a| {
            let mut out = Vec::new();
            if let Some(Ok(ast)) = a {
                ast.root.walk(&mut |x| {
                    let name = match x {
                        Expr::RowCol(c) => Some(c),
                        Expr::TableCol { tab, col } if name_key(tab) == own_name => Some(col),
                        _ => None,
                    };
                    if let Some(i) = name.and_then(|c| by_name.get(&name_key(c))) {
                        out.push(*i);
                    }
                });
            }
            out
        })
        .collect();
    let graph = dag::analyze(&deps);

    // Compile layer by layer.
    let mut broken: Vec<BrokenColumn> = Vec::new();
    let mut compiled: Vec<Option<CompiledTabColumn>> = vec![None; n];
    let mut errors: Vec<Option<FormulaError>> = vec![None; n];
    let mut layer_schema = input.schema.clone();
    // The relation a conditional aggregate reads when it touches a calculated column: the layer below, by name.
    let mut prev = sql![
        "SELECT * FROM (",
        Frag::trusted(input.source_sql.to_string()),
        ")"
    ];
    // One CTE per layer: `WITH l0 AS (...), l1 AS (SELECT ... FROM l0 ...)`. A layer reads the one below by
    // name, so SQL size is linear in the number of layers (inlining the layer below made it ~4x per layer).
    let mut ctes: Vec<Frag> = Vec::new();
    let mut last_layer: Option<String> = None;
    let mut used_bytes = 0usize;
    let top = graph
        .layer
        .iter()
        .copied()
        .max()
        .unwrap_or(0)
        .min(MAX_LAYERS - 1);

    // One numbering for the whole tab: a layer reads the one below through `t.*`, which carries that layer's
    // materialised criteria, so a name reused in a later layer would be a duplicate (ambiguous) column.
    let crit_counter = Rc::new(Cell::new(0));
    for layer in 0..=top {
        if n == 0 {
            break;
        }
        let members: Vec<usize> = (0..n)
            .filter(|&i| graph.layer[i].min(MAX_LAYERS - 1) == layer)
            .collect();
        if members.is_empty() {
            continue;
        }
        let relation = match &last_layer {
            None => sql!["(", Frag::trusted(input.source_sql.to_string()), ")"],
            Some(name) => Frag::ident(name),
        };
        let tab_ctx = TabCtx {
            input,
            prev: prev.clone(),
            joins: RefCell::new(Vec::new()),
            correlated_rows: limits.correlated_rows,
            correlated_pairs: limits.correlated_pairs,
            prefix: String::new(),
            stages: RefCell::new(Vec::new()),
            counter: crit_counter.clone(),
        };
        let mut selects: Vec<Frag> = Vec::new();
        let mut added: Vec<Column> = Vec::new();
        for &i in &members {
            let d = &defs[i];
            let joins_before = tab_ctx.joins.borrow().len();
            let stages_before = tab_ctx.stages.borrow().len();
            let render_before = tab_ctx.footprint();
            let mut outcome = if let Some(e) = &preset[i] {
                Outcome::Broken(e.clone())
            } else if let Some(c) = graph.cycle[i] {
                let names: Vec<&str> = graph.cycles[c]
                    .iter()
                    .map(|&m| defs[m].name.as_str())
                    .collect();
                let mut through = names.join(" → ");
                through.push_str(" → ");
                through.push_str(names[0]);
                Outcome::Broken(FormulaError::Circular { through })
            } else if graph.layer[i] >= MAX_LAYERS {
                Outcome::Broken(FormulaError::TooLarge(Limit::Depth))
            } else {
                match asts[i].as_ref().expect("parsed") {
                    Err(e) => Outcome::Broken(e.clone()),
                    Ok(ast) => match compile_frag(ast, &layer_schema, &input.now, Some(&tab_ctx)) {
                        Ok(r) => Outcome::Compiled {
                            v: r.v,
                            e: r.e,
                            ty: r.ty,
                            deps: r.deps,
                        },
                        Err(e) => Outcome::Broken(e),
                    },
                }
            };
            // The whole tab has a byte budget: a column that does not fit is broken, the tab still runs.
            if let Outcome::Compiled { v, e, .. } = &outcome {
                let joined = tab_ctx.footprint().saturating_sub(render_before);
                let cost = v.len() + e.len() + joined + 64;
                if used_bytes + cost > limits.tab_bytes {
                    tab_ctx.joins.borrow_mut().truncate(joins_before);
                    tab_ctx.stages.borrow_mut().truncate(stages_before);
                    outcome = Outcome::Broken(FormulaError::TooLarge(Limit::SqlBytes));
                } else {
                    used_bytes += cost;
                }
            }
            let (v, e, ty) = match outcome {
                Outcome::Compiled { v, e, ty, deps } => {
                    compiled[i] = Some(CompiledTabColumn {
                        id: d.id.clone(),
                        ty,
                        v_alias: format!("{}__v", d.id),
                        e_alias: format!("{}__e", d.id),
                        deps,
                    });
                    (v, e, ty)
                }
                Outcome::Broken(err) => {
                    let e = error_frag(&err);
                    errors[i] = Some(err);
                    (Frag::lit("CAST(NULL AS VARCHAR)"), e, SqlType::Varchar)
                }
            };
            selects.push(sql![
                v,
                " AS ",
                Frag::ident(&format!("{}__v", d.id)),
                ", ",
                e,
                " AS ",
                Frag::ident(&format!("{}__e", d.id))
            ]);
            added.push(calc_column(d, ty));
        }
        let select = sql![
            "SELECT t.*, ",
            Frag::join(&selects, ", "),
            " FROM ",
            wrap(relation, &tab_ctx.stages.borrow()),
            " t",
            tab_ctx.render()
        ];
        let name = layer_name(layer);
        ctes.push(sql![Frag::ident(&name), " AS (", select, ")"]);
        prev = sql!["SELECT * FROM ", Frag::ident(&name)];
        last_layer = Some(name);
        layer_schema.columns.extend(added);
    }

    let final_sql = match &last_layer {
        None => sql![
            "SELECT t.* FROM (",
            Frag::trusted(input.source_sql.to_string()),
            ") t"
        ],
        Some(name) => sql![
            "WITH ",
            Frag::join(&ctes, ", "),
            " SELECT * FROM ",
            Frag::ident(name)
        ],
    };

    let mut columns = Vec::new();
    for i in 0..n {
        if let Some(c) = compiled[i].take() {
            columns.push(c);
        }
        if let Some(e) = errors[i].take() {
            broken.push(BrokenColumn {
                id: defs[i].id.clone(),
                error: e,
            });
        }
    }
    CompiledTab {
        sql: final_sql.sql().to_string(),
        params: final_sql.params().to_vec(),
        columns,
        broken,
    }
}
