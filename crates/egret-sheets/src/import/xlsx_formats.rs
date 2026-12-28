//! XLSX formats (G7b plan B5): cell styles, merges, sizes, hidden lines, frozen panes and
//! conditional rules, read from `xl/styles.xml`, `xl/theme/theme1.xml` and one worksheet.
//!
//! A pure module: bytes in, [`RawFormats`] out. [`super::formats`] puts them on a tab.
//!
//! The file is hostile:
//! - counts are checked before anything is stored, and `count` attributes are never read;
//! - column spans are clipped to the sheet, never walked past [`MAX_COLS`](crate::sheet::content::MAX_COLS);
//! - the reader is flat (no recursion) and holds at most [`MAX_EVENT_BYTES`] for one XML event;
//! - a document type declaration, an entity other than the five built-in ones, malformed or
//!   truncated XML, nesting deeper than [`MAX_DEPTH`], or more than [`MAX_XF`] cell formats,
//!   fonts, fills, borders or rule formats give "values only" ([`Losses::unreadable`]).
//!
//! Only the deadline is an error ([`ImportError::Timeout`]): bad formats never block values.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read};
use std::path::Path;
use std::rc::Rc;

use quick_xml::events::{BytesStart, Event};
use quick_xml::XmlVersion;

use super::xlsx::{inflate, part_key, Layout, INFLATE_BUF};
use super::{ImportError, Limits};
use crate::sheet::cond::CondWhen;

/// Cell formats, fonts, fills, borders and rule formats a file may hold (Excel's own limit).
pub const MAX_XF: usize = 65_490;
/// Distinct Egret styles per sheet; later ones are dropped.
pub const MAX_STYLES: usize = 4_000;
/// Styled cells without a value, inside the used area.
pub const MAX_STYLED_EMPTY: u64 = 50_000;
/// Merges kept per sheet.
pub const MAX_MERGES: usize = 10_000;
/// Cells covered by the kept merges, in total.
pub const MAX_MERGED_CELLS: u64 = 200_000;
/// Rules kept per sheet.
pub const MAX_RULES: usize = 100;
/// Custom formula rules kept per sheet.
pub const MAX_FORMULA_RULES: usize = 10;
/// Ranges one rule may cover.
pub const MAX_RULE_RANGES: usize = 20;
/// A rule's text or formula, in characters.
pub const MAX_RULE_TEXT: usize = 255;
/// A number format code, in characters.
pub const MAX_NUM_FMT: usize = 100;
/// Element nesting the reader follows.
pub const MAX_DEPTH: usize = 64;
/// Bytes one XML event (a tag with its attributes, or one run of text) may span.
pub const MAX_EVENT_BYTES: u64 = 4 * 1024 * 1024;
/// `<col>` elements read; Excel writes at most one per column.
const MAX_COL_DEFS: u32 = 16_384;
/// XML events between deadline checks.
const CHECK_EVERY: u64 = 4096;

/// Fonts Egret offers (G7a plan); any other family is imported as the default font.
pub const FONTS: [&str; 8] = [
    "Inter",
    "Arial",
    "Calibri",
    "Courier New",
    "Georgia",
    "Roboto Mono",
    "Times New Roman",
    "Verdana",
];

/// The parts [`read_formats`] reads besides the sheet.
#[derive(Debug, Clone, Copy, Default)]
pub struct FormatParts<'a> {
    /// `xl/styles.xml`.
    pub styles: &'a [u8],
    /// `xl/theme/theme1.xml`; `None`: the Office default colours.
    pub theme: Option<&'a [u8]>,
}

/// [`FormatParts`] read from a file by [`read_format_parts`].
#[derive(Debug, Clone, Default)]
pub struct OwnedFormatParts {
    pub styles: Vec<u8>,
    pub theme: Option<Vec<u8>>,
}

impl OwnedFormatParts {
    pub fn parts(&self) -> FormatParts<'_> {
        FormatParts {
            styles: &self.styles,
            theme: self.theme.as_deref(),
        }
    }
}

/// One cell border side.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct RawBorder {
    /// `thin`, `medium`, `thick`, `dashed`, `dotted` or `double`.
    pub style: String,
    /// `#rrggbb`; `None`: automatic.
    pub color: Option<String>,
}

/// Border sides of a cell.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct RawBorders {
    pub top: Option<RawBorder>,
    pub right: Option<RawBorder>,
    pub bottom: Option<RawBorder>,
    pub left: Option<RawBorder>,
}

/// A cell style in Egret's terms. `Default` is the plain cell and is never recorded.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct RawStyle {
    /// One of [`FONTS`]; `None`: the default font (also the file's own default font).
    pub font: Option<String>,
    /// Points, 6–72; `None`: the default size.
    pub size: Option<u32>,
    pub b: bool,
    pub i: bool,
    pub u: bool,
    pub strike: bool,
    /// Text colour, `#rrggbb`.
    pub color: Option<String>,
    /// Fill colour, `#rrggbb`.
    pub fill: Option<String>,
    pub borders: RawBorders,
    /// `left`, `center` or `right`.
    pub h: Option<String>,
    /// `top` or `middle`; bottom is the default.
    pub v: Option<String>,
    pub wrap: bool,
    pub num_fmt: Option<String>,
}

/// A rule's number comparison.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NumOp {
    Gt,
    Gte,
    Lt,
    Lte,
    Eq,
    Ne,
    Between,
    NotBetween,
}

/// A rule's text comparison.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextOp {
    Contains,
    NotContains,
    StartsWith,
    EndsWith,
    Equals,
}

/// How a colour scale point is placed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PointKind {
    Min,
    Max,
    Number,
    Percent,
    Percentile,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawPoint {
    pub kind: PointKind,
    pub value: Option<String>,
    /// `#rrggbb`.
    pub color: String,
}

/// When a rule matches (plan: `CondWhen`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RawWhen {
    Number {
        op: NumOp,
        a: String,
        b: Option<String>,
    },
    Text {
        op: TextOp,
        value: String,
    },
    Empty,
    NotEmpty,
    /// Written for the top-left cell of the first range, without `=`, `_xlfn.` removed.
    Formula {
        formula: String,
    },
    Scale {
        min: RawPoint,
        mid: Option<RawPoint>,
        max: RawPoint,
    },
}

/// What a matching rule paints (plan: `CondStyle`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RawCondStyle {
    pub b: Option<bool>,
    pub i: Option<bool>,
    pub u: Option<bool>,
    pub strike: Option<bool>,
    pub color: Option<String>,
    pub fill: Option<String>,
}

impl RawCondStyle {
    fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// One conditional rule, in priority order in [`RawFormats::rules`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawRule {
    /// `(r0, c0, r1, c1)`, zero-based, inclusive, clipped to the sheet.
    pub ranges: Vec<(u32, u32, u32, u32)>,
    pub when: RawWhen,
    /// `None` only for [`RawWhen::Scale`].
    pub style: Option<RawCondStyle>,
    pub stop: bool,
}

/// Why a rule was left out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RuleKind {
    DataBar,
    IconSet,
    TopBottom,
    Duplicates,
    Dates,
    Average,
    /// Past [`MAX_RULES`], [`MAX_FORMULA_RULES`], [`MAX_RULE_RANGES`] or [`MAX_RULE_TEXT`].
    OverLimit,
    /// Any other kind, or a rule Egret cannot show (no range in the sheet, no format).
    Other,
}

/// What did not come across, counted for the import notices.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Losses {
    /// Cells whose format was changed to the closest Egret format.
    pub changed: u64,
    /// Cells that lost (part of) their format.
    pub dropped: u64,
    /// Merges left out.
    pub merges: u64,
    /// Rules left out, by kind.
    pub rules: BTreeMap<RuleKind, u64>,
    /// The formats could not be read safely: values only.
    pub unreadable: bool,
}

/// The formats of one sheet.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RawFormats {
    pub styles: Vec<RawStyle>,
    /// `(row, column, index in styles)`, zero-based, sorted, one per cell.
    pub cells: Vec<(u32, u32, u32)>,
    /// `(r0, c0, r1, c1)`, zero-based, inclusive, in file order, no overlaps.
    pub merges: Vec<(u32, u32, u32, u32)>,
    /// Column → width in pixels.
    pub col_widths: BTreeMap<u32, u32>,
    /// Row → height in pixels.
    pub row_heights: BTreeMap<u32, u32>,
    pub hidden_cols: BTreeSet<u32>,
    pub hidden_rows: BTreeSet<u32>,
    /// (rows, columns) frozen.
    pub frozen: (u32, u32),
    pub rules: Vec<RawRule>,
    pub losses: Losses,
}

impl RawFormats {
    fn unreadable() -> Self {
        Self {
            losses: Losses {
                unreadable: true,
                ..Losses::default()
            },
            ..Self::default()
        }
    }
}

