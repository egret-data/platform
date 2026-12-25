use crate::{
    formatter::{self, format::Formatted},
    locale::get_locale,
    types::NumFmt,
};

// The standard built-in number formats defined by ECMA-376 (§18.8.30), indexed by `numFmtId`
// so that `DEFAULT_NUM_FMTS[id]` is the format code for that built-in id. Ids 23–36 are
// reserved/undefined by the spec and resolve to "general". A workbook-defined `numFmt` always
// takes precedence over this table (see `get_num_fmt`), so this is only consulted for a
// referenced-but-undefined built-in id.
const DEFAULT_NUM_FMTS: &[&str] = &[
    "general",                                                              // 0
    "0",                                                                    // 1
    "0.00",                                                                 // 2
    "#,##0",                                                                // 3
    "#,##0.00",                                                             // 4
    "$#,##0_);($#,##0)",                                                    // 5
    "$#,##0_);[Red]($#,##0)",                                               // 6
    "$#,##0.00_);($#,##0.00)",                                              // 7
    "$#,##0.00_);[Red]($#,##0.00)",                                         // 8
    "0%",                                                                   // 9
    "0.00%",                                                                // 10
    "0.00E+00",                                                             // 11
    "# ?/?",                                                                // 12
    "# ??/??",                                                              // 13
    "mm-dd-yy",                                                             // 14
    "d-mmm-yy",                                                             // 15
    "d-mmm",                                                                // 16
    "mmm-yy",                                                               // 17
    "h:mm AM/PM",                                                           // 18
    "h:mm:ss AM/PM",                                                        // 19
    "h:mm",                                                                 // 20
    "h:mm:ss",                                                              // 21
    "m/d/yy h:mm",                                                          // 22
    "general",                                                              // 23 (reserved)
    "general",                                                              // 24 (reserved)
    "general",                                                              // 25 (reserved)
    "general",                                                              // 26 (reserved)
    "general",                                                              // 27 (reserved)
    "general",                                                              // 28 (reserved)
    "general",                                                              // 29 (reserved)
    "general",                                                              // 30 (reserved)
    "general",                                                              // 31 (reserved)
    "general",                                                              // 32 (reserved)
    "general",                                                              // 33 (reserved)
    "general",                                                              // 34 (reserved)
    "general",                                                              // 35 (reserved)
    "general",                                                              // 36 (reserved)
    "#,##0_);(#,##0)",                                                      // 37
    "#,##0_);[Red](#,##0)",                                                 // 38
    "#,##0.00_);(#,##0.00)",                                                // 39
    "#,##0.00_);[Red](#,##0.00)",                                           // 40
    "_(* #,##0_);_(* \\(#,##0\\);_(* \"-\"_);_(@_)",                        // 41
    "_(\"$\"* #,##0_);_(\"$\"* \\(#,##0\\);_(\"$\"* \"-\"_);_(@_)",         // 42
    "_(* #,##0.00_);_(* \\(#,##0.00\\);_(* \"-\"??_);_(@_)",                // 43
    "_(\"$\"* #,##0.00_);_(\"$\"* \\(#,##0.00\\);_(\"$\"* \"-\"??_);_(@_)", // 44
    "mm:ss",                                                                // 45
    "[h]:mm:ss",                                                            // 46
    "mmss.0",                                                               // 47
    "##0.0E+0",                                                             // 48
    "@",                                                                    // 49
];

pub fn get_default_num_fmt_id(num_fmt: &str) -> Option<i32> {
    for (index, default_num_fmt) in DEFAULT_NUM_FMTS.iter().enumerate() {
        if default_num_fmt == &num_fmt {
            return Some(index as i32);
        };
    }
    None
}

pub fn get_num_fmt(num_fmt_id: i32, num_fmts: &[NumFmt]) -> String {
    // Check if it defined
    for num_fmt in num_fmts {
        if num_fmt.num_fmt_id == num_fmt_id {
            return num_fmt.format_code.clone();
        }
    }
    // Return one of the default ones
    if num_fmt_id < DEFAULT_NUM_FMTS.len() as i32 {
        return DEFAULT_NUM_FMTS[num_fmt_id as usize].to_string();
    }
    // Return general
    DEFAULT_NUM_FMTS[0].to_string()
}

