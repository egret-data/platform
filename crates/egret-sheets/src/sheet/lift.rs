//! Data-tab lift (S2 spec §6.4): a sheet-tab formula that reads a data tab, such as
//! `=SUM(Orders[Revenue])` or `=XLOOKUP(A1, Orders[Key], Orders[Name])`, is answered by the
//! engine as the viewer and fed back into the IronCalc model as plain values.
//!
//! The formula is rewritten: every lifted call becomes a reference to a cell of the very hidden
//! sheet `__x` (`__x!A<n>`), and every argument that is not a literal or a data-tab column
//! becomes a hidden cell next to it, holding the argument as a sheet-qualified formula. A round
//! evaluates the model, reads the argument values, renders each call as a literal expression of
//! the formula crate, runs one query per data tab (at most [`MAX_EXPRS_PER_QUERY`] expressions)
//! through [`Lifter`], and writes the answers into the hidden result cells. An argument that
//! depends on a lifted value waits for the round that fills it. After [`MAX_ROUNDS`] rounds the
//! calls still waiting answer `#N/A` ("Too many nested data-tab lookups").
//!
//! Everything here lives in the model, which is cached per viewer and rev; nothing is stored.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::sync::Arc;

use egret_sheets_formula::errors::{decode, ErrorCode, Reason};
use egret_sheets_formula::registry::{self, Path};
use ironcalc_base::cell::CellValue;
use ironcalc_base::types::CellType;

use crate::sheet::cond_cells::Hidden;
use crate::sheet::model::SheetModel;
use crate::sheet::whitelist::HIDDEN_SHEET;

/// Query rounds one evaluation may run (spec §6.4).
pub const MAX_ROUNDS: usize = 4;
/// Expressions one data-tab query carries (spec §6.4).
pub const MAX_EXPRS_PER_QUERY: usize = 200;
/// Shown for a data-tab column used outside a function that can read it.
pub const BARE_REF_SENTENCE: &str = "Use a data tab column inside SUM, SUMIFS, … or XLOOKUP";
/// Shown for calls that need more rounds than [`MAX_ROUNDS`].
pub const TOO_MANY_ROUNDS_SENTENCE: &str = "Too many nested data-tab lookups (more than 4 levels)";
/// Lift queries one evaluation may run, over all data tabs and rounds. A query is one
/// data tab per round, so this bounds the engine work a single sheet can cause.
pub const MAX_LIFT_QUERIES: usize = 20;
/// Shown for lifted cells left unanswered because the evaluation hit [`MAX_LIFT_QUERIES`].
pub const LIFT_CAP_SENTENCE: &str =
    "This sheet reads too many data-tab columns at once; split it into smaller sheets";
/// Shown for lifted cells left unanswered because the evaluation ran out of time.
pub const LIFT_OUT_OF_TIME_SENTENCE: &str =
    "The calculation ran out of time before this value could be read; try again";
/// Time kept back from lift queries so the reply can still be built before the request's cap.
pub const LIFT_ANSWER_RESERVE: std::time::Duration = std::time::Duration::from_millis(500);
/// Data tabs whose lift queries run side by side in one evaluation.
pub const MAX_LIFT_TABLES_AT_ONCE: usize = 4;
/// Shown when the engine refuses a query for its memory, CPU, scan or spill limit.
pub const LIFT_TOO_LARGE_SENTENCE: &str =
    "The query engine refused this for its size. Use fewer rows or columns.";
/// How long a slow chunk of formulas is remembered across opens.
pub const LIFT_SLOW_MEMORY_TTL: std::time::Duration = std::time::Duration::from_secs(10 * 60);
/// Slow chunks remembered at most (the oldest goes first).
pub const LIFT_SLOW_MEMORY_CAP: usize = 1000;
/// Where lift time is read; tests swap in a clock they move by hand.
pub type LiftClock = Arc<dyn Fn() -> std::time::Instant + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct SlowKey {
    workspace: String,
    source: String,
    policy: String,
    formulas: Vec<String>,
}

#[derive(Default)]
struct SlowInner {
    map: HashMap<SlowKey, (std::time::Instant, u64)>,
    queue: VecDeque<(SlowKey, u64)>,
    seq: u64,
}

/// Chunks of formulas that ran out of time, remembered across opens so the next open splits
/// them. Keyed by workspace, source, the formulas and the reader's policy; holds no values.
pub struct SlowMemory {
    clock: LiftClock,
    inner: std::sync::Mutex<SlowInner>,
}

impl Default for SlowMemory {
    fn default() -> Self {
        Self::new(Arc::new(std::time::Instant::now))
    }
}

impl std::fmt::Debug for SlowMemory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SlowMemory")
            .field("entries", &self.len())
            .finish_non_exhaustive()
    }
}