/// Why reading stopped early.
#[derive(Debug)]
enum Halt {
    /// Values only.
    Unreadable,
    Timeout,
}

impl From<ImportError> for Halt {
    fn from(e: ImportError) -> Self {
        match e {
            ImportError::Timeout => Halt::Timeout,
            _ => Halt::Unreadable,
        }
    }
}

type Step<T> = Result<T, Halt>;

/// Read the styles and theme parts of an xlsx from the folder `_rels/.rels` names (`xl/` for
/// every common producer), after the same [`Layout::scan`] the import guard makes: no more than
/// [`MAX_ZIP_ENTRIES`](super::xlsx::MAX_ZIP_ENTRIES) entries, none encrypted, no two calamine
/// sees as one part. Each part is held to its [`Layout::limit`] and both to one budget of
/// `max_uncompressed` (the declared size is not trusted); a part that does not open is refused.
/// A missing styles part reads as empty.
pub fn read_format_parts(path: &Path, limits: &Limits) -> Result<OwnedFormatParts, ImportError> {
    let file = File::open(path).map_err(|_| ImportError::format())?;
    let mut zip = zip::ZipArchive::new(BufReader::new(file)).map_err(|_| ImportError::format())?;
    let mut budget = limits.max_uncompressed;
    let mut buf = vec![0u8; INFLATE_BUF];
    let layout = Layout::scan(&mut zip, limits, &mut budget, &mut buf)?;
    let mut out = OwnedFormatParts::default();
    for (want, is_styles) in [(layout.styles(), true), (layout.theme(), false)] {
        limits.check_deadline()?;
        // Found the way calamine finds a part (`part_key`); the scan left at most one per key.
        let Some(index) = zip.file_names_raw().position(|n| part_key(n) == want) else {
            continue;
        };
        let mut entry = zip.by_index(index).map_err(|_| ImportError::format())?;
        let (total, kept) = inflate(
            &mut entry,
            &mut buf,
            budget,
            layout.limit(want),
            true,
            limits,
        )?;
        budget -= total;
        if is_styles {
            out.styles = kept;
        } else {
            out.theme = Some(kept);
        }
    }
    Ok(out)
}

/// Read one sheet's formats. `used` is the (rows, columns) extent of its values: styled cells
/// outside it are dropped, and styled cells without a value inside it count against
/// [`MAX_STYLED_EMPTY`].
pub fn read_formats(
    parts: &FormatParts<'_>,
    sheet: impl BufRead,
    used: (u32, u32),
    limits: &Limits,
) -> Result<RawFormats, ImportError> {
    match read_all(parts, sheet, used, limits) {
        Ok(f) => Ok(f),
        Err(Halt::Timeout) => Err(ImportError::Timeout),
        Err(Halt::Unreadable) => Ok(RawFormats::unreadable()),
    }
}

fn read_all(
    parts: &FormatParts<'_>,
    sheet: impl BufRead,
    used: (u32, u32),
    limits: &Limits,
) -> Step<RawFormats> {
    limits.check_deadline()?;
    let theme = match parts.theme {
        Some(t) => read_theme(t, limits)?,
        None => OFFICE_THEME,
    };
    let styles = read_styles(parts.styles, limits)?;
    let palette = Palette {
        theme,
        indexed: if styles.indexed.is_empty() {
            INDEXED.to_vec()
        } else {
            styles.indexed.clone()
        },
    };
    let mut sheet_reader = SheetReader::new(&styles, &palette, used, limits);
    sheet_reader.read(sheet)?;
    Ok(sheet_reader.finish())
}

// ---------------------------------------------------------------------------------------------
// The XML reader.

/// Counts the bytes taken since the last event; refuses to read once one event passes
/// [`MAX_EVENT_BYTES`], so a huge attribute or text run is never buffered whole.
pub(super) struct Capped<R> {
    pub(super) inner: R,
    pub(super) used: Rc<Cell<u64>>,
}

impl<R: Read> Read for Capped<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.used.get() > MAX_EVENT_BYTES {
            return Err(io::Error::other("xml event too large"));
        }
        let len = buf.len().min(64 * 1024);
        let n = self.inner.read(&mut buf[..len])?;
        self.used.set(self.used.get() + n as u64);
        Ok(n)
    }
}

impl<R: BufRead> BufRead for Capped<R> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        if self.used.get() > MAX_EVENT_BYTES {
            return Err(io::Error::other("xml event too large"));
        }
        // Handed out in small pieces, so the count is checked inside one long event too.
        let b = self.inner.fill_buf()?;
        Ok(&b[..b.len().min(64 * 1024)])
    }

    fn consume(&mut self, n: usize) {
        self.used.set(self.used.get() + n as u64);
        self.inner.consume(n);
    }
}

struct Xml<R> {
    reader: quick_xml::Reader<Capped<R>>,
    used: Rc<Cell<u64>>,
    depth: usize,
    events: u64,
}

impl<R: BufRead> Xml<R> {
    fn new(inner: R) -> Self {
        let used = Rc::new(Cell::new(0));
        let reader = quick_xml::Reader::from_reader(Capped {
            inner,
            used: used.clone(),
        });
        Self {
            reader,
            used,
            depth: 0,
            events: 0,
        }
    }

    /// The next event, refusing what the module refuses (see the module docs).
    fn next<'b>(&mut self, buf: &'b mut Vec<u8>, limits: &Limits) -> Step<Event<'b>> {
        buf.clear();
        self.used.set(0);
        self.events += 1;
        if self.events.is_multiple_of(CHECK_EVERY) {
            limits.check_deadline()?;
        }
        let ev = self
            .reader
            .read_event_into(buf)
            .map_err(|_| Halt::Unreadable)?;
        match &ev {
            Event::Start(e) => {
                self.depth += 1;
                if self.depth > MAX_DEPTH {
                    return Err(Halt::Unreadable);
                }
                check_attrs(e)?;
            }
            Event::Empty(e) => check_attrs(e)?,
            Event::End(_) => self.depth = self.depth.saturating_sub(1),
            Event::DocType(_) => return Err(Halt::Unreadable),
            Event::GeneralRef(r) => {
                if r.is_char_ref() {
                    if !matches!(r.resolve_char_ref(), Ok(Some(_))) {
                        return Err(Halt::Unreadable);
                    }
                } else if builtin_entity(&r.xml10_content()).is_none() {
                    return Err(Halt::Unreadable);
                }
            }
            Event::Eof if self.depth != 0 => return Err(Halt::Unreadable),
            _ => {}
        }
        Ok(ev)
    }
}

fn builtin_entity(name: &str) -> Option<char> {
    Some(match name {
        "lt" => '<',
        "gt" => '>',
        "amp" => '&',
        "apos" => '\'',
        "quot" => '"',
        _ => return None,
    })
}

/// Every attribute must parse, and unescape when it holds an entity.
fn check_attrs(e: &BytesStart<'_>) -> Step<()> {
    for a in e.attributes() {
        let a = a.map_err(|_| Halt::Unreadable)?;
        if a.value.contains('&') && a.normalized_value(XmlVersion::Implicit1_0).is_err() {
            return Err(Halt::Unreadable);
        }
    }
    Ok(())
}

fn attr(e: &BytesStart<'_>, name: &str) -> Option<String> {
    e.attributes()
        .flatten()
        .find(|a| a.key.local_name().as_ref() == name)
        .and_then(|a| {
            a.normalized_value(XmlVersion::Implicit1_0)
                .ok()
                .map(|v| v.into_owned())
        })
}

fn num<T: std::str::FromStr>(e: &BytesStart<'_>, name: &str) -> Option<T> {
    attr(e, name).and_then(|v| v.trim().parse().ok())
}

fn flag(e: &BytesStart<'_>, name: &str, default: bool) -> bool {
    match attr(e, name).as_deref().map(str::trim) {
        Some("1" | "true") => true,
        Some("0" | "false") => false,
        _ => default,
    }
}

/// `<b/>`, `<i/>`, `<strike/>`: on unless `val` says off.
fn on(e: &BytesStart<'_>) -> bool {
    flag(e, "val", true)
}

fn local(e: &BytesStart<'_>) -> String {
    e.local_name().as_ref().to_string()
}

// ---------------------------------------------------------------------------------------------
// Colours.

type Rgb = [u8; 3];

/// Theme colours by `theme` index: lt1, dk1, lt2, dk2 (the first two pairs swapped from their
/// order in the theme part), accent1–6, hlink, folHlink.
type Theme = [Rgb; 12];

const OFFICE_THEME: Theme = [
    [0xFF, 0xFF, 0xFF],
    [0x00, 0x00, 0x00],
    [0xE7, 0xE6, 0xE6],
    [0x44, 0x54, 0x6A],
    [0x44, 0x72, 0xC4],
    [0xED, 0x7D, 0x31],
    [0xA5, 0xA5, 0xA5],
    [0xFF, 0xC0, 0x00],
    [0x5B, 0x9B, 0xD5],
    [0x70, 0xAD, 0x47],
    [0x05, 0x63, 0xC1],
    [0x95, 0x4F, 0x72],
];

