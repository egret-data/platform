//! Expand references to calculated columns inside dataset SQL expressions.
//!
//! A dataset stores calculated columns as raw SQL expressions that may name other calculated
//! columns of the same dataset. Three places need those references resolved: validating a new
//! or edited formula, building chart/preview SQL, and validating a metric expression. The
//! expansion is lexical over the existing expression-parsing path (sqlparser's tokenizer with
//! the generic dialect, plus the engine's quoting helper); it never rewrites string literals,
//! function names, qualified names or SQL keywords.

use axum::http::StatusCode;
use sqlparser::dialect::GenericDialect;
use sqlparser::keywords::Keyword;
use sqlparser::tokenizer::{Location, Token, TokenWithSpan, Tokenizer};

use crate::dataset::{DatasetColumn, Metric};
use crate::error::BiError;

/// Maximum number of calculated columns a single expansion chain may pass through.
pub(crate) const MAX_CALC_DEPTH: usize = 8;

/// Words the engines accept as type names or date/time units that sqlparser may not flag as
/// keywords in every context. Only bare (unquoted) identifiers are matched against this list.
const EXTRA_KEYWORDS: &[&str] = &[
    "DAY",
    "DAYS",
    "HOUR",
    "HOURS",
    "MINUTE",
    "MINUTES",
    "SECOND",
    "SECONDS",
    "MONTH",
    "MONTHS",
    "YEAR",
    "YEARS",
    "QUARTER",
    "QUARTERS",
    "WEEK",
    "WEEKS",
    "DOW",
    "DOY",
    "ISODOW",
    "ISOYEAR",
    "EPOCH",
    "TIMEZONE_HOUR",
    "TIMEZONE_MINUTE",
    "DECADE",
    "CENTURY",
    "MILLENNIUM",
    "MILLISECOND",
    "MICROSECOND",
    "NANOSECOND",
    "DOUBLE",
    "PRECISION",
    "VARCHAR",
    "BIGINT",
    "SMALLINT",
    "TINYINT",
    "INTEGER",
    "INT",
    "FLOAT",
    "REAL",
    "DECIMAL",
    "NUMERIC",
    "BOOLEAN",
    "BOOL",
    "CHAR",
    "CHARACTER",
    "VARYING",
    "TEXT",
    "STRING",
    "BYTES",
    "TIMESTAMP",
    "DATETIME",
    "TIME",
    "DATE",
    "JSON",
    "INTERVAL",
    "ARRAY",
    "MAP",
    "STRUCT",
    "ROW",
    "HUGEINT",
    "UTINYINT",
    "USMALLINT",
    "UINTEGER",
    "UBIGINT",
    "VARBINARY",
    "BINARY",
    "IPADDRESS",
    "UUID",
    "LEADING",
    "TRAILING",
    "BOTH",
    "ESCAPE",
    "ZONE",
    "WITHOUT",
    "TRUE",
    "FALSE",
    "NULL",
    "CURRENT_DATE",
    "CURRENT_TIME",
    "CURRENT_TIMESTAMP",
    "LOCALTIME",
    "LOCALTIMESTAMP",
    "CURRENT_USER",
    "SESSION_USER",
    "CURRENT_CATALOG",
    "CURRENT_SCHEMA",
    "IGNORE",
    "RESPECT",
    "GROUPS",
    "RANGE",
    "ROWS",
    "UNBOUNDED",
    "PRECEDING",
    "FOLLOWING",
    "CURRENT",
    "NULLS",
    "FIRST",
    "LAST",
    "ASC",
    "DESC",
];

/// Keywords that introduce a typed literal when an unquoted identifier is followed directly by
/// a string literal (`DATE '2020-01-01'`, `INTERVAL '1' DAY`, `DECIMAL '10.3'`). A calculated
/// column with such a name must not rewrite the literal's type keyword.
const TYPED_LITERAL_KEYWORDS: &[&str] = &[
    "DATE",
    "TIME",
    "TIMESTAMP",
    "INTERVAL",
    "DECIMAL",
    "NUMERIC",
    "INTEGER",
    "INT",
    "BIGINT",
    "SMALLINT",
    "TINYINT",
    "DOUBLE",
    "REAL",
    "FLOAT",
    "BOOLEAN",
    "BOOL",
    "CHAR",
    "VARCHAR",
    "JSON",
];

