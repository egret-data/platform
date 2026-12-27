//! Stored sheet-tab content (S2 spec §5.1): inputs, styles and sizes, never values.
//!
//! [`SheetContent`] is the canonical JSON stored in `sheets.tab_contents.content` and hashed
//! (sha256) into the doc's `content: "sha256:…"`. [`Grid`] is the working form the ops edit;
//! [`Grid::to_content`] is the only way content is produced, so two grids with the same cells
//! always hash the same:
//!
//! - cells sorted by (row, col); a cell with no input and the default style is dropped;
//! - styles deduplicated; a style's id is derived from its attributes (31-bit sha256 prefix,
//!   `0` = default), so ids are stable across edits and independent of input order;
//! - `rows`/`cols` are the used extent, at least 1000 × 26 (an edit grows them; clearing the
//!   far cell shrinks them back, so an op followed by its inverse restores the same hash);
//! - widths/heights equal to the default are dropped (the inverse of a resize of a default size
//!   is a resize to the default);
//! - struct fields are declared in alphabetical order and maps are `BTreeMap`s, so serde's
//!   compact output has sorted keys and no spaces.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::dto::{
    Banding, BorderSide, Borders, CellRange, CellStyle, CondRule, ExtractLink, HAlign, VAlign, Wrap,
};
use crate::sheet::merges;

/// Grid size shown for a new or small sheet tab.
pub const DEFAULT_ROWS: u32 = 1000;
pub const DEFAULT_COLS: u32 = 26;
/// Largest grid (spec §5.1): 100,000 rows × 702 columns (A…ZZ).
pub const MAX_ROWS: u32 = 100_000;
pub const MAX_COLS: u32 = 702;
/// Sizes a sheet tab has when none is stored (px). The grid uses the same defaults.
pub const DEFAULT_COL_WIDTH: u32 = 120;
pub const DEFAULT_ROW_HEIGHT: u32 = 21;

/// Prefix of a content reference in the workbook doc.
pub const REF_PREFIX: &str = "sha256:";

fn is_false(b: &bool) -> bool {
    !*b
}

/// One stored style. Fields in alphabetical order (canonical JSON); every field added after S3
/// is skipped when default, so older content keeps its bytes and its derived style ids.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredStyle {
    #[serde(default, skip_serializing_if = "is_false")]
    pub b: bool,
    #[serde(default, skip_serializing_if = "StoredBorders::is_empty")]
    pub borders: StoredBorders,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fill: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub h: Option<HAlign>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub i: bool,
    pub id: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub num_fmt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u8>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub strike: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub u: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub v: Option<VAlign>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wrap: Option<Wrap>,
}

/// Stored border sides of one cell. Fields in alphabetical order; a side without a border is
/// left out.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct StoredBorders {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bottom: Option<BorderSide>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left: Option<BorderSide>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub right: Option<BorderSide>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top: Option<BorderSide>,
}

impl StoredBorders {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// The API shape; `None` when no side has a border.
    pub fn api(&self) -> Option<Borders> {
        (!self.is_empty()).then(|| Borders {
            top: self.top.clone(),
            right: self.right.clone(),
            bottom: self.bottom.clone(),
            left: self.left.clone(),
        })
    }
}

/// One stored merged area: `[r0, c0, r1, c1]`, zero-based inclusive.
pub type StoredMerge = [u32; 4];

/// Frozen panes. Fields in alphabetical order.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredFrozen {
    #[serde(default)]
    pub columns: u32,
    #[serde(default)]
    pub rows: u32,
}

/// One stored cell: `[row, col, input, style]`.
pub type StoredCell = (u32, u32, String, u32);

/// One stored extract link (G6). Fields in alphabetical order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredExtract {
    pub at: chrono::DateTime<chrono::Utc>,
    pub columns: Vec<String>,
    pub header: bool,
    pub id: String,
    pub object: String,
    /// `[r0, c0, r1, c1]`, zero-based inclusive.
    pub range: [u32; 4],
}

impl StoredExtract {
    fn of(l: &ExtractLink) -> Self {
        let r = &l.range;
        Self {
            at: l.at,
            columns: l.columns.clone(),
            header: l.header,
            id: l.id.clone(),
            object: l.object.clone(),
            range: [r.r0, r.c0, r.r1, r.c1],
        }
    }