pub fn get_new_num_fmt_index(num_fmts: &[NumFmt]) -> i32 {
    let mut index = DEFAULT_NUM_FMTS.len() as i32;
    let mut found = true;
    while found {
        found = false;
        for num_fmt in num_fmts {
            if num_fmt.num_fmt_id == index {
                found = true;
                index += 1;
                break;
            }
        }
    }
    index
}

/// Reads a number written with digits: `12`, `-3.5`, `.5`, `1e5`.
///
/// It is `str::parse::<f64>` without its two surprises. That one also reads
/// the words "NaN", "inf" and "infinity", and it turns a number too large to
/// hold, like `1e400`, into infinity. In a spreadsheet none of those is a
/// number, they are text: what is read here is always a number one can count
/// with.
pub(crate) fn parse_finite_number(text: &str) -> Option<f64> {
    text.parse::<f64>().ok().filter(|number| number.is_finite())
}

pub fn to_precision(value: f64, precision: usize) -> f64 {
    if value.is_infinite() || value.is_nan() {
        return value;
    }
    to_precision_str(value, precision)
        .parse::<f64>()
        .unwrap_or({
            // TODO: do this in a way that does not require a possible error
            0.0
        })
}

/// It rounds a `f64` with `p` significant figures:
/// ```
///     use ironcalc_base::number_format;
///     assert_eq!(number_format::to_precision(0.1+0.2, 15), 0.3);
///     assert_eq!(number_format::to_excel_precision_str(0.1+0.2), "0.3");
/// ```
/// This intends to be equivalent to the js: `${parseFloat(value.toPrecision(precision)})`
/// See ([ecma](https://tc39.es/ecma262/#sec-number.prototype.toprecision)).
pub fn to_excel_precision_str(value: f64) -> String {
    to_precision_str(value, 15)
}