/// Interval units that sqlparser may tokenize as bare words after `INTERVAL '<n>'`, including
/// `TO` ranges (`INTERVAL '1' DAY TO HOUR`).
const INTERVAL_UNITS: &[&str] = &[
    "YEAR",
    "YEARS",
    "QUARTER",
    "QUARTERS",
    "MONTH",
    "MONTHS",
    "WEEK",
    "WEEKS",
    "DAY",
    "DAYS",
    "HOUR",
    "HOURS",
    "MINUTE",
    "MINUTES",
    "SECOND",
    "SECONDS",
    "MILLISECOND",
    "MILLISECONDS",
    "MICROSECOND",
    "MICROSECONDS",
];

#[derive(Clone, Copy)]
enum Subject<'a> {
    CalculatedColumn(&'a str),
    Metric(&'a str),
}

impl<'a> Subject<'a> {
    fn kind(self) -> &'static str {
        match self {
            Subject::CalculatedColumn(_) => "calculated column",
            Subject::Metric(_) => "metric",
        }
    }

    fn name(self) -> &'a str {
        match self {
            Subject::CalculatedColumn(n) | Subject::Metric(n) => n,
        }
    }
}
pub(crate) fn formula_invalid(kind: &str, name: &str, detail: impl Into<String>) -> BiError {
    let detail = detail.into();
    let field = match kind {
        "metric" => "metric",
        _ => "column",
    };
    let mut fields = serde_json::Map::new();
    fields.insert(
        field.to_string(),
        serde_json::Value::String(name.to_string()),
    );
    fields.insert(
        "detail".to_string(),
        serde_json::Value::String(detail.clone()),
    );
    BiError::coded(
        StatusCode::UNPROCESSABLE_ENTITY,
        "calculated_column_invalid",
        format!("{kind} \"{name}\" is invalid: {detail}"),
        serde_json::Value::Object(fields),
    )
}

fn invalid(subject: Subject<'_>, detail: impl Into<String>) -> BiError {
    formula_invalid(subject.kind(), subject.name(), detail)
}

fn cycle(path: &[String]) -> BiError {
    let name = path.first().cloned().unwrap_or_default();
    BiError::coded(
        StatusCode::UNPROCESSABLE_ENTITY,
        "calculated_column_cycle",
        format!("calculated column cycle: {}", path.join(" → ")),
        serde_json::json!({ "column": name, "cycle": path }),
    )
}

fn depth_limit(subject: Subject<'_>, chain: &[String]) -> BiError {
    invalid(
        subject,
        format!(
            "calculated columns are nested more than {MAX_CALC_DEPTH} levels deep ({})",
            chain.join(" → ")
        ),
    )
}

/// Expand a calculated column's stored expression for use in SQL.
pub(crate) fn expand_calc_column(
    column: &DatasetColumn,
    columns: &[DatasetColumn],
) -> Result<String, BiError> {
    let Some(expr) = column.expression.as_deref() else {
        return Err(BiError::BadRequest(format!(
            "column \"{}\" is not calculated",
            column.column_name
        )));
    };
    let mut stack = vec![column.column_name.clone()];
    expand_with(
        expr,
        columns,
        &mut stack,
        Subject::CalculatedColumn(&column.column_name),
        false,
    )
}

/// Expand calculated-column references inside a metric expression for use in SQL.
pub(crate) fn expand_metric_expr(
    metric: &Metric,
    columns: &[DatasetColumn],
) -> Result<String, BiError> {
    let mut stack = Vec::new();
    expand_with(
        &metric.expression,
        columns,
        &mut stack,
        Subject::Metric(&metric.metric_name),
        false,
    )
}

/// Validate a calculated column formula: expand references strictly (unknown names are refused
/// without asking the engine) and detect cycles/depth.
pub(crate) fn validate_calc_formula(
    name: &str,
    formula: &str,
    columns: &[DatasetColumn],
) -> Result<String, BiError> {
    let mut stack = vec![name.to_string()];
    expand_with(
        formula,
        columns,
        &mut stack,
        Subject::CalculatedColumn(name),
        true,
    )
}

/// Validate a metric expression's calculated-column references strictly.
pub(crate) fn validate_metric_formula(
    name: &str,
    formula: &str,
    columns: &[DatasetColumn],
) -> Result<String, BiError> {
    let mut stack = Vec::new();
    expand_with(formula, columns, &mut stack, Subject::Metric(name), true)
}