    fn link(&self) -> ExtractLink {
        let [r0, c0, r1, c1] = self.range;
        ExtractLink {
            id: self.id.clone(),
            object: self.object.clone(),
            range: CellRange { r0, c0, r1, c1 },
            header: self.header,
            columns: self.columns.clone(),
            at: self.at,
        }
    }
}

/// Canonical stored content of a sheet tab. Fields in alphabetical order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SheetContent {
    /// Alternating colours sorted by `(r0, c0)`; left out when there are none (G7b).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub banding: Vec<Banding>,
    #[serde(default)]
    pub cells: Vec<StoredCell>,
    #[serde(default)]
    pub col_widths: BTreeMap<String, u32>,
    pub cols: u32,
    /// Conditional formatting rules, first rule first; left out when there are none (G7b).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cond_formats: Vec<CondRule>,
    /// Links of extracted blocks; left out when there are none (G6).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extracts: Vec<StoredExtract>,
    #[serde(default)]
    pub frozen: StoredFrozen,
    /// Merged areas sorted by `(r0, c0)`; left out when there are none (G7a).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub merges: Vec<StoredMerge>,
    #[serde(default)]
    pub row_heights: BTreeMap<String, u32>,
    pub rows: u32,
    #[serde(default)]
    pub styles: Vec<StoredStyle>,
}

impl Default for SheetContent {
    fn default() -> Self {
        Grid::default().to_content()
    }
}

/// Style attributes without an id: what a cell carries in a [`Grid`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct StyleAttrs {
    pub num_fmt: Option<String>,
    pub b: bool,
    pub i: bool,
    pub u: bool,
    /// 0 none, 1 left, 2 center, 3 right (so the type can be `Ord`).
    pub h: u8,
    // G7a fields come after the S2 ones, so the derived `Ord` (collision probing order) of
    // older styles is unchanged.
    pub font: Option<String>,
    pub size: Option<u8>,
    pub color: Option<String>,
    pub fill: Option<String>,
    pub strike: bool,
    pub v: Option<VAlign>,
    pub wrap: Option<Wrap>,
    pub borders: StoredBorders,
}

impl StyleAttrs {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub fn halign(&self) -> Option<HAlign> {
        match self.h {
            1 => Some(HAlign::Left),
            2 => Some(HAlign::Center),
            3 => Some(HAlign::Right),
            _ => None,
        }
    }

    pub fn h_code(h: Option<HAlign>) -> u8 {
        match h {
            None => 0,
            Some(HAlign::Left) => 1,
            Some(HAlign::Center) => 2,
            Some(HAlign::Right) => 3,
        }
    }

    fn from_stored(s: &StoredStyle) -> Self {
        Self {
            num_fmt: s.num_fmt.clone(),
            b: s.b,
            i: s.i,
            u: s.u,
            h: Self::h_code(s.h),
            font: s.font.clone(),
            size: s.size,
            color: s.color.clone(),
            fill: s.fill.clone(),
            strike: s.strike,
            v: s.v,
            wrap: s.wrap,
            borders: s.borders.clone(),
        }
    }

    fn stored(&self, id: u32) -> StoredStyle {
        StoredStyle {
            b: self.b,
            borders: self.borders.clone(),
            color: self.color.clone(),
            fill: self.fill.clone(),
            font: self.font.clone(),
            h: self.halign(),
            i: self.i,
            id,
            num_fmt: self.num_fmt.clone(),
            size: self.size,
            strike: self.strike,
            u: self.u,
            v: self.v,
            wrap: self.wrap,
        }
    }

    /// The API shape of this style under `id`.
    pub fn api(&self, id: u32) -> CellStyle {
        CellStyle {
            id,
            num_fmt: self.num_fmt.clone(),
            b: self.b,
            i: self.i,
            u: self.u,
            h: self.halign(),
            font: self.font.clone(),
            size: self.size,
            color: self.color.clone(),
            fill: self.fill.clone(),
            strike: self.strike,
            v: self.v,
            wrap: self.wrap,
            borders: self.borders.api(),
        }
    }

