//! The published function list (spec §8): names, categories, paths and documentation.
//! This table is the single source for the editor autocomplete, the docs generator and the compilers.
//!
//! Every function IronCalc 0.9.1 has is in exactly one of three places
//! (`tests/registry.rs::every_ironcalc_function_is_classified_once`): published here, pending
//! its golden cases (each batch file's `PENDING`, emptied by G6 T3a–T3d), or refused with a
//! reason ([`REFUSED`]). Only [`core`]'s 64 run on the SQL path (D6); everything else is
//! evaluated in cells only and never reaches a table column or the data-tab lift.

mod cells;
mod common;
mod core;
mod engineering;
mod financial;
mod statistical;

use std::sync::LazyLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Category {
    Math,
    Logic,
    Text,
    Date,
    Lookup,
    Aggregate,
    Info,
    Statistical,
    Financial,
    Engineering,
    Database,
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
            Category::Statistical => "statistical",
            Category::Financial => "financial",
            Category::Engineering => "engineering",
            Category::Database => "database",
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

pub(super) const fn req(name: &'static str, summary: &'static str) -> ArgDoc {
    ArgDoc {
        name,
        summary,
        optional: false,
        repeat: false,
    }
}
pub(super) const fn opt(name: &'static str, summary: &'static str) -> ArgDoc {
    ArgDoc {
        name,
        summary,
        optional: true,
        repeat: false,
    }
}
pub(super) const fn rep(name: &'static str, summary: &'static str) -> ArgDoc {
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
const SHEET: &[Path] = &[Path::Sheet];

pub(super) const fn f(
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

/// A function evaluated in cells only (IronCalc): never compiled to SQL.
pub(super) const fn c(
    name: &'static str,
    category: Category,
    syntax: &'static str,
    summary: &'static str,
    args: &'static [ArgDoc],
) -> FunctionDoc {
    FunctionDoc {
        name,
        category,
        syntax,
        summary,
        args,
        paths: SHEET,
        notes: None,
        docs_anchor: name,
    }
}

/// Why a function stays refused (`#NAME?` "Egret does not support … yet") on both paths.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefusedReason {
    /// Its result spills over several cells, which the grid would not show.
    Spill,
    /// It defines names or functions, which the whitelist and the table rewrite do not read.
    Names,
    /// Its value changes between two evaluations of the same data.
    Volatile,
    /// It builds a reference or reads outside the cell values.
    Reference,
    /// IronCalc 0.9.1 answers `#N/IMPL!`.
    NotImplemented,
    /// IronCalc's result differs from Excel's.
    Differs,
    /// It reaches the network; IronCalc does not have it, refused by name.
    Network,
}

impl RefusedReason {
    pub fn as_str(self) -> &'static str {
        match self {
            RefusedReason::Spill => "spill",
            RefusedReason::Names => "names",
            RefusedReason::Volatile => "volatile",
            RefusedReason::Reference => "reference",
            RefusedReason::NotImplemented => "not_implemented",
            RefusedReason::Differs => "differs",
            RefusedReason::Network => "network",
        }
    }
}

/// Functions refused on both paths, with the reason (plan G6 "Functions", "Refused").
pub static REFUSED: &[(&str, RefusedReason)] = &[
    ("FILTER", RefusedReason::Spill),
    ("SORT", RefusedReason::Spill),
    ("SORTBY", RefusedReason::Spill),
    ("UNIQUE", RefusedReason::Spill),
    ("SEQUENCE", RefusedReason::Spill),
    ("TRANSPOSE", RefusedReason::Spill),
    ("MMULT", RefusedReason::Spill),
    ("MINVERSE", RefusedReason::Spill),
    ("MUNIT", RefusedReason::Spill),
    ("FREQUENCY", RefusedReason::Spill),
    ("GROWTH", RefusedReason::Spill),
    ("TREND", RefusedReason::Spill),
    ("LINEST", RefusedReason::Spill),
    ("LOGEST", RefusedReason::Spill),
    ("MODE.MULT", RefusedReason::Spill),
    ("TEXTSPLIT", RefusedReason::Spill),
    ("CHOOSECOLS", RefusedReason::Spill),
    ("CHOOSEROWS", RefusedReason::Spill),
    ("EXPAND", RefusedReason::Spill),
    ("HSTACK", RefusedReason::Spill),
    ("VSTACK", RefusedReason::Spill),
    ("WRAPCOLS", RefusedReason::Spill),
    ("WRAPROWS", RefusedReason::Spill),
    ("TAKE", RefusedReason::Spill),
    ("DROP", RefusedReason::Spill),
    ("TOCOL", RefusedReason::Spill),
    ("TOROW", RefusedReason::Spill),
    ("TRIMRANGE", RefusedReason::Spill),
    ("LET", RefusedReason::Names),
    ("LAMBDA", RefusedReason::Names),
    ("BYCOL", RefusedReason::Names),
    ("BYROW", RefusedReason::Names),
    ("MAP", RefusedReason::Names),
    ("REDUCE", RefusedReason::Names),
    ("SCAN", RefusedReason::Names),
    ("MAKEARRAY", RefusedReason::Names),
    ("ISOMITTED", RefusedReason::Names),
    ("RAND", RefusedReason::Volatile),
    ("RANDBETWEEN", RefusedReason::Volatile),
    ("RANDARRAY", RefusedReason::Volatile),
    ("INDIRECT", RefusedReason::Reference),
    ("OFFSET", RefusedReason::Reference),
    ("CELL", RefusedReason::Reference),
    ("INFO", RefusedReason::Reference),
    ("SHEET", RefusedReason::Reference),
    ("SHEETS", RefusedReason::Reference),
    ("FORMULATEXT", RefusedReason::Reference),
    ("HYPERLINK", RefusedReason::Reference),
    ("FORECAST.ETS", RefusedReason::NotImplemented),
    ("FORECAST.ETS.CONFINT", RefusedReason::NotImplemented),
    ("FORECAST.ETS.SEASONALITY", RefusedReason::NotImplemented),
    ("FORECAST.ETS.STAT", RefusedReason::NotImplemented),
    ("REGEXEXTRACT", RefusedReason::Differs),
    ("REGEXREPLACE", RefusedReason::Differs),
    ("REGEXTEST", RefusedReason::Differs),
    ("SUBTOTAL", RefusedReason::Differs),
    ("FINDB", RefusedReason::Differs),
    ("LEFTB", RefusedReason::Differs),
    ("LENB", RefusedReason::Differs),
    ("MIDB", RefusedReason::Differs),
    ("REPLACEB", RefusedReason::Differs),
    ("RIGHTB", RefusedReason::Differs),
    ("SEARCHB", RefusedReason::Differs),
    ("ASC", RefusedReason::Differs),
    // G6 T3a: IronCalc 0.9.1 differs from Excel's documented result (case id, IronCalc, Excel).
    ("ARABIC", RefusedReason::Differs), // ARABIC(blank): #VALUE!, 0
    ("DECIMAL", RefusedReason::Differs), // DECIMAL(blank,16): #VALUE!, 0
    ("AREAS", RefusedReason::Differs),  // AREAS((B2:D4,E5,F6:I9)): #ERROR!, 3; AREAS(1): 1, #VALUE!
    ("HLOOKUP", RefusedReason::Differs), // row_index_num 0: #REF!, #VALUE!
    ("LOOKUP", RefusedReason::Differs), // LOOKUP("x",{1,2}): 2, #N/A
    ("MDETERM", RefusedReason::Differs), // a blank cell: 0, #VALUE!
    // G6 join audit: LCM([@Qty],4) with Qty blank: 4, 0 (Excel counts a blank cell as 0).
    ("LCM", RefusedReason::Differs),
    ("SERIESSUM", RefusedReason::Differs), // x blank: #NUM!, 0; a text coefficient: 2, #VALUE!
    ("SUMX2MY2", RefusedReason::Differs),  // {1,"a",3},{1,1,1}: 7, 8 (pairs with text are skipped)
    ("SUMX2PY2", RefusedReason::Differs),  // {1,"a",3},{1,1,1}: 13, 12
    ("SUMXMY2", RefusedReason::Differs),   // {1,"a",3},{1,1,1}: 5, 4
    ("DOLLAR", RefusedReason::Differs),    // DOLLAR(1,128): a 128-decimal text, #VALUE!
    ("FIXED", RefusedReason::Differs),     // FIXED(1,128): a 128-decimal text, #VALUE!
    ("NUMBERVALUE", RefusedReason::Differs), // NUMBERVALUE(" 3 000 "): #VALUE!, 3000
    ("TEXTAFTER", RefusedReason::Differs), // an omitted instance_num: #VALUE!
    ("TEXTBEFORE", RefusedReason::Differs), // an omitted instance_num: #VALUE!
    ("WEEKNUM", RefusedReason::Differs),   // g6_weeknum_03 WEEKNUM(DATE(2024,12,30),1): 53, 1
    // G6 T3d: IronCalc 0.9.1 differs from Excel (case id, IronCalc, Excel or the exact value).
    ("BESSELI", RefusedReason::Differs), // BESSELI(30,2): 730436904437.174, 730436828561.38
    ("BESSELK", RefusedReason::Differs), // BESSELK(1.5,1): 0.277387803632259, 0.277387803602702
    ("ERF", RefusedReason::Differs),     // ERF(0.745): 0.707928920071303, 0.707928920095738
    ("ERF.PRECISE", RefusedReason::Differs), // ERF.PRECISE(-0.5): -0.520499877763654, -0.520499877813047
    ("ERFC", RefusedReason::Differs),        // ERFC(0.5): 0.479500122236346, 0.479500122186953
    ("ERFC.PRECISE", RefusedReason::Differs), // ERFC.PRECISE(0.5): 0.479500122236346, 0.479500122186953
    ("COMPLEX", RefusedReason::Differs), // COMPLEX(1E20,-1E-20): "100000000000000000000-1E-20i", "1E+20-1E-20i"
    ("IMABS", RefusedReason::Differs),   // IMABS(""): 0, an error (unverified in Excel)
    ("IMCOT", RefusedReason::Differs),   // IMCOT(0): "inf", #NUM!
    ("IMCSC", RefusedReason::Differs),   // IMCSC(0): "NaNNaNi", #NUM!
    ("IMCSCH", RefusedReason::Differs),  // IMCSCH(0): "NaNNaNi", #NUM!
    ("IMEXP", RefusedReason::Differs),   // IMEXP("710"): "infNaNi", #NUM!
    ("IMLN", RefusedReason::Differs),    // IMLN(0): "-inf", #NUM!
    ("IMLOG10", RefusedReason::Differs), // IMLOG10(0): "-inf", #NUM!
    ("IMLOG2", RefusedReason::Differs),  // IMLOG2(0): "-inf", #NUM!
    ("IMPOWER", RefusedReason::Differs), // IMPOWER("i",2): "-1+0.000000000000000122464679914735i", E notation
    ("IMPRODUCT", RefusedReason::Differs), // IMPRODUCT("i"): #ERROR!, "i"
    ("IMSQRT", RefusedReason::Differs), // IMSQRT("-4"): "0.000000000000000122464679914735+2i", "2i" in LibreOffice
    ("IMSUM", RefusedReason::Differs),  // IMSUM("1+i"): #ERROR!, "1+i"
    ("CONVERT", RefusedReason::Differs), // CONVERT(68,"F","C"): 19.65, 20
    ("DGET", RefusedReason::Differs), // DGET on a blank matched field: 0, #VALUE! in LibreOffice (Excel unverified)
    ("IMTAN", RefusedReason::Differs), // IMTAN(blank): "0", #VALUE! in LibreOffice; no source for Excel's blank
    // G6 T3c: IronCalc 0.9.1 differs from LibreOffice or Excel (case id, IronCalc, LibreOffice).
    ("ACCRINT", RefusedReason::Differs), // ACCRINT(2023-11-30,2024-2-29,2024-8-31,0.05,1000,4,0): 37.5, 37.6388888888889
    ("ACCRINTM", RefusedReason::Differs), // ACCRINTM(2024-1-31,2024-2-29,0.1,1000,0): 8.05555555555556, 7.77777777777778
    ("COUPDAYSNC", RefusedReason::Differs), // COUPDAYSNC(2024-3-15,2024-8-31,4,4): 75, 74
    // G6 QA round: IronCalc walks the coupon dates back from maturity one step at a time, so a maturity on
    // the 29th or 30th drifts to the 28th after a February (COUPPCD(2020-9-1,2026-8-30,2,0): 2020-8-28,
    // 2020-8-30). PRICE and YIELD also differ for a February-end coupon in basis 0 and for one coupon left,
    // where Microsoft's pages do not settle the day count (PRICE(44074,46081,0.0575,0.08,100,1,0):
    // 90.2424499146314; LibreOffice agrees, 30/360 counted the other way gives 90.2385141395347).
    ("COUPDAYBS", RefusedReason::Differs), // COUPDAYBS(2020-9-1,2026-8-30,2,1): 4, 2
    ("COUPDAYS", RefusedReason::Differs),  // same coupon period as COUPDAYBS
    ("COUPNCD", RefusedReason::Differs),   // same coupon walk as COUPPCD
    ("COUPPCD", RefusedReason::Differs),   // COUPPCD(2020-9-1,2026-8-30,2,0): 44071, 44073
    ("PRICE", RefusedReason::Differs), // PRICE(2024-3-15,2024-8-31,0.05,0.06,100,2,1): 99.5476104720819, 99.5508466574467
    ("YIELD", RefusedReason::Differs), // YIELD(44074,46081,0.0575,90.23851413953469,100,1,0): 0.0800097333707172, 0.0800097333707174
    ("CUMIPMT", RefusedReason::Differs), // CUMIPMT(0.09/12,360,125000,1.5,12.5,0): -10277.8428811283, -11215.3428811283
    ("CUMPRINC", RefusedReason::Differs), // CUMPRINC(0.09/12,360,125000,1.5,12.5,0): -785.718101862426, -853.996373043423
    ("DURATION", RefusedReason::Differs), // DURATION(2008-1-1,2016-1-1,0.08,0.09,2,2): 5.99377495554519, 6.11044162221185
    ("MDURATION", RefusedReason::Differs), // MDURATION(2008-1-1,2016-1-1,0.08,0.09,2,2): 5.73566981391884, 5.84731255714053
    ("FVSCHEDULE", RefusedReason::Differs), // FVSCHEDULE(1000,{0.09;TRUE} in cells): 1090, 2180
    ("ODDLPRICE", RefusedReason::Differs), // ODDLPRICE(2008-2-7,2008-6-15,2007-10-15,0.0375,0.0405,100,2,1): 99.8791676815291, 99.8759395207386
    ("ODDLYIELD", RefusedReason::Differs), // ODDLYIELD(2008-4-20,2008-6-15,2007-12-24,0.0375,99.875,100,2,2): 0.045179885491872, 0.0450384151187782
    ("TBILLEQ", RefusedReason::Differs), // TBILLEQ(2024-1-31,2024-12-31,0.05): 0.0525399345404416, 0.0531372834473723
    ("TBILLPRICE", RefusedReason::Differs), // TBILLPRICE(2024-1-31,2024-12-31,0.05): 95.3472222222222, 95.4027777777778
    ("TBILLYIELD", RefusedReason::Differs), // TBILLYIELD(2024-1-31,2024-12-31,95): 0.0565593087195601, 0.0572428048974399
    // G6 T3b: IronCalc 0.9.1 differs from Excel's documented result (case, IronCalc, Excel).
    ("STDEV.S", RefusedReason::Differs), // STDEV.S(1,TRUE,3): 1.4142, 1.1547 (a typed TRUE is ignored)
    ("STDEV", RefusedReason::Differs),   // STDEV(1,TRUE,3): 1.4142, 1.1547
    ("VAR.S", RefusedReason::Differs),   // VAR.S(1,TRUE,3): 2, 1.3333; VAR.S(1,"3",5): 8, 4
    ("VAR", RefusedReason::Differs),     // VAR(1,TRUE,3): 2, 1.3333
    ("STDEV.P", RefusedReason::Differs), // STDEV.P(1,TRUE,3): 1, 0.9428
    ("STDEVP", RefusedReason::Differs),  // STDEVP(1,TRUE,3): 1, 0.9428
    ("VAR.P", RefusedReason::Differs),   // VAR.P(1,TRUE,3): 1, 0.8889
    ("VARP", RefusedReason::Differs),    // VARP(1,TRUE,3): 1, 0.8889
    ("STDEVA", RefusedReason::Differs), // STDEVA(1,"3",5): 2.8284, 2; STDEVA(1,TRUE,3): 1.4142, 1.1547
    ("VARA", RefusedReason::Differs),   // VARA(1,"3",5): 8, 4
    ("STDEVPA", RefusedReason::Differs), // STDEVPA(1,TRUE,3): 1, 0.9428
    ("VARPA", RefusedReason::Differs),  // VARPA(1,TRUE,3): 1, 0.8889
    ("AVEDEV", RefusedReason::Differs), // AVEDEV(1,TRUE,3): 1, 0.8889
    ("DEVSQ", RefusedReason::Differs),  // DEVSQ(1,TRUE,3): 2, 2.6667
    ("SKEW.P", RefusedReason::Differs), // SKEW.P(1,2): 0, #DIV/0!
    ("PROB", RefusedReason::Differs), // PROB({0,1,2,3},{0.2,0.3,0.1,0.4},3,1): 0, 0.8 (LibreOffice; Excel undocumented)
    ("CHISQ.TEST", RefusedReason::Differs), // CHISQ.TEST(Z1:Z3,Z1:Z3) on blank cells: 1, an error
    ("CHITEST", RefusedReason::Differs), // CHITEST(Z1:Z3,Z1:Z3) on blank cells: 1, an error
    ("F.DIST", RefusedReason::Differs), // F.DIST(0,2,4,FALSE): 0, 1
    ("F.DIST.RT", RefusedReason::Differs), // F.DIST.RT(1,1E10+1,4): 0.594, #NUM! (deg_freedom1 >= 10^10)
    ("FDIST", RefusedReason::Differs),     // FDIST(1,1E10+1,4): 0.594, #NUM!
    ("T.DIST", RefusedReason::Differs),    // T.DIST(1,1E10+1,TRUE): 0.8413445662, 0.8413447461
    ("GAMMALN", RefusedReason::Differs),   // GAMMALN(1): -4.44e-16, 0
    ("GAMMALN.PRECISE", RefusedReason::Differs), // GAMMALN.PRECISE(1): -4.44e-16, 0
    // G6 T3b: IronCalc 0.9.1 hangs (no answer in 5 s) or panics where Excel answers at once (T2 fuzz);
    // T.INV, BETA.DIST and BETADIST share the code of one that does.
    ("TINV", RefusedReason::Differs),     // TINV(0.5,1E308): hangs
    ("T.INV.2T", RefusedReason::Differs), // T.INV.2T(0.5,2147483648): hangs
    ("T.INV", RefusedReason::Differs),    // same StudentsT inverse as T.INV.2T
    ("F.INV.RT", RefusedReason::Differs), // F.INV.RT(0.5,2147483648,1): hangs
    ("FINV", RefusedReason::Differs),     // FINV(0.5,1E308,1): hangs
    ("F.INV", RefusedReason::Differs),    // F.INV(0.5,1E308,1E308): hangs
    ("PERMUT", RefusedReason::Differs),   // PERMUT(1E308,1E308): hangs
    ("BETAINV", RefusedReason::Differs),  // BETAINV(0.5,1,2147483648): hangs
    ("BETA.INV", RefusedReason::Differs), // BETA.INV(0.5,2147483648,0.5): hangs
    ("CONFIDENCE.T", RefusedReason::Differs), // CONFIDENCE.T(0.5,2147483648,1E308): hangs
    ("GAMMA.DIST", RefusedReason::Differs), // GAMMA.DIST(1E308,1E308,TRUE,-1E308): hangs
    ("GAMMADIST", RefusedReason::Differs), // GAMMADIST(1E308,1E308,1,TRUE): hangs
    ("BETADIST", RefusedReason::Differs), // BETADIST(1E308,2147483648,0.5,-1E308,1E308): panics (statrs XOutOfRange)
    ("BETA.DIST", RefusedReason::Differs), // same code as BETADIST
    ("WEBSERVICE", RefusedReason::Network),
    ("FILTERXML", RefusedReason::Network),
    ("RTD", RefusedReason::Network),
    ("IMAGE", RefusedReason::Network),
    ("CALL", RefusedReason::Network),
    ("REGISTER.ID", RefusedReason::Network),
];

/// Every published function: the 64 of both paths first, then the cells-only ones.
static ALL: LazyLock<Vec<FunctionDoc>> = LazyLock::new(|| {
    [
        core::FUNCTIONS,
        cells::FUNCTIONS,
        common::FUNCTIONS,
        statistical::FUNCTIONS,
        financial::FUNCTIONS,
        engineering::FUNCTIONS,
    ]
    .concat()
});

pub fn all() -> &'static [FunctionDoc] {
    &ALL
}