impl SlowMemory {
    pub fn new(clock: LiftClock) -> Self {
        Self {
            clock,
            inner: std::sync::Mutex::new(SlowInner::default()),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, SlowInner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Drops expired entries from the front (oldest first) and stale queue tags.
    fn purge(&self, g: &mut SlowInner, now: std::time::Instant) {
        while let Some((key, seq)) = g.queue.front().cloned() {
            match g.map.get(&key) {
                Some((at, s)) if *s == seq => {
                    if now.saturating_duration_since(*at) > LIFT_SLOW_MEMORY_TTL {
                        g.map.remove(&key);
                        g.queue.pop_front();
                    } else {
                        break;
                    }
                }
                _ => {
                    g.queue.pop_front();
                }
            }
        }
    }

    pub fn len(&self) -> usize {
        let now = (self.clock)();
        let mut g = self.lock();
        self.purge(&mut g, now);
        g.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Remembers that `formulas` ran out of time for this reader.
    pub fn remember(&self, workspace: &str, source: &str, policy: &str, formulas: &[String]) {
        if formulas.len() < 2 {
            return;
        }
        let now = (self.clock)();
        let key = SlowKey {
            workspace: workspace.to_string(),
            source: source.to_string(),
            policy: policy.to_string(),
            formulas: formulas.to_vec(),
        };
        let mut g = self.lock();
        self.purge(&mut g, now);
        if g.map.contains_key(&key) {
            g.seq += 1;
            let seq_new = g.seq;
            if let Some((at, seq)) = g.map.get_mut(&key) {
                *at = now;
                *seq = seq_new;
            }
            g.queue.push_back((key, seq_new));
            return;
        }
        if g.map.len() >= LIFT_SLOW_MEMORY_CAP {
            while let Some((old, seq)) = g.queue.pop_front() {
                if g.map.get(&old).is_some_and(|(_, s)| *s == seq) {
                    g.map.remove(&old);
                    break;
                }
            }
        }
        g.seq += 1;
        let seq = g.seq;
        g.map.insert(key.clone(), (now, seq));
        g.queue.push_back((key, seq));
    }

    /// The remembered chunks for this scope (workspace, source, reader policy).
    pub fn sets_for(&self, workspace: &str, source: &str, policy: &str) -> Vec<Vec<String>> {
        let now = (self.clock)();
        let mut g = self.lock();
        self.purge(&mut g, now);
        g.map
            .keys()
            .filter(|k| k.workspace == workspace && k.source == source && k.policy == policy)
            .map(|k| k.formulas.clone())
            .collect()
    }

    /// Forgets `formulas` and every remembered chunk that contains it: it answered in time.
    pub fn forget_containing(
        &self,
        workspace: &str,
        source: &str,
        policy: &str,
        formulas: &[String],
    ) {
        let now = (self.clock)();
        let mut g = self.lock();
        self.purge(&mut g, now);
        g.map.retain(|k, _| {
            !(k.workspace == workspace
                && k.source == source
                && k.policy == policy
                && is_sorted_subset(formulas, &k.formulas))
        });
    }

    /// Whether any remembered chunk for this scope is contained in `formulas`.
    fn has_chunk_within(
        &self,
        workspace: &str,
        source: &str,
        policy: &str,
        formulas: &[String],
    ) -> bool {
        let now = (self.clock)();
        let mut g = self.lock();
        self.purge(&mut g, now);
        g.map.keys().any(|k| {
            k.workspace == workspace
                && k.source == source
                && k.policy == policy
                && k.formulas.len() >= 2
                && is_sorted_subset(&k.formulas, formulas)
        })
    }
}

/// Whether sorted `small` is contained in sorted `big`.
fn is_sorted_subset(small: &[String], big: &[String]) -> bool {
    let mut i = 0;
    for x in big {
        if i < small.len() && small[i] == *x {
            i += 1;
        }
    }
    i == small.len()
}
/// Value of a result cell whose answer is not known yet; never shown to the viewer.
const PENDING: &str = "#CALC!";
const CIRCULAR_SENTENCE: &str = "This formula refers to itself";

/// A function published for cells only (G6): it never reaches SQL, so a data-tab column cannot be its
/// argument.
fn is_cells_only(name: &str) -> bool {
    registry::is_published(name, Path::Sheet) && !registry::is_published(name, Path::Data)
}

/// What a cell shows when a cells-only function reads a data-tab column directly.
pub fn cells_only_sentence(name: &str) -> String {
    format!(
        "{name} cannot read a table column. Extract the table to cells first, or use SUM, AVERAGE, MIN, MAX or COUNT"
    )
}

/// Functions whose data-tab column arguments are lifted.
const LIFTED: &[&str] = &[
    "SUM",
    "AVERAGE",
    "MIN",
    "MAX",
    "COUNT",
    "COUNTA",
    "SUMIF",
    "SUMIFS",
    "COUNTIF",
    "COUNTIFS",
    "AVERAGEIF",
    "AVERAGEIFS",
    "MINIFS",
    "MAXIFS",
    "XLOOKUP",
    "VLOOKUP",
    "INDEX",
    "MATCH",
];

/// What the engine answered for one expression.
#[derive(Debug, Clone, PartialEq)]
pub enum LiftValue {
    Num(f64),
    Text(String),
    Bool(bool),
    Empty,
    /// `CODE` or `CODE|reason|arg` (the formula crate's wire form).
    Err(String),
}

impl LiftValue {
    pub fn err(code: ErrorCode, reason: Reason, arg: &str) -> Self {
        LiftValue::Err(egret_sheets_formula::errors::encode(code, reason, arg))
    }
}

/// One query: expressions of the formula crate over the data tab `tab`.
#[derive(Debug, Clone, PartialEq)]
pub struct LiftQuery {
    pub tab: String,
    pub exprs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum LiftFail {
    /// The viewer may not read the source (`You do not have access to <object>`).
    Forbidden(String),
    /// The tab's source cannot be read by a formula (its SQL cannot be passed on safely, or
    /// the query cannot be built); only the cells that read the tab show `sentence`.
    Unreadable(String),
    /// The engine did not answer within the time it was given.
    OutOfTime,
    /// The engine refused the query for memory, CPU, scan or spill limits.
    ResourceLimit,
    /// Anything else; the request fails.
    Failed(String),
}

/// Runs lifted expressions as the viewer. Synchronous: the model evaluates on a blocking thread.
/// One value per expression, in order.
pub trait Lifter: Send + Sync {
    fn run(&self, query: &LiftQuery) -> Result<Vec<LiftValue>, LiftFail>;

    /// [`Self::run`] that must end within `remaining` (the time left of the evaluation, when
    /// it has a deadline). An engine-backed lifter shortens its own timeout to it.
    fn run_within(
        &self,
        query: &LiftQuery,
        remaining: Option<std::time::Duration>,
    ) -> Result<Vec<LiftValue>, LiftFail> {
        let _ = remaining;
        self.run(query)
    }
}

#[derive(Debug, Clone)]
pub enum TabAccess {
    Open {
        database: String,
        /// Lower-case names of the columns masked for the viewer.
        masked: BTreeSet<String>,
    },
    Forbidden {
        object: String,
    },
    /// Formulas cannot read the tab at all (for example its engine is not one the lift
    /// supports); its cells show `sentence` and no query is sent.
    Unavailable {
        sentence: String,
    },
}

#[derive(Debug, Clone)]
pub struct LiftTab {
    pub name: String,
    pub access: TabAccess,
}

/// The data tabs a sheet tab formula may read, and who answers for the viewer.
#[derive(Clone)]
pub struct LiftEnv {
    pub tabs: Vec<LiftTab>,
    pub lifter: Arc<dyn Lifter>,
    /// Lift queries one evaluation may run.
    pub max_queries: usize,
    /// When the request that builds the model gives up (the evaluation time cap).
    pub deadline: Option<std::time::Instant>,
    /// A tab could not be read because of a failure that may pass: a model built from this
    /// answers its own request only and is not kept ([`SheetModel::unsettled`]).
    pub unsettled: bool,
    /// Calculated columns over a column masked for the viewer, by lower-case tab name: lower-case
    /// names. The engine masks what they read, so formulas still get a value; colours do not run.
    pub masked_calcs: BTreeMap<String, BTreeSet<String>>,
    /// Workspace of the request, part of the slow-chunk memory key.
    pub workspace: String,
    /// The reader's policy fingerprint, part of the slow-chunk memory key.
    pub policy: String,
    /// Source identity per lower-case tab name, part of the slow-chunk memory key.
    pub sources: BTreeMap<String, String>,
    /// Where lift time is read; tests pass a clock they move by hand.
    pub clock: LiftClock,
    /// Slow chunks remembered across opens.
    pub slow: Arc<SlowMemory>,
}

impl LiftEnv {
    pub fn new(tabs: Vec<LiftTab>, lifter: Arc<dyn Lifter>) -> Self {
        Self {
            tabs,
            lifter,
            max_queries: MAX_LIFT_QUERIES,
            deadline: None,
            unsettled: false,
            masked_calcs: BTreeMap::new(),
            workspace: String::new(),
            policy: String::new(),
            sources: BTreeMap::new(),
            clock: Arc::new(std::time::Instant::now),
            slow: Arc::new(SlowMemory::default()),
        }
    }

    pub fn with_max_queries(mut self, n: usize) -> Self {
        self.max_queries = n;
        self
    }

    pub fn with_deadline(mut self, d: std::time::Instant) -> Self {
        self.deadline = Some(d);
        self
    }

    pub fn with_clock(mut self, clock: LiftClock) -> Self {
        self.clock = clock;
        self
    }

    pub fn with_slow(mut self, slow: Arc<SlowMemory>) -> Self {
        self.slow = slow;
        self
    }

    pub fn with_reader(mut self, workspace: impl Into<String>, policy: impl Into<String>) -> Self {
        self.workspace = workspace.into();
        self.policy = policy.into();
        self
    }

    pub fn with_source(mut self, tab: &str, source: impl Into<String>) -> Self {
        self.sources
            .insert(tab.trim().to_lowercase(), source.into());
        self
    }

    fn find(&self, name: &str) -> Option<usize> {
        let n = name.trim().to_lowercase();
        self.tabs.iter().position(|t| t.name.to_lowercase() == n)
    }
}

// ---------------------------------------------------------------- scanning

/// A `Tab[Column]` reference in formula text (char offsets).
#[derive(Debug, Clone, PartialEq)]
struct TableRef {
    start: usize,
    end: usize,
    name: String,
    col: String,
}

fn is_ident_start(c: char) -> bool {
    c.is_alphabetic() || c == '_'
}

fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '.'
}

/// End (exclusive) of the string literal starting at `i` (`"`), `""` escapes a quote.
fn string_end(ch: &[char], i: usize) -> usize {
    let mut j = i + 1;
    while j < ch.len() {
        if ch[j] == '"' {
            if ch.get(j + 1) == Some(&'"') {
                j += 2;
                continue;
            }
            return j + 1;
        }
        j += 1;
    }
    ch.len()
}

/// End (exclusive) of the `'quoted'` name starting at `i`, and its text.
fn quoted_end(ch: &[char], i: usize) -> (usize, String) {
    let mut j = i + 1;
    let mut s = String::new();
    while j < ch.len() {
        if ch[j] == '\'' {
            if ch.get(j + 1) == Some(&'\'') {
                s.push('\'');
                j += 2;
                continue;
            }
            return (j + 1, s);
        }
        s.push(ch[j]);
        j += 1;
    }
    (ch.len(), s)
}

/// The column of the bracket starting at `i` (`[`), mirroring the formula crate: optional `@`,
/// `[[col]]`, `'` escapes the next character. Returns (end, column).
fn bracket(ch: &[char], i: usize) -> Option<(usize, String)> {
    let mut j = i + 1;
    if ch.get(j) == Some(&'@') {
        j += 1;
    }
    let double = ch.get(j) == Some(&'[');
    if double {
        j += 1;
    }
    let mut col = String::new();
    while j < ch.len() {
        match ch[j] {
            '\'' => {
                col.push(*ch.get(j + 1)?);
                j += 2;
            }
            ']' => {
                j += 1;
                if double {
                    if ch.get(j) == Some(&']') {
                        j += 1;
                    } else {
                        return None;
                    }
                }
                return Some((j, col));
            }
            c => {
                col.push(c);
                j += 1;
            }
        }
    }
    None
}

/// The table reference starting at `i`, if one does.
fn table_ref_at(ch: &[char], i: usize) -> Option<TableRef> {
    let (name, after) = if ch[i] == '\'' {
        let (e, s) = quoted_end(ch, i);
        (s, e)
    } else if is_ident_start(ch[i]) {
        let mut j = i;
        while j < ch.len() && is_ident(ch[j]) {
            j += 1;
        }
        (ch[i..j].iter().collect(), j)
    } else {
        return None;
    };
    if ch.get(after) != Some(&'[') {
        return None;
    }
    let (end, col) = bracket(ch, after)?;
    Some(TableRef {
        start: i,
        end,
        name,
        col,
    })
}

/// Every table reference in the text, outside string literals.
fn table_refs(text: &str) -> Vec<TableRef> {
    let ch: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < ch.len() {
        match ch[i] {
            '"' => i = string_end(&ch, i),
            c if c == '\'' || is_ident_start(c) => {
                // An identifier run is read whole, so `Sheet1!A1` or `SUM` never splits.
                if let Some(r) = table_ref_at(&ch, i) {
                    i = r.end;
                    out.push(r);
                } else if c == '\'' {
                    i = quoted_end(&ch, i).0;
                } else {
                    while i < ch.len() && is_ident(ch[i]) {
                        i += 1;
                    }
                }
            }
            c if c.is_ascii_digit() => {
                while i < ch.len() && (is_ident(ch[i])) {
                    i += 1;
                }
            }
            _ => i += 1,
        }
    }
    out
}

/// The names formula `input` reads as data tabs (`Orders` of `Orders[Revenue]`), whether or not
/// the workbook has them.
pub(crate) fn tables_named(input: &str) -> Vec<String> {
    match input.strip_prefix('=') {
        Some(body) if body.contains('[') => table_refs(body).into_iter().map(|r| r.name).collect(),
        _ => Vec::new(),
    }
}

/// Index of the `)` matching the `(` at `open`.
fn matching_paren(ch: &[char], open: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut i = open;
    while i < ch.len() {
        match ch[i] {
            '"' => {
                i = string_end(ch, i);
                continue;
            }
            '\'' => {
                i = quoted_end(ch, i).0;
                continue;
            }
            '[' => {
                i = bracket(ch, i).map(|b| b.0)?;
                continue;
            }
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Splits call arguments at top-level commas.
fn split_args(inner: &[char]) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut depth = 0i32;
    let mut i = 0;
    while i < inner.len() {
        let c = inner[i];
        match c {
            '"' => {
                let e = string_end(inner, i);
                cur.extend(&inner[i..e]);
                i = e;
                continue;
            }
            '\'' => {
                let (e, _) = quoted_end(inner, i);
                cur.extend(&inner[i..e]);
                i = e;
                continue;
            }
            '[' => {
                if let Some((e, _)) = bracket(inner, i) {
                    cur.extend(&inner[i..e]);
                    i = e;
                    continue;
                }
            }
            '(' | '{' => depth += 1,
            ')' | '}' => depth -= 1,
            ',' if depth == 0 => {
                out.push(std::mem::take(&mut cur));
                i += 1;
                continue;
            }
            _ => {}
        }
        cur.push(c);
        i += 1;
    }
    out.push(cur);
    out
}

/// `NAME(args)` covering the whole text: its upper-case name and arguments.
fn as_call(text: &str) -> Option<(String, Vec<String>)> {
    let ch: Vec<char> = text.chars().collect();
    if ch.is_empty() || !is_ident_start(ch[0]) {
        return None;
    }
    let mut j = 0;
    while j < ch.len() && is_ident(ch[j]) {
        j += 1;
    }
    if ch.get(j) != Some(&'(') {
        return None;
    }
    let close = matching_paren(&ch, j)?;
    if close != ch.len() - 1 {
        return None;
    }
    let name: String = ch[..j].iter().collect();
    Some((name.to_uppercase(), split_args(&ch[j + 1..close])))
}

fn is_literal(t: &str) -> bool {
    if t.is_empty() {
        return true;
    }
    if t.eq_ignore_ascii_case("true") || t.eq_ignore_ascii_case("false") {
        return true;
    }
    if t.parse::<f64>().is_ok()
        && !t.starts_with('+')
        && t.chars()
            .next()
            .is_some_and(|c| c.is_ascii_digit() || c == '-' || c == '.')
    {
        return true;
    }
    let ch: Vec<char> = t.chars().collect();
    ch[0] == '"' && string_end(&ch, 0) == ch.len()
}

/// Prefixes the cell and range references of `text` with the sheet, so the argument evaluates
/// on the viewer's sheet from the hidden sheet.
fn qualify(text: &str, sheet: &str) -> String {
    let prefix = format!("'{}'!", sheet.replace('\'', "''"));
    let ch: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    let mut prev_sig: Option<char> = None;
    while i < ch.len() {
        let c = ch[i];
        if c == '"' {
            let e = string_end(&ch, i);
            out.extend(&ch[i..e]);
            i = e;
            prev_sig = Some('"');
            continue;
        }
        if c == '\'' {
            let (e, _) = quoted_end(&ch, i);
            out.extend(&ch[i..e]);
            i = e;
            prev_sig = Some('\'');
            continue;
        }
        if is_ident_start(c) || c == '$' || c.is_ascii_digit() {
            let mut j = i;
            while j < ch.len() && (is_ident(ch[j]) || ch[j] == '$') {
                j += 1;
            }
            let tok: String = ch[i..j].iter().collect();
            let next = ch.get(j).copied();
            let cellish = is_cell_token(&tok) || (is_col_letters(&tok) && next == Some(':'));
            let qualified_already = matches!(prev_sig, Some('!') | Some(':'));
            if cellish && next != Some('(') && next != Some('!') && !qualified_already {
                out.push_str(&prefix);
            }
            out.push_str(&tok);
            i = j;
            prev_sig = Some('a');
            continue;
        }
        out.push(c);
        if !c.is_whitespace() {
            prev_sig = Some(c);
        }
        i += 1;
    }
    out
}

fn is_col_letters(t: &str) -> bool {
    let t = t.trim_start_matches('$');
    !t.is_empty() && t.len() <= 3 && t.chars().all(|c| c.is_ascii_alphabetic())
}

fn is_cell_token(t: &str) -> bool {
    let t = t.trim_start_matches('$');
    let letters = t.chars().take_while(|c| c.is_ascii_alphabetic()).count();
    if letters == 0 || letters > 3 {
        return false;
    }
    let rest = t[letters..].trim_start_matches('$');
    !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit())
}

// ---------------------------------------------------------------- the draft of one cell

/// An expression tree of a lifted call.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Node {
    Col {
        tab: usize,
        col: String,
    },
    Lit(String),
    /// Index into the call's argument cells.
    Cell(usize),
    Fn {
        name: String,
        args: Vec<Node>,
    },
}

/// A lifted call before it has a row on the hidden sheet.
#[derive(Debug, Clone)]
pub(super) struct DraftCall {
    tab: usize,
    root: Node,
    /// Argument cell formulas (with `\u{1}k\u{2}` markers for lifted calls inside them).
    cells: Vec<String>,
}

/// What one cell input becomes.
#[derive(Debug, Clone)]
pub(super) struct Draft {
    /// The formula with a marker per lifted call.
    pub visible: String,
    /// Texts for the whitelist: this cell and every argument, lifted calls replaced by `0`.
    pub checks: Vec<String>,
    pub calls: Vec<DraftCall>,
    /// First sentence of an error written into the formula (access, bare reference, mask).
    pub note: Option<String>,
}

struct Drafter<'a> {
    env: &'a LiftEnv,
    sheet: &'a str,
    calls: Vec<DraftCall>,
    note: Option<String>,
}

fn marker(k: usize) -> String {
    format!("\u{1}{k}\u{2}")
}

impl Drafter<'_> {
    fn error(&mut self, code: ErrorCode, sentence: String) -> String {
        if self.note.is_none() {
            self.note = Some(sentence);
        }
        code.as_str().to_string()
    }

    /// Rewrites `text`, returning (visible, check). `check` replaces lifted calls with `0`.
    fn rewrite(&mut self, text: &str, checks: &mut Vec<String>) -> (String, String) {
        let ch: Vec<char> = text.chars().collect();
        let (mut vis, mut chk) = (String::new(), String::new());
        let mut i = 0;
        while i < ch.len() {
            let c = ch[i];
            if c == '"' {
                let e = string_end(&ch, i);
                let s: String = ch[i..e].iter().collect();
                vis.push_str(&s);
                chk.push_str(&s);
                i = e;
                continue;
            }
            if c == '\'' || is_ident_start(c) {
                if let Some(r) = table_ref_at(&ch, i) {
                    if self.env.find(&r.name).is_some() {
                        let e = self.error(ErrorCode::Value, BARE_REF_SENTENCE.to_string());
                        vis.push_str(&e);
                        chk.push('0');
                        i = r.end;
                        continue;
                    }
                }
                if c == '\'' {
                    let (e, _) = quoted_end(&ch, i);
                    let s: String = ch[i..e].iter().collect();
                    vis.push_str(&s);
                    chk.push_str(&s);
                    i = e;
                    continue;
                }
                let mut j = i;
                while j < ch.len() && is_ident(ch[j]) {
                    j += 1;
                }
                let name: String = ch[i..j].iter().collect();
                if ch.get(j) == Some(&'(') && is_cells_only(&name) {
                    if let Some(close) = matching_paren(&ch, j) {
                        if self.reads_a_tab_directly(&ch, j, close) {
                            let upper =
                                registry::lookup(&name).map_or(name.clone(), |d| d.name.into());
                            let e = self.error(ErrorCode::Value, cells_only_sentence(&upper));
                            vis.push_str(&e);
                            chk.push('0');
                            i = close + 1;
                            continue;
                        }
                    }
                }
                if ch.get(j) == Some(&'(') && LIFTED.contains(&name.to_uppercase().as_str()) {
                    if let Some(close) = matching_paren(&ch, j) {
                        let whole: String = ch[i..=close].iter().collect();
                        if !table_refs(&whole)
                            .iter()
                            .all(|r| self.env.find(&r.name).is_none())
                        {
                            let v = self.lift(&whole, checks);
                            vis.push_str(&v);
                            chk.push('0');
                            i = close + 1;
                            continue;
                        }
                    }
                }
                vis.push_str(&name);
                chk.push_str(&name);
                i = j;
                continue;
            }
            if c.is_ascii_digit() {
                let mut j = i;
                while j < ch.len() && is_ident(ch[j]) {
                    j += 1;
                }
                let s: String = ch[i..j].iter().collect();
                vis.push_str(&s);
                chk.push_str(&s);
                i = j;
                continue;
            }
            vis.push(c);
            chk.push(c);
            i += 1;
        }
        (vis, chk)
    }

    /// Whether a data-tab table reference is a direct argument of the call `ch[open..=close]` (not
    /// nested in another call, which may lift it).
    fn reads_a_tab_directly(&self, ch: &[char], open: usize, close: usize) -> bool {
        let mut depth = 0usize;
        let mut k = open + 1;
        while k < close {
            let c = ch[k];
            if c == '"' {
                k = string_end(ch, k);
                continue;
            }
            if depth == 0 && (c == '\'' || is_ident_start(c)) {
                if let Some(r) = table_ref_at(ch, k) {
                    if self.env.find(&r.name).is_some() {
                        return true;
                    }
                    k = r.end;
                    continue;
                }
            }
            match c {
                '(' | '{' => depth += 1,
                ')' | '}' => depth = depth.saturating_sub(1),
                _ => {}
            }
            k += 1;
        }
        false
    }

    /// One lifted call: its marker, or an error literal.
    fn lift(&mut self, call: &str, checks: &mut Vec<String>) -> String {
        let mut cells = Vec::new();
        let node = match self.node(call, &mut cells, checks) {
            Ok(n) => n,
            Err((code, sentence)) => return self.error(code, sentence),
        };
        // One data tab per call.
        let mut tabs: Vec<usize> = Vec::new();
        collect_tabs(&node, &mut tabs);
        tabs.sort_unstable();
        tabs.dedup();
        let Some(&first) = tabs.first() else {
            return self.error(ErrorCode::Value, BARE_REF_SENTENCE.to_string());
        };
        for &t in &tabs {
            match &self.env.tabs[t].access {
                TabAccess::Forbidden { object } => {
                    let s = format!("You do not have access to {object}");
                    return self.error(ErrorCode::Ref, s);
                }
                TabAccess::Unavailable { sentence } => {
                    return self.error(ErrorCode::Value, sentence.clone());
                }
                TabAccess::Open { .. } => {}
            }
        }
        if tabs.len() > 1 {
            let dbs: BTreeSet<&str> = tabs
                .iter()
                .filter_map(|t| match &self.env.tabs[*t].access {
                    TabAccess::Open { database, .. } => Some(database.as_str()),
                    _ => None,
                })
                .collect();
            let s = if dbs.len() > 1 {
                "Data tabs on different databases cannot be used in one formula function"
            } else {
                "Use columns of one data tab inside a single function"
            };
            return self.error(ErrorCode::Value, s.to_string());
        }
        if let TabAccess::Open { masked, .. } = &self.env.tabs[first].access {
            let mut cols = Vec::new();
            collect_cols(&node, &mut cols);
            if let Some(c) = cols.iter().find(|c| masked.contains(&c.to_lowercase())) {
                let s = format!("The column {c} is masked for you");
                return self.error(ErrorCode::Value, s);
            }
        }
        let k = self.calls.len();
        self.calls.push(DraftCall {
            tab: first,
            root: node,
            cells,
        });
        marker(k)
    }

    #[allow(clippy::type_complexity)]
    fn node(
        &mut self,
        text: &str,
        cells: &mut Vec<String>,
        checks: &mut Vec<String>,
    ) -> Result<Node, (ErrorCode, String)> {
        let t = text.trim();
        let ch: Vec<char> = t.chars().collect();
        if !ch.is_empty() {
            if let Some(r) = table_ref_at(&ch, 0) {
                if r.end == ch.len() {
                    if let Some(tab) = self.env.find(&r.name) {
                        return Ok(Node::Col { tab, col: r.col });
                    }
                }
            }
        }
        if is_literal(t) {
            return Ok(Node::Lit(t.to_string()));
        }
        let touches_data = table_refs(t)
            .iter()
            .any(|r| self.env.find(&r.name).is_some());
        if touches_data {
            if let Some((name, args)) = as_call(t) {
                if LIFTED.contains(&name.as_str()) {
                    let mut out = Vec::new();
                    for a in &args {
                        out.push(self.node(a, cells, checks)?);
                    }
                    return Ok(Node::Fn { name, args: out });
                }
            }
        }
        // A value computed on the sheet (it may itself hold lifted calls).
        let (vis, chk) = self.rewrite(t, checks);
        checks.push(format!("={chk}"));
        cells.push(qualify(&vis, self.sheet));
        Ok(Node::Cell(cells.len() - 1))
    }
}

fn collect_tabs(n: &Node, out: &mut Vec<usize>) {
    match n {
        Node::Col { tab, .. } => out.push(*tab),
        Node::Fn { args, .. } => args.iter().for_each(|a| collect_tabs(a, out)),
        _ => {}
    }
}

fn collect_cols(n: &Node, out: &mut Vec<String>) {
    match n {
        Node::Col { col, .. } => out.push(col.clone()),
        Node::Fn { args, .. } => args.iter().for_each(|a| collect_cols(a, out)),
        _ => {}
    }
}

/// Draft of a formula input, or `None` when it reads no data tab.
pub(super) fn draft(env: &LiftEnv, sheet: &str, input: &str) -> Option<Draft> {
    let body = input.strip_prefix('=')?;
    if table_refs(body).iter().all(|r| env.find(&r.name).is_none()) {
        return None;
    }
    let mut d = Drafter {
        env,
        sheet,
        calls: Vec::new(),
        note: None,
    };
    let mut checks = Vec::new();
    let (vis, chk) = d.rewrite(body, &mut checks);
    checks.insert(0, format!("={chk}"));
    Some(Draft {
        visible: format!("={vis}"),
        checks,
        calls: d.calls,
        note: d.note,
    })
}

// ---------------------------------------------------------------- rendering

fn quote_ident(name: &str) -> String {
    if !name.is_empty()
        && is_ident_start(name.chars().next().unwrap_or(' '))
        && name.chars().all(is_ident)
    {
        name.to_string()
    } else {
        format!("'{}'", name.replace('\'', "''"))
    }
}

fn quote_col(col: &str) -> String {
    let mut s = String::from("[");
    for c in col.chars() {
        if matches!(c, '[' | ']' | '\'' | '#' | '@') {
            s.push('\'');
        }
        s.push(c);
    }
    s.push(']');
    s
}

/// A value of a hidden argument cell.
#[derive(Debug, Clone, PartialEq)]
enum Arg {
    Val(LiftValue),
    Error(String),
    Pending,
}

fn literal(v: &LiftValue) -> String {
    match v {
        LiftValue::Num(n) => format!("{n}"),
        LiftValue::Text(s) => format!("\"{}\"", s.replace('"', "\"\"")),
        LiftValue::Bool(b) => if *b { "TRUE" } else { "FALSE" }.to_string(),
        LiftValue::Empty | LiftValue::Err(_) => "\"\"".to_string(),
    }
}

fn render(env: &LiftEnv, n: &Node, args: &[Arg]) -> Result<String, Arg> {
    match n {
        Node::Col { tab, col } => Ok(format!(
            "{}{}",
            quote_ident(&env.tabs[*tab].name),
            quote_col(col)
        )),
        Node::Lit(t) => Ok(t.clone()),
        Node::Cell(i) => match &args[*i] {
            Arg::Val(v) => Ok(literal(v)),
            other => Err(other.clone()),
        },
        Node::Fn { name, args: a } => {
            let mut parts = Vec::new();
            for x in a {
                parts.push(render(env, x, args)?);
            }
            Ok(format!("{name}({})", parts.join(",")))
        }
    }
}

// ---------------------------------------------------------------- the model's lift state

#[derive(Debug, Clone)]
pub(super) struct Call {
    tab: usize,
    root: Node,
    /// Row on the hidden sheet (0-based).
    row: u32,
    ncells: usize,
    owner: (u32, u32, u32),
    /// What the result cell holds now.
    written: Option<LiftValue>,
    forced: Option<LiftValue>,
    note: Option<String>,
}

#[derive(Default)]
pub(super) struct LiftState {
    pub env: Option<LiftEnv>,
    calls: BTreeMap<u32, Call>,
    free: Vec<u32>,
    next_row: u32,
    memo: HashMap<(usize, String), LiftValue>,
    /// Memo entries that hold a budget error (cap or time): dropped at the next evaluation,
    /// so a later edit asks the engine again instead of keeping the refusal for good.
    transient: Vec<(usize, String)>,
    /// When the first lift query of this model ran; its values are as old as that.
    lifted_since: Option<std::time::Instant>,
    /// When this model took its env: the access decisions are as old as that.
    env_since: Option<std::time::Instant>,
}

impl LiftState {
    pub fn new(env: Option<LiftEnv>) -> Self {
        let env_since = env.as_ref().map(|_| std::time::Instant::now());
        Self {
            env,
            env_since,
            ..Self::default()
        }
    }
}

impl std::fmt::Debug for LiftState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiftState")
            .field("calls", &self.calls.len())
            .finish_non_exhaustive()
    }
}

