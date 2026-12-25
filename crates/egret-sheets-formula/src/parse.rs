//! Formula text → [`Ast`], on IronCalc's English parser.
//!
//! Structured references (`[@c]`, `[c]`, `T[c]`) are not IronCalc syntax we rely on. A first pass swaps each one
//! for an absolute cell reference (`$B$2` for a row value, `$B$2:$B$1048576` for a whole column) and remembers
//! what it stood for; IronCalc then parses an ordinary Excel formula and [`convert`] maps the references back.
//! A position map keeps every error span in the coordinates of the text the user typed.

use std::collections::HashMap;

use ironcalc_base::expressions::parser::{new_parser_english, Node};
use ironcalc_base::expressions::token::{OpCompare, OpProduct, OpSum, OpUnary};
use ironcalc_base::expressions::types::CellReferenceRC;

use crate::ast::{Ast, BinOp, Expr, RefInfo, UnOp};
use crate::errors::{FormulaError, Limit};
use crate::registry;
use crate::{ColumnSchema, MAX_DEPTH, MAX_FORMULA_CHARS, MAX_NODES};

const SHEET: &str = "Sheet1";
const ROW_OF_THIS_ROW: i32 = 2;
const LAST_ROW: i32 = 1_048_576;
const MAX_REF_COLUMNS: usize = 16_000;

/// What the formula may refer to: the tab's own columns and the other data tabs (for `Tab[col]`).
pub struct ParseContext<'a> {
    pub schema: &'a ColumnSchema,
    pub tables: &'a [(&'a str, &'a ColumnSchema)],
}

#[derive(Clone)]
struct Target {
    tab: Option<String>,
    col: String,
}

struct Prepared {
    text: String,
    /// `map[i]` = char offset in the original formula of rewritten char `i`; one extra entry for the end.
    map: Vec<usize>,
    targets: Vec<Target>,
    refs: Vec<RefInfo>,
}

pub fn parse(formula: &str, ctx: &ParseContext) -> Result<Ast, FormulaError> {
    let chars: Vec<char> = formula.chars().collect();
    if chars.len() > MAX_FORMULA_CHARS {
        return Err(FormulaError::TooLarge(Limit::Chars));
    }
    let prepared = prepare(&chars, ctx)?;
    if prepared.text.trim().is_empty() {
        return Err(FormulaError::Parse {
            start: 0,
            end: chars.len().max(1),
        });
    }
    let mut parser = new_parser_english(vec![SHEET.to_string()], vec![], HashMap::new());
    let context = CellReferenceRC {
        sheet: SHEET.to_string(),
        column: 1,
        row: ROW_OF_THIS_ROW,
    };
    let node = parser.parse(&prepared.text, &context);
    let mut conv = Converter {
        prepared: &prepared,
        formula: &chars,
        nodes: 0,
    };
    let root = conv.convert(&node, 1)?;
    Ok(Ast {
        root,
        refs: prepared.refs.clone(),
        nodes: conv.nodes,
    })
}

fn column_letters(mut n: usize) -> String {
    let mut out = String::new();
    while n > 0 {
        let rem = (n - 1) % 26;
        out.insert(0, (b'A' + rem as u8) as char);
        n = (n - 1) / 26;
    }
    out
}