/// Build the effective column list for validating an add/update of one calculated column:
/// the existing columns with `name` replaced or added as a calculated column with `formula`.
pub(crate) fn with_target_calc(
    columns: &[DatasetColumn],
    name: &str,
    formula: &str,
) -> Vec<DatasetColumn> {
    let mut out = columns.to_vec();
    if let Some(c) = out.iter_mut().find(|c| c.column_name == name) {
        c.expression = Some(formula.to_string());
    } else {
        let ordinal = out.iter().map(|c| c.ordinal).max().unwrap_or(-1) + 1;
        out.push(DatasetColumn {
            column_name: name.to_string(),
            data_type: String::new(),
            type_generic: String::new(),
            is_temporal: false,
            ordinal,
            expression: Some(formula.to_string()),
            verbose_name: String::new(),
            description: String::new(),
            groupby: true,
            filterable: true,
            format: String::new(),
            semantic_type: String::new(),
        });
    }
    out
}

fn expand_with(
    formula: &str,
    columns: &[DatasetColumn],
    stack: &mut Vec<String>,
    subject: Subject<'_>,
    strict: bool,
) -> Result<String, BiError> {
    let has_calc = columns.iter().any(|c| c.expression.is_some());
    if !has_calc && !strict {
        return Ok(formula.to_string());
    }
    let tokens = Tokenizer::new(&GenericDialect {}, formula)
        .tokenize_with_location()
        .map_err(|e| invalid(subject, format!("could not parse expression: {e}")))?;

    let mut out = String::with_capacity(formula.len());
    let mut cursor = 0usize;
    let lambdas = lambda_scopes(&tokens);
    for (i, t) in tokens.iter().enumerate() {
        if matches!(t.token, Token::EOF) {
            break;
        }
        let Token::Word(w) = &t.token else {
            continue;
        };
        let Some(replacement) = resolve_word(
            tokens.as_slice(),
            i,
            w,
            columns,
            stack,
            subject,
            strict,
            &lambdas,
        )?
        else {
            continue;
        };
        let Some(start) = byte_offset(formula, t.span.start) else {
            continue;
        };
        let Some(end) = byte_offset(formula, t.span.end) else {
            continue;
        };
        if start < cursor || end > formula.len() {
            continue;
        }
        out.push_str(&formula[cursor..start]);
        out.push_str(&replacement);
        cursor = end;
    }
    out.push_str(&formula[cursor..]);
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
fn resolve_word(
    tokens: &[TokenWithSpan],
    idx: usize,
    w: &sqlparser::tokenizer::Word,
    columns: &[DatasetColumn],
    stack: &mut Vec<String>,
    subject: Subject<'_>,
    strict: bool,
    lambdas: &[LambdaScope],
) -> Result<Option<String>, BiError> {
    let quoted = w.quote_style.is_some();
    if is_skipped_context(tokens, idx) {
        return Ok(None);
    }
    // A lambda parameter is in scope across its body and never names a dataset column, even
    // when a calculated column has the same name.
    if in_lambda_binding(idx, &w.value, lambdas) {
        return Ok(None);
    }
    // A typed literal's type keyword or interval unit is syntax, not a column reference.
    if typed_literal_position(tokens, idx, w) {
        return Ok(None);
    }
    // A physical source column wins over a calculated one with the same name: the dataset's
    // formula must not silently shadow an underlying column. Exact quoted names win first, then
    // case-insensitive matches (Trino identifiers are case-insensitive, quoted ones included).
    if quoted {
        if find_physical(columns, &w.value, true).is_some() {
            return Ok(None);
        }
        if let Some(calc) = find_calc(columns, &w.value, true) {
            let replacement = expand_reference(calc, columns, stack, subject, strict)?;
            return Ok(Some(replacement));
        }
        if find_physical(columns, &w.value, false).is_some() {
            return Ok(None);
        }
        if let Some(calc) = find_calc(columns, &w.value, false) {
            let replacement = expand_reference(calc, columns, stack, subject, strict)?;
            return Ok(Some(replacement));
        }
    } else {
        if find_physical(columns, &w.value, true).is_some()
            || find_physical(columns, &w.value, false).is_some()
        {
            return Ok(None);
        }
        if let Some(calc) =
            find_calc(columns, &w.value, true).or_else(|| find_calc(columns, &w.value, false))
        {
            let replacement = expand_reference(calc, columns, stack, subject, strict)?;
            return Ok(Some(replacement));
        }
    }
    if !quoted && is_keyword(w) {
        return Ok(None);
    }
    if !strict {
        return Ok(None);
    }
    if let Some(current) = stack.last() {
        return Err(invalid(
            Subject::CalculatedColumn(current),
            format!("references unknown column \"{}\"", w.value),
        ));
    }
    Err(invalid(subject, format!("unknown column \"{}\"", w.value)))
}

fn expand_reference(
    calc: &DatasetColumn,
    columns: &[DatasetColumn],
    stack: &mut Vec<String>,
    subject: Subject<'_>,
    strict: bool,
) -> Result<String, BiError> {
    let name = calc.column_name.clone();
    if let Some(pos) = stack.iter().position(|s| *s == name) {
        let mut path = stack[pos..].to_vec();
        path.push(name);
        return Err(cycle(&path));
    }
    if stack.len() >= MAX_CALC_DEPTH {
        let mut chain = stack.clone();
        chain.push(name);
        return Err(depth_limit(subject, &chain));
    }
    let expr = calc.expression.clone().unwrap_or_default();
    stack.push(name);
    let expanded = expand_with(&expr, columns, stack, subject, strict);
    stack.pop();
    let expanded = expanded?;
    Ok(format!("(\n{expanded}\n)"))
}

fn find_physical<'a>(
    columns: &'a [DatasetColumn],
    value: &str,
    exact: bool,
) -> Option<&'a DatasetColumn> {
    columns.iter().filter(|c| c.expression.is_none()).find(|c| {
        if exact {
            c.column_name == value
        } else {
            c.column_name.eq_ignore_ascii_case(value)
        }
    })
}