enum Plan {
    Done(LiftValue),
    Query(usize, String),
    Pending,
}

fn sentence_of(v: &LiftValue) -> Option<String> {
    let LiftValue::Err(e) = v else { return None };
    let (_, reason, arg) = decode(e)?;
    let r = reason?;
    Some(if r == Reason::TooManyRounds {
        TOO_MANY_ROUNDS_SENTENCE.to_string()
    } else {
        r.message(&arg)
    })
}

fn error_code(v: &LiftValue) -> &'static str {
    match v {
        LiftValue::Err(e) => decode(e).map(|d| d.0.as_str()).unwrap_or("#VALUE!"),
        _ => "#VALUE!",
    }
}

fn cell_input(v: &LiftValue) -> String {
    match v {
        LiftValue::Num(n) => format!("{n}"),
        LiftValue::Text(s) => format!("=\"{}\"", s.replace('"', "\"\"")),
        LiftValue::Bool(b) => format!("={}", if *b { "TRUE" } else { "FALSE" }),
        LiftValue::Empty => String::new(),
        LiftValue::Err(_) => format!("={}", error_code(v)),
    }
}

impl SheetModel {
    /// When the oldest engine values this model holds were read, lifted ones and pivot output
    /// alike, or `None` when it holds none.
    pub fn lifted_since(&self) -> Option<std::time::Instant> {
        let all = [
            self.lift.lifted_since,
            self.lift.env_since,
            self.overlaid_since(),
        ];
        all.into_iter().flatten().min()
    }

