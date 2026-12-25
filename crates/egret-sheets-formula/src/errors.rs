//! Formula errors and the `(code, reason, arg)` table.
//!
//! Every error a user can see is `code` (an Excel error such as `#DIV/0!`), a machine `reason` and an optional
//! `arg` (a column or function name). The plain sentence comes from a fixed table keyed by `reason`; no engine
//! text (IronCalc, Trino) is ever passed through.

use std::fmt;

/// Excel error codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorCode {
    DivZero,
    Na,
    Value,
    Ref,
    Name,
    Num,
}

impl ErrorCode {
    pub const ALL: [ErrorCode; 6] = [
        ErrorCode::DivZero,
        ErrorCode::Na,
        ErrorCode::Value,
        ErrorCode::Ref,
        ErrorCode::Name,
        ErrorCode::Num,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            ErrorCode::DivZero => "#DIV/0!",
            ErrorCode::Na => "#N/A",
            ErrorCode::Value => "#VALUE!",
            ErrorCode::Ref => "#REF!",
            ErrorCode::Name => "#NAME?",
            ErrorCode::Num => "#NUM!",
        }
    }

    pub fn parse(s: &str) -> Option<ErrorCode> {
        ErrorCode::ALL.into_iter().find(|c| c.as_str() == s)
    }
}

/// Machine-readable reasons (spec §7.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    DivZero,
    NotFound,
    BadNumber,
    BadDate,
    BadValue,
    OutOfRange,
    UnknownFunction,
    UnknownColumn,
    UnknownTab,
    Circular,
    RefDeleted,
    TooManyRounds,
    UnsupportedFormat,
    ParseError,
    TooLarge,
    TooManyRows,
    WrongArgs,
    BadReference,
    NeedsAggregate,
    TypeMismatch,
    Unsupported,
    CellsOnly,
}

impl Reason {
    pub const ALL: [Reason; 22] = [
        Reason::DivZero,
        Reason::NotFound,
        Reason::BadNumber,
        Reason::BadDate,
        Reason::BadValue,
        Reason::OutOfRange,
        Reason::UnknownFunction,
        Reason::UnknownColumn,
        Reason::UnknownTab,
        Reason::Circular,
        Reason::RefDeleted,
        Reason::TooManyRounds,
        Reason::UnsupportedFormat,
        Reason::ParseError,
        Reason::TooLarge,
        Reason::TooManyRows,
        Reason::WrongArgs,
        Reason::BadReference,
        Reason::NeedsAggregate,
        Reason::TypeMismatch,
        Reason::Unsupported,
        Reason::CellsOnly,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Reason::DivZero => "div_zero",
            Reason::NotFound => "not_found",
            Reason::BadNumber => "bad_number",
            Reason::BadDate => "bad_date",
            Reason::BadValue => "bad_value",
            Reason::OutOfRange => "out_of_range",
            Reason::UnknownFunction => "unknown_function",
            Reason::UnknownColumn => "unknown_column",
            Reason::UnknownTab => "unknown_tab",
            Reason::Circular => "circular",
            Reason::RefDeleted => "ref_deleted",
            Reason::TooManyRounds => "too_many_rounds",
            Reason::UnsupportedFormat => "unsupported_format",
            Reason::ParseError => "parse_error",
            Reason::TooLarge => "too_large",
            Reason::TooManyRows => "too_many_rows",
            Reason::WrongArgs => "wrong_args",
            Reason::BadReference => "bad_reference",
            Reason::NeedsAggregate => "needs_aggregate",
            Reason::TypeMismatch => "type_mismatch",
            Reason::Unsupported => "unsupported",
            Reason::CellsOnly => "cells_only",
        }
    }

    pub fn parse(s: &str) -> Option<Reason> {
        Reason::ALL.into_iter().find(|r| r.as_str() == s)
    }

    /// The plain sentence for this reason, with `arg` filled in. Fixed table: nothing from an engine.
    pub fn message(self, arg: &str) -> String {
        let named = !arg.is_empty();
        match self {
            Reason::DivZero if named => format!("Division by zero: {arg} is 0"),
            Reason::DivZero => "Division by zero".to_string(),
            Reason::NotFound => "No match found".to_string(),
            Reason::BadNumber if named => format!("{arg} is not a number"),
            Reason::BadNumber => "A value is not a number".to_string(),
            Reason::BadDate => "A value is not a valid date".to_string(),
            Reason::BadValue => "A value has the wrong type".to_string(),
            Reason::OutOfRange => "A number is out of range".to_string(),
            Reason::UnknownFunction => format!("Egret does not support {arg} yet"),
            Reason::CellsOnly => format!("{arg} works in cells only, not in a table column"),
            Reason::UnknownColumn => format!("There is no column named {arg}"),
            Reason::UnknownTab => format!("There is no tab named {arg}"),
            Reason::Circular if named => format!("This formula refers to itself through {arg}"),
            Reason::Circular => "This formula refers to itself".to_string(),
            Reason::RefDeleted => "A column this formula uses was deleted".to_string(),
            Reason::TooManyRounds => "This formula needs too many calculation rounds".to_string(),
            Reason::UnsupportedFormat => "This format code works on sheet tabs only".to_string(),
            Reason::ParseError => "This formula is not valid".to_string(),
            Reason::TooLarge => "This formula is too large or too deeply nested".to_string(),
            Reason::TooManyRows => {
                "This criterion reads operators or wildcards from a cell, which only works on tabs of up to 50,000 rows; use a fixed criterion or filter the tab first".to_string()
            }
            Reason::WrongArgs => format!("{arg} has the wrong number of arguments"),
            Reason::BadReference => {
                "Cell references work on sheet tabs only; use [@Column] here".to_string()
            }
            Reason::NeedsAggregate => format!("{arg} needs a whole column or another tab"),
            // `arg` is the whole sentence: these two carry their own fixed text from the compiler.
            Reason::TypeMismatch | Reason::Unsupported => arg.to_string(),
        }
    }
}