fn find_calc<'a>(
    columns: &'a [DatasetColumn],
    value: &str,
    exact: bool,
) -> Option<&'a DatasetColumn> {
    columns.iter().filter(|c| c.expression.is_some()).find(|c| {
        if exact {
            c.column_name == value
        } else {
            c.column_name.eq_ignore_ascii_case(value)
        }
    })
}

fn is_keyword(w: &sqlparser::tokenizer::Word) -> bool {
    if w.keyword != Keyword::NoKeyword {
        return true;
    }
    EXTRA_KEYWORDS
        .iter()
        .any(|k| k.eq_ignore_ascii_case(&w.value))
}

struct LambdaScope {
    param_indices: Vec<usize>,
    body_start: usize,
    end: usize,
    params: Vec<String>,
}

fn lambda_scopes(tokens: &[TokenWithSpan]) -> Vec<LambdaScope> {
    let mut scopes = Vec::new();
    for (i, t) in tokens.iter().enumerate() {
        if !matches!(t.token, Token::Arrow) {
            continue;
        }
        let Some((prev_idx, prev)) = prev_sig(tokens, i) else {
            continue;
        };
        let mut param_indices = Vec::new();
        let mut params = Vec::new();
        match prev {
            Token::Word(w) => {
                param_indices.push(prev_idx);
                params.push(w.value.clone());
            }
            Token::RParen => {
                let Some(lp) = matching_lparen(tokens, prev_idx) else {
                    continue;
                };
                for (k, tok) in tokens.iter().enumerate().take(prev_idx).skip(lp + 1) {
                    if let Token::Word(w) = &tok.token {
                        param_indices.push(k);
                        params.push(w.value.clone());
                    }
                }
            }
            _ => continue,
        }
        if params.is_empty() {
            continue;
        }
        let mut depth = 0i32;
        let mut end = tokens.len();
        for (k, tok) in tokens.iter().enumerate().skip(i + 1) {
            match &tok.token {
                Token::LParen => depth += 1,
                Token::RParen => {
                    if depth == 0 {
                        end = k;
                        break;
                    }
                    depth -= 1;
                }
                Token::Comma if depth == 0 => {
                    end = k;
                    break;
                }
                Token::EOF => {
                    end = k;
                    break;
                }
                _ => {}
            }
        }
        scopes.push(LambdaScope {
            param_indices,
            body_start: i + 1,
            end,
            params,
        });
    }
    scopes
}

fn matching_lparen(tokens: &[TokenWithSpan], rparen: usize) -> Option<usize> {
    let mut depth = 0i32;
    let mut j = rparen;
    loop {
        match &tokens[j].token {
            Token::RParen => depth += 1,
            Token::LParen => {
                depth -= 1;
                if depth == 0 {
                    return Some(j);
                }
            }
            _ => {}
        }
        if j == 0 {
            return None;
        }
        j -= 1;
    }
}

fn in_lambda_binding(idx: usize, value: &str, scopes: &[LambdaScope]) -> bool {
    scopes.iter().any(|s| {
        s.param_indices.contains(&idx)
            || (idx >= s.body_start
                && idx < s.end
                && s.params.iter().any(|p| p.eq_ignore_ascii_case(value)))
    })
}