    /// Whether a data tab this model knows failed to read in a way that may pass, so its cells
    /// must be worked out again next time.
    pub fn unsettled(&self) -> bool {
        self.lift.env.as_ref().is_some_and(|e| e.unsettled)
    }

    /// Gives the lift queries of a cached model the time of the request that runs it now: the
    /// model keeps the time cap of the request that built it otherwise.
    pub fn set_lift_deadline(&mut self, deadline: std::time::Instant) {
        if let Some(env) = &mut self.lift.env {
            env.deadline = Some(deadline);
        }
    }

    /// The formula cells that name a column masked for the viewer, or a data tab they could not
    /// read (G7b): what they show is not a value of the source.
    pub(super) fn hidden_sources(&self) -> Vec<((u32, u32, u32), Hidden)> {
        let mut out = Vec::new();
        for t in &self.tabs {
            for ((r, c), cell) in &t.grid.cells {
                let named = match cell.input.strip_prefix('=') {
                    Some(body) if body.contains('[') => table_refs(body),
                    _ => continue,
                };
                let why: Vec<Hidden> = named.iter().filter_map(|x| self.hides(x)).collect();
                if why.contains(&Hidden::Masked) {
                    out.push(((t.sheet, *r, *c), Hidden::Masked));
                }
                if why.contains(&Hidden::Away) {
                    out.push(((t.sheet, *r, *c), Hidden::Away));
                }
            }
        }
        // What only the query found out: a refusal, a column that is gone, no time left.
        let failed = self.lift.calls.values().filter(|c| {
            let Some(LiftValue::Err(e)) = &c.written else {
                return false;
            };
            matches!(
                decode(e),
                Some((
                    _,
                    Some(
                        Reason::UnknownTab
                            | Reason::UnknownColumn
                            | Reason::TooManyRounds
                            | Reason::Unsupported
                    ),
                    _
                ))
            )
        });
        out.extend(failed.map(|c| (c.owner, Hidden::Away)));
        out
    }

