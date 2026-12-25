use egret_sheets_formula::registry::{self, Category, Path, RefusedReason};
use egret_sheets_formula::{parse, Column, ColumnSchema, ParseContext, SqlType};

/// Spec §8, verbatim.
const MATH: &[&str] = &[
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
];
const LOGIC: &[&str] = &["IF", "IFS", "IFERROR", "IFNA", "AND", "OR", "NOT", "SWITCH"];
const TEXT: &[&str] = &[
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
];
const DATE: &[&str] = &[
    "DATE", "YEAR", "MONTH", "DAY", "TODAY", "NOW", "EOMONTH", "EDATE", "DATEDIF", "WEEKDAY",
    "DAYS",
];
const LOOKUP: &[&str] = &["XLOOKUP", "VLOOKUP", "INDEX", "MATCH"];
const AGGREGATE: &[&str] = &[
    "SUMIF",
    "SUMIFS",
    "COUNTIF",
    "COUNTIFS",
    "AVERAGEIF",
    "AVERAGEIFS",
    "MINIFS",
    "MAXIFS",
];
const INFO: &[&str] = &["ISBLANK", "ISNUMBER", "ISTEXT", "ISERROR", "ISNA"];
const REFUSED: &[&str] = &[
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

fn expected() -> Vec<(&'static str, Category)> {
    let groups: [(&[&str], Category); 7] = [
        (MATH, Category::Math),
        (LOGIC, Category::Logic),
        (TEXT, Category::Text),
        (DATE, Category::Date),
        (LOOKUP, Category::Lookup),
        (AGGREGATE, Category::Aggregate),
        (INFO, Category::Info),
    ];
    groups
        .iter()
        .flat_map(|(names, cat)| names.iter().map(move |n| (*n, *cat)))
        .collect()
}

#[test]
fn registry_has_exactly_the_64_names_of_spec_section_8() {
    let expected = expected();
    assert_eq!(expected.len(), 64);
    let mut got: Vec<&str> = registry::all()
        .iter()
        .filter(|d| d.paths.contains(&Path::Data))
        .map(|d| d.name)
        .collect();
    let mut want: Vec<&str> = expected.iter().map(|(n, _)| *n).collect();
    got.sort_unstable();
    want.sort_unstable();
    assert_eq!(got, want);
}

#[test]
fn categories_and_paths_match_the_spec() {
    for (name, cat) in expected() {
        let doc = registry::lookup(name).unwrap_or_else(|| panic!("{name} missing"));
        assert_eq!(doc.category, cat, "{name}");
        assert_eq!(doc.paths, &[Path::Data, Path::Sheet], "{name}");
    }
}

#[test]
fn every_entry_is_documented() {
    for doc in registry::all() {
        assert!(
            !doc.syntax.is_empty() && doc.syntax.starts_with(doc.name),
            "{} syntax",
            doc.name
        );
        assert!(!doc.summary.is_empty(), "{} summary", doc.name);
        assert!(!doc.docs_anchor.is_empty(), "{} anchor", doc.name);
        if !doc.syntax.ends_with("()") {
            assert!(
                !doc.args.is_empty(),
                "{} needs at least one argument doc",
                doc.name
            );
        }
        for a in doc.args {
            assert!(
                !a.name.is_empty() && !a.summary.is_empty(),
                "{} arg docs",
                doc.name
            );
        }
    }
    // The two zero-argument functions say so in their syntax.
    assert_eq!(registry::lookup("TODAY").unwrap().syntax, "TODAY()");
}

#[test]
fn refused_functions_are_refused_and_never_published() {
    for name in REFUSED {
        assert!(registry::is_refused(name), "{name} must be refused");
        assert!(
            registry::lookup(name).is_none(),
            "{name} must not be published"
        );
    }
    assert!(!registry::is_refused("SUM"));
}

#[test]
fn lookups_are_case_insensitive() {
    assert_eq!(registry::lookup("sumifs").unwrap().name, "SUMIFS");
    assert_eq!(registry::lookup("SumIfs").unwrap().name, "SUMIFS");
    assert!(registry::is_refused("webservice"));
    assert!(registry::is_refused("Register.Id"));
    assert!(registry::lookup("nope").is_none());
}

/// The 73 functions G6 T1 opens (LCM was refused by the G6 join audit) on the sheet path only (plan "Functions", "Safe now").
const SAFE: &[&str] = &[
    "TRUE",
    "FALSE",
    "XOR",
    "PI",
    "SIGN",
    "SQRT",
    "SQRTPI",
    "POWER",
    "EXP",
    "LN",
    "LOG",
    "LOG10",
    "TRUNC",
    "EVEN",
    "ODD",
    "QUOTIENT",
    "PRODUCT",
    "SUMSQ",
    "GCD",
    "FACT",
    "FACTDOUBLE",
    "COMBIN",
    "COMBINA",
    "DEGREES",
    "RADIANS",
    "SIN",
    "COS",
    "TAN",
    "COT",
    "SEC",
    "CSC",
    "SINH",
    "COSH",
    "TANH",
    "COTH",
    "SECH",
    "CSCH",
    "ASIN",
    "ACOS",
    "ATAN",
    "ATAN2",
    "ACOT",
    "ASINH",
    "ACOSH",
    "ATANH",
    "ACOTH",
    "EXACT",
    "UNICHAR",
    "UNICODE",
    "CLEAN",
    "ISERR",
    "ISEVEN",
    "ISODD",
    "ISLOGICAL",
    "ISNONTEXT",
    "NA",
    "TIME",
    "HOUR",
    "MINUTE",
    "SECOND",
    "MEDIAN",
    "LARGE",
    "SMALL",
    "COUNTBLANK",
    "BITAND",
    "BITOR",
    "BITXOR",
    "BITLSHIFT",
    "BITRSHIFT",
    "DELTA",
    "GESTEP",
    "N",
    "T",
];

fn ironcalc_names() -> Vec<&'static str> {
    include_str!("fixtures/ironcalc_0_9_1_functions.txt")
        .lines()
        .filter(|l| !l.starts_with('#') && !l.is_empty())
        .collect()
}

