//! Cell ops on sheet-tab grids (S2 spec §6.3) and their exact inverses.
//!
//! B6 implements `set`, `set_range`, `clear`, `format`, `resize`, `freeze`. The reference-shifting
//! ops (`set_all`, `copy`, `move`, `fill`, `insert_*`, `delete_*`) arrive with B8 and answer
//! [`OpFailure::NotBuilt`] until then.
//!
//! Every applied op pushes the ops that undo it; the response's `inverse` is all of them in
//! reverse op order, so applying `inverse` through the same endpoint restores the previous
//! content byte for byte (same hash).

use std::collections::{BTreeMap, BTreeSet};

use crate::dto::{CellOp, CellRange, ClearWhat, StylePatch};
use crate::sheet::content::{
    Grid, GridCell, StyleAttrs, DEFAULT_COL_WIDTH, DEFAULT_ROW_HEIGHT, MAX_COLS, MAX_ROWS,
};

/// Why op `index` could not apply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpFailure {
    /// `400 invalid_op { index, reason }`.
    Invalid { index: usize, reason: String },
    /// The op is part of the contract but not built yet (`501`).
    NotBuilt { index: usize, op: &'static str },
}

/// The tab an op targets: the path's tab unless the op names another.
pub fn op_tab<'a>(op: &'a CellOp, default_tab: &'a str) -> &'a str {
    let tab = match op {
        CellOp::Set { tab, .. }
        | CellOp::SetRange { tab, .. }
        | CellOp::SetAll { tab, .. }
        | CellOp::Copy { tab, .. }
        | CellOp::Move { tab, .. }
        | CellOp::Fill { tab, .. }
        | CellOp::Clear { tab, .. }
        | CellOp::Format { tab, .. }
        | CellOp::InsertRows { tab, .. }
        | CellOp::DeleteRows { tab, .. }
        | CellOp::InsertCols { tab, .. }
        | CellOp::DeleteCols { tab, .. }
        | CellOp::Resize { tab, .. }
        | CellOp::Freeze { tab, .. } => tab,
    };
    tab.as_deref().unwrap_or(default_tab)
}

fn area(r: &CellRange) -> u64 {
    (u64::from(r.r1.saturating_sub(r.r0)) + 1) * (u64::from(r.c1.saturating_sub(r.c0)) + 1)
}

/// Cells an op request touches, for the 100,000-cells-per-request limit (spec §6.2).
pub fn cells_touched(ops: &[CellOp]) -> u64 {
    ops.iter()
        .map(|op| match op {
            CellOp::Set { .. } => 1,
            CellOp::SetRange { inputs, .. } => inputs.iter().map(|r| r.len() as u64).sum(),
            CellOp::SetAll { range, .. }
            | CellOp::Clear { range, .. }
            | CellOp::Format { range, .. } => area(range),
            CellOp::Copy { dst, .. } | CellOp::Fill { dst, .. } => area(dst),
            CellOp::Move { src, .. } => area(&src.range) * 2,
            CellOp::InsertRows { count, .. } | CellOp::DeleteRows { count, .. } => {
                u64::from(*count) * u64::from(MAX_COLS)
            }
            CellOp::InsertCols { count, .. } | CellOp::DeleteCols { count, .. } => {
                u64::from(*count) * u64::from(MAX_ROWS)
            }
            CellOp::Resize { .. } | CellOp::Freeze { .. } => 0,
        })
        .sum()
}

/// What applying a list of ops did.
#[derive(Debug, Default)]
pub struct Applied {
    /// Ops that restore the previous state, in the order to apply them.
    pub inverse: Vec<CellOp>,
    /// Cells whose input or style may have changed, per tab key.
    pub touched: BTreeMap<String, BTreeSet<(u32, u32)>>,
    /// Tabs whose content changed in any way (cells, sizes, frozen panes).
    pub tabs: BTreeSet<String>,
}

fn invalid(index: usize, reason: impl Into<String>) -> OpFailure {
    OpFailure::Invalid {
        index,
        reason: reason.into(),
    }
}

fn check_cell(index: usize, r: u32, c: u32) -> Result<(), OpFailure> {
    if r >= MAX_ROWS || c >= MAX_COLS {
        return Err(invalid(
            index,
            format!("Cell ({r}, {c}) is outside the sheet ({MAX_ROWS} rows × {MAX_COLS} columns)"),
        ));
    }
    Ok(())
}