    fn hides(&self, x: &TableRef) -> Option<Hidden> {
        let Some(env) = &self.lift.env else {
            return Some(Hidden::Away);
        };
        let Some(tab) = env.find(&x.name).map(|i| &env.tabs[i]) else {
            return Some(Hidden::Away);
        };
        let TabAccess::Open { masked, .. } = &tab.access else {
            return Some(Hidden::Away);
        };
        let col = x.col.trim().to_lowercase();
        let calcs = env.masked_calcs.get(&tab.name.to_lowercase());
        let hidden = masked.contains(&col)
            || masked.contains(&x.col.to_lowercase())
            || calcs.is_some_and(|c| c.contains(&col));
        hidden.then_some(Hidden::Masked)
    }

    /// Whether any formula names a data tab, known to the workbook or not.
    pub fn names_data_tabs(&self) -> bool {
        let mut cells = self.tabs.iter().flat_map(|t| t.grid.cells.values());
        cells.any(|c| !tables_named(&c.input).is_empty())
    }

    /// Reads the data tabs of `env` from now on: a table came, went or changed. Every formula
    /// that names a data tab is drafted again; [`Self::sync`] evaluates and reports what changed.
    pub fn replace_env(&mut self, env: Option<LiftEnv>) -> Result<(), String> {
        let owners: BTreeSet<_> = self.lift.calls.values().map(|c| c.owner).collect();
        for owner in owners {
            self.unlift_cell(owner);
        }
        self.lift = LiftState::new(env);
        let mut cells = Vec::new();
        for t in &self.tabs {
            for ((r, c), cell) in &t.grid.cells {
                if !tables_named(&cell.input).is_empty() {
                    cells.push((t.sheet, *r, *c, cell.clone()));
                }
            }
        }
        for (sheet, r, c, cell) in cells {
            self.write_cell(sheet, r, c, Some(&cell))?;
        }
        self.stale = true;
        Ok(())
    }