fn typed_literal_position(
    tokens: &[TokenWithSpan],
    idx: usize,
    w: &sqlparser::tokenizer::Word,
) -> bool {
    if w.quote_style.is_some() {
        return false;
    }
    if TYPED_LITERAL_KEYWORDS
        .iter()
        .any(|k| k.eq_ignore_ascii_case(&w.value))
        && matches!(
            next_sig(tokens, idx).map(|(_, t)| t),
            Some(Token::SingleQuotedString(_))
        )
    {
        return true;
    }
    INTERVAL_UNITS
        .iter()
        .any(|u| u.eq_ignore_ascii_case(&w.value))
        && interval_unit_position(tokens, idx)
}

fn interval_unit_position(tokens: &[TokenWithSpan], idx: usize) -> bool {
    let mut j = idx;
    for _ in 0..4 {
        let Some((k, t)) = prev_sig(tokens, j) else {
            return false;
        };
        match t {
            Token::SingleQuotedString(_) => {
                return matches!(
                    prev_sig(tokens, k),
                    Some((_, Token::Word(w)))
                        if w.quote_style.is_none() && w.value.eq_ignore_ascii_case("INTERVAL")
                );
            }
            Token::Word(w)
                if w.quote_style.is_none()
                    && (w.value.eq_ignore_ascii_case("TO")
                        || INTERVAL_UNITS
                            .iter()
                            .any(|u| u.eq_ignore_ascii_case(&w.value))) =>
            {
                j = k;
            }
            _ => return false,
        }
    }
    false
}

fn is_skipped_context(tokens: &[TokenWithSpan], idx: usize) -> bool {
    let prev = prev_sig(tokens, idx);
    let next = next_sig(tokens, idx);
    // Function call or type constructor: `name(`.
    if matches!(next.map(|(_, t)| t), Some(Token::LParen)) {
        return true;
    }
    // Qualified name part: `a.name` / `name.b`.
    if matches!(prev.map(|(_, t)| t), Some(Token::Period))
        || matches!(next.map(|(_, t)| t), Some(Token::Period))
    {
        return true;
    }
    // Cast type: `x::type`.
    if matches!(prev.map(|(_, t)| t), Some(Token::DoubleColon)) {
        return true;
    }
    // `CAST(x AS type)` / `TRY_CAST(x AS type)`.
    if let Some((_, Token::Word(pw))) = prev {
        if pw.quote_style.is_none() && pw.keyword == Keyword::AS {
            return true;
        }
    }
    // `EXTRACT(YEAR FROM x)` / `EXTRACT(DOW FROM x)`: the first argument is a field name.
    if let Some((lp_idx, Token::LParen)) = prev {
        if let Some((_, Token::Word(pw))) = prev_sig(tokens, lp_idx) {
            if pw.quote_style.is_none() && pw.value.eq_ignore_ascii_case("EXTRACT") {
                return true;
            }
        }
    }
    false
}

fn prev_sig(tokens: &[TokenWithSpan], idx: usize) -> Option<(usize, &Token)> {
    (0..idx)
        .rev()
        .find(|&j| !is_trivia(&tokens[j].token))
        .map(|j| (j, &tokens[j].token))
}

fn next_sig(tokens: &[TokenWithSpan], idx: usize) -> Option<(usize, &Token)> {
    (idx + 1..tokens.len())
        .find(|&j| !is_trivia(&tokens[j].token))
        .map(|j| (j, &tokens[j].token))
}

fn is_trivia(t: &Token) -> bool {
    matches!(t, Token::Whitespace(_) | Token::EOF)
}