/// The legacy palette; 64 and 65 are the automatic colours.
const INDEXED: [Rgb; 64] = {
    const fn c(v: u32) -> Rgb {
        [(v >> 16) as u8, (v >> 8) as u8, v as u8]
    }
    [
        c(0x000000),
        c(0xFFFFFF),
        c(0xFF0000),
        c(0x00FF00),
        c(0x0000FF),
        c(0xFFFF00),
        c(0xFF00FF),
        c(0x00FFFF),
        c(0x000000),
        c(0xFFFFFF),
        c(0xFF0000),
        c(0x00FF00),
        c(0x0000FF),
        c(0xFFFF00),
        c(0xFF00FF),
        c(0x00FFFF),
        c(0x800000),
        c(0x008000),
        c(0x000080),
        c(0x808000),
        c(0x800080),
        c(0x008080),
        c(0xC0C0C0),
        c(0x808080),
        c(0x9999FF),
        c(0x993366),
        c(0xFFFFCC),
        c(0xCCFFFF),
        c(0x660066),
        c(0xFF8080),
        c(0x0066CC),
        c(0xCCCCFF),
        c(0x000080),
        c(0xFF00FF),
        c(0xFFFF00),
        c(0x00FFFF),
        c(0x800080),
        c(0x800000),
        c(0x008080),
        c(0x0000FF),
        c(0x00CCFF),
        c(0xCCFFFF),
        c(0xCCFFCC),
        c(0xFFFF99),
        c(0x99CCFF),
        c(0xFF99CC),
        c(0xCC99FF),
        c(0xFFCC99),
        c(0x3366FF),
        c(0x33CCCC),
        c(0x99CC00),
        c(0xFFCC00),
        c(0xFF9900),
        c(0xFF6600),
        c(0x666699),
        c(0x969696),
        c(0x003366),
        c(0x339966),
        c(0x003300),
        c(0x333300),
        c(0x993300),
        c(0x993366),
        c(0x333399),
        c(0x333333),
    ]
};

/// A colour as written: `rgb`, `theme`, `indexed` or `auto`, with a tint.
#[derive(Debug, Clone, Default, PartialEq)]
struct ColorRef {
    rgb: Option<String>,
    theme: Option<String>,
    indexed: Option<String>,
    auto: bool,
    tint: Option<String>,
}

fn color_ref(e: &BytesStart<'_>) -> ColorRef {
    ColorRef {
        rgb: attr(e, "rgb"),
        theme: attr(e, "theme"),
        indexed: attr(e, "indexed"),
        auto: flag(e, "auto", false),
        tint: attr(e, "tint"),
    }
}

/// A colour turned into fixed RGB.
#[derive(Debug, Clone, PartialEq)]
enum Resolved {
    /// Automatic: the default.
    Auto,
    Rgb(String),
    /// Could not be read; the default is used and the format counts as changed.
    Bad,
}

struct Palette {
    theme: Theme,
    indexed: Vec<Rgb>,
}

impl Palette {
    fn resolve(&self, c: &ColorRef) -> Resolved {
        let base = if let Some(rgb) = &c.rgb {
            match parse_rgb(rgb) {
                Some(v) => v,
                None => return Resolved::Bad,
            }
        } else if let Some(t) = &c.theme {
            match t
                .trim()
                .parse::<usize>()
                .ok()
                .and_then(|i| self.theme.get(i))
            {
                Some(v) => *v,
                None => return Resolved::Bad,
            }
        } else if let Some(i) = &c.indexed {
            match i.trim().parse::<usize>() {
                Ok(64 | 65) => return Resolved::Auto,
                Ok(i) => match self.indexed.get(i) {
                    Some(v) => *v,
                    None => return Resolved::Bad,
                },
                Err(_) => return Resolved::Bad,
            }
        } else {
            // `auto="1"`, or nothing at all.
            return Resolved::Auto;
        };
        let tinted = match c.tint.as_deref().map(|t| t.trim().parse::<f64>()) {
            None => base,
            Some(Ok(t)) if t.is_finite() => apply_tint(base, t.clamp(-1.0, 1.0)),
            Some(_) => return Resolved::Bad,
        };
        Resolved::Rgb(hex(tinted))
    }
}

fn hex(c: Rgb) -> String {
    format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])
}

/// `RRGGBB` or `AARRGGBB` (alpha ignored).
fn parse_rgb(s: &str) -> Option<Rgb> {
    let s = s.trim();
    let s = match s.len() {
        8 => s.get(2..)?,
        6 => s,
        _ => return None,
    };
    let v = u32::from_str_radix(s, 16).ok()?;
    Some([(v >> 16) as u8, (v >> 8) as u8, v as u8])
}

/// Hue, luminance and saturation on Windows' integer scale, as Excel computes theme tints.
const HLS_MAX: i32 = 240;
const RGB_MAX: i32 = 255;

fn to_hls([r, g, b]: Rgb) -> (i32, i32, i32) {
    let (r, g, b) = (i32::from(r), i32::from(g), i32::from(b));
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = ((max + min) * HLS_MAX + RGB_MAX) / (2 * RGB_MAX);
    if max == min {
        return (HLS_MAX * 2 / 3, l, 0);
    }
    let d = max - min;
    let s = if l <= HLS_MAX / 2 {
        (d * HLS_MAX + (max + min) / 2) / (max + min)
    } else {
        (d * HLS_MAX + (2 * RGB_MAX - max - min) / 2) / (2 * RGB_MAX - max - min)
    };
    let part = |v: i32| ((max - v) * (HLS_MAX / 6) + d / 2) / d;
    let (rd, gd, bd) = (part(r), part(g), part(b));
    let mut h = if r == max {
        bd - gd
    } else if g == max {
        HLS_MAX / 3 + rd - bd
    } else {
        2 * HLS_MAX / 3 + gd - rd
    };
    if h < 0 {
        h += HLS_MAX;
    }
    if h > HLS_MAX {
        h -= HLS_MAX;
    }
    (h, l, s)
}

fn hue(n1: i32, n2: i32, mut h: i32) -> i32 {
    if h < 0 {
        h += HLS_MAX;
    }
    if h > HLS_MAX {
        h -= HLS_MAX;
    }
    if h < HLS_MAX / 6 {
        n1 + ((n2 - n1) * h + HLS_MAX / 12) / (HLS_MAX / 6)
    } else if h < HLS_MAX / 2 {
        n2
    } else if h < HLS_MAX * 2 / 3 {
        n1 + ((n2 - n1) * (HLS_MAX * 2 / 3 - h) + HLS_MAX / 12) / (HLS_MAX / 6)
    } else {
        n1
    }
}

fn from_hls(h: i32, l: i32, s: i32) -> Rgb {
    let ch = |v: i32| v.clamp(0, 255) as u8;
    if s == 0 {
        let v = ch(l * RGB_MAX / HLS_MAX);
        return [v, v, v];
    }
    let m2 = if l <= HLS_MAX / 2 {
        (l * (HLS_MAX + s) + HLS_MAX / 2) / HLS_MAX
    } else {
        l + s - (l * s + HLS_MAX / 2) / HLS_MAX
    };
    let m1 = 2 * l - m2;
    let c = |h: i32| ch((hue(m1, m2, h) * RGB_MAX + HLS_MAX / 2) / HLS_MAX);
    [c(h + HLS_MAX / 3), c(h), c(h - HLS_MAX / 3)]
}

/// A tint moves the luminance toward black (negative) or white (positive), in HLS.
fn apply_tint(c: Rgb, tint: f64) -> Rgb {
    if tint == 0.0 {
        return c;
    }
    let (h, l, s) = to_hls(c);
    let l = f64::from(l);
    let max = f64::from(HLS_MAX);
    let l = if tint < 0.0 {
        l * (1.0 + tint)
    } else {
        l * (1.0 - tint) + max * tint
    };
    from_hls(h, (l.round() as i32).clamp(0, HLS_MAX), s)
}

fn read_theme(bytes: &[u8], limits: &Limits) -> Step<Theme> {
    let mut theme = OFFICE_THEME;
    let mut x = Xml::new(bytes);
    let mut buf = Vec::new();
    let mut in_scheme = false;
    let mut done = false;
    let mut slot: Option<usize> = None;
    loop {
        match x.next(&mut buf, limits)? {
            Event::Start(e) | Event::Empty(e) => {
                let name = local(&e);
                match name.as_str() {
                    "clrScheme" if !done => in_scheme = true,
                    _ if in_scheme => {
                        if let Some(i) = theme_slot(&name) {
                            slot = Some(i);
                        } else if let Some(i) = slot {
                            let v = match name.as_str() {
                                "srgbClr" => attr(&e, "val"),
                                "sysClr" => attr(&e, "lastClr"),
                                _ => None,
                            };
                            if let Some(rgb) = v.as_deref().and_then(parse_rgb) {
                                theme[i] = rgb;
                            }
                        }
                    }
                    _ => {}
                }
            }
            Event::End(e) => {
                let name = local_end(&e);
                if name == "clrScheme" && in_scheme {
                    in_scheme = false;
                    done = true;
                } else if theme_slot(&name).is_some() {
                    slot = None;
                }
            }
            Event::Eof => return Ok(theme),
            _ => {}
        }
    }
}