// EGRET PATCH (rc-numbers): stored formulas keep the exact double of a number literal.
thread_local! {
    static ROUND_TRIP_NUMBERS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Runs `f` with number literals written so they read back as the same double (see
/// [`to_formula_number_str`]). Used for the R1C1 text IronCalc stores and shares between cells;
/// formulas shown to people keep 15 significant digits.
pub(crate) fn with_round_trip_numbers<T>(f: impl FnOnce() -> T) -> T {
    struct Reset(bool);
    impl Drop for Reset {
        fn drop(&mut self) {
            ROUND_TRIP_NUMBERS.with(|c| c.set(self.0));
        }
    }
    let _reset = Reset(ROUND_TRIP_NUMBERS.with(|c| c.replace(true)));
    f()
}

/// A number literal in a formula: 15 significant digits, or inside [`with_round_trip_numbers`]
/// the fewest digits (15 to 17) that read back as the same double, `-0` included.
pub(crate) fn to_formula_number_str(value: f64) -> String {
    if !ROUND_TRIP_NUMBERS.with(std::cell::Cell::get) {
        return to_excel_precision_str(value);
    }
    for precision in 15..17 {
        let s = to_precision_str(value, precision);
        if s.parse::<f64>().map(f64::to_bits) == Ok(value.to_bits()) {
            return s;
        }
    }
    to_precision_str(value, 17)
}

pub fn to_excel_precision(value: f64, precision: usize) -> f64 {
    if !value.is_finite() {
        return value;
    }

    let s = format!("{:.*e}", precision.saturating_sub(1), value);
    s.parse::<f64>().unwrap_or(value)
}

pub fn to_precision_str(value: f64, precision: usize) -> String {
    if !value.is_finite() {
        if value.is_infinite() {
            return "inf".to_string();
        } else {
            return "NaN".to_string();
        }
    }

    let s = format!("{:.*e}", precision.saturating_sub(1), value);
    let parsed = s.parse::<f64>().unwrap_or(value);

    // I would love to use the std library. There is not a speed concern here
    // problem is it doesn't do the right thing
    // Also ryu is my favorite _modern_ algorithm
    let mut buffer = ryu::Buffer::new();
    let text = buffer.format(parsed);
    // The above algorithm converts 2 to 2.0 regrettably
    if let Some(stripped) = text.strip_suffix(".0") {
        return stripped.to_string();
    }
    text.to_string()
}

// EGRET PATCH (num-text): Excel's General number-to-text rule, used wherever a number becomes text.
/// Writes a number the way Excel turns it into text (`&`, CONCAT, LEN, LEFT, TEXTJOIN ...):
/// at most 15 significant digits; plain digits while the exponent is at most 19 and, below 1,
/// while `0.` plus the leading zeros and digits fit in 20 characters; otherwise `1.5E+20` /
/// `6.66666666666667E-08` (exponent sign always, at least two digits). `-0` and numbers below
/// the smallest normal double are `0`. Rule and examples: Apache POI `NumberToTextConverter`.
pub fn to_excel_text(value: f64) -> String {
    if !value.is_finite() {
        return format!("{value}");
    }
    if value.abs() < f64::MIN_POSITIVE {
        return "0".to_string();
    }
    // `d.dddddddddddddde<exp>`, rounded to 15 significant digits.
    let sci = format!("{:.14e}", value.abs());
    let (mantissa, exponent) = sci.split_once('e').unwrap_or((&sci, "0"));
    let mut exponent: i32 = exponent.parse().unwrap_or(0);
    let mut digits: String = mantissa.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.starts_with('0') {
        // Not reachable for a normal non-zero double; keeps the shape safe.
        digits = digits.trim_start_matches('0').to_string();
        exponent -= 1;
    }
    let digits = digits.trim_end_matches('0');
    let digits = if digits.is_empty() { "0" } else { digits };
    let count = digits.len() as i32;
    let scientific = exponent > 19 || (exponent < 0 && 2 + (-exponent - 1) + count > 20);
    let body = if scientific {
        let (first, rest) = digits.split_at(1);
        let sign = if exponent < 0 { '-' } else { '+' };
        let dot = if rest.is_empty() { "" } else { "." };
        format!("{first}{dot}{rest}E{sign}{:02}", exponent.abs())
    } else if exponent < 0 {
        format!("0.{}{digits}", "0".repeat((-exponent - 1) as usize))
    } else if count <= exponent + 1 {
        format!("{digits}{}", "0".repeat((exponent + 1 - count) as usize))
    } else {
        let (int, frac) = digits.split_at((exponent + 1) as usize);
        format!("{int}.{frac}")
    };
    if value < 0.0 {
        format!("-{body}")
    } else {
        body
    }
}

pub fn format_number(value: f64, format_code: &str, locale: &str) -> Formatted {
    let locale = match get_locale(locale) {
        Ok(l) => l,
        Err(_) => {
            return Formatted {
                text: "#ERROR!".to_owned(),
                color: None,
                error: Some("Invalid locale".to_string()),
            }
        }
    };
    formatter::format::format_number(value, format_code, locale)
}

#[cfg(test)]
mod tests {
    use super::*;

    // EGRET PATCH (text-round): halves round away from zero, on the 15-digit decimal form.
    #[test]
    fn formatted_halves_round_away_from_zero() {
        let rows: &[(f64, &str, &str)] = &[
            (2.5, "0", "3"),
            (-2.5, "0", "-3"),
            (-0.5, "0", "-1"),
            (-1.0, "0", "-1"),
            (-0.4, "0", "0"),
            (-2.25, "0.0", "-2.3"),
            (2.25, "0.0", "2.3"),
            (-0.125, "0.00", "-0.13"),
            (1.005, "0.00", "1.01"),
            (-2.675, "0.00", "-2.68"),
            (-1234.5, "#,##0", "-1,235"),
            (-1234567.5, "#,##0", "-1,234,568"),
            (-1234.25, "#,##0.0", "-1,234.3"),
            (0.125, "0%", "13%"),
        ];
        for (value, code, text) in rows {
            assert_eq!(format_number(*value, code, "en").text, *text, "{value} {code}");
        }
    }

    // EGRET PATCH (num-text): rows from Apache POI's NumberToTextConverter table (Excel's output).
    #[test]
    fn excel_text_matches_the_poi_table() {
        let rows: &[(f64, &str)] = &[
            (0.0, "0"),
            (-0.0, "0"),
            (1.0, "1"),
            (1.0001, "1.0001"),
            (7.56, "7.56"),
            (123.45678901234568, "123.456789012346"),
            (1.2345678901234568E-5, "1.23456789012346E-05"),
            (1.2345678901234567E-4, "0.000123456789012346"),
            (1.23456789E-5, "0.0000123456789"),
            (5.6789012345E-8, "0.000000056789012345"),
            (5.67890123456E-8, "5.67890123456E-08"),
            (9.999999999999123E-98, "9.99999999999912E-98"),
            (2.0E-50, "2E-50"),
            (1.2345678901234568E13, "12345678901234.6"),
            (1.2345678901234567E14, "123456789012346"),
            (1.2345678901234568E15, "1234567890123460"),
            (1.2345678901234567E19, "12345678901234600000"),
            (1.2345678901234568E20, "1.23456789012346E+20"),
            (-1.2345678901234568E20, "-1.23456789012346E+20"),
            (2.0E50, "2E+50"),
            (1.234999999999999E20, "1.235E+20"),
            (123499.9999999999, "123500"),
            (9.999999999999999E20, "1E+21"),
            (999999.9999999999, "1000000"),
            (9.999999999999999E-9, "0.00000001"),
            (9.999999999999999E-19, "0.000000000000000001"),
            (9.999999999999999E-20, "1E-19"),
            (-9.999999999999999E-19, "-0.000000000000000001"),
            (2.225073858507201E-308, "0"),
            (0.1 + 0.2, "0.3"),
            (1E15, "1000000000000000"),
            (1E-10, "0.0000000001"),
        ];
        for (value, text) in rows {
            assert_eq!(to_excel_text(*value), *text, "{value:e}");
        }
    }

    // The default table is indexed by `numFmtId`: `get_num_fmt(id, &[])` must return the
    // ECMA-376 §18.8.30 built-in code for that id.
    #[test]
    fn builtin_ids_map_to_the_ecma376_codes() {
        assert_eq!(get_num_fmt(0, &[]), "general");
        assert_eq!(get_num_fmt(5, &[]), "$#,##0_);($#,##0)");
        assert_eq!(get_num_fmt(8, &[]), "$#,##0.00_);[Red]($#,##0.00)");
        assert_eq!(get_num_fmt(11, &[]), "0.00E+00");
        assert_eq!(get_num_fmt(37, &[]), "#,##0_);(#,##0)");
        // id 39 is the one that produced `#VALUE!` in the wild (was "t0.00").
        assert_eq!(get_num_fmt(39, &[]), "#,##0.00_);(#,##0.00)");
        assert_eq!(
            get_num_fmt(44, &[]),
            "_(\"$\"* #,##0.00_);_(\"$\"* \\(#,##0.00\\);_(\"$\"* \"-\"??_);_(@_)"
        );
        assert_eq!(get_num_fmt(49, &[]), "@");
        // Reserved ids 23–36 resolve to "general".
        assert_eq!(get_num_fmt(25, &[]), "general");
        // Out-of-range falls back to "general" too.
        assert_eq!(get_num_fmt(500, &[]), "general");
    }

    // A workbook-defined `numFmt` still wins over the default table.
    #[test]
    fn workbook_defined_num_fmt_takes_precedence() {
        let defined = vec![NumFmt {
            num_fmt_id: 39,
            format_code: "FILE-OWN".to_string(),
        }];
        assert_eq!(get_num_fmt(39, &defined), "FILE-OWN");
    }

    // Every corrected built-in code must actually be formattable by IronCalc's own formatter
    // (a valid number must NOT come back as an error). This is what was broken: the old garbage
    // codes (e.g. "t0.00") made the formatter fail on valid numbers.
    //
    // Exception: id 47 (`mmss.0`, elapsed minutes:seconds.tenths) is the correct ECMA-376 code
    // but IronCalc's *formatter* does not yet parse that pattern — a separate formatter gap, not
    // a table bug (the old code at id 47 didn't render either). Kept correct in the table so a
    // future formatter fix makes it work; excluded from this render smoke-check.
    #[test]
    fn corrected_builtins_format_without_error() {
        let mut failures = Vec::new();
        for id in [
            5, 6, 7, 8, 11, 37, 38, 39, 40, 41, 42, 43, 44, 45, 46, 48, 49,
        ] {
            let code = get_num_fmt(id, &[]);
            let out = format_number(1234.5, &code, "en");
            if out.error.is_some() || out.text.contains("#VALUE!") || out.text.contains("#ERROR!") {
                failures.push((id, code, out.text, out.error));
            }
        }
        assert!(
            failures.is_empty(),
            "codes the formatter rejected: {failures:?}"
        );
    }

    // The specific regression: id 39 formats 175000 as a grouped 2-decimal number, not `#VALUE!`.
    #[test]
    fn id_39_formats_currency_value() {
        let out = format_number(175000.0, &get_num_fmt(39, &[]), "en");
        assert!(out.error.is_none());
        assert!(out.text.contains("175,000.00"), "got {:?}", out.text);
    }
}