#[test]
fn the_fixture_lists_497_distinct_ironcalc_functions() {
    let names = ironcalc_names();
    assert_eq!(names.len(), 497);
    let mut sorted = names.clone();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(sorted.len(), 497, "no duplicates");
}

#[test]
fn sql_path_stays_at_64() {
    let n = registry::all()
        .iter()
        .filter(|d| d.paths.contains(&Path::Data))
        .count();
    assert_eq!(n, 64);
    for name in SAFE {
        assert!(!registry::is_published(name, Path::Data), "{name} on SQL");
    }
}

#[test]
fn the_safe_functions_are_published_in_cells_only() {
    assert_eq!(SAFE.len(), 73);
    // G6 join audit: LCM([@Qty],4) with a blank Qty gives 4; Excel counts the blank as 0, so 0.
    assert_eq!(
        registry::refused_reason("LCM"),
        Some(RefusedReason::Differs)
    );
    for name in SAFE {
        let doc = registry::lookup(name).unwrap_or_else(|| panic!("{name} missing"));
        assert_eq!(doc.paths, &[Path::Sheet], "{name}");
        assert!(registry::is_published(name, Path::Sheet), "{name}");
    }
    let sheet: Vec<&str> = registry::all()
        .iter()
        .filter(|d| d.paths == [Path::Sheet])
        .map(|d| d.name)
        .collect();
    assert_eq!(
        sheet.len(),
        SAFE.len() + COMMON.len() + ENGINEERING.len() + FINANCIAL.len() + STATISTICS.len(),
        "{sheet:?}"
    );
}