/// Separator of the `CODE|reason|arg` wire form stored in a calculated column's `e` value.
pub const ERROR_SEPARATOR: char = '|';

/// Encodes `CODE|reason|arg`. Static parts only; `arg` is bound as a parameter by the compiler.
pub fn encode(code: ErrorCode, reason: Reason, arg: &str) -> String {
    format!(
        "{}{ERROR_SEPARATOR}{}{ERROR_SEPARATOR}{arg}",
        code.as_str(),
        reason.as_str()
    )
}

/// Decodes `CODE` or `CODE|reason|arg`. `arg` may itself contain the separator.
pub fn decode(value: &str) -> Option<(ErrorCode, Option<Reason>, String)> {
    let mut parts = value.splitn(3, ERROR_SEPARATOR);
    let code = ErrorCode::parse(parts.next()?)?;
    let reason = parts.next().and_then(Reason::parse);
    let arg = parts.next().unwrap_or("").to_string();
    Some((code, reason, arg))
}

/// Which limit a formula exceeded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Limit {
    Chars,
    Depth,
    Nodes,
    SqlBytes,
}

/// Why a formula could not be parsed or compiled. Spans are character offsets into the formula as typed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FormulaError {
    Parse {
        start: usize,
        end: usize,
    },
    UnknownColumn {
        name: String,
        start: usize,
        end: usize,
    },
    UnknownTab {
        name: String,
        start: usize,
        end: usize,
    },
    UnknownFunction {
        name: String,
        start: usize,
        end: usize,
    },
    /// A function published for cells only, used where the formula runs as SQL (a table column).
    CellOnlyFunction {
        name: String,
        start: usize,
        end: usize,
    },
    WrongArgs {
        func: String,
        min: usize,
        max: Option<usize>,
        got: usize,
    },
    BadReference {
        start: usize,
        end: usize,
    },
    BadValue {
        func: String,
    },
    UnsupportedFormat {
        func: String,
    },
    NeedsAggregate {
        func: String,
    },
    TooLarge(Limit),
    /// Result types cannot be reconciled (S2-12). `message` is a fixed sentence written in this crate.
    Type {
        message: &'static str,
    },
    /// Valid Excel that data tabs do not do. `message` is a fixed sentence written in this crate.
    Unsupported {
        message: &'static str,
    },
    /// Calculated columns that refer to each other. `through` is the chain, `A → B → A`.
    Circular {
        through: String,
    },
}