fn check_range(index: usize, r: &CellRange) -> Result<(), OpFailure> {
    if r.r0 > r.r1 || r.c0 > r.c1 {
        return Err(invalid(index, "The range ends before it starts"));
    }
    check_cell(index, r.r1, r.c1)
}

fn full_patch(s: &StyleAttrs) -> StylePatch {
    StylePatch {
        num_fmt: Some(s.num_fmt.clone()),
        b: Some(Some(s.b)),
        i: Some(Some(s.i)),
        u: Some(Some(s.u)),
        h: Some(s.halign()),
    }
}

fn apply_patch(s: &mut StyleAttrs, p: &StylePatch) {
    if let Some(v) = &p.num_fmt {
        s.num_fmt = v.clone();
    }
    if let Some(v) = p.b {
        s.b = v.unwrap_or(false);
    }
    if let Some(v) = p.i {
        s.i = v.unwrap_or(false);
    }
    if let Some(v) = p.u {
        s.u = v.unwrap_or(false);
    }
    if let Some(v) = p.h {
        s.h = StyleAttrs::h_code(v);
    }
}

fn one(r: u32, c: u32) -> CellRange {
    CellRange {
        r0: r,
        c0: c,
        r1: r,
        c1: c,
    }
}

/// Ops that put back the styles of `range` as they are now: one reset of the whole range to the
/// default (every field explicit, `null` resets), then each non-default cell.
fn style_restore(tab: &str, grid: &Grid, range: &CellRange) -> Vec<CellOp> {
    let mut out = vec![CellOp::Format {
        tab: Some(tab.to_string()),
        range: *range,
        style: full_patch(&StyleAttrs::default()),
    }];
    for ((r, c), cell) in grid.cells.range((range.r0, 0)..=(range.r1, u32::MAX)) {
        if *c < range.c0 || *c > range.c1 || cell.style.is_default() {
            continue;
        }
        out.push(CellOp::Format {
            tab: Some(tab.to_string()),
            range: one(*r, *c),
            style: full_patch(&cell.style),
        });
    }
    out
}

/// Inputs of `range` as they are now (`""` where empty), as one `set_range`.
fn input_restore(tab: &str, grid: &Grid, range: &CellRange) -> CellOp {
    let inputs = (range.r0..=range.r1)
        .map(|r| {
            (range.c0..=range.c1)
                .map(|c| {
                    grid.cells
                        .get(&(r, c))
                        .map(|x| x.input.clone())
                        .unwrap_or_default()
                })
                .collect()
        })
        .collect();
    CellOp::SetRange {
        tab: Some(tab.to_string()),
        r: range.r0,
        c: range.c0,
        inputs,
        from_data_tab: None,
    }
}

fn set_input(grid: &mut Grid, r: u32, c: u32, input: &str) {
    let cell = grid.cells.entry((r, c)).or_default();
    cell.input = input.to_string();
    if cell.input.is_empty() && cell.style.is_default() {
        grid.cells.remove(&(r, c));
    }
}

fn parse_sizes(
    index: usize,
    what: &str,
    sizes: &BTreeMap<String, u32>,
    max: u32,
) -> Result<Vec<(u32, u32)>, OpFailure> {
    sizes
        .iter()
        .map(|(k, v)| {
            let i: u32 = k
                .parse()
                .map_err(|_| invalid(index, format!("{what} key `{k}` is not an index")))?;
            if i >= max {
                return Err(invalid(
                    index,
                    format!("{what} index {i} is outside the sheet"),
                ));
            }
            if *v > 2000 {
                return Err(invalid(index, format!("{what} size {v} is over 2000 px")));
            }
            Ok((i, *v))
        })
        .collect()
}