/// G6 T3a: the common functions whose golden cases pass; the other 20 of the 57 are refused or pending.
const COMMON: &[&str] = &[
    "CEILING",
    "CEILING.MATH",
    "CEILING.PRECISE",
    "ISO.CEILING",
    "FLOOR",
    "FLOOR.MATH",
    "FLOOR.PRECISE",
    "MROUND",
    "BASE",
    "ROMAN",
    "MULTINOMIAL",
    "SUMPRODUCT",
    "CHOOSE",
    "COLUMN",
    "COLUMNS",
    "ROW",
    "ROWS",
    "ADDRESS",
    "XMATCH",
    "ERROR.TYPE",
    "ISFORMULA",
    "ISREF",
    "TYPE",
    "REPT",
    "REPLACE",
    "CHAR",
    "CODE",
    "ENCODEURL",
    "DATEVALUE",
    "TIMEVALUE",
    "DAYS360",
    "ISOWEEKNUM",
    "YEARFRAC",
    "NETWORKDAYS",
    "NETWORKDAYS.INTL",
    "WORKDAY",
    "WORKDAY.INTL",
];

#[test]
fn the_common_functions_are_published_in_cells_only_and_the_rest_refused_or_pending() {
    assert_eq!(COMMON.len(), 37);
    for name in COMMON {
        let doc = registry::lookup(name).unwrap_or_else(|| panic!("{name} missing"));
        assert_eq!(doc.paths, &[Path::Sheet], "{name}");
    }
    for name in ["HLOOKUP", "TEXTAFTER", "WEEKNUM", "SUMX2MY2"] {
        assert_eq!(
            registry::refused_reason(name),
            Some(RefusedReason::Differs),
            "{name}"
        );
    }
    let pending: Vec<&str> = registry::pending().collect();
    for name in ["ECMA.CEILING", "PERCENTOF", "ARRAYTOTEXT", "VALUETOTEXT"] {
        assert!(pending.contains(&name), "{name} pending");
    }
}

/// G6 T3d: the engineering and database functions whose golden cases pass; the other 22 of the 59 are refused.
const ENGINEERING: &[&str] = &[
    "BESSELJ",
    "BESSELY",
    "BIN2DEC",
    "BIN2HEX",
    "BIN2OCT",
    "DEC2BIN",
    "DEC2HEX",
    "DEC2OCT",
    "HEX2BIN",
    "HEX2DEC",
    "HEX2OCT",
    "OCT2BIN",
    "OCT2DEC",
    "OCT2HEX",
    "IMAGINARY",
    "IMARGUMENT",
    "IMCONJUGATE",
    "IMREAL",
    "IMCOS",
    "IMCOSH",
    "IMSEC",
    "IMSECH",
    "IMSIN",
    "IMSINH",
    "IMDIV",
    "IMSUB",
    "DAVERAGE",
    "DCOUNT",
    "DCOUNTA",
    "DMAX",
    "DMIN",
    "DPRODUCT",
    "DSTDEV",
    "DSTDEVP",
    "DSUM",
    "DVAR",
    "DVARP",
];

/// G6 T3d: refused as `Differs`, each with its failing case in `REFUSED`.
const ENGINEERING_REFUSED: &[&str] = &[
    "BESSELI",
    "BESSELK",
    "ERF",
    "ERF.PRECISE",
    "ERFC",
    "ERFC.PRECISE",
    "COMPLEX",
    "IMABS",
    "IMCOT",
    "IMCSC",
    "IMCSCH",
    "IMEXP",
    "IMLN",
    "IMLOG10",
    "IMLOG2",
    "IMPOWER",
    "IMPRODUCT",
    "IMSQRT",
    "IMSUM",
    "CONVERT",
    "DGET",
    "IMTAN",
];

#[test]
fn the_engineering_functions_are_published_in_cells_only_and_the_rest_refused() {
    assert_eq!(ENGINEERING.len() + ENGINEERING_REFUSED.len(), 59);
    for name in ENGINEERING {
        let doc = registry::lookup(name).unwrap_or_else(|| panic!("{name} missing"));
        assert_eq!(doc.paths, &[Path::Sheet], "{name}");
    }
    for name in ENGINEERING_REFUSED {
        assert_eq!(
            registry::refused_reason(name),
            Some(RefusedReason::Differs),
            "{name}"
        );
    }
    let pending: Vec<&str> = registry::pending().collect();
    for name in ENGINEERING.iter().chain(ENGINEERING_REFUSED) {
        assert!(!pending.contains(name), "{name} still pending");
    }
}