    fn hidden_index(&self) -> u32 {
        self.tabs.len() as u32
    }

    /// Forget the calls a cell owned and clear their hidden cells.
    pub(super) fn unlift_cell(&mut self, owner: (u32, u32, u32)) {
        let rows: Vec<u32> = self
            .lift
            .calls
            .iter()
            .filter(|(_, c)| c.owner == owner)
            .map(|(r, _)| *r)
            .collect();
        let hidden = self.hidden_index();
        for r in rows {
            if let Some(c) = self.lift.calls.remove(&r) {
                for col in 1..=(c.ncells as i32 + 1) {
                    let _ = self
                        .model
                        .set_user_input(hidden, r as i32 + 1, col, String::new());
                }
                self.lift.free.push(r);
            }
        }
    }

    /// Give a draft's calls rows, write their hidden cells and return the visible formula.
    pub(super) fn lift_register(
        &mut self,
        owner: (u32, u32, u32),
        d: &Draft,
    ) -> Result<String, String> {
        let mut rows = Vec::with_capacity(d.calls.len());
        for _ in &d.calls {
            let r = self.lift.free.pop().unwrap_or_else(|| {
                let r = self.lift.next_row;
                self.lift.next_row += 1;
                r
            });
            rows.push(r);
        }
        let swap = |s: &str| -> String {
            let mut out = s.to_string();
            for (k, r) in rows.iter().enumerate() {
                out = out.replace(&marker(k), &format!("{HIDDEN_SHEET}!A{}", r + 1));
            }
            out
        };
        let hidden = self.hidden_index();
        for (k, c) in d.calls.iter().enumerate() {
            let row = rows[k];
            for (j, f) in c.cells.iter().enumerate() {
                self.model
                    .set_user_input(
                        hidden,
                        row as i32 + 1,
                        2 + j as i32,
                        format!("={}", swap(f)),
                    )
                    .map_err(|e| format!("sheet model: {e}"))?;
            }
            self.model
                .set_user_input(hidden, row as i32 + 1, 1, format!("={PENDING}"))
                .map_err(|e| format!("sheet model: {e}"))?;
            self.lift.calls.insert(
                row,
                Call {
                    tab: c.tab,
                    root: c.root.clone(),
                    row,
                    ncells: c.cells.len(),
                    owner,
                    written: None,
                    forced: None,
                    note: None,
                },
            );
        }
        Ok(swap(&d.visible))
    }

    /// The sentence of an error the lift produced for this cell, if any.
    pub(super) fn lift_note(&self, owner: (u32, u32, u32)) -> Option<String> {
        self.lift
            .calls
            .values()
            .filter(|c| c.owner == owner)
            .find_map(|c| c.note.clone())
    }

    fn read_arg(&self, row: u32, j: usize) -> Arg {
        let hidden = self.hidden_index();
        let (r, c) = (row as i32 + 1, 2 + j as i32);
        let v = self
            .model
            .get_cell_value_by_index(hidden, r, c)
            .unwrap_or(CellValue::None);
        let kind = self.model.get_cell_type(hidden, r, c).ok();
        match (v, kind) {
            (CellValue::String(s), Some(CellType::ErrorValue)) => {
                if s == PENDING {
                    Arg::Pending
                } else {
                    Arg::Error(s)
                }
            }
            (CellValue::None, _) => Arg::Val(LiftValue::Empty),
            (CellValue::String(s), _) => Arg::Val(LiftValue::Text(s)),
            (CellValue::Number(n), _) => Arg::Val(LiftValue::Num(n)),
            (CellValue::Boolean(b), _) => Arg::Val(LiftValue::Bool(b)),
        }
    }

    fn plan(&self, call: &Call) -> Plan {
        if let Some(v) = &call.forced {
            return Plan::Done(v.clone());
        }
        let Some(env) = &self.lift.env else {
            return Plan::Pending;
        };
        let args: Vec<Arg> = (0..call.ncells)
            .map(|j| self.read_arg(call.row, j))
            .collect();
        match render(env, &call.root, &args) {
            Err(Arg::Pending) => Plan::Pending,
            Err(Arg::Error(code)) => Plan::Done(LiftValue::Err(code)),
            Err(Arg::Val(_)) => Plan::Pending,
            Ok(expr) => match self.lift.memo.get(&(call.tab, expr.clone())) {
                Some(v) => Plan::Done(v.clone()),
                None => Plan::Query(call.tab, expr),
            },
        }
    }

    fn lift_mark(&mut self, t: usize, exprs: &[String], value: LiftValue, transient: bool) {
        for e in exprs {
            self.lift.memo.insert((t, e.clone()), value.clone());
            if transient {
                self.lift.transient.push((t, e.clone()));
            }
        }
    }