fn local_end(e: &quick_xml::events::BytesEnd<'_>) -> String {
    e.local_name().as_ref().to_string()
}

fn theme_slot(name: &str) -> Option<usize> {
    Some(match name {
        "lt1" => 0,
        "dk1" => 1,
        "lt2" => 2,
        "dk2" => 3,
        "accent1" => 4,
        "accent2" => 5,
        "accent3" => 6,
        "accent4" => 7,
        "accent5" => 8,
        "accent6" => 9,
        "hlink" => 10,
        "folHlink" => 11,
        _ => return None,
    })
}

// ---------------------------------------------------------------------------------------------
// styles.xml

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Under {
    None,
    Single,
    /// Double or accounting: shown as single.
    Other,
}

#[derive(Debug, Clone, Default)]
struct Font {
    name: Option<String>,
    size: Option<f64>,
    b: Option<bool>,
    i: Option<bool>,
    u: Option<Under>,
    strike: Option<bool>,
    color: Option<ColorRef>,
}

#[derive(Debug, Clone, Default)]
struct Fill {
    pattern: Option<String>,
    fg: Option<ColorRef>,
    bg: Option<ColorRef>,
    gradient: bool,
}

#[derive(Debug, Clone, Default)]
struct Side {
    style: Option<String>,
    color: Option<ColorRef>,
}

#[derive(Debug, Clone, Default)]
struct Border {
    /// top, right, bottom, left.
    sides: [Side; 4],
}

#[derive(Debug, Clone, Default)]
struct Xf {
    num_fmt: u32,
    font: u32,
    fill: u32,
    border: u32,
    h: Option<String>,
    v: Option<String>,
    wrap: bool,
    /// Rotation, indent or shrink to fit: not kept.
    dropped: bool,
}

#[derive(Debug, Clone, Default)]
struct Dxf {
    font: Option<Font>,
    fill: Option<Fill>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sec {
    None,
    Fonts,
    Fills,
    Borders,
    CellXfs,
    Dxfs,
    Indexed,
}

#[derive(Debug, Default)]
struct Styles {
    num_fmts: HashMap<u32, String>,
    fonts: Vec<Font>,
    fills: Vec<Fill>,
    borders: Vec<Border>,
    xfs: Vec<Xf>,
    dxfs: Vec<Dxf>,
    indexed: Vec<Rgb>,
}

/// Push unless the list is full; a full list means the file is past Excel's own limits.
fn push<T>(v: &mut Vec<T>, item: T) -> Step<()> {
    if v.len() >= MAX_XF {
        return Err(Halt::Unreadable);
    }
    v.push(item);
    Ok(())
}

fn side_index(name: &str) -> Option<usize> {
    Some(match name {
        "top" => 0,
        "right" | "end" => 1,
        "bottom" => 2,
        "left" | "start" => 3,
        _ => return None,
    })
}

/// Building state while `styles.xml` streams past.
#[derive(Default)]
struct StylesBuild {
    out: Styles,
    sec: Option<Sec>,
    font: Option<Font>,
    fill: Option<Fill>,
    border: Option<Border>,
    side: Option<usize>,
    xf: Option<Xf>,
    dxf: Option<Dxf>,
}

impl StylesBuild {
    fn sec(&self) -> Sec {
        self.sec.unwrap_or(Sec::None)
    }

    fn open(&mut self, e: &BytesStart<'_>, empty: bool) -> Step<()> {
        let name = local(e);
        match name.as_str() {
            "fonts" | "fills" | "borders" | "cellXfs" | "dxfs" | "indexedColors"
            | "cellStyleXfs"
                if !empty =>
            {
                self.sec = Some(match name.as_str() {
                    "fonts" => Sec::Fonts,
                    "fills" => Sec::Fills,
                    "borders" => Sec::Borders,
                    "cellXfs" => Sec::CellXfs,
                    "dxfs" => Sec::Dxfs,
                    "indexedColors" => Sec::Indexed,
                    _ => Sec::None,
                });
            }
            "numFmt" if self.dxf.is_none() => {
                if let (Some(id), Some(code)) = (num::<u32>(e, "numFmtId"), attr(e, "formatCode")) {
                    if self.out.num_fmts.len() >= MAX_XF {
                        return Err(Halt::Unreadable);
                    }
                    self.out.num_fmts.insert(id, code);
                }
            }
            "font" => {
                self.font = Some(Font::default());
                if empty {
                    self.close("font")?;
                }
            }
            "b" | "i" | "strike" | "u" | "sz" | "name" | "color"
                if self.font.is_some() && self.side.is_none() =>
            {
                let f = self.font.as_mut().expect("checked");
                match name.as_str() {
                    "b" => f.b = Some(on(e)),
                    "i" => f.i = Some(on(e)),
                    "strike" => f.strike = Some(on(e)),
                    "u" => {
                        f.u = Some(match attr(e, "val").as_deref().unwrap_or("single") {
                            "single" => Under::Single,
                            "none" => Under::None,
                            _ => Under::Other,
                        })
                    }
                    "sz" => f.size = num(e, "val"),
                    "name" => f.name = attr(e, "val"),
                    _ => f.color = Some(color_ref(e)),
                }
            }
            "fill" => {
                self.fill = Some(Fill::default());
                if empty {
                    self.close("fill")?;
                }
            }
            "patternFill" => {
                if let Some(f) = self.fill.as_mut() {
                    f.pattern = attr(e, "patternType");
                }
            }
            "gradientFill" => {
                if let Some(f) = self.fill.as_mut() {
                    f.gradient = true;
                }
            }
            "fgColor" | "bgColor" => {
                if let Some(f) = self.fill.as_mut() {
                    let c = Some(color_ref(e));
                    if name == "fgColor" {
                        f.fg = c;
                    } else {
                        f.bg = c;
                    }
                }
            }
            "border" => {
                self.border = Some(Border::default());
                if empty {
                    self.close("border")?;
                }
            }
            _ if self.border.is_some() && side_index(&name).is_some() => {
                let i = side_index(&name).expect("checked");
                let b = self.border.as_mut().expect("checked");
                b.sides[i].style = attr(e, "style");
                if !empty {
                    self.side = Some(i);
                }
            }
            "color" => {
                if let (Some(b), Some(i)) = (self.border.as_mut(), self.side) {
                    b.sides[i].color = Some(color_ref(e));
                }
            }
            "xf" if self.sec() == Sec::CellXfs => {
                self.xf = Some(Xf {
                    num_fmt: num(e, "numFmtId").unwrap_or(0),
                    font: num(e, "fontId").unwrap_or(0),
                    fill: num(e, "fillId").unwrap_or(0),
                    border: num(e, "borderId").unwrap_or(0),
                    ..Xf::default()
                });
                if empty {
                    self.close("xf")?;
                }
            }
            "alignment" => {
                if let Some(x) = self.xf.as_mut() {
                    x.h = attr(e, "horizontal");
                    x.v = attr(e, "vertical");
                    x.wrap = flag(e, "wrapText", false);
                    x.dropped = num::<i64>(e, "textRotation").unwrap_or(0) != 0
                        || num::<i64>(e, "indent").unwrap_or(0) != 0
                        || flag(e, "shrinkToFit", false);
                }
            }
            "dxf" if self.sec() == Sec::Dxfs => {
                self.dxf = Some(Dxf::default());
                if empty {
                    self.close("dxf")?;
                }
            }
            "rgbColor" if self.sec() == Sec::Indexed => {
                let rgb = attr(e, "rgb")
                    .as_deref()
                    .and_then(parse_rgb)
                    .unwrap_or([0, 0, 0]);
                push(&mut self.out.indexed, rgb)?;
            }
            _ => {}
        }
        Ok(())
    }