/// G6 T3c: the finance functions whose golden cases pass; of the other 28 of the 55, 26 are refused (six since the
/// G6 QA round: PRICE, YIELD and four coupon functions) and 2 pending.
const FINANCIAL: &[&str] = &[
    "AMORDEGRC",
    "AMORLINC",
    "COUPNUM",
    "DB",
    "DDB",
    "DISC",
    "DOLLARDE",
    "DOLLARFR",
    "EFFECT",
    "FV",
    "INTRATE",
    "IPMT",
    "IRR",
    "ISPMT",
    "MIRR",
    "NOMINAL",
    "NPER",
    "NPV",
    "PDURATION",
    "PMT",
    "PPMT",
    "PRICEDISC",
    "PRICEMAT",
    "PV",
    "RATE",
    "RECEIVED",
    "RRI",
    "SLN",
    "SYD",
    "VDB",
    "XIRR",
    "XNPV",
    "YIELDDISC",
    "YIELDMAT",
];

/// G6 T3c: refused as `Differs`, each with its failing case in `REFUSED`.
const FINANCIAL_REFUSED: &[&str] = &[
    "ACCRINT",
    "ACCRINTM",
    "COUPDAYSNC",
    "COUPDAYBS",
    "COUPDAYS",
    "COUPNCD",
    "COUPPCD",
    "PRICE",
    "YIELD",
    "CUMIPMT",
    "CUMPRINC",
    "DURATION",
    "MDURATION",
    "FVSCHEDULE",
    "ODDLPRICE",
    "ODDLYIELD",
    "TBILLEQ",
    "TBILLPRICE",
    "TBILLYIELD",
];

#[test]
fn the_financial_functions_are_published_in_cells_only_and_the_rest_refused_or_pending() {
    let pending: Vec<&str> = registry::pending().collect();
    let still = ["ODDFPRICE", "ODDFYIELD"];
    assert_eq!(FINANCIAL.len() + FINANCIAL_REFUSED.len() + still.len(), 55);
    for name in FINANCIAL {
        let doc = registry::lookup(name).unwrap_or_else(|| panic!("{name} missing"));
        assert_eq!(doc.paths, &[Path::Sheet], "{name}");
        assert_eq!(doc.category, Category::Financial, "{name}");
    }
    for name in FINANCIAL_REFUSED {
        assert_eq!(
            registry::refused_reason(name),
            Some(RefusedReason::Differs),
            "{name}"
        );
    }
    for name in FINANCIAL.iter().chain(FINANCIAL_REFUSED) {
        assert!(!pending.contains(name), "{name} still pending");
    }
    for name in still {
        assert!(pending.contains(&name), "{name} pending");
    }
}

/// G6 T3b: the statistics functions whose golden cases pass; 38 of the 124 are refused and one is pending.
const STATISTICS: &[&str] = &[
    "AVERAGEA",
    "MAXA",
    "MINA",
    "GEOMEAN",
    "HARMEAN",
    "TRIMMEAN",
    "KURT",
    "SKEW",
    "MODE.SNGL",
    "PERCENTILE.EXC",
    "PERCENTILE.INC",
    "PERCENTRANK.EXC",
    "PERCENTRANK.INC",
    "QUARTILE.EXC",
    "QUARTILE.INC",
    "RANK.AVG",
    "RANK.EQ",
    "CORREL",
    "COVARIANCE.P",
    "COVARIANCE.S",
    "PEARSON",
    "RSQ",
    "SLOPE",
    "INTERCEPT",
    "STEYX",
    "FORECAST",
    "FORECAST.LINEAR",
    "STANDARDIZE",
    "PERMUTATIONA",
    "BINOM.DIST",
    "BINOM.INV",
    "CHISQ.DIST",
    "CHISQ.DIST.RT",
    "CHISQ.INV",
    "CHISQ.INV.RT",
    "CONFIDENCE.NORM",
    "EXPON.DIST",
    "F.TEST",
    "FISHER",
    "FISHERINV",
    "GAMMA",
    "GAMMA.INV",
    "GAUSS",
    "HYPGEOM.DIST",
    "LOGNORM.DIST",
    "LOGNORM.INV",
    "NEGBINOM.DIST",
    "NORM.DIST",
    "NORM.INV",
    "NORM.S.DIST",
    "NORM.S.INV",
    "PHI",
    "POISSON.DIST",
    "T.DIST.2T",
    "T.DIST.RT",
    "T.TEST",
    "WEIBULL.DIST",
    "Z.TEST",
    "HYPGEOMDIST",
    "LOGNORMDIST",
    "NEGBINOMDIST",
    "NORMSDIST",
    "TDIST",
    "BINOMDIST",
    "CHIDIST",
    "CHIINV",
    "CONFIDENCE",
    "COVAR",
    "CRITBINOM",
    "EXPONDIST",
    "FTEST",
    "GAMMAINV",
    "LOGINV",
    "MODE",
    "NORMDIST",
    "NORMINV",
    "NORMSINV",
    "PERCENTILE",
    "PERCENTRANK",
    "POISSON",
    "QUARTILE",
    "RANK",
    "TTEST",
    "WEIBULL",
    "ZTEST",
];