fn unescape(raw: &str) -> String {
    let mut out = String::new();
    let mut it = raw.chars();
    while let Some(c) = it.next() {
        if c == '\'' {
            if let Some(n) = it.next() {
                out.push(n);
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Reads `[...]` at `i` (`chars[i] == '['`). Returns (is_this_row, raw name, index after the closing bracket).
fn read_bracket(chars: &[char], i: usize) -> Option<(bool, String, usize)> {
    let mut j = i + 1;
    let this_row = chars.get(j) == Some(&'@');
    if this_row {
        j += 1;
    }
    let nested = chars.get(j) == Some(&'[');
    if nested {
        j += 1;
    }
    let start = j;
    while j < chars.len() {
        match chars[j] {
            '\'' => j += 2,
            ']' => break,
            _ => j += 1,
        }
    }
    if j >= chars.len() {
        return None;
    }
    let raw: String = chars[start..j].iter().collect();
    j += 1;
    if nested {
        if chars.get(j) != Some(&']') {
            return None;
        }
        j += 1;
    }
    Some((this_row, raw, j))
}

fn prepare(chars: &[char], ctx: &ParseContext) -> Result<Prepared, FormulaError> {
    let mut i = 0;
    while i < chars.len() && chars[i].is_whitespace() {
        i += 1;
    }
    if chars.get(i) == Some(&'=') {
        i += 1;
    }
    let mut p = Prepared {
        text: String::new(),
        map: Vec::new(),
        targets: Vec::new(),
        refs: Vec::new(),
    };
    let mut index_of: HashMap<(Option<String>, String, bool), usize> = HashMap::new();
    let mut depth = 0usize;
    let mut sign_run = 0usize;
    let mut in_string = false;

    let emit = |p: &mut Prepared, s: &str, orig: usize| {
        for c in s.chars() {
            p.text.push(c);
            p.map.push(orig);
        }
    };

    while i < chars.len() {
        let c = chars[i];
        if in_string {
            emit(&mut p, &c.to_string(), i);
            if c == '"' {
                if chars.get(i + 1) == Some(&'"') {
                    emit(&mut p, "\"", i + 1);
                    i += 2;
                    continue;
                }
                in_string = false;
            }
            i += 1;
            continue;
        }
        match c {
            '"' => {
                in_string = true;
                emit(&mut p, "\"", i);
                i += 1;
                continue;
            }
            '(' => {
                depth += 1;
                if depth + sign_run > MAX_DEPTH {
                    return Err(FormulaError::TooLarge(Limit::Depth));
                }
            }
            ')' => depth = depth.saturating_sub(1),
            '-' | '+' => {
                sign_run += 1;
                if depth + sign_run > MAX_DEPTH {
                    return Err(FormulaError::TooLarge(Limit::Depth));
                }
                emit(&mut p, &c.to_string(), i);
                i += 1;
                continue;
            }
            _ => {}
        }
        if !c.is_whitespace() {
            sign_run = 0;
        }

        // A table name (plain identifier or 'quoted') directly followed by `[`.
        let mut table: Option<(String, usize)> = None; // (name, index of `[`)
        let mut table_start = i;
        if c == '\'' {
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
                table = Some((name, j + 1));
            }
        } else if c.is_alphabetic() || c == '_' {
            let mut j = i;
            while j < chars.len()
                && (chars[j].is_alphanumeric() || chars[j] == '_' || chars[j] == '.')
            {
                j += 1;
            }
            if chars.get(j) == Some(&'[') {
                table = Some((chars[i..j].iter().collect(), j));
            } else {
                let ident: String = chars[i..j].iter().collect();
                emit(&mut p, &ident, i);
                i = j;
                continue;
            }
        } else if c == '[' {
            table_start = i;
        }

        if table.is_some() || c == '[' {
            let bracket = table.as_ref().map(|t| t.1).unwrap_or(i);
            let Some((this_row, raw, end)) = read_bracket(chars, bracket) else {
                return Err(FormulaError::Parse {
                    start: bracket,
                    end: chars.len(),
                });
            };
            let name = unescape(&raw).trim().to_string();
            let (tab, col, whole) = match &table {
                None => {
                    let col =
                        ctx.schema
                            .find(&name)
                            .ok_or_else(|| FormulaError::UnknownColumn {
                                name: name.clone(),
                                start: table_start,
                                end,
                            })?;
                    (None, col.name.clone(), false)
                }
                Some((tab_name, _)) => {
                    if this_row {
                        return Err(FormulaError::BadReference {
                            start: table_start,
                            end,
                        });
                    }
                    let (canon, schema) = ctx
                        .tables
                        .iter()
                        .find(|(n, _)| n.to_lowercase() == tab_name.to_lowercase())
                        .ok_or_else(|| FormulaError::UnknownTab {
                            name: tab_name.clone(),
                            start: table_start,
                            end,
                        })?;
                    let col = schema
                        .find(&name)
                        .ok_or_else(|| FormulaError::UnknownColumn {
                            name: name.clone(),
                            start: table_start,
                            end,
                        })?;
                    (Some((*canon).to_string()), col.name.clone(), true)
                }
            };
            let key = (tab.clone(), col.clone(), whole);
            let idx = match index_of.get(&key) {
                Some(i) => *i,
                None => {
                    if p.targets.len() >= MAX_REF_COLUMNS {
                        return Err(FormulaError::TooLarge(Limit::Nodes));
                    }
                    p.targets.push(Target {
                        tab: tab.clone(),
                        col: col.clone(),
                    });
                    index_of.insert(key, p.targets.len() - 1);
                    p.targets.len() - 1
                }
            };
            let letters = column_letters(idx + 1);
            let token = if whole {
                format!("${letters}${ROW_OF_THIS_ROW}:${letters}${LAST_ROW}")
            } else {
                format!("${letters}${ROW_OF_THIS_ROW}")
            };
            emit(&mut p, &token, table_start);
            p.refs.push(RefInfo {
                tab,
                column: col,
                whole_column: whole,
                start: table_start,
                end,
            });
            i = end;
            continue;
        }

        emit(&mut p, &c.to_string(), i);
        i += 1;
    }
    p.map.push(chars.len());
    Ok(p)
}

struct Converter<'a> {
    prepared: &'a Prepared,
    formula: &'a [char],
    nodes: usize,
}

impl Converter<'_> {
    fn orig(&self, rewritten_pos: usize) -> usize {
        let m = &self.prepared.map;
        m[rewritten_pos.min(m.len() - 1)]
    }

    fn whole(&self) -> (usize, usize) {
        (0, self.formula.len())
    }

    /// Span of `NAME(` in the formula as typed (case-insensitive), else the whole formula.
    fn function_span(&self, name: &str) -> (usize, usize) {
        let upper: Vec<char> = name.to_uppercase().chars().collect();
        let n = upper.len();
        let hay: Vec<char> = self.formula.iter().flat_map(|c| c.to_uppercase()).collect();
        if hay.len() == self.formula.len() && n > 0 {
            for s in 0..hay.len().saturating_sub(n) + 1 {
                if hay[s..s + n] == upper[..] && hay.get(s + n) == Some(&'(') {
                    return (s, s + n);
                }
            }
        }
        self.whole()
    }

    fn column_target(&self, column: i32) -> Option<&Target> {
        if column < 1 {
            return None;
        }
        self.prepared.targets.get(column as usize - 1)
    }

    fn call(&mut self, name: &str, args: &[Node], depth: usize) -> Result<Expr, FormulaError> {
        let upper = name.to_uppercase();
        let Some(doc) = registry::lookup(&upper) else {
            let (start, end) = self.function_span(&upper);
            return Err(FormulaError::UnknownFunction {
                name: upper,
                start,
                end,
            });
        };
        // D6: the SQL path keeps its 64; a cells-only function never reaches the compiler.
        if !doc.paths.contains(&registry::Path::Data) {
            let (start, end) = self.function_span(&upper);
            return Err(FormulaError::CellOnlyFunction {
                name: doc.name.to_string(),
                start,
                end,
            });
        }
        let min = doc.args.iter().filter(|a| !a.optional).count();
        let max = if doc.args.iter().any(|a| a.repeat) {
            None
        } else {
            Some(doc.args.len())
        };
        // `TODAY()` parses as one empty argument.
        let args: Vec<&Node> =
            if doc.args.is_empty() && args.len() == 1 && matches!(args[0], Node::EmptyArgKind) {
                Vec::new()
            } else {
                args.iter().collect()
            };
        if args.len() < min || max.is_some_and(|m| args.len() > m) {
            return Err(FormulaError::WrongArgs {
                func: doc.name.to_string(),
                min,
                max,
                got: args.len(),
            });
        }
        let args = args
            .into_iter()
            .map(|a| self.convert(a, depth + 1))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Expr::Call {
            func: doc.name,
            args,
        })
    }

    fn binary(
        &mut self,
        op: BinOp,
        l: &Node,
        r: &Node,
        depth: usize,
    ) -> Result<Expr, FormulaError> {
        Ok(Expr::Binary {
            op,
            left: Box::new(self.convert(l, depth + 1)?),
            right: Box::new(self.convert(r, depth + 1)?),
        })
    }

    fn convert(&mut self, node: &Node, depth: usize) -> Result<Expr, FormulaError> {
        self.nodes += 1;
        if self.nodes > MAX_NODES {
            return Err(FormulaError::TooLarge(Limit::Nodes));
        }
        if depth > MAX_DEPTH {
            return Err(FormulaError::TooLarge(Limit::Depth));
        }
        match node {
            Node::NumberKind(n) => Ok(Expr::Number(*n)),
            Node::BooleanKind(b) => Ok(Expr::Bool(*b)),
            Node::StringKind(s) => Ok(Expr::Text(s.replace("\"\"", "\""))),
            Node::EmptyArgKind => Ok(Expr::Blank),
            Node::ImplicitIntersection { child, .. } => self.convert(child, depth),
            Node::ReferenceKind {
                sheet_name: None,
                absolute_row: true,
                absolute_column: true,
                row,
                column,
                ..
            } if *row == ROW_OF_THIS_ROW => match self.column_target(*column) {
                Some(t) if t.tab.is_none() => Ok(Expr::RowCol(t.col.clone())),
                _ => {
                    let (start, end) = self.whole();
                    Err(FormulaError::BadReference { start, end })
                }
            },
            Node::RangeKind {
                sheet_name: None,
                row1,
                row2,
                column1,
                column2,
                ..
            } if *row1 == ROW_OF_THIS_ROW && *row2 == LAST_ROW && column1 == column2 => {
                match self.column_target(*column1) {
                    Some(Target {
                        tab: Some(tab),
                        col,
                    }) => Ok(Expr::TableCol {
                        tab: tab.clone(),
                        col: col.clone(),
                    }),
                    _ => {
                        let (start, end) = self.whole();
                        Err(FormulaError::BadReference { start, end })
                    }
                }
            }
            Node::ReferenceKind { .. }
            | Node::RangeKind { .. }
            | Node::WrongReferenceKind { .. }
            | Node::WrongRangeKind { .. }
            | Node::OpRangeKind { .. } => {
                let (start, end) = self.whole();
                Err(FormulaError::BadReference { start, end })
            }
            Node::CompareKind { kind, left, right } => {
                let op = match kind {
                    OpCompare::Equal => BinOp::Eq,
                    OpCompare::NonEqual => BinOp::Ne,
                    OpCompare::LessThan => BinOp::Lt,
                    OpCompare::LessOrEqualThan => BinOp::Le,
                    OpCompare::GreaterThan => BinOp::Gt,
                    OpCompare::GreaterOrEqualThan => BinOp::Ge,
                };
                self.binary(op, left, right, depth)
            }
            Node::OpSumKind { kind, left, right } => {
                let op = match kind {
                    OpSum::Add => BinOp::Add,
                    OpSum::Minus => BinOp::Sub,
                };
                self.binary(op, left, right, depth)
            }
            Node::OpProductKind { kind, left, right } => {
                let op = match kind {
                    OpProduct::Times => BinOp::Mul,
                    OpProduct::Divide => BinOp::Div,
                };
                self.binary(op, left, right, depth)
            }
            Node::OpPowerKind { left, right } => self.binary(BinOp::Power, left, right, depth),
            Node::OpConcatenateKind { left, right } => {
                self.binary(BinOp::Concat, left, right, depth)
            }
            Node::UnaryKind { kind, right } => {
                let op = match kind {
                    OpUnary::Minus => UnOp::Minus,
                    OpUnary::Percentage => UnOp::Percent,
                };
                Ok(Expr::Unary {
                    op,
                    expr: Box::new(self.convert(right, depth + 1)?),
                })
            }
            Node::FunctionKind { kind, args } => {
                let lang = ironcalc_base::language::get_default_language();
                let name = kind.to_localized_name(lang);
                self.call(&name, args, depth)
            }
            Node::NamedFunctionKind { name, args, .. } => self.call(name, args, depth),
            Node::DefinedNameKind(_) | Node::NamedVariableKind { .. } | Node::TableNameKind(_) => {
                let (start, end) = self.whole();
                Err(FormulaError::Parse { start, end })
            }
            Node::ParseErrorKind { position, .. } => {
                let start = self.orig(*position);
                let end = (start + 1).min(self.formula.len()).max(start);
                Err(FormulaError::Parse { start, end })
            }
            _ => {
                let (start, end) = self.whole();
                Err(FormulaError::Parse { start, end })
            }
        }
    }
}