    fn close(&mut self, name: &str) -> Step<()> {
        match name {
            "fonts" | "fills" | "borders" | "cellXfs" | "dxfs" | "indexedColors"
            | "cellStyleXfs" => self.sec = None,
            "font" => {
                if let Some(f) = self.font.take() {
                    if let Some(d) = self.dxf.as_mut() {
                        d.font = Some(f);
                    } else if self.sec() == Sec::Fonts {
                        push(&mut self.out.fonts, f)?;
                    }
                }
            }
            "fill" => {
                if let Some(f) = self.fill.take() {
                    if let Some(d) = self.dxf.as_mut() {
                        d.fill = Some(f);
                    } else if self.sec() == Sec::Fills {
                        push(&mut self.out.fills, f)?;
                    }
                }
            }
            "border" => {
                self.side = None;
                if let Some(b) = self.border.take() {
                    if self.dxf.is_none() && self.sec() == Sec::Borders {
                        push(&mut self.out.borders, b)?;
                    }
                }
            }
            "xf" => {
                if let Some(x) = self.xf.take() {
                    push(&mut self.out.xfs, x)?;
                }
            }
            "dxf" => {
                if let Some(d) = self.dxf.take() {
                    push(&mut self.out.dxfs, d)?;
                }
            }
            _ if side_index(name).is_some() => self.side = None,
            _ => {}
        }
        Ok(())
    }
}

fn read_styles(bytes: &[u8], limits: &Limits) -> Step<Styles> {
    let mut b = StylesBuild::default();
    let mut x = Xml::new(bytes);
    let mut buf = Vec::new();
    loop {
        match x.next(&mut buf, limits)? {
            Event::Start(e) => b.open(&e, false)?,
            Event::Empty(e) => b.open(&e, true)?,
            Event::End(e) => b.close(&local_end(&e))?,
            Event::Eof => return Ok(b.out),
            _ => {}
        }
    }
}

/// Built-in number formats (ECMA-376 §18.8.30); other ids have no fixed code.
pub(super) fn builtin_num_fmt(id: u32) -> Option<&'static str> {
    Some(match id {
        1 => "0",
        2 => "0.00",
        3 => "#,##0",
        4 => "#,##0.00",
        9 => "0%",
        10 => "0.00%",
        11 => "0.00E+00",
        12 => "# ?/?",
        13 => "# ??/??",
        // 14 and 22 are "the short date of whoever reads it" in Excel. `mm-dd-yy`, their code in
        // the standard, would show 3 April as 04-03-24: Egret's unambiguous dates instead.
        14 => "yyyy-mm-dd",
        15 => "d-mmm-yy",
        16 => "d-mmm",
        17 => "mmm-yy",
        18 => "h:mm AM/PM",
        19 => "h:mm:ss AM/PM",
        20 => "h:mm",
        21 => "h:mm:ss",
        22 => "yyyy-mm-dd hh:mm",
        37 => "#,##0 ;(#,##0)",
        38 => "#,##0 ;[Red](#,##0)",
        39 => "#,##0.00;(#,##0.00)",
        40 => "#,##0.00;[Red](#,##0.00)",
        45 => "mm:ss",
        46 => "[h]:mm:ss",
        47 => "mm:ss.0",
        48 => "##0.0E+0",
        49 => "@",
        _ => return None,
    })
}

fn egret_font(name: &str) -> Option<&'static str> {
    let name = name.trim();
    FONTS.iter().copied().find(|f| f.eq_ignore_ascii_case(name))
}

fn border_style(s: &str) -> Option<(&'static str, bool)> {
    Some(match s {
        "thin" => ("thin", false),
        "medium" => ("medium", false),
        "thick" => ("thick", false),
        "dashed" => ("dashed", false),
        "dotted" => ("dotted", false),
        "double" => ("double", false),
        "hair" => ("thin", true),
        "dashDotDot" => ("dotted", true),
        "mediumDashed" | "dashDot" | "mediumDashDot" | "mediumDashDotDot" | "slantDashDot" => {
            ("dashed", true)
        }
        _ => return None,
    })
}

/// One `cellXfs` entry in Egret's terms.
#[derive(Debug, Clone, Default)]
struct Mapped {
    style: RawStyle,
    changed: bool,
    dropped: bool,
}

impl Styles {
    fn map_xf(&self, xf: &Xf, pal: &Palette) -> Mapped {
        let mut m = Mapped::default();
        let base = self.fonts.first();
        match self.fonts.get(xf.font as usize) {
            Some(f) => self.map_font(f, base, pal, &mut m),
            None => m.changed |= !self.fonts.is_empty(),
        }
        self.map_fill(xf.fill, pal, &mut m);
        match self.borders.get(xf.border as usize) {
            Some(b) => {
                let s = &mut m.style.borders;
                let slots = [&mut s.top, &mut s.right, &mut s.bottom, &mut s.left];
                for (side, slot) in b.sides.iter().zip(slots) {
                    let Some(raw) = side.style.as_deref().filter(|s| *s != "none") else {
                        continue;
                    };
                    let Some((style, near)) = border_style(raw) else {
                        m.changed = true;
                        continue;
                    };
                    m.changed |= near;
                    let color = match side.color.as_ref().map(|c| pal.resolve(c)) {
                        Some(Resolved::Rgb(c)) => Some(c),
                        Some(Resolved::Bad) => {
                            m.changed = true;
                            None
                        }
                        _ => None,
                    };
                    *slot = Some(RawBorder {
                        style: style.to_string(),
                        color,
                    });
                }
            }
            None => m.changed |= xf.border != 0,
        }
        match xf.h.as_deref() {
            None | Some("general") => {}
            Some(h @ ("left" | "center" | "right")) => m.style.h = Some(h.to_string()),
            Some(_) => m.changed = true,
        }
        match xf.v.as_deref() {
            None | Some("bottom") => {}
            Some("top") => m.style.v = Some("top".into()),
            Some("center") => m.style.v = Some("middle".into()),
            Some(_) => m.changed = true,
        }
        m.style.wrap = xf.wrap;
        m.dropped |= xf.dropped;
        let code = match self.num_fmts.get(&xf.num_fmt) {
            Some(c) => Some(c.as_str()),
            None => builtin_num_fmt(xf.num_fmt),
        };
        match code {
            None => m.changed |= xf.num_fmt != 0,
            Some("General") => {}
            Some(c) if c.chars().count() > MAX_NUM_FMT || c.chars().any(char::is_control) => {
                m.dropped = true;
            }
            Some(c) => m.style.num_fmt = Some(c.to_string()),
        }
        m
    }

    fn map_font(&self, f: &Font, base: Option<&Font>, pal: &Palette, m: &mut Mapped) {
        let s = &mut m.style;
        s.b = f.b.unwrap_or(false);
        s.i = f.i.unwrap_or(false);
        s.strike = f.strike.unwrap_or(false);
        match f.u {
            Some(Under::Single) => s.u = true,
            Some(Under::Other) => {
                s.u = true;
                m.changed = true;
            }
            _ => {}
        }
        let base_name = base.and_then(|b| b.name.as_deref());
        if let Some(name) = f.name.as_deref().filter(|n| Some(*n) != base_name) {
            match egret_font(name) {
                Some(n) => s.font = Some(n.to_string()),
                None => m.changed = true,
            }
        }
        let base_size = base.and_then(|b| b.size);
        if let Some(sz) = f.size.filter(|z| Some(*z) != base_size) {
            if sz.is_finite() {
                let r = sz.round().clamp(6.0, 72.0);
                m.changed |= r != sz.round();
                s.size = Some(r as u32);
            } else {
                m.changed = true;
            }
        }
        let base_color = base.and_then(|b| b.color.as_ref()).map(|c| pal.resolve(c));
        match f.color.as_ref().map(|c| pal.resolve(c)) {
            Some(Resolved::Rgb(c)) if base_color != Some(Resolved::Rgb(c.clone())) => {
                s.color = Some(c);
            }
            Some(Resolved::Bad) => m.changed = true,
            _ => {}
        }
    }

    fn map_fill(&self, id: u32, pal: &Palette, m: &mut Mapped) {
        let Some(f) = self.fills.get(id as usize) else {
            m.changed |= id != 0 && !self.fills.is_empty();
            return;
        };
        if f.gradient {
            m.dropped = true;
            return;
        }
        let pattern = f.pattern.as_deref().unwrap_or("none");
        if pattern == "none" {
            return;
        }
        m.changed |= pattern != "solid";
        match f.fg.as_ref().map(|c| pal.resolve(c)) {
            Some(Resolved::Rgb(c)) => m.style.fill = Some(c),
            Some(Resolved::Bad) => m.changed = true,
            _ => {}
        }
    }

    /// A rule format: font effects and colour, fill. In a rule format the solid colour is
    /// usually `bgColor`.
    fn map_dxf(&self, d: &Dxf, pal: &Palette) -> RawCondStyle {
        let mut s = RawCondStyle::default();
        if let Some(f) = &d.font {
            s.b = f.b;
            s.i = f.i;
            s.strike = f.strike;
            s.u = f.u.map(|u| u != Under::None);
            if let Some(Resolved::Rgb(c)) = f.color.as_ref().map(|c| pal.resolve(c)) {
                s.color = Some(c);
            }
        }
        if let Some(f) = &d.fill {
            if !f.gradient && f.pattern.as_deref() != Some("none") {
                let c = f.bg.as_ref().or(f.fg.as_ref()).map(|c| pal.resolve(c));
                if let Some(Resolved::Rgb(c)) = c {
                    s.fill = Some(c);
                }
            }
        }
        s
    }
}

