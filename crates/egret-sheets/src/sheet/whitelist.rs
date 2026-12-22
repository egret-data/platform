//! Sheet-tab function whitelist (S2-3, spec §8, §10): a formula reaches IronCalc only when every
//! function it calls is published for sheet tabs and it does not reference the hidden sheet.
//!
//! The list mirrors the 64 functions of spec §8 (all on the sheet path). When the formula crate's
//! registry (`egret_sheets_formula::registry`, B2) lands on this branch, [`is_supported`] reads it
//! instead and [`SHEET_FUNCTIONS`] goes away; `published_list_matches_spec_section_8` pins the count.

/// Name of the hidden sheet that holds lifted values (spec §4.4).
pub const HIDDEN_SHEET: &str = "__x";

/// Functions sheet tabs evaluate (spec §8), upper case.
pub const SHEET_FUNCTIONS: &[&str] = &[
    // Math (12)
    "SUM",
    "AVERAGE",
    "MIN",
    "MAX",
    "COUNT",
    "COUNTA",
    "ROUND",
    "ROUNDUP",
    "ROUNDDOWN",
    "INT",
    "ABS",
    "MOD",
    // Logic (8)
    "IF",
    "IFS",
    "IFERROR",
    "IFNA",
    "AND",
    "OR",
    "NOT",
    "SWITCH",
    // Text (16)
    "LEFT",
    "RIGHT",
    "MID",
    "LEN",
    "TRIM",
    "UPPER",
    "LOWER",
    "PROPER",
    "CONCAT",
    "CONCATENATE",
    "TEXTJOIN",
    "SUBSTITUTE",
    "FIND",
    "SEARCH",
    "TEXT",
    "VALUE",
    // Date (11)
    "DATE",
    "YEAR",
    "MONTH",
    "DAY",
    "TODAY",
    "NOW",
    "EOMONTH",
    "EDATE",
    "DATEDIF",
    "WEEKDAY",
    "DAYS",
    // Lookup (4)
    "XLOOKUP",
    "VLOOKUP",
    "INDEX",
    "MATCH",
    // Conditional aggregates (8)
    "SUMIF",
    "SUMIFS",
    "COUNTIF",
    "COUNTIFS",
    "AVERAGEIF",
    "AVERAGEIFS",
    "MINIFS",
    "MAXIFS",
    // Information (5)
    "ISBLANK",
    "ISNUMBER",
    "ISTEXT",
    "ISERROR",
    "ISNA",
];

/// Whether sheet tabs evaluate `name` (case-insensitive, `_xlfn.` prefixes ignored).
pub fn is_supported(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    let bare = upper
        .strip_prefix("_XLFN._XLWS.")
        .or_else(|| upper.strip_prefix("_XLFN."))
        .or_else(|| upper.strip_prefix("_XLWS."))
        .unwrap_or(&upper);
    SHEET_FUNCTIONS.contains(&bare)
}

/// What the whitelist decided for one input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Not a formula, or a formula IronCalc may evaluate as typed.
    Allowed,
    /// Calls a function Egret does not publish for sheet tabs (upper-case name).
    Unsupported(String),
    /// References the hidden sheet.
    HiddenRef,
}

impl Verdict {
    /// What IronCalc evaluates instead of the typed formula, and the sentence for `m`.
    pub fn substitute(&self) -> Option<(&'static str, String)> {
        match self {
            Verdict::Allowed => None,
            Verdict::Unsupported(name) => {
                Some(("=#NAME?", format!("Egret does not support {name} yet")))
            }
            Verdict::HiddenRef => Some((
                "=#REF!",
                "This formula refers to a sheet that does not exist".to_string(),
            )),
        }
    }
}

fn is_ident_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_' || c == '\\'
}

fn is_ident_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '.'
}

fn hidden(name: &str) -> bool {
    name.starts_with("__")
}

