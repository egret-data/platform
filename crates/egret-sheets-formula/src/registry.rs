//! The published function list (spec §8): names, categories, paths and documentation.
//! This table is the single source for the editor autocomplete, the docs generator and the compilers.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Category {
    Math,
    Logic,
    Text,
    Date,
    Lookup,
    Aggregate,
    Info,
}

impl Category {
    pub fn as_str(self) -> &'static str {
        match self {
            Category::Math => "math",
            Category::Logic => "logic",
            Category::Text => "text",
            Category::Date => "date",
            Category::Lookup => "lookup",
            Category::Aggregate => "aggregate",
            Category::Info => "info",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Path {
    Data,
    Sheet,
}

impl Path {
    pub fn as_str(self) -> &'static str {
        match self {
            Path::Data => "data",
            Path::Sheet => "sheet",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArgDoc {
    pub name: &'static str,
    pub summary: &'static str,
    pub optional: bool,
    pub repeat: bool,
}

const fn req(name: &'static str, summary: &'static str) -> ArgDoc {
    ArgDoc {
        name,
        summary,
        optional: false,
        repeat: false,
    }
}
const fn opt(name: &'static str, summary: &'static str) -> ArgDoc {
    ArgDoc {
        name,
        summary,
        optional: true,
        repeat: false,
    }
}
const fn rep(name: &'static str, summary: &'static str) -> ArgDoc {
    ArgDoc {
        name,
        summary,
        optional: true,
        repeat: true,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FunctionDoc {
    pub name: &'static str,
    pub category: Category,
    pub syntax: &'static str,
    pub summary: &'static str,
    pub args: &'static [ArgDoc],
    pub paths: &'static [Path],
    pub notes: Option<&'static str>,
    pub docs_anchor: &'static str,
}

const BOTH: &[Path] = &[Path::Data, Path::Sheet];

const fn f(
    name: &'static str,
    category: Category,
    syntax: &'static str,
    summary: &'static str,
    args: &'static [ArgDoc],
    notes: Option<&'static str>,
) -> FunctionDoc {
    FunctionDoc {
        name,
        category,
        syntax,
        summary,
        args,
        paths: BOTH,
        notes,
        docs_anchor: name,
    }
}

use Category::*;

const NUMS: &[ArgDoc] = &[
    req("value1", "A number, column or range."),
    rep("value2", "More numbers, columns or ranges."),
];
const ONE_NUM: &[ArgDoc] = &[req("number", "The number.")];
const ROUND_ARGS: &[ArgDoc] = &[
    req("number", "The number to round."),
    req(
        "digits",
        "How many decimal places; negative rounds left of the point.",
    ),
];
const DATE1: &[ArgDoc] = &[req("date", "A date.")];
const ONE_VAL: &[ArgDoc] = &[req("value", "The value to test.")];
const TEXT1: &[ArgDoc] = &[req("text", "The text.")];
const COND_RANGE: &[ArgDoc] = &[
    req("criteria_range1", "The range to test."),
    req("criteria1", "The condition, such as \">10\" or \"east\"."),
    rep(
        "criteria_range2, criteria2",
        "More range and condition pairs.",
    ),
];

pub static FUNCTIONS: &[FunctionDoc] = &[
    // Math (12)
    f(
        "SUM",
        Math,
        "SUM(value1, [value2], …)",
        "Adds numbers.",
        NUMS,
        Some("On data tabs also takes a whole column such as Sales[Revenue]."),
    ),
    f(
        "AVERAGE",
        Math,
        "AVERAGE(value1, [value2], …)",
        "Average of the numbers.",
        NUMS,
        None,
    ),
    f(
        "MIN",
        Math,
        "MIN(value1, [value2], …)",
        "Smallest number.",
        NUMS,
        None,
    ),
    f(
        "MAX",
        Math,
        "MAX(value1, [value2], …)",
        "Largest number.",
        NUMS,
        None,
    ),
    f(
        "COUNT",
        Math,
        "COUNT(value1, [value2], …)",
        "Counts numbers.",
        NUMS,
        None,
    ),
    f(
        "COUNTA",
        Math,
        "COUNTA(value1, [value2], …)",
        "Counts values that are not empty.",
        NUMS,
        None,
    ),
    f(
        "ROUND",
        Math,
        "ROUND(number, digits)",
        "Rounds half away from zero.",
        ROUND_ARGS,
        None,
    ),
    f(
        "ROUNDUP",
        Math,
        "ROUNDUP(number, digits)",
        "Rounds away from zero.",
        ROUND_ARGS,
        None,
    ),
    f(
        "ROUNDDOWN",
        Math,
        "ROUNDDOWN(number, digits)",
        "Rounds toward zero.",
        ROUND_ARGS,
        None,
    ),
    f(
        "INT",
        Math,
        "INT(number)",
        "Rounds down to the nearest integer.",
        ONE_NUM,
        None,
    ),
    f("ABS", Math, "ABS(number)", "Absolute value.", ONE_NUM, None),
    f(
        "MOD",
        Math,
        "MOD(number, divisor)",
        "Remainder with the sign of the divisor.",
        &[
            req("number", "The dividend."),
            req("divisor", "The divisor."),
        ],
        None,
    ),
    // Logic (8)
    f(
        "IF",
        Logic,
        "IF(condition, then, [else])",
        "Returns one value if the condition is true, another if not.",
        &[
            req("condition", "The test."),
            req("then", "Value when true."),
            opt("else", "Value when false."),
        ],
        Some("Only the branch taken can raise an error."),
    ),
    f(
        "IFS",
        Logic,
        "IFS(condition1, value1, [condition2, value2], …)",
        "Returns the value of the first true condition.",
        &[
            req("condition1", "The first test."),
            req("value1", "Its value."),
            rep("condition2, value2", "More pairs."),
        ],
        None,
    ),
    f(
        "IFERROR",
        Logic,
        "IFERROR(value, value_if_error)",
        "Replaces any error with another value.",
        &[
            req("value", "The value to check."),
            req("value_if_error", "Used when value is an error."),
        ],
        None,
    ),
    f(
        "IFNA",
        Logic,
        "IFNA(value, value_if_na)",
        "Replaces #N/A with another value.",
        &[
            req("value", "The value to check."),
            req("value_if_na", "Used when value is #N/A."),
        ],
        None,
    ),
    f(
        "AND",
        Logic,
        "AND(logical1, [logical2], …)",
        "True when every argument is true.",
        &[
            req("logical1", "A condition."),
            rep("logical2", "More conditions."),
        ],
        None,
    ),
    f(
        "OR",
        Logic,
        "OR(logical1, [logical2], …)",
        "True when any argument is true.",
        &[
            req("logical1", "A condition."),
            rep("logical2", "More conditions."),
        ],
        None,
    ),
    f(
        "NOT",
        Logic,
        "NOT(logical)",
        "Reverses true and false.",
        &[req("logical", "A condition.")],
        None,
    ),
    f(
        "SWITCH",
        Logic,
        "SWITCH(expression, value1, result1, [value2, result2], …, [default])",
        "Matches a value against a list.",
        &[
            req("expression", "The value to match."),
            req("value1", "A value to compare."),
            req("result1", "Its result."),
            rep(
                "value2, result2, default",
                "More pairs and an optional default.",
            ),
        ],
        None,
    ),
    // Text (16)
    f(
        "LEFT",
        Text,
        "LEFT(text, [count])",
        "First characters of a text.",
        &[
            req("text", "The text."),
            opt("count", "How many characters; default 1."),
        ],
        None,
    ),
    f(
        "RIGHT",
        Text,
        "RIGHT(text, [count])",
        "Last characters of a text.",
        &[
            req("text", "The text."),
            opt("count", "How many characters; default 1."),
        ],
        None,
    ),
    f(
        "MID",
        Text,
        "MID(text, start, count)",
        "Characters from the middle of a text.",
        &[
            req("text", "The text."),
            req("start", "First character, 1-based."),
            req("count", "How many characters."),
        ],
        None,
    ),
    f(
        "LEN",
        Text,
        "LEN(text)",
        "Number of characters.",
        TEXT1,
        None,
    ),
    f(
        "TRIM",
        Text,
        "TRIM(text)",
        "Removes extra spaces.",
        TEXT1,
        None,
    ),
    f("UPPER", Text, "UPPER(text)", "Upper case.", TEXT1, None),
    f("LOWER", Text, "LOWER(text)", "Lower case.", TEXT1, None),
    f(
        "PROPER",
        Text,
        "PROPER(text)",
        "Capitalises each word.",
        TEXT1,
        None,
    ),
    f(
        "CONCAT",
        Text,
        "CONCAT(text1, [text2], …)",
        "Joins texts.",
        &[req("text1", "A text."), rep("text2", "More texts.")],
        None,
    ),
    f(
        "CONCATENATE",
        Text,
        "CONCATENATE(text1, [text2], …)",
        "Joins texts.",
        &[req("text1", "A text."), rep("text2", "More texts.")],
        None,
    ),
    f(
        "TEXTJOIN",
        Text,
        "TEXTJOIN(delimiter, ignore_empty, text1, [text2], …)",
        "Joins texts with a delimiter.",
        &[
            req("delimiter", "Put between texts."),
            req("ignore_empty", "TRUE skips empty values."),
            req("text1", "A text."),
            rep("text2", "More texts."),
        ],
        Some("On data tabs joins row values only."),
    ),
    f(
        "SUBSTITUTE",
        Text,
        "SUBSTITUTE(text, old, new, [instance])",
        "Replaces text.",
        &[
            req("text", "The text."),
            req("old", "Text to find."),
            req("new", "Replacement."),
            opt("instance", "Which occurrence; default all."),
        ],
        None,
    ),
    f(
        "FIND",
        Text,
        "FIND(find, within, [start])",
        "Position of a text, case-sensitive.",
        &[
            req("find", "Text to find."),
            req("within", "Text to search."),
            opt("start", "Where to start, 1-based."),
        ],
        None,
    ),
    f(
        "SEARCH",
        Text,
        "SEARCH(find, within, [start])",
        "Position of a text, ignoring case; supports * ? ~.",
        &[
            req("find", "Text to find."),
            req("within", "Text to search."),
            opt("start", "Where to start, 1-based."),
        ],
        None,
    ),
    f(
        "TEXT",
        Text,
        "TEXT(value, format)",
        "Formats a value as text.",
        &[
            req("value", "The value."),
            req(
                "format",
                "A format code such as \"0.00\" or \"yyyy-mm-dd\".",
            ),
        ],
        Some("Other format codes work on sheet tabs only."),
    ),
    f(
        "VALUE",
        Text,
        "VALUE(text)",
        "Converts text to a number.",
        TEXT1,
        None,
    ),
    // Date (11)
    f(
        "DATE",
        Date,
        "DATE(year, month, day)",
        "Builds a date.",
        &[
            req("year", "Year."),
            req("month", "Month; overflow carries into the year."),
            req("day", "Day; overflow carries into the month."),
        ],
        None,
    ),
    f("YEAR", Date, "YEAR(date)", "Year of a date.", DATE1, None),
    f(
        "MONTH",
        Date,
        "MONTH(date)",
        "Month of a date.",
        DATE1,
        None,
    ),
    f("DAY", Date, "DAY(date)", "Day of a date.", DATE1, None),
    f(
        "TODAY",
        Date,
        "TODAY()",
        "Today's date in the workspace time zone.",
        &[],
        Some("On data tabs: the session read time."),
    ),
    f(
        "NOW",
        Date,
        "NOW()",
        "Current date and time.",
        &[],
        Some("On data tabs: the session read time."),
    ),
    f(
        "EOMONTH",
        Date,
        "EOMONTH(date, months)",
        "Last day of the month, some months away.",
        &[req("date", "A date."), req("months", "Months to add.")],
        None,
    ),
    f(
        "EDATE",
        Date,
        "EDATE(date, months)",
        "The same day, some months away.",
        &[req("date", "A date."), req("months", "Months to add.")],
        None,
    ),
    f(
        "DATEDIF",
        Date,
        "DATEDIF(start, end, unit)",
        "Difference between dates.",
        &[
            req("start", "Start date."),
            req("end", "End date."),
            req("unit", "Y, M, D, MD, YM or YD."),
        ],
        None,
    ),
    f(
        "WEEKDAY",
        Date,
        "WEEKDAY(date, [type])",
        "Day of the week as a number.",
        &[req("date", "A date."), opt("type", "1, 2, 3 or 11 to 17.")],
        None,
    ),
    f(
        "DAYS",
        Date,
        "DAYS(end, start)",
        "Days between two dates.",
        &[req("end", "End date."), req("start", "Start date.")],
        None,
    ),
    // Lookup (4)
    f(
        "XLOOKUP",
        Lookup,
        "XLOOKUP(lookup, lookup_array, return_array, [if_not_found], [match_mode], [search_mode])",
        "Finds a value and returns the matching one.",
        &[
            req("lookup", "The value to find."),
            req("lookup_array", "Where to look."),
            req("return_array", "What to return."),
            opt("if_not_found", "Returned when nothing matches."),
            opt("match_mode", "0, -1, 1 or 2."),
            opt("search_mode", "1 or -1."),
        ],
        Some("On data tabs: exact match against another data tab."),
    ),
    f(
        "VLOOKUP",
        Lookup,
        "VLOOKUP(lookup, table, column, [approximate])",
        "Looks down the first column.",
        &[
            req("lookup", "The value to find."),
            req("table", "The range."),
            req("column", "Which column to return."),
            opt("approximate", "FALSE for exact match."),
        ],
        Some("On data tabs: exact match (FALSE or 0) in a one-column range, column 1."),
    ),
    f(
        "INDEX",
        Lookup,
        "INDEX(range, row, [column])",
        "Value at a position.",
        &[
            req("range", "The range."),
            req("row", "Row number."),
            opt("column", "Column number."),
        ],
        Some("On data tabs only as INDEX(T[c], MATCH(x, T[k], 0))."),
    ),
    f(
        "MATCH",
        Lookup,
        "MATCH(lookup, range, [type])",
        "Position of a value.",
        &[
            req("lookup", "The value to find."),
            req("range", "Where to look."),
            opt("type", "0 exact, 1 or -1 sorted."),
        ],
        None,
    ),
    // Conditional aggregates (8)
    f(
        "SUMIF",
        Aggregate,
        "SUMIF(range, criteria, [sum_range])",
        "Adds values that meet a condition.",
        &[
            req("range", "The range to test."),
            req("criteria", "The condition."),
            opt("sum_range", "What to add."),
        ],
        None,
    ),
    f(
        "SUMIFS",
        Aggregate,
        "SUMIFS(sum_range, criteria_range1, criteria1, …)",
        "Adds values that meet all conditions.",
        &[
            req("sum_range", "What to add."),
            req("criteria_range1", "The range to test."),
            req("criteria1", "The condition."),
            rep("criteria_range2, criteria2", "More pairs."),
        ],
        None,
    ),
    f(
        "COUNTIF",
        Aggregate,
        "COUNTIF(range, criteria)",
        "Counts values that meet a condition.",
        &[
            req("range", "The range to test."),
            req("criteria", "The condition."),
        ],
        None,
    ),
    f(
        "COUNTIFS",
        Aggregate,
        "COUNTIFS(criteria_range1, criteria1, …)",
        "Counts rows that meet all conditions.",
        COND_RANGE,
        None,
    ),
    f(
        "AVERAGEIF",
        Aggregate,
        "AVERAGEIF(range, criteria, [average_range])",
        "Averages values that meet a condition.",
        &[
            req("range", "The range to test."),
            req("criteria", "The condition."),
            opt("average_range", "What to average."),
        ],
        None,
    ),
    f(
        "AVERAGEIFS",
        Aggregate,
        "AVERAGEIFS(average_range, criteria_range1, criteria1, …)",
        "Averages values that meet all conditions.",
        &[
            req("average_range", "What to average."),
            req("criteria_range1", "The range to test."),
            req("criteria1", "The condition."),
            rep("criteria_range2, criteria2", "More pairs."),
        ],
        None,
    ),
    f(
        "MINIFS",
        Aggregate,
        "MINIFS(min_range, criteria_range1, criteria1, …)",
        "Smallest value that meets all conditions.",
        &[
            req("min_range", "What to compare."),
            req("criteria_range1", "The range to test."),
            req("criteria1", "The condition."),
            rep("criteria_range2, criteria2", "More pairs."),
        ],
        None,
    ),
    f(
        "MAXIFS",
        Aggregate,
        "MAXIFS(max_range, criteria_range1, criteria1, …)",
        "Largest value that meets all conditions.",
        &[
            req("max_range", "What to compare."),
            req("criteria_range1", "The range to test."),
            req("criteria1", "The condition."),
            rep("criteria_range2, criteria2", "More pairs."),
        ],
        None,
    ),
    // Information (5)
    f(
        "ISBLANK",
        Info,
        "ISBLANK(value)",
        "True when the value is empty.",
        ONE_VAL,
        None,
    ),
    f(
        "ISNUMBER",
        Info,
        "ISNUMBER(value)",
        "True when the value is a number.",
        ONE_VAL,
        None,
    ),
    f(
        "ISTEXT",
        Info,
        "ISTEXT(value)",
        "True when the value is text.",
        ONE_VAL,
        None,
    ),
    f(
        "ISERROR",
        Info,
        "ISERROR(value)",
        "True when the value is any error.",
        ONE_VAL,
        None,
    ),
    f(
        "ISNA",
        Info,
        "ISNA(value)",
        "True when the value is #N/A.",
        ONE_VAL,
        None,
    ),
];

/// Functions refused on both paths (`#NAME?`): they reach outside the workbook or are dynamic (spec §8).
pub static REFUSED: &[&str] = &[
    "WEBSERVICE",
    "FILTERXML",
    "HYPERLINK",
    "INFO",
    "CELL",
    "INDIRECT",
    "OFFSET",
    "RTD",
    "CALL",
    "REGISTER.ID",
    "IMAGE",
    "FILTER",
    "SORT",
    "UNIQUE",
    "SEQUENCE",
    "LET",
    "LAMBDA",
];

pub fn all() -> &'static [FunctionDoc] {
    FUNCTIONS
}

/// Case-insensitive lookup.
pub fn lookup(name: &str) -> Option<&'static FunctionDoc> {
    FUNCTIONS
        .iter()
        .find(|d| d.name.eq_ignore_ascii_case(name.trim()))
}

pub fn is_published(name: &str) -> bool {
    lookup(name).is_some()
}

/// Case-insensitive; refused names are never published.
pub fn is_refused(name: &str) -> bool {
    REFUSED.iter().any(|r| r.eq_ignore_ascii_case(name.trim()))
}

/// `(min, max)` argument counts from the argument docs; `max` is `None` when the last argument repeats.
pub fn arity(doc: &FunctionDoc) -> (usize, Option<usize>) {
    let min = doc.args.iter().filter(|a| !a.optional).count();
    let max = if doc.args.iter().any(|a| a.repeat) {
        None
    } else {
        Some(doc.args.len())
    };
    (min, max)
}