    /// Stable id: 0 for the default style, else a non-zero 31-bit prefix of the sha256 of the
    /// attributes (`probe` resolves the astronomically rare collision deterministically).
    fn derived_id(&self, probe: u32) -> u32 {
        if self.is_default() {
            return 0;
        }
        let canon = serde_json::to_vec(&self.stored(0)).expect("style serialises");
        let d = Sha256::digest(canon);
        let base = u32::from_be_bytes([d[0], d[1], d[2], d[3]]) & 0x7fff_ffff;
        let id = base.wrapping_add(probe) & 0x7fff_ffff;
        if id == 0 {
            1
        } else {
            id
        }
    }
}

/// One cell of a [`Grid`]: what the user typed and its style.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GridCell {
    pub input: String,
    pub style: StyleAttrs,
}

/// Working form of a sheet tab's content.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Grid {
    pub cells: BTreeMap<(u32, u32), GridCell>,
    pub col_widths: BTreeMap<u32, u32>,
    pub row_heights: BTreeMap<u32, u32>,
    pub frozen: StoredFrozen,
    /// Merged areas, sorted by `(r0, c0)`, each at least two cells (G7a).
    pub merges: Vec<CellRange>,
    /// Links of extracted blocks (G6).
    pub extracts: Vec<ExtractLink>,
    /// Conditional formatting rules in priority order (G7b).
    pub cond_formats: Vec<CondRule>,
    /// Alternating colours, sorted by `(r0, c0)`, none sharing a cell (G7b).
    pub banding: Vec<Banding>,
}

/// Why stored or client content could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContentError(pub String);

impl std::fmt::Display for ContentError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

fn parse_index(key: &str, what: &str) -> Result<u32, ContentError> {
    key.parse::<u32>()
        .map_err(|_| ContentError(format!("{what} key `{key}` is not an index")))
}

impl Grid {
    /// Read stored (or hand-written) content. Unknown style ids are an error.
    pub fn from_content(c: &SheetContent) -> Result<Self, ContentError> {
        let mut styles: BTreeMap<u32, StyleAttrs> = BTreeMap::new();
        styles.insert(0, StyleAttrs::default());
        for s in &c.styles {
            styles.insert(s.id, StyleAttrs::from_stored(s));
        }
        let mut cells = BTreeMap::new();
        for (r, col, input, sid) in &c.cells {
            if *r >= MAX_ROWS || *col >= MAX_COLS {
                return Err(ContentError(format!(
                    "cell ({r}, {col}) is outside the sheet"
                )));
            }
            let style = styles.get(sid).cloned().ok_or_else(|| {
                ContentError(format!("cell ({r}, {col}) has unknown style {sid}"))
            })?;
            cells.insert(
                (*r, *col),
                GridCell {
                    input: input.clone(),
                    style,
                },
            );
        }
        let mut col_widths = BTreeMap::new();
        for (k, v) in &c.col_widths {
            col_widths.insert(parse_index(k, "col_widths")?, *v);
        }
        let mut row_heights = BTreeMap::new();
        for (k, v) in &c.row_heights {
            row_heights.insert(parse_index(k, "row_heights")?, *v);
        }
        let mut merges = Vec::with_capacity(c.merges.len());
        for &[r0, c0, r1, c1] in &c.merges {
            if r0 > r1 || c0 > c1 || r1 >= MAX_ROWS || c1 >= MAX_COLS {
                return Err(ContentError(format!(
                    "merge [{r0}, {c0}, {r1}, {c1}] is not a range inside the sheet"
                )));
            }
            merges.push(CellRange { r0, c0, r1, c1 });
        }
        let mut g = Self {
            cells,
            col_widths,
            row_heights,
            frozen: c.frozen,
            merges,
            extracts: c.extracts.iter().map(StoredExtract::link).collect(),
            cond_formats: c.cond_formats.clone(),
            banding: c.banding.clone(),
        };
        g.normalise();
        Ok(g)
    }

    /// Drop what canonical content does not keep (empty default cells, default sizes).
    pub fn normalise(&mut self) {
        self.cells
            .retain(|_, cell| !(cell.input.is_empty() && cell.style.is_default()));
        self.col_widths.retain(|_, w| *w != DEFAULT_COL_WIDTH);
        self.row_heights.retain(|_, h| *h != DEFAULT_ROW_HEIGHT);
        merges::normalise(&mut self.merges);
        crate::sheet::cond_rules::sort_bands(&mut self.banding);
        self.extracts
            .sort_by(|a, b| (a.range.r0, a.range.c0, &a.id).cmp(&(b.range.r0, b.range.c0, &b.id)));
    }