    /// Runs one round's table queries side by side (at most [`MAX_LIFT_TABLES_AT_ONCE`]),
    /// remembers timed-out chunks, splits chunks remembered from earlier opens, and keeps one
    /// query for every table still waiting under [`LiftEnv::max_queries`].
    fn run_lift_round(
        &mut self,
        env: &LiftEnv,
        queries: BTreeMap<usize, BTreeSet<String>>,
        ran: &mut usize,
    ) -> Result<(), String> {
        let tab_plans: Vec<TablePlan> = queries
            .into_iter()
            .map(|(t, exprs)| {
                let list: Vec<String> = exprs.into_iter().collect();
                TablePlan {
                    tab: t,
                    chunks: plan_table_chunks(env, t, &list),
                    scope: tab_scope(env, t),
                }
            })
            .collect();
        let mut budget = env.max_queries.saturating_sub(*ran);
        enum Item {
            Run(usize),
            Cap(usize, Vec<String>),
        }
        let mut items = Vec::new();
        let mut jobs: Vec<QueryJob> = Vec::new();
        let mut job_scopes: Vec<Scope> = Vec::new();
        let n_tables = tab_plans.len();
        for (i, plan) in tab_plans.into_iter().enumerate() {
            let TablePlan {
                tab: t,
                chunks,
                scope,
            } = plan;
            let tables_after = n_tables - i - 1;
            for (j, chunk) in chunks.into_iter().enumerate() {
                let allowed = if j == 0 {
                    budget >= 1
                } else {
                    budget > tables_after
                };
                if allowed {
                    budget -= 1;
                    let idx = jobs.len();
                    jobs.push(QueryJob {
                        tab: t,
                        exprs: chunk.clone(),
                    });
                    job_scopes.push(scope.clone());
                    items.push(Item::Run(idx));
                } else {
                    items.push(Item::Cap(t, chunk));
                }
            }
        }
        let results = execute_jobs(env, &jobs);
        let mut error = None;
        let mut ran_now = 0usize;
        let mut started_min: Option<std::time::Instant> = None;
        for it in items {
            match it {
                Item::Cap(t, exprs) => {
                    let v =
                        LiftValue::err(ErrorCode::Value, Reason::Unsupported, LIFT_CAP_SENTENCE);
                    self.lift_mark(t, &exprs, v, true);
                }
                Item::Run(idx) => {
                    let job = &jobs[idx];
                    let scope = &job_scopes[idx];
                    let res = &results[idx];
                    if res.ran {
                        ran_now += 1;
                        if let Some(s) = res.started {
                            started_min = Some(started_min.map_or(s, |m| m.min(s)));
                        }
                    }
                    match &res.outcome {
                        Outcome::Values(values) => {
                            for (e, v) in job.exprs.iter().cloned().zip(values.iter().cloned()) {
                                self.lift.memo.insert((job.tab, e), v);
                            }
                            env.slow
                                .forget_containing(&scope.0, &scope.1, &scope.2, &job.exprs);
                        }
                        Outcome::Forbidden(object) => {
                            let v = LiftValue::err(ErrorCode::Ref, Reason::UnknownTab, object);
                            self.lift_mark(job.tab, &job.exprs, v, false);
                        }
                        Outcome::Unreadable(sentence) => {
                            let v = LiftValue::err(ErrorCode::Value, Reason::Unsupported, sentence);
                            self.lift_mark(job.tab, &job.exprs, v, false);
                        }
                        Outcome::OutOfTime => {
                            if res.ran && job.exprs.len() >= 2 {
                                env.slow.remember(&scope.0, &scope.1, &scope.2, &job.exprs);
                            }
                            let v = LiftValue::err(
                                ErrorCode::Value,
                                Reason::Unsupported,
                                LIFT_OUT_OF_TIME_SENTENCE,
                            );
                            self.lift_mark(job.tab, &job.exprs, v, true);
                        }
                        Outcome::ResourceLimit => {
                            env.slow
                                .forget_containing(&scope.0, &scope.1, &scope.2, &job.exprs);
                            let v = LiftValue::err(
                                ErrorCode::Value,
                                Reason::Unsupported,
                                LIFT_TOO_LARGE_SENTENCE,
                            );
                            self.lift_mark(job.tab, &job.exprs, v, true);
                        }
                        Outcome::WrongCount => {
                            if error.is_none() {
                                error = Some(
                                    "sheet model: the engine answered a wrong count".to_string(),
                                );
                            }
                        }
                        Outcome::Failed(m) => {
                            if error.is_none() {
                                error = Some(format!("sheet lift failed: {m}"));
                            }
                        }
                    }
                }
            }
        }
        *ran += ran_now;
        if let Some(s) = started_min {
            self.lift.lifted_since.get_or_insert(s);
        }
        if let Some(e) = error {
            return Err(e);
        }
        Ok(())
    }

    /// Evaluate the model, running the lift rounds the formulas need.
    pub(super) fn evaluate_lifted(&mut self) -> Result<(), String> {
        for k in std::mem::take(&mut self.lift.transient) {
            self.lift.memo.remove(&k);
        }
        let mut ran = 0usize;
        self.hold_unknown()?;
        self.evaluate()?;
        if self.lift.calls.is_empty() || self.lift.env.is_none() {
            return Ok(());
        }
        let mut rounds = 0;
        let mut guard = 0;
        loop {
            guard += 1;
            if guard > 10_000 {
                return Err("sheet model: the lift does not settle".into());
            }
            let rows: Vec<u32> = self.lift.calls.keys().copied().collect();
            let mut want: Vec<(u32, LiftValue)> = Vec::new();
            let mut queries: BTreeMap<usize, BTreeSet<String>> = BTreeMap::new();
            let mut pending = Vec::new();
            for r in &rows {
                let call = &self.lift.calls[r];
                match self.plan(call) {
                    Plan::Done(v) => want.push((*r, v)),
                    Plan::Query(t, e) => {
                        queries.entry(t).or_default().insert(e);
                    }
                    Plan::Pending => pending.push(*r),
                }
            }
            let mut wrote = false;
            let hidden = self.hidden_index();
            for (r, v) in want {
                let call = self.lift.calls.get_mut(&r).expect("planned call exists");
                if call.written.as_ref() != Some(&v) {
                    call.note = sentence_of(&v);
                    call.written = Some(v.clone());
                    self.model
                        .set_user_input(hidden, r as i32 + 1, 1, cell_input(&v))
                        .map_err(|e| format!("sheet model: {e}"))?;
                    wrote = true;
                }
            }
            // A call that goes back to waiting shows the sentinel again.
            for r in &pending {
                let call = self.lift.calls.get_mut(r).expect("planned call exists");
                if call.written.is_some() {
                    call.written = None;
                    call.note = None;
                    self.model
                        .set_user_input(hidden, *r as i32 + 1, 1, format!("={PENDING}"))
                        .map_err(|e| format!("sheet model: {e}"))?;
                    wrote = true;
                }
            }
            if wrote {
                self.evaluate()?;
            }
            if queries.is_empty() {
                if wrote {
                    continue;
                }
                if pending.is_empty() {
                    return Ok(());
                }
                // Nothing can run and some calls still wait: they wait on each other.
                for r in pending {
                    let call = self.lift.calls.get_mut(&r).expect("planned call exists");
                    call.forced = Some(LiftValue::err(ErrorCode::Value, Reason::Circular, ""));
                    let _ = CIRCULAR_SENTENCE;
                }
                continue;
            }
            if rounds >= MAX_ROUNDS {
                for (t, exprs) in queries {
                    for e in exprs {
                        self.lift.memo.insert(
                            (t, e),
                            LiftValue::err(ErrorCode::Na, Reason::TooManyRounds, ""),
                        );
                    }
                }
                continue;
            }
            rounds += 1;
            let env = self.lift.env.clone().expect("checked above");
            self.run_lift_round(&env, queries, &mut ran)?;
        }
    }
}

/// One table query of a lift round.
struct QueryJob {
    tab: usize,
    exprs: Vec<String>,
}

enum Outcome {
    Values(Vec<LiftValue>),
    Forbidden(String),
    Unreadable(String),
    OutOfTime,
    ResourceLimit,
    WrongCount,
    Failed(String),
}

struct JobResult {
    outcome: Outcome,
    ran: bool,
    started: Option<std::time::Instant>,
}

/// Workspace, source and reader policy of a data tab: the scope of its slow-chunk memory.
type Scope = (String, String, String);

struct TablePlan {
    tab: usize,
    chunks: Vec<Vec<String>>,
    scope: Scope,
}

/// Workspace, source and reader policy of the tab, the scope of its slow-chunk memory.
fn tab_scope(env: &LiftEnv, t: usize) -> Scope {
    let tab = &env.tabs[t];
    let key = tab.name.trim().to_lowercase();
    let source = env
        .sources
        .get(&key)
        .cloned()
        .unwrap_or_else(|| match &tab.access {
            TabAccess::Open { database, .. } => format!("{database}:{}", tab.name),
            _ => tab.name.clone(),
        });
    let policy = match &tab.access {
        TabAccess::Open { masked, .. } => format!("{}|mask:{masked:?}", env.policy),
        _ => env.policy.clone(),
    };
    (env.workspace.clone(), source, policy)
}

/// Splits a chunk that the memory holds as slow into halves, recursively; an unremembered
/// chunk is sent whole.
fn split_remembered(slow: &SlowMemory, scope: &Scope, set: Vec<String>) -> Vec<Vec<String>> {
    if set.len() < 2 {
        return vec![set];
    }
    if !slow.has_chunk_within(&scope.0, &scope.1, &scope.2, &set) {
        return vec![set];
    }
    let mid = set.len() / 2;
    let mut out = split_remembered(slow, scope, set[..mid].to_vec());
    out.extend(split_remembered(slow, scope, set[mid..].to_vec()));
    out
}

/// The chunks one table sends this round: at most [`MAX_EXPRS_PER_QUERY`] expressions each,
/// split further only where earlier opens remembered a slow chunk.
fn plan_table_chunks(env: &LiftEnv, t: usize, exprs: &[String]) -> Vec<Vec<String>> {
    let scope = tab_scope(env, t);
    let mut out = Vec::new();
    for chunk in exprs.chunks(MAX_EXPRS_PER_QUERY) {
        out.extend(split_remembered(&env.slow, &scope, chunk.to_vec()));
    }
    out
}