/// `name` upper-cased, trimmed and without the `_xlfn.` / `_xlws.` prefixes of a saved file.
fn bare(name: &str) -> String {
    let upper = name.trim().to_ascii_uppercase();
    upper
        .strip_prefix("_XLFN._XLWS.")
        .or_else(|| upper.strip_prefix("_XLFN."))
        .or_else(|| upper.strip_prefix("_XLWS."))
        .unwrap_or(&upper)
        .to_string()
}

/// Case-insensitive lookup on any path; `_xlfn.` prefixes are ignored.
pub fn lookup(name: &str) -> Option<&'static FunctionDoc> {
    let name = bare(name);
    all().iter().find(|d| d.name == name)
}

/// Whether `name` is published on `path`.
pub fn is_published(name: &str, path: Path) -> bool {
    lookup(name).is_some_and(|d| d.paths.contains(&path))
}

/// Why `name` is refused, or `None` when it is not (case-insensitive, prefixes ignored).
pub fn refused_reason(name: &str) -> Option<RefusedReason> {
    let name = bare(name);
    REFUSED
        .iter()
        .find(|(r, _)| *r == name)
        .map(|(_, why)| *why)
}

/// Case-insensitive; refused names are never published.
pub fn is_refused(name: &str) -> bool {
    refused_reason(name).is_some()
}

/// Every refused function with its reason.
pub fn refused() -> impl Iterator<Item = &'static (&'static str, RefusedReason)> {
    REFUSED.iter()
}

/// IronCalc functions waiting for their golden cases: neither published nor refused.
pub fn pending() -> impl Iterator<Item = &'static str> {
    [
        common::PENDING,
        statistical::PENDING,
        financial::PENDING,
        engineering::PENDING,
    ]
    .into_iter()
    .flatten()
    .copied()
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