/// Convert a tokenizer `Location` (1-based line and character column) to a byte offset.
fn byte_offset(sql: &str, loc: Location) -> Option<usize> {
    let line = usize::try_from(loc.line).ok()?.checked_sub(1)?;
    let col = usize::try_from(loc.column).ok()?.checked_sub(1)?;
    let line_start = if line == 0 {
        0
    } else {
        sql.match_indices('\n').nth(line - 1)?.0 + 1
    };
    let rest = &sql[line_start..];
    match rest.char_indices().nth(col) {
        Some((i, _)) => Some(line_start + i),
        None => (rest.chars().count() == col).then_some(sql.len()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn phys(name: &str) -> DatasetColumn {
        DatasetColumn {
            column_name: name.into(),
            data_type: "double".into(),
            type_generic: "numeric".into(),
            is_temporal: false,
            ordinal: 0,
            expression: None,
            verbose_name: String::new(),
            description: String::new(),
            groupby: true,
            filterable: true,
            format: String::new(),
            semantic_type: String::new(),
        }
    }

    fn calc(name: &str, expr: &str) -> DatasetColumn {
        let mut c = phys(name);
        c.expression = Some(expr.into());
        c
    }

    fn err_code(e: BiError) -> (&'static str, String) {
        let msg = e.to_string();
        let code = match e.code() {
            Some("calculated_column_invalid") => "calculated_column_invalid",
            Some("calculated_column_cycle") => "calculated_column_cycle",
            other => panic!("unexpected error code {other:?}: {msg}"),
        };
        (code, msg)
    }

    #[test]
    fn expands_referenced_calculated_columns_two_and_three_levels() {
        let cols = vec![
            phys("price"),
            calc("a", "price * 2"),
            calc("b", "a + 1"),
            calc("c", "b * 3"),
        ];
        let c = cols.iter().find(|c| c.column_name == "c").unwrap();
        let expanded = expand_calc_column(c, &cols).unwrap();
        assert_eq!(expanded, "(\n(\nprice * 2\n) + 1\n) * 3");
    }

    #[test]
    fn expansion_keeps_precedence_with_parentheses() {
        let cols = vec![
            phys("a"),
            phys("b"),
            calc("sum_ab", "a + b"),
            calc("d", "sum_ab * 2"),
        ];
        let d = cols.iter().find(|c| c.column_name == "d").unwrap();
        let expanded = expand_calc_column(d, &cols).unwrap();
        assert_eq!(expanded, "(\na + b\n) * 2");
    }

    #[test]
    fn cycle_a_to_b_to_a_is_refused() {
        let cols = vec![calc("a", "b + 1"), calc("b", "a + 1")];
        let err = expand_calc_column(&cols[0], &cols).unwrap_err();
        let (code, msg) = err_code(err);
        assert_eq!(code, "calculated_column_cycle");
        assert!(
            msg.contains("a") && msg.contains("b") && msg.contains("→"),
            "{msg}"
        );
    }

    #[test]
    fn self_reference_is_refused() {
        let cols = vec![calc("x", "x + 1")];
        let err = expand_calc_column(&cols[0], &cols).unwrap_err();
        let (code, msg) = err_code(err);
        assert_eq!(code, "calculated_column_cycle");
        assert!(msg.contains("x → x"), "{msg}");
    }

    #[test]
    fn a_reference_to_an_unknown_or_deleted_calc_is_refused_when_validating() {
        let cols = vec![phys("price"), calc("uses_gone", "gone + 1")];
        let expanded = validate_calc_formula("uses_gone", "gone + 1", &cols).unwrap_err();
        let (code, msg) = err_code(expanded);
        assert_eq!(code, "calculated_column_invalid");
        assert!(msg.contains("gone"), "{msg}");
        // Strict validation also catches an unknown column on a brand-new formula.
        let err = validate_calc_formula("new_one", "no_such_col + 1", &cols).unwrap_err();
        let (code, msg) = err_code(err);
        assert_eq!(code, "calculated_column_invalid");
        assert!(msg.contains("no_such_col"), "{msg}");
    }

    #[test]
    fn depth_is_capped_at_eight() {
        let mut cols = vec![phys("base")];
        for i in 0..8 {
            let expr = if i == 0 {
                "base".to_string()
            } else {
                format!("c{}", i - 1)
            };
            cols.push(calc(&format!("c{i}"), &expr));
        }
        let top = cols.iter().find(|c| c.column_name == "c7").unwrap();
        assert!(expand_calc_column(top, &cols).is_ok());
        cols.push(calc("c8", "c7"));
        let top = cols.iter().find(|c| c.column_name == "c8").unwrap();
        let err = expand_calc_column(top, &cols).unwrap_err();
        let (code, msg) = err_code(err);
        assert_eq!(code, "calculated_column_invalid");
        assert!(msg.contains("8"), "{msg}");
    }

    #[test]
    fn bare_reference_matches_case_insensitively_and_quoted_too() {
        let cols = vec![phys("price"), calc("Total", "price * 2")];
        let other = calc("other", "total + 1");
        assert_eq!(calculate(&cols, &other), "(\nprice * 2\n) + 1");
        let quoted = calc("q", "\"Total\" + 1");
        assert_eq!(calculate(&cols, &quoted), "(\nprice * 2\n) + 1");
        let quoted_lower = calc("w", "\"total\" + 1");
        assert_eq!(calculate(&cols, &quoted_lower), "(\nprice * 2\n) + 1");
        // A quoted identifier matching neither a physical nor a calculated column is refused.
        let unknown = calc("u", "\"missing\" + 1");
        let cols2 = vec![phys("price"), calc("Total", "price * 2"), unknown.clone()];
        let err = expand_calc_column(&unknown, &cols2);
        assert!(
            err.is_ok(),
            "runtime expansion passes unknown identifiers through"
        );
        let err = validate_calc_formula("u", "\"missing\" + 1", &cols).unwrap_err();
        let (code, msg) = err_code(err);
        assert_eq!(code, "calculated_column_invalid");
        assert!(msg.contains("missing"), "{msg}");
    }

    fn calculate(cols: &[DatasetColumn], c: &DatasetColumn) -> String {
        // Helper without the target column itself to avoid self-reference.
        let without: Vec<_> = cols
            .iter()
            .filter(|x| x.column_name != c.column_name)
            .cloned()
            .collect();
        expand_calc_column(c, &without).unwrap()
    }

    #[test]
    fn physical_source_column_is_not_shadowed_by_a_calculated_column() {
        let cols = vec![phys("total"), calc("Total", "total * 2")];
        // The formula of `Total` refers to the physical `total` column, not itself.
        let total = cols.iter().find(|c| c.column_name == "Total").unwrap();
        assert_eq!(expand_calc_column(total, &cols).unwrap(), "total * 2");
        // Inside another formula, bare `total` stays source; quoted `"Total"` expands the calc.
        let other = calc("other", "total + \"Total\"");
        assert_eq!(calculate(&cols, &other), "total + (\ntotal * 2\n)");
    }

    #[test]
    fn cross_dataset_columns_are_not_in_scope() {
        let other_dataset = vec![phys("price"), calc("secret_calc", "price * 99")];
        let this_dataset = vec![phys("price")];
        let err = validate_calc_formula("x", "secret_calc + 1", &this_dataset).unwrap_err();
        let (code, msg) = err_code(err);
        assert_eq!(code, "calculated_column_invalid");
        assert!(msg.contains("secret_calc"), "{msg}");
        // Even with the other dataset's columns present separately, expansion only reads the
        // columns slice it was given.
        assert_eq!(
            validate_calc_formula("x", "secret_calc + 1", &other_dataset).unwrap(),
            "(\nprice * 99\n) + 1"
        );
    }

    #[test]
    fn strings_functions_qualifiers_and_keywords_are_not_rewritten() {
        let cols = vec![
            phys("ts"),
            calc("day", "date_trunc('day', ts)"),
            calc("other", "x"),
        ];
        let err = validate_calc_formula("f", "date_trunc('day', ts) + 1", &cols).unwrap();
        assert!(err.contains("date_trunc('day', ts) + 1"), "{err}");
        // `day` inside a string and as a function name is not a column reference.
        let ok = validate_calc_formula("g", "EXTRACT(YEAR FROM ts) + 1", &cols).unwrap();
        assert!(ok.contains("EXTRACT(YEAR FROM ts)"), "{ok}");
        // Qualified identifier stays qualified.
        let ok = validate_calc_formula("h", "t.day = 1", &cols).unwrap();
        assert_eq!(ok, "t.day = 1");
        // `CAST(x AS DOUBLE)` leaves DOUBLE alone.
        let ok = validate_calc_formula("i", "CAST(ts AS DOUBLE)", &cols).unwrap();
        assert_eq!(ok, "CAST(ts AS DOUBLE)");
    }

    #[test]
    fn metric_over_calc_over_calc_expands() {
        let cols = vec![phys("price"), calc("a", "price * 2"), calc("b", "a + 1")];
        let m = Metric {
            id: uuid::Uuid::nil(),
            metric_name: "rev".into(),
            expression: "SUM(b)".into(),
            data_type: "double".into(),
            type_generic: "numeric".into(),
            verbose_name: String::new(),
            description: String::new(),
            ordinal: 0,
            format: String::new(),
            certified: false,
            certified_by: String::new(),
            certification_details: String::new(),
        };
        assert_eq!(
            expand_metric_expr(&m, &cols).unwrap(),
            "SUM((\n(\nprice * 2\n) + 1\n))"
        );
    }

    #[test]
    fn finding_1_trailing_line_comment_in_nested_calc_does_not_swallow_closing_paren() {
        use sqlparser::parser::Parser;
        let cols = vec![
            phys("price"),
            calc("a", "price * 2 -- note"),
            calc("b", "a + 1"),
        ];
        let b = cols.iter().find(|c| c.column_name == "b").unwrap();
        let expanded = expand_calc_column(b, &cols).unwrap();
        assert_eq!(expanded, "(\nprice * 2 -- note\n) + 1");
        assert!(!expanded.contains("-- note)"), "{expanded}");
        let sql = format!("SELECT (\n{expanded}\n) AS b FROM t");
        assert!(
            Parser::parse_sql(&GenericDialect {}, &sql).is_ok(),
            "line comment must end before the closing paren: {sql}"
        );
        // The strict validation path expands the same way.
        let validated = validate_calc_formula("b", "a + 1", &cols).unwrap();
        assert_eq!(validated, "(\nprice * 2 -- note\n) + 1");
    }

    #[test]
    fn finding_2_lambda_parameters_shadow_calculated_columns_inside_lambda_body() {
        let cols = vec![phys("arr"), phys("price"), calc("x", "price * 2")];
        assert_eq!(
            validate_calc_formula("f", "transform(arr, x -> x + 1)", &cols).unwrap(),
            "transform(arr, x -> x + 1)"
        );
        assert_eq!(
            validate_calc_formula("g", "transform(arr, (x, y) -> x + y + price)", &cols).unwrap(),
            "transform(arr, (x, y) -> x + y + price)"
        );
        // Outside the lambda body `x` still names the calculated column.
        assert_eq!(
            validate_calc_formula("h", "x + transform(arr, x -> x + 1)", &cols).unwrap(),
            "(\nprice * 2\n) + transform(arr, x -> x + 1)"
        );
        assert_eq!(
            validate_calc_formula("i", "any_match(arr, x -> x > 0) AND x > 1", &cols).unwrap(),
            "any_match(arr, x -> x > 0) AND (\nprice * 2\n) > 1"
        );
    }

    #[test]
    fn finding_3_typed_literals_and_interval_units_are_not_rewritten() {
        let cols = vec![
            phys("price"),
            calc("date", "price * 2"),
            calc("time", "price + 1"),
            calc("timestamp", "price + 2"),
            calc("interval", "price + 3"),
            calc("decimal", "price + 4"),
            calc("day", "price * 3"),
            calc("hour", "price * 4"),
        ];
        for formula in [
            "INTERVAL '1' DAY",
            "INTERVAL '1' DAY TO HOUR",
            "DATE '2020-01-01'",
            "TIME '12:00:00'",
            "TIMESTAMP '2020-01-01 00:00:00'",
            "DECIMAL '10.3'",
        ] {
            assert_eq!(
                validate_calc_formula("f", formula, &cols).unwrap(),
                formula,
                "{formula}"
            );
        }
        // Quoted keyword still names the column; a bare column use elsewhere still expands.
        assert_eq!(
            validate_calc_formula("f", "\"day\" + 1", &cols).unwrap(),
            "(\nprice * 3\n) + 1"
        );
        assert_eq!(
            validate_calc_formula("f", "day + 1", &cols).unwrap(),
            "(\nprice * 3\n) + 1"
        );
        assert_eq!(
            validate_calc_formula("f", "date + 1", &cols).unwrap(),
            "(\nprice * 2\n) + 1"
        );
    }

    #[test]
    fn finding_4_runtime_expansion_passes_unknown_identifiers_through_and_strict_save_refuses() {
        let cols = vec![phys("price"), calc("a", "price * 2")];
        let m = Metric {
            id: uuid::Uuid::nil(),
            metric_name: "rev".into(),
            expression: "SUM(nope)".into(),
            data_type: "double".into(),
            type_generic: "numeric".into(),
            verbose_name: String::new(),
            description: String::new(),
            ordinal: 0,
            format: String::new(),
            certified: false,
            certified_by: String::new(),
            certification_details: String::new(),
        };
        assert_eq!(expand_metric_expr(&m, &cols).unwrap(), "SUM(nope)");
        let c = calc("c", "a + gone");
        assert_eq!(
            expand_calc_column(&c, &cols).unwrap(),
            "(\nprice * 2\n) + gone"
        );
        let err = validate_calc_formula("c", "a + gone", &cols).unwrap_err();
        let (code, msg) = err_code(err);
        assert_eq!(code, "calculated_column_invalid");
        assert!(msg.contains("gone"), "{msg}");
    }

    #[test]
    fn finding_6_quoted_identifier_matching_is_case_insensitive() {
        let cols = vec![phys("price"), calc("Total", "price * 2")];
        assert_eq!(
            validate_calc_formula("f", "\"PRICE\" + 1", &cols).unwrap(),
            "\"PRICE\" + 1"
        );
        assert_eq!(
            validate_calc_formula("f", "\"TOTAL\" + 1", &cols).unwrap(),
            "(\nprice * 2\n) + 1"
        );
        let err = validate_calc_formula("f", "\"NOPE\" + 1", &cols).unwrap_err();
        let (code, msg) = err_code(err);
        assert_eq!(code, "calculated_column_invalid");
        assert!(msg.contains("NOPE"), "{msg}");
    }
}