#[test]
fn the_statistics_functions_are_published_in_cells_only_and_the_rest_refused_or_pending() {
    assert_eq!(STATISTICS.len(), 85);
    for name in STATISTICS {
        let doc = registry::lookup(name).unwrap_or_else(|| panic!("{name} missing"));
        assert_eq!(doc.paths, &[Path::Sheet], "{name}");
    }
    for name in ["STDEV.S", "VAR.S", "SKEW.P", "F.DIST", "T.INV", "BETA.DIST"] {
        assert_eq!(
            registry::refused_reason(name),
            Some(RefusedReason::Differs),
            "{name}"
        );
    }
    let pending: Vec<&str> = registry::pending().collect();
    assert!(
        pending.contains(&"BINOM.DIST.RANGE"),
        "BINOM.DIST.RANGE pending"
    );
}

#[test]
fn every_ironcalc_function_is_classified_once() {
    let pending: Vec<&str> = registry::pending().collect();
    for name in ironcalc_names() {
        let published = registry::is_published(name, Path::Sheet);
        let pending = pending.contains(&name);
        let refused = registry::refused_reason(name).is_some();
        assert_eq!(
            u8::from(published) + u8::from(pending) + u8::from(refused),
            1,
            "{name}: published {published}, pending {pending}, refused {refused}"
        );
    }
    // Nothing is published, pending or refused that IronCalc does not have, except the
    // network functions, refused by name.
    let names = ironcalc_names();
    for d in registry::all() {
        assert!(
            names.contains(&d.name),
            "{} is not an IronCalc function",
            d.name
        );
    }
    for p in registry::pending() {
        assert!(
            names.contains(&p),
            "pending {p} is not an IronCalc function"
        );
    }
    for (name, why) in registry::refused() {
        assert!(
            names.contains(name) || *why == RefusedReason::Network,
            "refused {name} is not an IronCalc function"
        );
    }
}

#[test]
fn counts_per_group_are_the_plans() {
    let names = ironcalc_names();
    let published = names
        .iter()
        .filter(|n| registry::is_published(n, Path::Sheet))
        .count();
    assert_eq!(published, 330);
    assert_eq!(registry::pending().count(), 7);
    let reasons = |r: RefusedReason| registry::refused().filter(|(_, w)| *w == r).count();
    assert_eq!(reasons(RefusedReason::Spill), 28);
    assert_eq!(reasons(RefusedReason::Names), 9);
    assert_eq!(reasons(RefusedReason::Volatile), 3);
    assert_eq!(reasons(RefusedReason::Reference), 8);
    assert_eq!(reasons(RefusedReason::NotImplemented), 4);
    assert_eq!(reasons(RefusedReason::Differs), 108);
    assert_eq!(reasons(RefusedReason::Network), 6);
    assert_eq!(registry::refused().count(), 166);
}

