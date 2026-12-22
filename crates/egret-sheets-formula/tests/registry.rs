use egret_sheets_formula::registry::{self, Category, Path};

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
    let mut got: Vec<&str> = registry::all().iter().map(|d| d.name).collect();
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
        if !matches!(doc.name, "TODAY" | "NOW") {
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
    assert_eq!(registry::REFUSED.len(), REFUSED.len());
}

#[test]
fn lookups_are_case_insensitive() {
    assert_eq!(registry::lookup("sumifs").unwrap().name, "SUMIFS");
    assert_eq!(registry::lookup("SumIfs").unwrap().name, "SUMIFS");
    assert!(registry::is_refused("webservice"));
    assert!(registry::is_refused("Register.Id"));
    assert!(registry::lookup("nope").is_none());
}