/// Apply `ops` in order to `grids` (tab key → grid of every sheet tab). `data_tabs` are keys of
/// data tabs, refused with "This is a data tab". On failure nothing tells which ops already
/// applied: the caller discards the grids.
pub fn apply(
    grids: &mut BTreeMap<String, &mut Grid>,
    data_tabs: &BTreeSet<String>,
    default_tab: &str,
    ops: &[CellOp],
) -> Result<Applied, OpFailure> {
    let mut applied = Applied::default();
    let mut undo: Vec<Vec<CellOp>> = Vec::with_capacity(ops.len());
    for (index, op) in ops.iter().enumerate() {
        let key = op_tab(op, default_tab).to_string();
        if data_tabs.contains(&key) {
            return Err(invalid(
                index,
                "This is a data tab; edit its cells in the source",
            ));
        }
        let Some(grid) = grids.get_mut(&key) else {
            return Err(invalid(
                index,
                format!("No sheet tab `{key}` in this workbook"),
            ));
        };
        let touched = applied.touched.entry(key.clone()).or_default();
        let inv: Vec<CellOp> = match op {
            CellOp::Set { r, c, input, .. } => {
                check_cell(index, *r, *c)?;
                let old = grid
                    .cells
                    .get(&(*r, *c))
                    .map(|x| x.input.clone())
                    .unwrap_or_default();
                set_input(grid, *r, *c, input);
                touched.insert((*r, *c));
                vec![CellOp::Set {
                    tab: Some(key.clone()),
                    r: *r,
                    c: *c,
                    input: old,
                }]
            }
            CellOp::SetRange {
                r,
                c,
                inputs,
                from_data_tab,
                ..
            } => {
                // TODO(B9): a paste from a data tab is refused with 403 `paste_blocked` when the
                // `sheets.paste_from_data` switch is off, and audited as `sheet.paste`.
                if let Some(from) = from_data_tab {
                    if !data_tabs.contains(from) {
                        return Err(invalid(
                            index,
                            format!("from_data_tab `{from}` is not a data tab in this workbook"),
                        ));
                    }
                }
                if inputs.is_empty() || inputs.iter().any(Vec::is_empty) {
                    return Err(invalid(
                        index,
                        "inputs must have at least one row and column",
                    ));
                }
                let width = inputs.iter().map(Vec::len).max().unwrap_or(1) as u32;
                let range = CellRange {
                    r0: *r,
                    c0: *c,
                    r1: r.saturating_add(inputs.len() as u32 - 1),
                    c1: c.saturating_add(width - 1),
                };
                check_range(index, &range)?;
                let restore = input_restore(&key, grid, &range);
                for (dr, row) in inputs.iter().enumerate() {
                    for (dc, input) in row.iter().enumerate() {
                        let (rr, cc) = (r + dr as u32, c + dc as u32);
                        set_input(grid, rr, cc, input);
                        touched.insert((rr, cc));
                    }
                }
                vec![restore]
            }
            CellOp::Clear { range, what, .. } => {
                check_range(index, range)?;
                let mut inv = Vec::new();
                if matches!(what, ClearWhat::Contents | ClearWhat::All) {
                    inv.push(input_restore(&key, grid, range));
                }
                if matches!(what, ClearWhat::Formats | ClearWhat::All) {
                    inv.extend(style_restore(&key, grid, range));
                }
                let hit: Vec<(u32, u32)> = grid
                    .cells
                    .range((range.r0, 0)..=(range.r1, u32::MAX))
                    .filter(|((_, c), _)| *c >= range.c0 && *c <= range.c1)
                    .map(|(k, _)| *k)
                    .collect();
                for k in hit {
                    if let Some(cell) = grid.cells.get_mut(&k) {
                        if matches!(what, ClearWhat::Contents | ClearWhat::All) {
                            cell.input.clear();
                        }
                        if matches!(what, ClearWhat::Formats | ClearWhat::All) {
                            cell.style = StyleAttrs::default();
                        }
                        if cell.input.is_empty() && cell.style.is_default() {
                            grid.cells.remove(&k);
                        }
                    }
                    touched.insert(k);
                }
                inv
            }
            CellOp::Format { range, style, .. } => {
                check_range(index, range)?;
                let inv = style_restore(&key, grid, range);
                // Existing cells take the patch; empty cells get a style only if it is not default.
                let mut patched_default = StyleAttrs::default();
                apply_patch(&mut patched_default, style);
                for r in range.r0..=range.r1 {
                    for c in range.c0..=range.c1 {
                        match grid.cells.get_mut(&(r, c)) {
                            Some(cell) => {
                                apply_patch(&mut cell.style, style);
                                if cell.input.is_empty() && cell.style.is_default() {
                                    grid.cells.remove(&(r, c));
                                }
                                touched.insert((r, c));
                            }
                            None if !patched_default.is_default() => {
                                grid.cells.insert(
                                    (r, c),
                                    GridCell {
                                        input: String::new(),
                                        style: patched_default.clone(),
                                    },
                                );
                                touched.insert((r, c));
                            }
                            None => {}
                        }
                    }
                }
                inv
            }
            CellOp::Resize { cols, rows, .. } => {
                let empty = BTreeMap::new();
                let cols = parse_sizes(index, "cols", cols.as_ref().unwrap_or(&empty), MAX_COLS)?;
                let rows = parse_sizes(index, "rows", rows.as_ref().unwrap_or(&empty), MAX_ROWS)?;
                let mut old_cols = BTreeMap::new();
                for (i, w) in cols {
                    let old = grid
                        .col_widths
                        .get(&i)
                        .copied()
                        .unwrap_or(DEFAULT_COL_WIDTH);
                    old_cols.insert(i.to_string(), old);
                    grid.col_widths.insert(i, w);
                }
                let mut old_rows = BTreeMap::new();
                for (i, h) in rows {
                    let old = grid
                        .row_heights
                        .get(&i)
                        .copied()
                        .unwrap_or(DEFAULT_ROW_HEIGHT);
                    old_rows.insert(i.to_string(), old);
                    grid.row_heights.insert(i, h);
                }
                grid.normalise();
                vec![CellOp::Resize {
                    tab: Some(key.clone()),
                    cols: (!old_cols.is_empty()).then_some(old_cols),
                    rows: (!old_rows.is_empty()).then_some(old_rows),
                }]
            }
            CellOp::Freeze { rows, columns, .. } => {
                if *rows >= MAX_ROWS || *columns >= MAX_COLS {
                    return Err(invalid(index, "Frozen panes must stay inside the sheet"));
                }
                let old = grid.frozen;
                grid.frozen.rows = *rows;
                grid.frozen.columns = *columns;
                vec![CellOp::Freeze {
                    tab: Some(key.clone()),
                    rows: old.rows,
                    columns: old.columns,
                }]
            }
            CellOp::SetAll { .. } => {
                return Err(OpFailure::NotBuilt {
                    index,
                    op: "set_all",
                })
            }
            CellOp::Copy { .. } => return Err(OpFailure::NotBuilt { index, op: "copy" }),
            CellOp::Move { .. } => return Err(OpFailure::NotBuilt { index, op: "move" }),
            CellOp::Fill { .. } => return Err(OpFailure::NotBuilt { index, op: "fill" }),
            CellOp::InsertRows { .. } => {
                return Err(OpFailure::NotBuilt {
                    index,
                    op: "insert_rows",
                })
            }
            CellOp::DeleteRows { .. } => {
                return Err(OpFailure::NotBuilt {
                    index,
                    op: "delete_rows",
                })
            }
            CellOp::InsertCols { .. } => {
                return Err(OpFailure::NotBuilt {
                    index,
                    op: "insert_cols",
                })
            }
            CellOp::DeleteCols { .. } => {
                return Err(OpFailure::NotBuilt {
                    index,
                    op: "delete_cols",
                })
            }
        };
        applied.tabs.insert(key);
        undo.push(inv);
    }
    applied.inverse = undo.into_iter().rev().flatten().collect();
    applied.touched.retain(|_, v| !v.is_empty());
    Ok(applied)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dto::HAlign;
    use crate::sheet::content::hash;
    use rand::rngs::StdRng;
    use rand::{Rng, SeedableRng};

    fn run(grids: &mut BTreeMap<String, Grid>, ops: &[CellOp]) -> Result<Applied, OpFailure> {
        let mut refs: BTreeMap<String, &mut Grid> =
            grids.iter_mut().map(|(k, v)| (k.clone(), v)).collect();
        apply(&mut refs, &BTreeSet::from(["d1".to_string()]), "t1", ops)
    }

    fn hashes(grids: &BTreeMap<String, Grid>) -> Vec<[u8; 32]> {
        grids.values().map(|g| hash(&g.to_content())).collect()
    }

    fn two_tabs() -> BTreeMap<String, Grid> {
        BTreeMap::from([
            ("t1".to_string(), Grid::default()),
            ("t2".to_string(), Grid::default()),
        ])
    }

    fn set(r: u32, c: u32, input: &str) -> CellOp {
        CellOp::Set {
            tab: None,
            r,
            c,
            input: input.into(),
        }
    }

    fn rng_range(rng: &mut StdRng) -> CellRange {
        let (r0, c0) = (rng.gen_range(0..6), rng.gen_range(0..4));
        CellRange {
            r0,
            c0,
            r1: r0 + rng.gen_range(0..3),
            c1: c0 + rng.gen_range(0..3),
        }
    }

    fn rng_patch(rng: &mut StdRng) -> StylePatch {
        let mut p = StylePatch::default();
        let pick = |rng: &mut StdRng| rng.gen_range(0..3);
        match pick(rng) {
            0 => {}
            1 => p.num_fmt = Some(None),
            _ => {
                p.num_fmt = Some(Some(
                    ["0.00", "#,##0", "0%"][rng.gen_range(0..3)].to_string(),
                ))
            }
        }
        for slot in [&mut p.b, &mut p.i, &mut p.u] {
            match pick(rng) {
                0 => {}
                1 => *slot = Some(None),
                _ => *slot = Some(Some(rng.gen_bool(0.5))),
            }
        }
        match pick(rng) {
            0 => {}
            1 => p.h = Some(None),
            _ => {
                p.h = Some(Some(
                    [HAlign::Left, HAlign::Center, HAlign::Right][rng.gen_range(0..3)],
                ))
            }
        }
        p
    }

    fn rng_op(rng: &mut StdRng) -> CellOp {
        let tab = if rng.gen_bool(0.3) {
            Some("t2".to_string())
        } else {
            None
        };
        let input = |rng: &mut StdRng| {
            ["", "1", "abc", "=A1+1", "=t2!A1", "'=x"][rng.gen_range(0..6)].to_string()
        };
        match rng.gen_range(0..6) {
            0 => CellOp::Set {
                tab,
                r: rng.gen_range(0..1200),
                c: rng.gen_range(0..30),
                input: input(rng),
            },
            1 => {
                let (h, w) = (rng.gen_range(1..4), rng.gen_range(1..4));
                CellOp::SetRange {
                    tab,
                    r: rng.gen_range(0..6),
                    c: rng.gen_range(0..4),
                    inputs: (0..h)
                        .map(|_| (0..w).map(|_| input(rng)).collect())
                        .collect(),
                    from_data_tab: None,
                }
            }
            2 => CellOp::Clear {
                tab,
                range: rng_range(rng),
                what: [ClearWhat::Contents, ClearWhat::Formats, ClearWhat::All]
                    [rng.gen_range(0..3)],
            },
            3 => CellOp::Format {
                tab,
                range: rng_range(rng),
                style: rng_patch(rng),
            },
            4 => {
                let sizes = |rng: &mut StdRng| -> Option<BTreeMap<String, u32>> {
                    rng.gen_bool(0.6).then(|| {
                        (0..rng.gen_range(1..3))
                            .map(|_| {
                                (
                                    rng.gen_range(0..40u32).to_string(),
                                    [0, 21, 50, 120, 300][rng.gen_range(0..5)],
                                )
                            })
                            .collect()
                    })
                };
                CellOp::Resize {
                    tab,
                    cols: sizes(rng),
                    rows: sizes(rng),
                }
            }
            _ => CellOp::Freeze {
                tab,
                rows: rng.gen_range(0..4),
                columns: rng.gen_range(0..3),
            },
        }
    }

    #[test]
    fn random_op_sequences_then_their_inverse_restore_the_original_hash() {
        for seed in 0..300u64 {
            let mut rng = StdRng::seed_from_u64(seed);
            let mut grids = two_tabs();
            // A non-empty starting point.
            let warmup: Vec<CellOp> = (0..rng.gen_range(0..12))
                .map(|_| rng_op(&mut rng))
                .collect();
            run(&mut grids, &warmup).unwrap();
            let before = hashes(&grids);
            let ops: Vec<CellOp> = (0..rng.gen_range(1..15))
                .map(|_| rng_op(&mut rng))
                .collect();
            let applied = run(&mut grids, &ops).unwrap();
            run(&mut grids, &applied.inverse).unwrap();
            assert_eq!(hashes(&grids), before, "seed {seed}: ops {ops:?}");
        }
    }

    #[test]
    fn inverse_of_format_resets_fields_the_cell_did_not_have() {
        let mut grids = two_tabs();
        run(&mut grids, &[set(0, 0, "1")]).unwrap();
        let before = hashes(&grids);
        let fmt = CellOp::Format {
            tab: None,
            range: one(0, 0),
            style: StylePatch {
                b: Some(Some(true)),
                num_fmt: Some(Some("0.00".into())),
                ..Default::default()
            },
        };
        let applied = run(&mut grids, &[fmt]).unwrap();
        match &applied.inverse[0] {
            CellOp::Format { style, .. } => {
                assert_eq!(style.b, Some(Some(false)));
                assert_eq!(
                    style.num_fmt,
                    Some(None),
                    "an explicit null reset, not an absent field"
                );
            }
            other => panic!("unexpected {other:?}"),
        }
        run(&mut grids, &applied.inverse).unwrap();
        assert_eq!(hashes(&grids), before);
    }

    #[test]
    fn set_with_empty_input_clears_contents_and_keeps_the_style() {
        let mut grids = two_tabs();
        let bold = CellOp::Format {
            tab: None,
            range: one(2, 2),
            style: StylePatch {
                b: Some(Some(true)),
                ..Default::default()
            },
        };
        run(&mut grids, &[set(2, 2, "x"), bold, set(2, 2, "")]).unwrap();
        let cell = &grids["t1"].cells[&(2, 2)];
        assert_eq!(cell.input, "");
        assert!(cell.style.b);
    }

    #[test]
    fn a_data_tab_or_unknown_tab_is_refused_with_the_op_index() {
        let mut grids = two_tabs();
        let err = run(
            &mut grids,
            &[
                set(0, 0, "1"),
                CellOp::Set {
                    tab: Some("d1".into()),
                    r: 0,
                    c: 0,
                    input: "x".into(),
                },
            ],
        )
        .unwrap_err();
        assert_eq!(
            err,
            invalid(1, "This is a data tab; edit its cells in the source")
        );
        let err = run(
            &mut grids,
            &[CellOp::Set {
                tab: Some("zz".into()),
                r: 0,
                c: 0,
                input: "x".into(),
            }],
        )
        .unwrap_err();
        assert!(
            matches!(err, OpFailure::Invalid { index: 0, ref reason } if reason.contains("zz"))
        );
    }

    #[test]
    fn out_of_sheet_and_reversed_ranges_are_invalid() {
        let mut grids = two_tabs();
        assert!(matches!(
            run(&mut grids, &[set(MAX_ROWS, 0, "x")]),
            Err(OpFailure::Invalid { index: 0, .. })
        ));
        assert!(matches!(
            run(&mut grids, &[set(0, MAX_COLS, "x")]),
            Err(OpFailure::Invalid { index: 0, .. })
        ));
        let rev = CellOp::Clear {
            tab: None,
            range: CellRange {
                r0: 3,
                c0: 0,
                r1: 1,
                c1: 0,
            },
            what: ClearWhat::All,
        };
        assert!(matches!(
            run(&mut grids, &[rev]),
            Err(OpFailure::Invalid { index: 0, .. })
        ));
    }

    #[test]
    fn shifting_ops_are_not_built_yet() {
        let mut grids = two_tabs();
        let err = run(
            &mut grids,
            &[
                set(0, 0, "1"),
                CellOp::InsertRows {
                    tab: None,
                    at: 0,
                    count: 1,
                },
            ],
        )
        .unwrap_err();
        assert_eq!(
            err,
            OpFailure::NotBuilt {
                index: 1,
                op: "insert_rows"
            }
        );
    }

    #[test]
    fn touched_counts_areas_and_paste_sizes() {
        let ops = vec![
            set(0, 0, "1"),
            CellOp::SetRange {
                tab: None,
                r: 0,
                c: 0,
                inputs: vec![vec!["a".into(); 3]; 2],
                from_data_tab: None,
            },
            CellOp::Clear {
                tab: None,
                range: CellRange {
                    r0: 0,
                    c0: 0,
                    r1: 99,
                    c1: 9,
                },
                what: ClearWhat::All,
            },
            CellOp::Freeze {
                tab: None,
                rows: 1,
                columns: 0,
            },
        ];
        assert_eq!(cells_touched(&ops), 1 + 6 + 1000);
    }
}