    /// The styles of the cells of `range` that have one, as rectangles of one style: cells beside
    /// each other join, then equal stretches of rows below each other.
    pub fn style_areas(&self, range: &CellRange) -> Vec<(CellRange, &StyleAttrs)> {
        let mut runs: Vec<(CellRange, &StyleAttrs)> = Vec::new();
        for (&(r, c), cell) in self.cells.range((range.r0, 0)..=(range.r1, u32::MAX)) {
            if c < range.c0 || c > range.c1 || cell.style.is_default() {
                continue;
            }
            match runs.last_mut() {
                Some((a, style)) if a.r0 == r && a.c1 + 1 == c && **style == cell.style => a.c1 = c,
                _ => {
                    let one = CellRange {
                        r0: r,
                        c0: c,
                        r1: r,
                        c1: c,
                    };
                    runs.push((one, &cell.style));
                }
            }
        }
        let mut out: Vec<(CellRange, &StyleAttrs)> = Vec::new();
        // The last area with these columns.
        let mut above: BTreeMap<(u32, u32), usize> = BTreeMap::new();
        for (run, style) in runs {
            match above.get(&(run.c0, run.c1)) {
                Some(&i) if out[i].1 == style && out[i].0.r1 + 1 == run.r0 => {
                    out[i].0.r1 = run.r1;
                }
                _ => {
                    above.insert((run.c0, run.c1), out.len());
                    out.push((run, style));
                }
            }
        }
        out
    }

    /// Style id → attributes for every style this grid uses (always includes 0).
    pub fn style_table(&self) -> BTreeMap<u32, StyleAttrs> {
        let distinct: BTreeSet<&StyleAttrs> = self.cells.values().map(|c| &c.style).collect();
        let mut out: BTreeMap<u32, StyleAttrs> = BTreeMap::new();
        out.insert(0, StyleAttrs::default());
        // Sorted attribute order makes collision probing deterministic.
        for attrs in distinct {
            if attrs.is_default() {
                continue;
            }
            let mut probe = 0;
            loop {
                let id = attrs.derived_id(probe);
                if let std::collections::btree_map::Entry::Vacant(e) = out.entry(id) {
                    e.insert(attrs.clone());
                    break;
                }
                probe += 1;
            }
        }
        out
    }

    /// Adds looks that are shown but not stored (a pivot's parts) to a [`Self::style_table`]; the
    /// ids it has already do not change.
    pub fn add_styles<'a>(
        table: &mut BTreeMap<u32, StyleAttrs>,
        more: impl Iterator<Item = &'a StyleAttrs>,
    ) {
        for attrs in more {
            if table.values().any(|a| a == attrs) {
                continue;
            }
            let free = (0..).map(|probe| attrs.derived_id(probe));
            let id = free.into_iter().find(|id| !table.contains_key(id));
            table.extend(id.map(|id| (id, attrs.clone())));
        }
    }

    /// Number of cells with an input (the workbook cap counts these).
    pub fn filled(&self) -> u32 {
        self.cells.values().filter(|c| !c.input.is_empty()).count() as u32
    }

    /// The last used row (a cell or a row height), if any.
    pub fn last_row(&self) -> Option<u32> {
        let cell = self.cells.keys().next_back().map(|(r, _)| *r);
        let height = self.row_heights.keys().next_back().copied();
        cell.max(height)
    }

    /// Used extent (`rows`, `cols`), at least the default grid.
    pub fn extent(&self) -> (u32, u32) {
        let mut rows = DEFAULT_ROWS.max(self.frozen.rows);
        let mut cols = DEFAULT_COLS.max(self.frozen.columns);
        for (r, c) in self.cells.keys() {
            rows = rows.max(r + 1);
            cols = cols.max(c + 1);
        }
        if let Some(r) = self.row_heights.keys().next_back() {
            rows = rows.max(r + 1);
        }
        if let Some(c) = self.col_widths.keys().next_back() {
            cols = cols.max(c + 1);
        }
        for m in &self.merges {
            rows = rows.max(m.r1 + 1);
            cols = cols.max(m.c1 + 1);
        }
        (rows.min(MAX_ROWS), cols.min(MAX_COLS))
    }

    /// The canonical stored form.
    pub fn to_content(&self) -> SheetContent {
        let mut g = self.clone();
        g.normalise();
        let table = g.style_table();
        let mut ids: BTreeMap<&StyleAttrs, u32> = BTreeMap::new();
        for (id, attrs) in &table {
            ids.insert(attrs, *id);
        }
        let cells = g
            .cells
            .iter()
            .map(|((r, c), cell)| (*r, *c, cell.input.clone(), ids[&cell.style]))
            .collect();
        let mut styles: Vec<StoredStyle> = table.iter().map(|(id, a)| a.stored(*id)).collect();
        styles.sort_by_key(|s| s.id);
        let (rows, cols) = g.extent();
        SheetContent {
            banding: g.banding.clone(),
            cells,
            col_widths: g
                .col_widths
                .iter()
                .map(|(k, v)| (k.to_string(), *v))
                .collect(),
            cols,
            cond_formats: g.cond_formats.clone(),
            extracts: g.extracts.iter().map(StoredExtract::of).collect(),
            frozen: g.frozen,
            merges: g.merges.iter().map(|m| [m.r0, m.c0, m.r1, m.c1]).collect(),
            row_heights: g
                .row_heights
                .iter()
                .map(|(k, v)| (k.to_string(), *v))
                .collect(),
            rows,
            styles,
        }
    }
}