// ---------------------------------------------------------------------------------------------
// The sheet.

/// `A1` → zero-based (row, column); `None` when it is not a cell reference or overflows.
fn cell_ref(r: &str) -> Option<(u32, u32)> {
    let r = r.trim().as_bytes();
    let split = r.iter().position(|b| b.is_ascii_digit())?;
    let (letters, digits) = r.split_at(split);
    if letters.is_empty() || letters.len() > 3 || !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let mut col: u32 = 0;
    for l in letters {
        if !l.is_ascii_alphabetic() {
            return None;
        }
        col = col * 26 + u32::from(l.to_ascii_uppercase() - b'A' + 1);
    }
    let row: u32 = std::str::from_utf8(digits).ok()?.parse().ok()?;
    Some((row.checked_sub(1)?, col - 1))
}

/// `A1:B2` or `A1` → (r0, c0, r1, c1), ordered.
fn range_ref(s: &str) -> Option<(u32, u32, u32, u32)> {
    let (a, b) = match s.split_once(':') {
        Some((a, b)) => (cell_ref(a)?, cell_ref(b)?),
        None => {
            let a = cell_ref(s)?;
            (a, a)
        }
    };
    Some((a.0.min(b.0), a.1.min(b.1), a.0.max(b.0), a.1.max(b.1)))
}

fn a1(row: u32, col: u32) -> String {
    let mut letters = Vec::new();
    let mut c = col + 1;
    while c > 0 {
        let rem = (c - 1) % 26;
        letters.push(b'A' + rem as u8);
        c = (c - 1) / 26;
    }
    letters.reverse();
    format!("{}{}", String::from_utf8_lossy(&letters), row + 1)
}

/// The text of a formula that is one string: `"a ""b"""` is `a "b"`.
fn string_literal(f: &str) -> Option<String> {
    let inner = f.strip_prefix('"')?.strip_suffix('"')?;
    let bare = inner.replace("\"\"", "");
    (!inner.is_empty() && !bare.contains('"')).then(|| inner.replace("\"\"", "\""))
}

fn overlaps(a: (u32, u32, u32, u32), b: (u32, u32, u32, u32)) -> bool {
    a.0 <= b.2 && b.0 <= a.2 && a.1 <= b.3 && b.1 <= a.3
}

/// A `<c>` being read.
struct PendingCell {
    pos: Option<(u32, u32)>,
    /// `Some(None)`: an `s` that is not a number.
    s: Option<Option<u32>>,
    filled: bool,
}

/// A `<cfRule>` being read.
#[derive(Default)]
struct PendingRule {
    kind: String,
    operator: Option<String>,
    text: Option<String>,
    dxf: Option<u32>,
    priority: i64,
    stop: bool,
    formulas: Vec<String>,
    cfvos: Vec<(String, Option<String>)>,
    colors: Vec<ColorRef>,
}

/// A clipped sheet range: first row, first column, last row, last column.
type Area = (u32, u32, u32, u32);

struct SheetReader<'s> {
    styles: &'s Styles,
    palette: &'s Palette,
    used: (u32, u32),
    limits: &'s Limits,
    max_rows: u32,
    max_cols: u32,
    out: RawFormats,
    style_index: HashMap<RawStyle, u32>,
    /// `cellXfs` index → its style's index (`None`: the plain cell or dropped) and losses.
    xf_cache: HashMap<u32, (Option<u32>, bool, bool)>,
    col_styles: Vec<Option<u32>>,
    col_defs: u32,
    in_cols: bool,
    views: u32,
    ext: u32,
    last_row: Option<u32>,
    row: Option<u32>,
    row_style: Option<u32>,
    next_col: u32,
    cell: Option<PendingCell>,
    styled_empty: u64,
    merged_cells: u64,
    cf_ranges: Option<Option<Vec<Area>>>,
    rule: Option<PendingRule>,
    formula: Option<String>,
    formula_rules: usize,
    rules: Vec<(i64, RawRule)>,
}

impl<'s> SheetReader<'s> {
    fn new(styles: &'s Styles, palette: &'s Palette, used: (u32, u32), limits: &'s Limits) -> Self {
        Self {
            styles,
            palette,
            used,
            limits,
            max_rows: limits.max_rows,
            max_cols: limits.max_cols,
            out: RawFormats::default(),
            style_index: HashMap::new(),
            xf_cache: HashMap::new(),
            col_styles: Vec::new(),
            col_defs: 0,
            in_cols: false,
            views: 0,
            ext: 0,
            last_row: None,
            row: None,
            row_style: None,
            next_col: 0,
            cell: None,
            styled_empty: 0,
            merged_cells: 0,
            cf_ranges: None,
            rule: None,
            formula: None,
            formula_rules: 0,
            rules: Vec::new(),
        }
    }

    fn read(&mut self, sheet: impl BufRead) -> Step<()> {
        let mut x = Xml::new(sheet);
        let mut buf = Vec::new();
        loop {
            match x.next(&mut buf, self.limits)? {
                Event::Start(e) => self.open(&e, false),
                Event::Empty(e) => self.open(&e, true),
                Event::End(e) => self.close(&local_end(&e)),
                Event::Text(t) => {
                    if let Some(f) = self.formula.as_mut() {
                        push_text(f, &t.xml10_content());
                    }
                }
                Event::CData(t) => {
                    if let Some(f) = self.formula.as_mut() {
                        push_text(f, &t.xml10_content());
                    }
                }
                Event::GeneralRef(r) => {
                    if let Some(f) = self.formula.as_mut() {
                        let ch = if r.is_char_ref() {
                            r.resolve_char_ref().ok().flatten()
                        } else {
                            builtin_entity(&r.xml10_content())
                        };
                        if let Some(ch) = ch {
                            push_text(f, ch.encode_utf8(&mut [0; 4]));
                        }
                    }
                }
                Event::Eof => return Ok(()),
                _ => {}
            }
        }
    }

    fn open(&mut self, e: &BytesStart<'_>, empty: bool) {
        let name = local(e);
        if name == "extLst" {
            if !empty {
                self.ext += 1;
            }
            return;
        }
        if self.ext > 0 {
            // Rules Excel keeps only in the extension list are left out and counted. A data bar
            // there is the second half of one in the main list, counted already.
            if name == "cfRule" {
                match attr(e, "type").as_deref() {
                    Some("dataBar") => {}
                    Some("iconSet") => self.drop_rule(RuleKind::IconSet),
                    _ => self.drop_rule(RuleKind::Other),
                }
            }
            return;
        }
        match name.as_str() {
            "sheetView" => self.views += 1,
            "pane" if self.views == 1 => {
                if matches!(attr(e, "state").as_deref(), Some("frozen" | "frozenSplit")) {
                    let split = |n: &str, max: u32| {
                        num::<f64>(e, n)
                            .filter(|v| v.is_finite() && *v > 0.0)
                            .map_or(0, |v| v.min(f64::from(max)) as u32)
                    };
                    self.out.frozen = (
                        split("ySplit", self.max_rows),
                        split("xSplit", self.max_cols),
                    );
                }
            }
            "cols" => self.in_cols = !empty,
            "col" if self.in_cols => self.col(e),
            "row" => self.row(e),
            "c" => {
                let pos = match attr(e, "r") {
                    Some(r) => cell_ref(&r),
                    None => self.row.map(|r| (r, self.next_col)),
                };
                if let Some((_, c)) = pos {
                    self.next_col = c.saturating_add(1);
                } else {
                    self.next_col = self.next_col.saturating_add(1);
                }
                let s = attr(e, "s").map(|v| v.trim().parse::<u32>().ok());
                let cell = PendingCell {
                    pos: pos.filter(|_| self.row.is_some() || attr(e, "r").is_some()),
                    s,
                    filled: false,
                };
                if empty {
                    self.finish_cell(cell);
                } else {
                    self.cell = Some(cell);
                }
            }
            "v" | "is" => {
                if let Some(c) = self.cell.as_mut() {
                    c.filled = true;
                }
            }
            "mergeCell" => {
                let r = attr(e, "ref");
                self.merge(r.as_deref());
            }
            "conditionalFormatting" if !empty => {
                self.cf_ranges = Some(self.sqref(attr(e, "sqref").as_deref().unwrap_or("")));
            }
            "cfRule" if self.cf_ranges.is_some() => {
                let rule = PendingRule {
                    kind: attr(e, "type").unwrap_or_default(),
                    operator: attr(e, "operator"),
                    text: attr(e, "text"),
                    dxf: num(e, "dxfId"),
                    priority: num(e, "priority").unwrap_or(i64::MAX),
                    stop: flag(e, "stopIfTrue", false),
                    ..PendingRule::default()
                };
                if empty {
                    self.finish_rule(rule);
                } else {
                    self.rule = Some(rule);
                }
            }
            "formula" if self.rule.is_some() => {
                if empty {
                    self.push_formula(String::new());
                } else {
                    self.formula = Some(String::new());
                }
            }
            "cfvo" => {
                if let Some(r) = self.rule.as_mut() {
                    if r.cfvos.len() < 4 {
                        r.cfvos
                            .push((attr(e, "type").unwrap_or_default(), attr(e, "val")));
                    }
                }
            }
            "color" => {
                if let Some(r) = self.rule.as_mut() {
                    if r.colors.len() < 4 {
                        r.colors.push(color_ref(e));
                    }
                }
            }
            _ => {}
        }
    }

