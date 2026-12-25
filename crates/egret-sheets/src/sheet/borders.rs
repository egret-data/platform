//! Border presets of the `borders` op (G7a, spec §12.2): which side of which cell each preset
//! sets. Pure; the op applies the patches with the same path as `format`.
//!
//! Borders are stored per cell side. An edge between two cells is drawn if either side has it;
//! when both do, the top/left cell's side wins. So the inner presets set one side per edge (the
//! bottom of rows `r0..r1-1`, the right of columns `c0..c1-1`), and `none` also clears the facing
//! side of the cells just outside the range, which would otherwise still draw its outer edges.

use crate::dto::{BorderPreset, BorderSide, BordersPatch, CellRange};
use crate::sheet::content::{MAX_COLS, MAX_ROWS};

/// The per-side patches `preset` makes over `range`, in application order. `side` is what the
/// set sides get (`None` clears them); `none` ignores it.
pub fn expand_borders(
    range: &CellRange,
    preset: BorderPreset,
    side: Option<&BorderSide>,
) -> Vec<(CellRange, BordersPatch)> {
    let CellRange { r0, c0, r1, c1 } = *range;
    let set = || Some(side.cloned());
    let row = |r: u32| CellRange {
        r0: r,
        r1: r,
        c0,
        c1,
    };
    let col = |c: u32| CellRange {
        r0,
        r1,
        c0: c,
        c1: c,
    };
    let top = |v| BordersPatch {
        top: v,
        ..BordersPatch::default()
    };
    let right = |v| BordersPatch {
        right: v,
        ..BordersPatch::default()
    };
    let bottom = |v| BordersPatch {
        bottom: v,
        ..BordersPatch::default()
    };
    let left = |v| BordersPatch {
        left: v,
        ..BordersPatch::default()
    };
    let horizontal = || -> Vec<(CellRange, BordersPatch)> {
        if r1 > r0 {
            vec![(
                CellRange {
                    r1: r1 - 1,
                    ..*range
                },
                bottom(set()),
            )]
        } else {
            Vec::new()
        }
    };
    let vertical = || -> Vec<(CellRange, BordersPatch)> {
        if c1 > c0 {
            vec![(
                CellRange {
                    c1: c1 - 1,
                    ..*range
                },
                right(set()),
            )]
        } else {
            Vec::new()
        }
    };
    match preset {
        BorderPreset::All => vec![(
            *range,
            BordersPatch {
                top: set(),
                right: set(),
                bottom: set(),
                left: set(),
            },
        )],
        BorderPreset::Outer => vec![
            (row(r0), top(set())),
            (col(c1), right(set())),
            (row(r1), bottom(set())),
            (col(c0), left(set())),
        ],
        BorderPreset::Inner => {
            let mut v = horizontal();
            v.extend(vertical());
            v
        }
        BorderPreset::Horizontal => horizontal(),
        BorderPreset::Vertical => vertical(),
        BorderPreset::Top => vec![(row(r0), top(set()))],
        BorderPreset::Bottom => vec![(row(r1), bottom(set()))],
        BorderPreset::Left => vec![(col(c0), left(set()))],
        BorderPreset::Right => vec![(col(c1), right(set()))],
        BorderPreset::None => {
            let clear = || Some(None);
            let mut v = vec![(
                *range,
                BordersPatch {
                    top: clear(),
                    right: clear(),
                    bottom: clear(),
                    left: clear(),
                },
            )];
            if r0 > 0 {
                v.push((row(r0 - 1), bottom(clear())));
            }
            if r1 + 1 < MAX_ROWS {
                v.push((row(r1 + 1), top(clear())));
            }
            if c0 > 0 {
                v.push((col(c0 - 1), right(clear())));
            }
            if c1 + 1 < MAX_COLS {
                v.push((col(c1 + 1), left(clear())));
            }
            v
        }
    }
}

/// Every cell `preset` over `range` may write, for the per-request cell limit: the range itself,
/// and for `none` the ring of cells just outside it, clipped at the sheet edges. Saturating, so a
/// range not yet checked against the sheet never overflows.
pub fn footprint(range: &CellRange, preset: BorderPreset) -> CellRange {
    match preset {
        BorderPreset::None => CellRange {
            r0: range.r0.saturating_sub(1),
            c0: range.c0.saturating_sub(1),
            r1: range.r1.saturating_add(1).min(MAX_ROWS - 1).max(range.r1),
            c1: range.c1.saturating_add(1).min(MAX_COLS - 1).max(range.c1),
        },
        _ => *range,
    }
}

/// The smallest range holding every patched range.
pub fn bounds(patches: &[(CellRange, BordersPatch)]) -> Option<CellRange> {
    patches.iter().map(|(r, _)| *r).reduce(|a, b| CellRange {
        r0: a.r0.min(b.r0),
        c0: a.c0.min(b.c0),
        r1: a.r1.max(b.r1),
        c1: a.c1.max(b.c1),
    })
}