/// Canonical JSON bytes of content already produced by [`Grid::to_content`].
pub fn canonical_bytes(c: &SheetContent) -> Vec<u8> {
    serde_json::to_vec(c).expect("sheet content serialises")
}

/// Canonicalise any content (re-derives the canonical form first).
pub fn canonicalise(c: &SheetContent) -> Result<SheetContent, ContentError> {
    Ok(Grid::from_content(c)?.to_content())
}

/// sha256 of the canonical bytes.
pub fn hash(c: &SheetContent) -> [u8; 32] {
    Sha256::digest(canonical_bytes(c)).into()
}

/// `sha256:<hex>` for a digest.
pub fn content_ref(digest: &[u8; 32]) -> String {
    format!("{REF_PREFIX}{}", hex::encode(digest))
}

/// The digest of a `sha256:<hex>` reference; `None` for anything else.
pub fn parse_ref(s: &str) -> Option<[u8; 32]> {
    let hex_part = s.strip_prefix(REF_PREFIX)?;
    if hex_part.len() != 64 {
        return None;
    }
    let bytes = hex::decode(hex_part).ok()?;
    bytes.try_into().ok()
}

/// Reference of the empty sheet tab (what a new sheet tab gets).
pub fn empty_ref() -> String {
    content_ref(&hash(&SheetContent::default()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(s: &str) -> SheetContent {
        serde_json::from_str(s).expect("content parses")
    }

    #[test]
    fn same_content_in_another_key_and_cell_order_hashes_the_same() {
        let a = parse(
            r##"{"rows":1000,"cols":26,
                "cells":[[0,0,"Region",0],[1,0,"=SUM(B1:B3)",3],[0,1,"12",3]],
                "styles":[{"id":0},{"id":3,"num_fmt":"#,##0.00","b":true,"h":"right"}],
                "col_widths":{"0":140},"row_heights":{"4":32},"frozen":{"rows":1,"columns":0}}"##,
        );
        let b = parse(
            r##"{"frozen":{"columns":0,"rows":1},"row_heights":{"4":32},"col_widths":{"0":140},
                "styles":[{"h":"right","b":true,"num_fmt":"#,##0.00","id":9},{"id":0}],
                "cells":[[0,1,"12",9],[1,0,"=SUM(B1:B3)",9],[0,0,"Region",0]],
                "cols":26,"rows":1000}"##,
        );
        let ca = canonicalise(&a).unwrap();
        let cb = canonicalise(&b).unwrap();
        assert_eq!(hash(&ca), hash(&cb));
        assert_eq!(canonical_bytes(&ca), canonical_bytes(&cb));
        // Cells sorted by (row, col).
        let order: Vec<(u32, u32)> = ca.cells.iter().map(|c| (c.0, c.1)).collect();
        assert_eq!(order, vec![(0, 0), (0, 1), (1, 0)]);
    }

    #[test]
    fn canonical_json_has_sorted_keys_and_no_spaces() {
        let c = canonicalise(&parse(
            r##"{"rows":1000,"cols":26,"cells":[[0,0,"a b",0]],"styles":[{"id":0}]}"##,
        ))
        .unwrap();
        let text = String::from_utf8(canonical_bytes(&c)).unwrap();
        assert_eq!(
            text,
            r#"{"cells":[[0,0,"a b",0]],"col_widths":{},"cols":26,"frozen":{"columns":0,"rows":0},"row_heights":{},"rows":1000,"styles":[{"id":0}]}"#
        );
    }

    #[test]
    fn identical_styles_are_deduplicated_to_one_id() {
        let c = canonicalise(&parse(
            r##"{"rows":1000,"cols":26,
                "cells":[[0,0,"1",1],[0,1,"2",2],[0,2,"3",0]],
                "styles":[{"id":0},{"id":1,"b":true},{"id":2,"b":true}]}"##,
        ))
        .unwrap();
        assert_eq!(
            c.styles.len(),
            2,
            "default + one bold style: {:?}",
            c.styles
        );
        assert_eq!(c.cells[0].3, c.cells[1].3);
        assert_ne!(c.cells[0].3, 0);
        assert_eq!(c.cells[2].3, 0);
    }

    #[test]
    fn style_ids_are_stable_when_other_styles_come_and_go() {
        let mut g = Grid::default();
        let bold = StyleAttrs {
            b: true,
            ..Default::default()
        };
        g.cells.insert(
            (0, 0),
            GridCell {
                input: "x".into(),
                style: bold.clone(),
            },
        );
        let id_alone = g.to_content().cells[0].3;
        g.cells.insert(
            (0, 1),
            GridCell {
                input: "y".into(),
                style: StyleAttrs {
                    i: true,
                    ..Default::default()
                },
            },
        );
        assert_eq!(g.to_content().cells[0].3, id_alone);
        assert!(id_alone <= 0x7fff_ffff);
    }

    #[test]
    fn empty_default_cells_unused_styles_and_default_sizes_are_dropped() {
        let c = canonicalise(&parse(
            r##"{"rows":5,"cols":3,"cells":[[0,0,"",0],[2,2,"",1]],
                "styles":[{"id":0},{"id":1,"i":true},{"id":7,"u":true}],
                "col_widths":{"1":120,"2":50},"row_heights":{"3":21}}"##,
        ))
        .unwrap();
        assert_eq!(c.cells.len(), 1, "the styled empty cell stays");
        assert_eq!(c.styles.len(), 2);
        assert_eq!(c.col_widths, BTreeMap::from([("2".to_string(), 50)]));
        assert!(c.row_heights.is_empty());
        assert_eq!((c.rows, c.cols), (DEFAULT_ROWS, DEFAULT_COLS));
    }

    #[test]
    fn extent_grows_with_the_far_cell_and_shrinks_back() {
        let mut g = Grid::default();
        g.cells.insert(
            (4999, 40),
            GridCell {
                input: "x".into(),
                style: StyleAttrs::default(),
            },
        );
        let grown = g.to_content();
        assert_eq!((grown.rows, grown.cols), (5000, 41));
        g.cells.clear();
        assert_eq!(g.to_content(), SheetContent::default());
    }

    #[test]
    fn unknown_style_id_is_an_error() {
        let err = Grid::from_content(&parse(
            r#"{"rows":10,"cols":10,"cells":[[0,0,"x",4]],"styles":[{"id":0}]}"#,
        ))
        .unwrap_err();
        assert!(err.0.contains("unknown style 4"), "{err}");
    }

    #[test]
    fn refs_round_trip_and_reject_garbage() {
        let d = hash(&SheetContent::default());
        let r = content_ref(&d);
        assert!(r.starts_with("sha256:") && r.len() == 7 + 64);
        assert_eq!(parse_ref(&r), Some(d));
        assert_eq!(empty_ref(), r);
        assert_eq!(parse_ref("sha256:zz"), None);
        assert_eq!(parse_ref("md5:00"), None);
        assert_eq!(parse_ref(&format!("sha256:{}", "0".repeat(63))), None);
    }

    #[test]
    fn filled_counts_inputs_not_styled_empties() {
        let c = parse(
            r#"{"rows":10,"cols":10,"cells":[[0,0,"x",0],[0,1,"",1],[0,2,"=1",0]],
                "styles":[{"id":0},{"id":1,"b":true}]}"#,
        );
        assert_eq!(Grid::from_content(&c).unwrap().filled(), 2);
    }
}
