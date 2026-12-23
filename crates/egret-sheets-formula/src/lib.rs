//! Excel-style formulas for Egret Sheets: parser, function registry and the data-tab (Trino SQL) row compiler.
//!
//! Security model: SQL is built only from the AST. User strings are bound parameters ([`params::SqlParam`]);
//! identifiers go through [`trino::q_ident`]. See `params.rs`.

pub mod ast;
mod compile_fn;
pub mod compile_row;
pub mod compile_tab;
pub mod criteria;
pub mod dag;
pub mod errors;
pub mod lookup;
pub mod params;
pub mod parse;
pub mod registry;
pub mod trino;

pub use ast::{Ast, Expr};
pub use compile_row::compile_row;
pub use compile_tab::{
    compile_tab, compile_tab_with_limits, BrokenColumn, CalcColumnDef, CompiledTab,
    CompiledTabColumn, Dialect, LookupTabInput, TabInput, TabLimits, MAX_CORRELATED_PAIRS,
    MAX_CORRELATED_SOURCE_ROWS, MAX_TAB_SQL_BYTES,
};
pub use errors::{ErrorCode, FormulaError, Reason};
pub use params::{Frag, SqlParam};
pub use parse::{parse, ParseContext};

/// Maximum formula length in characters (spec §4.1).
pub const MAX_FORMULA_CHARS: usize = 8_192;
/// Maximum nesting depth.
pub const MAX_DEPTH: usize = 64;
/// Maximum AST nodes.
pub const MAX_NODES: usize = 2_000;
/// Maximum compiled SQL per column (v + e), bytes.
pub const MAX_SQL_BYTES: usize = 256 * 1024;

/// SQL column types the compiler reasons about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SqlType {
    Bigint,
    Double,
    Decimal { p: u8, s: u8 },
    Varchar,
    Date,
    Timestamp,
    Boolean,
}

impl SqlType {
    pub fn is_numeric(self) -> bool {
        matches!(
            self,
            SqlType::Bigint | SqlType::Double | SqlType::Decimal { .. }
        )
    }

    pub fn sql_name(self) -> String {
        match self {
            SqlType::Bigint => "BIGINT".to_string(),
            SqlType::Double => "DOUBLE".to_string(),
            SqlType::Decimal { p, s } => format!("DECIMAL({p},{s})"),
            SqlType::Varchar => "VARCHAR".to_string(),
            SqlType::Date => "DATE".to_string(),
            SqlType::Timestamp => "TIMESTAMP".to_string(),
            SqlType::Boolean => "BOOLEAN".to_string(),
        }
    }
}

/// A column visible to a row formula.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Column {
    pub name: String,
    pub ty: SqlType,
    /// For a calculated column: the (quoted-by-us) alias of its `e` column in the layer below. `None` = cannot error.
    pub error_column: Option<String>,
    /// For a calculated column: the SQL alias of its value in the layer below, when it differs from `name`.
    pub alias: Option<String>,
}

impl Column {
    pub fn new(name: impl Into<String>, ty: SqlType) -> Self {
        Column {
            name: name.into(),
            ty,
            error_column: None,
            alias: None,
        }
    }

    /// The identifier this column has in SQL.
    pub fn sql_name(&self) -> &str {
        self.alias.as_deref().unwrap_or(&self.name)
    }
}

/// The order column every lookup source exposes: it decides which duplicate key wins (the first by `__ord`).
pub const ORD_COLUMN: &str = "__ord";

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ColumnSchema {
    pub columns: Vec<Column>,
}

impl ColumnSchema {
    pub fn new(columns: Vec<Column>) -> Self {
        ColumnSchema { columns }
    }

    /// Case-insensitive lookup (surrounding spaces ignored).
    pub fn find(&self, name: &str) -> Option<&Column> {
        let key = name.trim().to_lowercase();
        self.columns.iter().find(|c| c.name.to_lowercase() == key)
    }
}

/// The session read time in the workspace time zone, `YYYY-MM-DD HH:MM:SS[.fff]`. Bound as a parameter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NowContext {
    pub local_now: String,
}

/// One compiled calculated column. `params` binds the placeholders of `v_sql` followed by those of `e_sql`.
#[derive(Debug, Clone, PartialEq)]
pub struct CompiledColumn {
    /// Typed value expression (meaningful only when `e_sql` is NULL).
    pub v_sql: String,
    /// `varchar`; NULL = no error, otherwise `CODE|reason|arg`.
    pub e_sql: String,
    pub params: Vec<SqlParam>,
    pub ty: SqlType,
    /// Columns read through `[@col]`, canonical names, first-use order.
    pub deps: Vec<String>,
}