#[test]
fn refused_reasons_have_a_sentence() {
    assert_eq!(
        registry::refused_reason("RAND"),
        Some(RefusedReason::Volatile)
    );
    assert_eq!(
        registry::refused_reason("regextest"),
        Some(RefusedReason::Differs)
    );
    assert_eq!(
        registry::refused_reason("_xlfn.LET"),
        Some(RefusedReason::Names)
    );
    assert_eq!(
        registry::refused_reason("WEBSERVICE"),
        Some(RefusedReason::Network)
    );
    assert_eq!(registry::refused_reason("MEDIAN"), None);
    for (_, r) in registry::refused() {
        assert!(!r.as_str().is_empty());
    }
}

#[test]
fn lowercase_and_xlfn_prefix_resolve() {
    assert_eq!(registry::lookup("median").unwrap().name, "MEDIAN");
    assert_eq!(registry::lookup("_xlfn.XOR").unwrap().name, "XOR");
    assert_eq!(registry::lookup("_XLFN._XLWS.xor").unwrap().name, "XOR");
    assert!(registry::is_published("_xlfn.xor", Path::Sheet));
    assert!(!registry::is_published("_xlfn.xor", Path::Data));
    assert!(registry::is_published("sum", Path::Data));
}

#[test]
fn is_published_reads_the_path() {
    assert!(registry::is_published("MEDIAN", Path::Sheet));
    assert!(!registry::is_published("MEDIAN", Path::Data));
    assert!(registry::is_published("SUM", Path::Sheet));
    assert!(registry::is_published("SUM", Path::Data));
    assert!(registry::is_published("BESSELJ", Path::Sheet));
    assert!(!registry::is_published("BESSELJ", Path::Data));
    assert!(registry::is_published("PMT", Path::Sheet));
    assert!(!registry::is_published("PMT", Path::Data));
    assert!(!registry::is_published("ODDFPRICE", Path::Sheet), "pending");
    assert!(!registry::is_published("RAND", Path::Sheet), "refused");
}

fn data_schema() -> ColumnSchema {
    ColumnSchema::new(vec![
        Column::new("Amount", SqlType::Double),
        Column::new("x", SqlType::Double),
    ])
}

fn parse_data(
    formula: &str,
) -> Result<egret_sheets_formula::ast::Ast, egret_sheets_formula::FormulaError> {
    let schema = data_schema();
    parse(
        formula,
        &ParseContext {
            schema: &schema,
            tables: &[],
        },
    )
}

#[test]
fn cell_only_function_in_a_table_column_says_so() {
    let e = parse_data("=MEDIAN([@Amount])").unwrap_err();
    assert_eq!(e.code().as_str(), "#NAME?");
    assert_eq!(e.reason().as_str(), "cells_only");
    assert_eq!(
        e.to_string(),
        "MEDIAN works in cells only, not in a table column"
    );
    assert_eq!(e.encoded(), "#NAME?|cells_only|MEDIAN");
    assert_eq!(e.span(), Some((1, 7)));
    for f in [
        "=PI()+[@x]",
        "=PI()+[x]",
        "=TRUE()",
        "=median(1,2)",
        "=IF([@x]>0,SQRT([@x]),0)",
    ] {
        let e = parse_data(f).unwrap_err();
        assert_eq!(e.reason().as_str(), "cells_only", "{f}: {e}");
    }
    // Unknown and refused functions keep their own sentence.
    let e = parse_data("=REGEXTEST([@x],\"x\")").unwrap_err();
    assert_eq!(e.to_string(), "Egret does not support REGEXTEST yet");
    // A cells-only name inside a string is text, and the SQL functions still compile.
    assert!(parse_data("=\"MEDIAN(1)\"").is_ok());
    assert!(parse_data("=SUM([@x],1)").is_ok());
}

#[test]
fn bare_true_and_false_stay_literals_on_the_sql_path() {
    // `=TRUE` is the boolean literal on both paths; only the call `TRUE()` is a function.
    assert!(parse_data("=TRUE").is_ok());
    assert!(parse_data("=IF(FALSE,1,2)").is_ok());
}