    fn close(&mut self, name: &str) {
        if name == "extLst" {
            self.ext = self.ext.saturating_sub(1);
            return;
        }
        if self.ext > 0 {
            return;
        }
        match name {
            "cols" => self.in_cols = false,
            "c" => {
                if let Some(c) = self.cell.take() {
                    self.finish_cell(c);
                }
            }
            "row" => {
                self.row = None;
                self.row_style = None;
            }
            "formula" => {
                if let Some(f) = self.formula.take() {
                    self.push_formula(f);
                }
            }
            "cfRule" => {
                if let Some(r) = self.rule.take() {
                    self.finish_rule(r);
                }
            }
            "conditionalFormatting" => self.cf_ranges = None,
            _ => {}
        }
    }

    fn col(&mut self, e: &BytesStart<'_>) {
        if self.col_defs >= MAX_COL_DEFS {
            return;
        }
        self.col_defs += 1;
        let (Some(min), Some(max)) = (num::<u32>(e, "min"), num::<u32>(e, "max")) else {
            return;
        };
        if min == 0 || max < min || min > self.max_cols {
            return;
        }
        // Clipped to the sheet before walking it: at most `max_cols` steps.
        let (lo, hi) = (min - 1, max.min(self.max_cols) - 1);
        let style = num::<u32>(e, "style").filter(|s| *s != 0);
        let width = num::<f64>(e, "width")
            .filter(|w| w.is_finite() && *w >= 0.0)
            .filter(|_| flag(e, "customWidth", false) || flag(e, "bestFit", false))
            .map(|w| (w * 7.0).round().clamp(1.0, 2000.0) as u32);
        let hidden = flag(e, "hidden", false);
        if style.is_some() && self.col_styles.is_empty() {
            self.col_styles = vec![None; self.max_cols as usize];
        }
        for c in lo..=hi {
            if let Some(s) = style {
                self.col_styles[c as usize] = Some(s);
            }
            if let Some(w) = width {
                self.out.col_widths.insert(c, w);
            }
            if hidden {
                self.out.hidden_cols.insert(c);
            }
        }
    }

    fn row(&mut self, e: &BytesStart<'_>) {
        let row = match attr(e, "r") {
            Some(r) => r.trim().parse::<u32>().ok().and_then(|r| r.checked_sub(1)),
            None => Some(self.last_row.map_or(0, |r| r.saturating_add(1))),
        };
        self.last_row = row.or(self.last_row);
        self.row = row.filter(|r| *r < self.max_rows);
        self.next_col = 0;
        self.row_style = if flag(e, "customFormat", false) {
            num(e, "s")
        } else {
            None
        };
        let Some(r) = self.row else {
            return;
        };
        if flag(e, "customHeight", false) {
            if let Some(ht) = num::<f64>(e, "ht").filter(|h| h.is_finite() && *h >= 0.0) {
                self.out
                    .row_heights
                    .insert(r, (ht * 4.0 / 3.0).round().clamp(1.0, 2000.0) as u32);
            }
        }
        if flag(e, "hidden", false) {
            self.out.hidden_rows.insert(r);
        }
    }

    /// The style index for a `cellXfs` index, mapped once.
    fn style_for(&mut self, xf: u32) -> (Option<u32>, bool, bool) {
        if let Some(v) = self.xf_cache.get(&xf) {
            return *v;
        }
        let v = match self.styles.xfs.get(xf as usize) {
            None => (None, false, true),
            Some(x) => {
                let m = self.styles.map_xf(x, self.palette);
                if m.style == RawStyle::default() {
                    (None, m.changed, m.dropped)
                } else if let Some(i) = self.style_index.get(&m.style) {
                    (Some(*i), m.changed, m.dropped)
                } else if self.out.styles.len() >= MAX_STYLES {
                    (None, false, true)
                } else {
                    let i = self.out.styles.len() as u32;
                    self.style_index.insert(m.style.clone(), i);
                    self.out.styles.push(m.style);
                    (Some(i), m.changed, m.dropped)
                }
            }
        };
        self.xf_cache.insert(xf, v);
        v
    }

    fn finish_cell(&mut self, cell: PendingCell) {
        let Some((r, c)) = cell.pos else {
            return;
        };
        if r >= self.max_rows || c >= self.max_cols {
            return;
        }
        let xf = match cell.s {
            Some(Some(s)) => s,
            Some(None) => {
                self.out.losses.dropped += 1;
                return;
            }
            None => match self
                .row_style
                .or_else(|| self.col_styles.get(c as usize).copied().flatten())
            {
                Some(s) => s,
                None => return,
            },
        };
        if xf == 0 && self.styles.xfs.is_empty() {
            return;
        }
        let inside = r < self.used.0 && c < self.used.1;
        let room_empty = cell.filled || self.styled_empty < MAX_STYLED_EMPTY;
        let room = (self.out.cells.len() as u64) < self.limits.max_cells + MAX_STYLED_EMPTY;
        let (idx, changed, dropped) = self.style_for(xf);
        let Some(idx) = idx else {
            self.out.losses.changed += u64::from(changed);
            self.out.losses.dropped += u64::from(dropped);
            return;
        };
        if !inside || !room_empty || !room {
            self.out.losses.dropped += 1;
            return;
        }
        if !cell.filled {
            self.styled_empty += 1;
        }
        self.out.losses.changed += u64::from(changed);
        self.out.losses.dropped += u64::from(dropped);
        self.out.cells.push((r, c, idx));
    }

    fn merge(&mut self, r: Option<&str>) {
        let Some(m) = r.and_then(range_ref) else {
            self.out.losses.merges += 1;
            return;
        };
        if m.0 == m.2 && m.1 == m.3 {
            return;
        }
        let cells = u64::from(m.2 - m.0 + 1) * u64::from(m.3 - m.1 + 1);
        if m.2 >= self.max_rows
            || m.3 >= self.max_cols
            || self.out.merges.len() >= MAX_MERGES
            || self.merged_cells + cells > MAX_MERGED_CELLS
            || self.out.merges.iter().any(|k| overlaps(*k, m))
        {
            self.out.losses.merges += 1;
            return;
        }
        self.merged_cells += cells;
        self.out.merges.push(m);
    }

    /// A rule's ranges, clipped to the sheet; `None` past [`MAX_RULE_RANGES`].
    fn sqref(&self, s: &str) -> Option<Vec<Area>> {
        let mut out = Vec::new();
        for (n, part) in s.split_ascii_whitespace().enumerate() {
            if n >= MAX_RULE_RANGES {
                return None;
            }
            let Some((r0, c0, r1, c1)) = range_ref(part) else {
                continue;
            };
            if r0 >= self.max_rows || c0 >= self.max_cols {
                continue;
            }
            out.push((r0, c0, r1.min(self.max_rows - 1), c1.min(self.max_cols - 1)));
        }
        Some(out)
    }

    fn push_formula(&mut self, f: String) {
        if let Some(r) = self.rule.as_mut() {
            if r.formulas.len() < 3 {
                r.formulas.push(f);
            }
        }
    }

    fn drop_rule(&mut self, kind: RuleKind) {
        *self.out.losses.rules.entry(kind).or_insert(0) += 1;
    }

    fn finish_rule(&mut self, r: PendingRule) {
        let ranges = match self.cf_ranges.clone() {
            Some(Some(v)) => v,
            Some(None) => return self.drop_rule(RuleKind::OverLimit),
            None => return,
        };
        let when = match self.rule_when(&r, &ranges) {
            Ok(w) => w,
            Err(kind) => return self.drop_rule(kind),
        };
        if ranges.is_empty() {
            return self.drop_rule(RuleKind::Other);
        }
        let style = match when {
            RawWhen::Scale { .. } => None,
            _ => {
                let s = r
                    .dxf
                    .and_then(|d| self.styles.dxfs.get(d as usize))
                    .map(|d| self.styles.map_dxf(d, self.palette))
                    .filter(|s| !s.is_empty());
                match s {
                    Some(s) => Some(s),
                    None => return self.drop_rule(RuleKind::Other),
                }
            }
        };
        // A number or text rule our export wrote as a formula counts as what it is.
        let formula = match &when {
            RawWhen::Formula { formula } => self.own_rule(formula, &ranges).is_none(),
            _ => false,
        };
        if self.rules.len() >= MAX_RULES || (formula && self.formula_rules >= MAX_FORMULA_RULES) {
            return self.drop_rule(RuleKind::OverLimit);
        }
        if formula {
            self.formula_rules += 1;
        }
        self.rules.push((
            r.priority,
            RawRule {
                ranges,
                when,
                style,
                stop: r.stop,
            },
        ));
    }