/// All the time left of the request minus the reply reserve.
fn lift_remaining(env: &LiftEnv) -> Option<std::time::Duration> {
    let cutoff = lift_answer_cutoff(env)?;
    let now = (env.clock)();
    Some(cutoff.saturating_duration_since(now))
}

/// Runs `jobs` side by side, at most [`MAX_LIFT_TABLES_AT_ONCE`] at a time, in job order of
/// starting. The next job starts as soon as one ends.
fn execute_jobs(env: &LiftEnv, jobs: &[QueryJob]) -> Vec<JobResult> {
    if jobs.is_empty() {
        return Vec::new();
    }
    let next_job = std::sync::Mutex::new(0usize);
    let results: std::sync::Mutex<Vec<Option<JobResult>>> =
        std::sync::Mutex::new((0..jobs.len()).map(|_| None).collect());
    let workers = jobs.len().min(MAX_LIFT_TABLES_AT_ONCE);
    std::thread::scope(|s| {
        for _ in 0..workers {
            s.spawn(|| loop {
                let idx = {
                    let mut g = next_job.lock().unwrap();
                    if *g >= jobs.len() {
                        break;
                    }
                    let i = *g;
                    *g += 1;
                    i
                };
                let job = &jobs[idx];
                let remaining = lift_remaining(env);
                let started = std::time::Instant::now();
                let result = match remaining {
                    Some(r) if r.is_zero() => JobResult {
                        outcome: Outcome::OutOfTime,
                        ran: false,
                        started: None,
                    },
                    remaining => {
                        let q = LiftQuery {
                            tab: env.tabs[job.tab].name.clone(),
                            exprs: job.exprs.clone(),
                        };
                        let outcome = match env.lifter.run_within(&q, remaining) {
                            Ok(values) if values.len() == job.exprs.len() => {
                                Outcome::Values(values)
                            }
                            Ok(_) => Outcome::WrongCount,
                            Err(LiftFail::Forbidden(object)) => Outcome::Forbidden(object),
                            Err(LiftFail::Unreadable(sentence)) => Outcome::Unreadable(sentence),
                            Err(LiftFail::OutOfTime) => Outcome::OutOfTime,
                            Err(LiftFail::ResourceLimit) => Outcome::ResourceLimit,
                            Err(LiftFail::Failed(m)) => Outcome::Failed(m),
                        };
                        JobResult {
                            outcome,
                            ran: true,
                            started: Some(started),
                        }
                    }
                };
                results.lock().unwrap()[idx] = Some(result);
            });
        }
    });
    results
        .into_inner()
        .unwrap_or_else(|p| p.into_inner())
        .into_iter()
        .map(|r| r.expect("every job ran"))
        .collect()
}

fn lift_answer_cutoff(env: &LiftEnv) -> Option<std::time::Instant> {
    env.deadline
        .map(|d| d.checked_sub(LIFT_ANSWER_RESERVE).unwrap_or(d))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env() -> LiftEnv {
        struct Nop;
        impl Lifter for Nop {
            fn run(&self, _: &LiftQuery) -> Result<Vec<LiftValue>, LiftFail> {
                Ok(vec![])
            }
        }
        LiftEnv::new(
            vec![
                LiftTab {
                    name: "Orders".into(),
                    access: TabAccess::Open {
                        database: "d".into(),
                        masked: BTreeSet::new(),
                    },
                },
                LiftTab {
                    name: "My Tab".into(),
                    access: TabAccess::Open {
                        database: "d".into(),
                        masked: BTreeSet::new(),
                    },
                },
            ],
            Arc::new(Nop),
        )
    }

    #[test]
    fn finds_table_refs_outside_strings() {
        let r = table_refs("SUM(Orders[Revenue])+\"Orders[x]\"+'My Tab'[Key]+A1");
        let names: Vec<_> = r
            .iter()
            .map(|r| (r.name.as_str(), r.col.as_str()))
            .collect();
        assert_eq!(names, vec![("Orders", "Revenue"), ("My Tab", "Key")]);
    }

    #[test]
    fn qualifies_cells_and_ranges_but_not_qualified_names() {
        assert_eq!(qualify("B1*2", "S"), "'S'!B1*2");
        assert_eq!(qualify("A1:B2", "S"), "'S'!A1:B2");
        assert_eq!(qualify("Inputs!B2", "S"), "Inputs!B2");
        assert_eq!(qualify("\"A1\"&A1", "S"), "\"A1\"&'S'!A1");
        assert_eq!(qualify("LOG10(2)", "S"), "LOG10(2)");
    }

    #[test]
    fn drafts_a_sum_and_keeps_the_rest_of_the_formula() {
        let d = draft(&env(), "S", "=1+SUM(Orders[Revenue])").unwrap();
        assert_eq!(d.visible, format!("=1+{}", marker(0)));
        assert_eq!(d.checks[0], "=1+0");
        assert_eq!(d.calls.len(), 1);
        assert!(d.note.is_none());
    }

    #[test]
    fn a_bare_column_is_a_value_error_with_the_sentence() {
        let d = draft(&env(), "S", "=Orders[Revenue]*2").unwrap();
        assert_eq!(d.visible, "=#VALUE!*2");
        assert_eq!(d.note.as_deref(), Some(BARE_REF_SENTENCE));
        let d = draft(&env(), "S", "=LEN(Orders[Revenue])").unwrap();
        assert!(d.visible.contains("#VALUE!"));
        let d = draft(&env(), "S", "=SUM(Orders[Revenue]*2)").unwrap();
        assert!(d.calls.is_empty() || d.note.is_some());
    }

    #[test]
    fn formulas_without_a_data_tab_are_left_alone() {
        assert!(draft(&env(), "S", "=SUM(A1:A3)").is_none());
        assert!(draft(&env(), "S", "=Other[Col]").is_none());
        assert!(draft(&env(), "S", "plain").is_none());
    }

    #[test]
    fn args_become_hidden_cells_and_nested_lifts_get_markers() {
        let d = draft(
            &env(),
            "S",
            "=SUMIFS(Orders[Rev],Orders[Key],XLOOKUP(B1,Orders[A],Orders[B]))",
        )
        .unwrap();
        assert_eq!(d.calls.len(), 1);
        // The inner XLOOKUP is an argument of the outer call, so it is a hidden cell.
        let Node::Fn { name, args } = &d.calls[0].root else {
            panic!()
        };
        assert_eq!(name, "SUMIFS");
        assert!(matches!(args[2], Node::Fn { .. }) || matches!(args[2], Node::Cell(_)));
    }

    #[test]
    fn quoted_tab_names_render_back() {
        let e = env();
        let n = Node::Fn {
            name: "SUM".into(),
            args: vec![Node::Col {
                tab: 1,
                col: "Net [x]".into(),
            }],
        };
        assert_eq!(render(&e, &n, &[]).unwrap(), "SUM('My Tab'[Net '[x']])");
    }

    #[test]
    fn literals_render_with_doubled_quotes() {
        assert_eq!(literal(&LiftValue::Text("a\"b".into())), "\"a\"\"b\"");
        assert_eq!(literal(&LiftValue::Num(2.5)), "2.5");
    }

    #[test]
    fn slow_memory_keeps_a_thousand_and_evicts_the_oldest_first() {
        let slow = SlowMemory::default();
        for i in 0..=LIFT_SLOW_MEMORY_CAP {
            slow.remember("ws", "src", "reader", &[format!("f{i}a"), format!("f{i}b")]);
        }
        assert_eq!(slow.len(), LIFT_SLOW_MEMORY_CAP);
        let sets = slow.sets_for("ws", "src", "reader");
        assert_eq!(sets.len(), LIFT_SLOW_MEMORY_CAP);
        assert!(
            !sets.iter().any(|s| s[0] == "f0a"),
            "the oldest entry must go first"
        );
        assert!(sets.iter().any(|s| s[0] == "f1000a"), "the newest stays");
    }
}