/// Check one cell input. Only inputs starting with `=` are formulas.
pub fn check(input: &str) -> Verdict {
    let Some(body) = input.strip_prefix('=') else {
        return Verdict::Allowed;
    };
    let chars: Vec<char> = body.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '"' {
            // String literal; `""` is an escaped quote.
            i += 1;
            while i < chars.len() {
                if chars[i] == '"' {
                    if chars.get(i + 1) == Some(&'"') {
                        i += 2;
                        continue;
                    }
                    break;
                }
                i += 1;
            }
            i += 1;
        } else if c == '\'' {
            // Quoted sheet name; `''` is an escaped quote.
            let mut name = String::new();
            i += 1;
            while i < chars.len() {
                if chars[i] == '\'' {
                    if chars.get(i + 1) == Some(&'\'') {
                        name.push('\'');
                        i += 2;
                        continue;
                    }
                    break;
                }
                name.push(chars[i]);
                i += 1;
            }
            i += 1;
            if hidden(&name) {
                return Verdict::HiddenRef;
            }
        } else if is_ident_start(c) {
            let start = i;
            while i < chars.len() && is_ident_char(chars[i]) {
                i += 1;
            }
            let ident: String = chars[start..i].iter().collect();
            match chars.get(i) {
                Some('(') if !is_supported(&ident) => {
                    return Verdict::Unsupported(ident.to_ascii_uppercase());
                }
                Some('!') if hidden(&ident) => return Verdict::HiddenRef,
                _ => {}
            }
        } else {
            i += 1;
        }
    }
    Verdict::Allowed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn published_list_matches_spec_section_8() {
        assert_eq!(SHEET_FUNCTIONS.len(), 64);
        let mut sorted = SHEET_FUNCTIONS.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), 64, "no duplicates");
    }

    #[test]
    fn refused_functions_are_unsupported_even_where_ironcalc_knows_them() {
        for (input, name) in [
            ("=WEBSERVICE(\"x\")", "WEBSERVICE"),
            ("=INDIRECT(\"A1\")", "INDIRECT"),
            ("=CELL(\"filename\")", "CELL"),
            ("=FILTER(A:A,B:B)", "FILTER"),
            ("=1+offset(A1,1,1)", "OFFSET"),
            ("=SUM(A1, HYPERLINK(\"u\"))", "HYPERLINK"),
            ("=_xlfn.LET(x,1,x)", "_XLFN.LET"),
        ] {
            assert_eq!(check(input), Verdict::Unsupported(name.into()), "{input}");
        }
        let (sub, m) = check("=INDIRECT(\"A1\")").substitute().unwrap();
        assert_eq!(sub, "=#NAME?");
        assert_eq!(m, "Egret does not support INDIRECT yet");
    }

    #[test]
    fn published_functions_and_plain_inputs_are_allowed() {
        for input in [
            "=SUM(A1:A3)",
            "=sumifs(B:B,A:A,\"x\")",
            "=_xlfn.XLOOKUP(1,A:A,B:B)",
            "=IF(TRUE,1,2)",
            "=Inputs!B2*2",
            "='My tab'!A1",
            "=A1+B1",
            "12",
            "abc",
            "'=INDIRECT(\"A1\")",
            "",
            "=\"INDIRECT(A1)\"",
            "=\"say \"\"CELL(x)\"\"\"",
            "=Sales[Revenue]",
        ] {
            assert_eq!(check(input), Verdict::Allowed, "{input}");
        }
    }

    #[test]
    fn the_hidden_sheet_is_not_addressable() {
        for input in ["=__x!A1", "=SUM(__x!A1:B2)", "='__x'!A1", "=__X!A1+1"] {
            assert_eq!(check(input), Verdict::HiddenRef, "{input}");
        }
        assert_eq!(check("=HiddenRef!A1"), Verdict::Allowed);
        assert_eq!(check("=HIDDEN_SHEET"), Verdict::Allowed);
        assert_eq!(Verdict::HiddenRef.substitute().unwrap().0, "=#REF!");
    }
}