    /// The number, text or empty cell rule our export wrote as `formula`.
    fn own_rule(&self, formula: &str, ranges: &[Area]) -> Option<CondWhen> {
        let &(r0, c0, ..) = ranges.first()?;
        let when = crate::export::rules::unguarded(formula, &a1(r0, c0))?;
        let long = match &when {
            CondWhen::Text { value, .. } => value.chars().count() > MAX_RULE_TEXT,
            _ => formula.chars().count() > MAX_RULE_TEXT,
        };
        (!long).then_some(when)
    }

    fn rule_when(
        &self,
        r: &PendingRule,
        ranges: &[(u32, u32, u32, u32)],
    ) -> Result<RawWhen, RuleKind> {
        let text = |s: &str| -> Result<String, RuleKind> {
            if s.chars().count() > MAX_RULE_TEXT {
                Err(RuleKind::OverLimit)
            } else {
                Ok(s.to_string())
            }
        };
        let formula = |i: usize| -> Result<String, RuleKind> {
            let f = r.formulas.get(i).ok_or(RuleKind::Other)?;
            let f = f.trim().replace("_xlfn.", "");
            if f.is_empty() {
                return Err(RuleKind::Other);
            }
            text(&f)
        };
        Ok(match r.kind.as_str() {
            "cellIs" => {
                let op = match r.operator.as_deref() {
                    Some("greaterThan") => NumOp::Gt,
                    Some("greaterThanOrEqual") => NumOp::Gte,
                    Some("lessThan") => NumOp::Lt,
                    Some("lessThanOrEqual") => NumOp::Lte,
                    Some("equal") => NumOp::Eq,
                    Some("notEqual") => NumOp::Ne,
                    Some("between") => NumOp::Between,
                    Some("notBetween") => NumOp::NotBetween,
                    _ => return Err(RuleKind::Other),
                };
                let two = matches!(op, NumOp::Between | NumOp::NotBetween);
                // `="x"`: the text itself, the one comparison of text Egret has.
                let literal = r.formulas.first().and_then(|f| string_literal(f.trim()));
                if let (NumOp::Eq, Some(value)) = (op, literal) {
                    return Ok(RawWhen::Text {
                        op: TextOp::Equals,
                        value: text(&value)?,
                    });
                }
                let a = formula(0)?;
                let b = if two { Some(formula(1)?) } else { None };
                let literal = |s: &str| s.parse::<f64>().is_ok_and(f64::is_finite);
                if literal(&a) && b.as_deref().is_none_or(literal) {
                    RawWhen::Number { op, a, b }
                } else {
                    let (r0, c0, ..) = ranges.first().copied().ok_or(RuleKind::Other)?;
                    let at = a1(r0, c0);
                    let f = match (op, b) {
                        (NumOp::Between, Some(b)) => {
                            format!("AND({at}>=MIN(({a}),({b})),{at}<=MAX(({a}),({b})))")
                        }
                        (NumOp::NotBetween, Some(b)) => {
                            format!("OR({at}<MIN(({a}),({b})),{at}>MAX(({a}),({b})))")
                        }
                        (op, _) => {
                            let sym = match op {
                                NumOp::Gt => ">",
                                NumOp::Gte => ">=",
                                NumOp::Lt => "<",
                                NumOp::Lte => "<=",
                                NumOp::Eq => "=",
                                _ => "<>",
                            };
                            format!("{at}{sym}({a})")
                        }
                    };
                    RawWhen::Formula { formula: text(&f)? }
                }
            }
            "containsText" | "notContainsText" | "beginsWith" | "endsWith" => {
                let op = match r.kind.as_str() {
                    "containsText" => TextOp::Contains,
                    "notContainsText" => TextOp::NotContains,
                    "beginsWith" => TextOp::StartsWith,
                    _ => TextOp::EndsWith,
                };
                let value = r.text.as_deref().ok_or(RuleKind::Other)?;
                RawWhen::Text {
                    op,
                    value: text(value)?,
                }
            }
            "containsBlanks" => RawWhen::Empty,
            "notContainsBlanks" => RawWhen::NotEmpty,
            // The checks our export adds do not count toward the length.
            "expression" => match r.formulas.first().map(|f| f.trim()) {
                Some(f) if self.own_rule(f, ranges).is_some() => {
                    RawWhen::Formula { formula: f.into() }
                }
                _ => RawWhen::Formula {
                    formula: formula(0)?,
                },
            },
            "colorScale" => self.scale(r)?,
            "dataBar" => return Err(RuleKind::DataBar),
            "iconSet" => return Err(RuleKind::IconSet),
            "top10" => return Err(RuleKind::TopBottom),
            "duplicateValues" | "uniqueValues" => return Err(RuleKind::Duplicates),
            "timePeriod" => return Err(RuleKind::Dates),
            "aboveAverage" => return Err(RuleKind::Average),
            _ => return Err(RuleKind::Other),
        })
    }

    fn scale(&self, r: &PendingRule) -> Result<RawWhen, RuleKind> {
        let n = r.cfvos.len();
        if !(n == 2 || n == 3) || r.colors.len() != n {
            return Err(RuleKind::Other);
        }
        let mut points = Vec::with_capacity(n);
        for ((kind, val), color) in r.cfvos.iter().zip(&r.colors) {
            let kind = match kind.as_str() {
                "min" => PointKind::Min,
                "max" => PointKind::Max,
                "num" => PointKind::Number,
                "percent" => PointKind::Percent,
                "percentile" => PointKind::Percentile,
                _ => return Err(RuleKind::Other),
            };
            let value = match kind {
                PointKind::Min | PointKind::Max => None,
                _ => {
                    let v = val.as_deref().map(str::trim).ok_or(RuleKind::Other)?;
                    if !v.parse::<f64>().is_ok_and(f64::is_finite) {
                        return Err(RuleKind::Other);
                    }
                    Some(v.to_string())
                }
            };
            let Resolved::Rgb(color) = self.palette.resolve(color) else {
                return Err(RuleKind::Other);
            };
            points.push(RawPoint { kind, value, color });
        }
        let max = points.pop().expect("two or three");
        let mid = if n == 3 { points.pop() } else { None };
        let min = points.pop().expect("two or three");
        Ok(RawWhen::Scale { min, mid, max })
    }

    fn finish(mut self) -> RawFormats {
        let mut out = std::mem::take(&mut self.out);
        out.cells.sort_by_key(|&(r, c, _)| (r, c));
        out.cells.dedup_by_key(|&mut (r, c, _)| (r, c));
        self.rules.sort_by_key(|(p, _)| *p);
        out.rules = self.rules.into_iter().map(|(_, r)| r).collect();
        out
    }
}

/// Append rule text, never past what a rule may hold (the excess makes it too long anyway).
fn push_text(f: &mut String, s: &str) {
    if f.len() <= MAX_RULE_TEXT * 4 {
        f.push_str(s);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tints_match_excel_within_one_step() {
        // Excel's own palette: accent 1 lighter 40 % / 80 %, darker 25 %; white darker 15 %.
        let cases: [(Rgb, f64, Rgb); 5] = [
            ([0x44, 0x72, 0xC4], 0.399_975_585_937_5, [0x8E, 0xA9, 0xDB]),
            (
                [0x44, 0x72, 0xC4],
                0.799_981_688_894_314_4,
                [0xD9, 0xE1, 0xF2],
            ),
            (
                [0x44, 0x72, 0xC4],
                -0.249_977_111_117_893,
                [0x2F, 0x55, 0x97],
            ),
            (
                [0xFF, 0xFF, 0xFF],
                -0.149_998_474_074_526_2,
                [0xD9, 0xD9, 0xD9],
            ),
            ([0xED, 0x7D, 0x31], 0.399_975_585_937_5, [0xF4, 0xB0, 0x84]),
        ];
        for (base, tint, want) in cases {
            let got = apply_tint(base, tint);
            for k in 0..3 {
                assert!(
                    (i32::from(got[k]) - i32::from(want[k])).abs() <= 1,
                    "{base:?} {tint}: {got:?} vs {want:?}"
                );
            }
        }
    }

    #[test]
    fn a1_round_trips() {
        for (r, c) in [(0, 0), (9, 25), (0, 26), (4, 701)] {
            assert_eq!(cell_ref(&a1(r, c)), Some((r, c)));
        }
        assert_eq!(a1(0, 701), "ZZ1");
    }
}