impl FormulaError {
    pub fn code(&self) -> ErrorCode {
        match self {
            FormulaError::Parse { .. } => ErrorCode::Name,
            FormulaError::UnknownColumn { .. }
            | FormulaError::UnknownTab { .. }
            | FormulaError::Circular { .. }
            | FormulaError::BadReference { .. } => ErrorCode::Ref,
            FormulaError::UnknownFunction { .. } | FormulaError::CellOnlyFunction { .. } => {
                ErrorCode::Name
            }
            FormulaError::WrongArgs { .. }
            | FormulaError::BadValue { .. }
            | FormulaError::UnsupportedFormat { .. }
            | FormulaError::NeedsAggregate { .. }
            | FormulaError::Type { .. }
            | FormulaError::Unsupported { .. }
            | FormulaError::TooLarge(_) => ErrorCode::Value,
        }
    }

    pub fn reason(&self) -> Reason {
        match self {
            FormulaError::Parse { .. } => Reason::ParseError,
            FormulaError::UnknownColumn { .. } => Reason::UnknownColumn,
            FormulaError::UnknownTab { .. } => Reason::UnknownTab,
            FormulaError::UnknownFunction { .. } => Reason::UnknownFunction,
            FormulaError::CellOnlyFunction { .. } => Reason::CellsOnly,
            FormulaError::WrongArgs { .. } => Reason::WrongArgs,
            FormulaError::BadReference { .. } => Reason::BadReference,
            FormulaError::BadValue { .. } => Reason::BadValue,
            FormulaError::UnsupportedFormat { .. } => Reason::UnsupportedFormat,
            FormulaError::NeedsAggregate { .. } => Reason::NeedsAggregate,
            FormulaError::TooLarge(_) => Reason::TooLarge,
            FormulaError::Type { .. } => Reason::TypeMismatch,
            FormulaError::Unsupported { .. } => Reason::Unsupported,
            FormulaError::Circular { .. } => Reason::Circular,
        }
    }

    /// The column, tab or function the error names.
    pub fn arg(&self) -> &str {
        match self {
            FormulaError::UnknownColumn { name, .. }
            | FormulaError::UnknownTab { name, .. }
            | FormulaError::UnknownFunction { name, .. }
            | FormulaError::CellOnlyFunction { name, .. } => name,
            FormulaError::WrongArgs { func, .. }
            | FormulaError::BadValue { func }
            | FormulaError::UnsupportedFormat { func }
            | FormulaError::NeedsAggregate { func } => func,
            FormulaError::Type { message } | FormulaError::Unsupported { message } => message,
            FormulaError::Circular { through } => through,
            FormulaError::Parse { .. }
            | FormulaError::BadReference { .. }
            | FormulaError::TooLarge(_) => "",
        }
    }

    /// Character span in the formula, when the error points at one.
    pub fn span(&self) -> Option<(usize, usize)> {
        match self {
            FormulaError::Parse { start, end }
            | FormulaError::UnknownColumn { start, end, .. }
            | FormulaError::UnknownTab { start, end, .. }
            | FormulaError::UnknownFunction { start, end, .. }
            | FormulaError::CellOnlyFunction { start, end, .. }
            | FormulaError::BadReference { start, end } => Some((*start, *end)),
            _ => None,
        }
    }

    /// The `CODE|reason|arg` wire form.
    pub fn encoded(&self) -> String {
        encode(self.code(), self.reason(), self.arg())
    }
}

impl fmt::Display for FormulaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FormulaError::Parse { start, .. } => {
                write!(
                    f,
                    "{} (at position {})",
                    self.reason().message(""),
                    start + 1
                )
            }
            FormulaError::WrongArgs {
                func,
                min,
                max,
                got,
            } => match max {
                Some(max) if max == min => write!(f, "{func} takes {min} argument(s), got {got}"),
                Some(max) => write!(f, "{func} takes {min} to {max} arguments, got {got}"),
                None => write!(f, "{func} takes at least {min} argument(s), got {got}"),
            },
            other => f.write_str(&other.reason().message(other.arg())),
        }
    }
}

impl std::error::Error for FormulaError {}
