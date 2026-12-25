//! G6 T3a: lookup, date and text. Functions move from [`PENDING`] to [`FUNCTIONS`] only when their golden cases
//! pass (plan G6 T3); one that fails is refused as `Differs` instead (16 of the 57, listed in `REFUSED`).
//! Cells only, like G6 T1: IronCalc evaluates them and a table column refuses them.

use super::Category::*;
use super::{c, opt, rep, req, FunctionDoc};

pub(super) static FUNCTIONS: &[FunctionDoc] = &[
    c(
        "CEILING",
        Math,
        "CEILING(number, significance)",
        "Rounds the number up, away from zero, to a multiple of significance.",
        &[
            req("number", "The number to round."),
            req(
                "significance",
                "The multiple to round to; same sign as the number unless the number is negative.",
            ),
        ],
    ),
    c(
        "CEILING.MATH",
        Math,
        "CEILING.MATH(number, [significance], [mode])",
        "Rounds the number up to the nearest integer or multiple of significance.",
        &[
            req("number", "The number to round."),
            opt("significance", "The multiple to round to; 1 when left out."),
            opt(
                "mode",
                "For a negative number, non-zero rounds away from zero.",
            ),
        ],
    ),
    c(
        "CEILING.PRECISE",
        Math,
        "CEILING.PRECISE(number, [significance])",
        "Rounds the number up to a multiple of significance, whatever the signs.",
        &[
            req("number", "The number to round."),
            opt("significance", "The multiple to round to; 1 when left out."),
        ],
    ),
    c(
        "ISO.CEILING",
        Math,
        "ISO.CEILING(number, [significance])",
        "Rounds the number up to a multiple of significance, whatever the signs.",
        &[
            req("number", "The number to round."),
            opt("significance", "The multiple to round to; 1 when left out."),
        ],
    ),
    c(
        "FLOOR",
        Math,
        "FLOOR(number, significance)",
        "Rounds the number down, toward zero, to a multiple of significance.",
        &[
            req("number", "The number to round."),
            req(
                "significance",
                "The multiple to round to; same sign as the number unless the number is negative.",
            ),
        ],
    ),
    c(
        "FLOOR.MATH",
        Math,
        "FLOOR.MATH(number, [significance], [mode])",
        "Rounds the number down to the nearest integer or multiple of significance.",
        &[
            req("number", "The number to round."),
            opt("significance", "The multiple to round to; 1 when left out."),
            opt(
                "mode",
                "For a negative number, non-zero rounds toward zero.",
            ),
        ],
    ),
    c(
        "FLOOR.PRECISE",
        Math,
        "FLOOR.PRECISE(number, [significance])",
        "Rounds the number down to a multiple of significance, whatever the signs.",
        &[
            req("number", "The number to round."),
            opt("significance", "The multiple to round to; 1 when left out."),
        ],
    ),
    c(
        "MROUND",
        Math,
        "MROUND(number, multiple)",
        "Rounds the number to the nearest multiple.",
        &[
            req("number", "The number to round."),
            req(
                "multiple",
                "The multiple to round to, with the same sign as the number.",
            ),
        ],
    ),
    c(
        "BASE",
        Math,
        "BASE(number, radix, [min_length])",
        "Writes a whole number in another base as text.",
        &[
            req("number", "A whole number of at least 0."),
            req("radix", "The base, from 2 to 36."),
            opt(
                "min_length",
                "Pads the text with leading zeros to this length.",
            ),
        ],
    ),
    c(
        "ROMAN",
        Math,
        "ROMAN(number, [form])",
        "Writes a number from 0 to 3999 in Roman numerals.",
        &[
            req("number", "The number to write."),
            opt(
                "form",
                "0 for classic numerals up to 4 for the most concise.",
            ),
        ],
    ),
    c(
        "MULTINOMIAL",
        Math,
        "MULTINOMIAL(number1, [number2], ...)",
        "The factorial of the sum divided by the product of the factorials.",
        &[
            req("number1", "A number of at least 0, or a range."),
            rep("number2", "More numbers or ranges."),
        ],
    ),
    c(
        "SUMPRODUCT",
        Math,
        "SUMPRODUCT(array1, [array2], ...)",
        "Multiplies matching items of the arrays and adds up the products.",
        &[
            req("array1", "A range or array; text and blanks count as 0."),
            rep("array2", "More ranges or arrays of the same size."),
        ],
    ),
    c(
        "CHOOSE",
        Lookup,
        "CHOOSE(index_num, value1, [value2], ...)",
        "Picks one value from the list by its position.",
        &[
            req("index_num", "The position, from 1."),
            req("value1", "The first value."),
            rep("value2", "More values."),
        ],
    ),
    c(
        "COLUMN",
        Lookup,
        "COLUMN([reference])",
        "The column number of a reference.",
        &[opt(
            "reference",
            "A cell or range; the formula's own cell when left out.",
        )],
    ),
    c(
        "COLUMNS",
        Lookup,
        "COLUMNS(array)",
        "The number of columns in a range or array.",
        &[req("array", "A range or array.")],
    ),
    c(
        "ROW",
        Lookup,
        "ROW([reference])",
        "The row number of a reference.",
        &[opt(
            "reference",
            "A cell or range; the formula's own cell when left out.",
        )],
    ),
    c(
        "ROWS",
        Lookup,
        "ROWS(array)",
        "The number of rows in a range or array.",
        &[req("array", "A range or array.")],
    ),
    c(
        "ADDRESS",
        Lookup,
        "ADDRESS(row_num, column_num, [abs_num], [a1], [sheet_text])",
        "Builds a cell address as text from a row and a column number.",
        &[
            req("row_num", "The row number."),
            req("column_num", "The column number."),
            opt(
                "abs_num",
                "1 absolute (default), 2 absolute row, 3 absolute column, 4 relative.",
            ),
            opt("a1", "TRUE (default) for A1 style, FALSE for R1C1."),
            opt("sheet_text", "A sheet name to put in front."),
        ],
    ),
    c(
        "XMATCH",
        Lookup,
        "XMATCH(lookup_value, lookup_array, [match_mode], [search_mode])",
        "The position of a value in a range or array.",
        &[
            req("lookup_value", "The value to find."),
            req("lookup_array", "The range or array to search."),
            opt(
                "match_mode",
                "0 exact (default), -1 or 1 next smaller or larger, 2 wildcards.",
            ),
            opt(
                "search_mode",
                "1 first to last (default), -1 last to first, 2 or -2 binary search.",
            ),
        ],
    ),
    c(
        "ERROR.TYPE",
        Info,
        "ERROR.TYPE(error_val)",
        "A number for the kind of error, or #N/A when the value is not an error.",
        &[req("error_val", "The value to check.")],
    ),
    c(
        "ISFORMULA",
        Info,
        "ISFORMULA(reference)",
        "True when the referenced cell holds a formula.",
        &[req("reference", "A cell reference.")],
    ),
    c(
        "ISREF",
        Info,
        "ISREF(value)",
        "True when the value is a reference.",
        &[req("value", "The value to check.")],
    ),
    c(
        "TYPE",
        Info,
        "TYPE(value)",
        "1 for a number, 2 text, 4 logical, 16 error, 64 array.",
        &[req("value", "The value to check.")],
    ),
    c(
        "REPT",
        Text,
        "REPT(text, number_times)",
        "Repeats the text a number of times.",
        &[
            req("text", "The text to repeat."),
            req(
                "number_times",
                "How many times; the result holds at most 32,767 characters.",
            ),
        ],
    ),
    c(
        "REPLACE",
        Text,
        "REPLACE(old_text, start_num, num_chars, new_text)",
        "Replaces part of the text, chosen by position, with new text.",
        &[
            req("old_text", "The text to change."),
            req(
                "start_num",
                "The position of the first character to replace, from 1.",
            ),
            req("num_chars", "How many characters to replace."),
            req("new_text", "The text to put in."),
        ],
    ),
    c(
        "CHAR",
        Text,
        "CHAR(number)",
        "The character with this code, 1 to 255, in the Windows character set.",
        &[req("number", "A code from 1 to 255.")],
    ),
    c(
        "CODE",
        Text,
        "CODE(text)",
        "The code of the first character, in the Windows character set.",
        &[req("text", "The text.")],
    ),
    c(
        "ENCODEURL",
        Text,
        "ENCODEURL(text)",
        "The text with URL-unsafe characters percent-encoded.",
        &[req("text", "The text to encode.")],
    ),
    c(
        "DATEVALUE",
        Date,
        "DATEVALUE(date_text)",
        "Turns a date written as text into a date.",
        &[req("date_text", "A date as text, such as \"2024-03-01\".")],
    ),
    c(
        "TIMEVALUE",
        Date,
        "TIMEVALUE(time_text)",
        "Turns a time written as text into a fraction of a day.",
        &[req("time_text", "A time as text, such as \"6:35 PM\".")],
    ),
    c(
        "DAYS360",
        Date,
        "DAYS360(start_date, end_date, [method])",
        "The days between two dates on a 360-day year.",
        &[
            req("start_date", "The first date."),
            req("end_date", "The last date."),
            opt(
                "method",
                "FALSE (default) for the US method, TRUE for the European one.",
            ),
        ],
    ),
    c(
        "ISOWEEKNUM",
        Date,
        "ISOWEEKNUM(date)",
        "The ISO week number of the date; weeks start on Monday.",
        &[req("date", "The date.")],
    ),
    c(
        "YEARFRAC",
        Date,
        "YEARFRAC(start_date, end_date, [basis])",
        "The fraction of a year between two dates.",
        &[
            req("start_date", "The first date."),
            req("end_date", "The last date."),
            opt(
                "basis",
                "0 US 30/360 (default), 1 actual/actual, 2 actual/360, 3 actual/365, 4 European 30/360.",
            ),
        ],
    ),
    c(
        "NETWORKDAYS",
        Date,
        "NETWORKDAYS(start_date, end_date, [holidays])",
        "The working days between two dates, both included, skipping weekends and holidays.",
        &[
            req("start_date", "The first date."),
            req("end_date", "The last date; before the first gives a negative count."),
            opt("holidays", "A range or array of dates to skip."),
        ],
    ),
    c(
        "NETWORKDAYS.INTL",
        Date,
        "NETWORKDAYS.INTL(start_date, end_date, [weekend], [holidays])",
        "The working days between two dates, with a chosen weekend.",
        &[
            req("start_date", "The first date."),
            req("end_date", "The last date; before the first gives a negative count."),
            opt(
                "weekend",
                "1 to 7 or 11 to 17, or seven 0/1 characters from Monday such as \"0000011\".",
            ),
            opt("holidays", "A range or array of dates to skip."),
        ],
    ),
    c(
        "WORKDAY",
        Date,
        "WORKDAY(start_date, days, [holidays])",
        "The date a number of working days before or after the start date.",
        &[
            req("start_date", "The date to count from."),
            req("days", "Working days to move; negative counts back."),
            opt("holidays", "A range or array of dates to skip."),
        ],
    ),
    c(
        "WORKDAY.INTL",
        Date,
        "WORKDAY.INTL(start_date, days, [weekend], [holidays])",
        "The date a number of working days away, with a chosen weekend.",
        &[
            req("start_date", "The date to count from."),
            req("days", "Working days to move; negative counts back."),
            opt(
                "weekend",
                "1 to 7 or 11 to 17, or seven 0/1 characters from Monday such as \"0000011\".",
            ),
            opt("holidays", "A range or array of dates to skip."),
        ],
    ),
];

/// Waiting for golden cases: LibreOffice, the golden oracle, does not have these, so their cases need
/// `hand.tsv` rows from Microsoft's function pages first.
pub(super) static PENDING: &[&str] = &["ECMA.CEILING", "PERCENTOF", "ARRAYTOTEXT", "VALUETOTEXT"];
