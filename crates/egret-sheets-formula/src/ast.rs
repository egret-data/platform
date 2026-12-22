//! The formula AST handed to the compiler.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Power,
    Concat,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnOp {
    Minus,
    Percent,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    Number(f64),
    Text(String),
    Bool(bool),
    /// An omitted argument, as in `IF(a,,b)`.
    Blank,
    /// `[@col]` / `[col]`: a column of the current row (canonical name).
    RowCol(String),
    /// `Tab[col]`: a whole column of a data tab (canonical names).
    TableCol {
        tab: String,
        col: String,
    },
    Unary {
        op: UnOp,
        expr: Box<Expr>,
    },
    Binary {
        op: BinOp,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    /// `func` is the canonical registry name (upper case).
    Call {
        func: &'static str,
        args: Vec<Expr>,
    },
}

/// A column reference found in the formula, for editors and dependency graphs. Spans are character offsets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefInfo {
    pub tab: Option<String>,
    pub column: String,
    pub whole_column: bool,
    pub start: usize,
    pub end: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Ast {
    pub root: Expr,
    pub refs: Vec<RefInfo>,
    pub nodes: usize,
}

impl Expr {
    /// Visits every node, parents first.
    pub fn walk(&self, f: &mut impl FnMut(&Expr)) {
        f(self);
        match self {
            Expr::Unary { expr, .. } => expr.walk(f),
            Expr::Binary { left, right, .. } => {
                left.walk(f);
                right.walk(f);
            }
            Expr::Call { args, .. } => args.iter().for_each(|a| a.walk(f)),
            _ => {}
        }
    }
}
