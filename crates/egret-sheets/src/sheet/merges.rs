//! Merged areas of a sheet tab (G7a, spec §12.3): pure helpers the `merge`, `unmerge` and
//! writing ops share. A merge is a [`CellRange`] of at least two cells; its top-left cell is the
//! anchor that keeps the input, every other cell is hidden.

use crate::dto::{CellRange, MergeMode};
use crate::viz::range::column_letters;

/// At most this many merged areas per sheet tab.
pub const MAX_MERGES: usize = 10_000;

/// The merged areas `mode` makes over `range`; one-cell areas are skipped.
pub fn areas(range: &CellRange, mode: MergeMode) -> Vec<CellRange> {
    let all: Vec<CellRange> = match mode {
        MergeMode::All => vec![*range],
        MergeMode::Horizontal => (range.r0..=range.r1)
            .map(|r| CellRange {
                r0: r,
                r1: r,
                ..*range
            })
            .collect(),
        MergeMode::Vertical => (range.c0..=range.c1)
            .map(|c| CellRange {
                c0: c,
                c1: c,
                ..*range
            })
            .collect(),
    };
    all.into_iter().filter(|a| !is_one_cell(a)).collect()
}

pub fn is_one_cell(r: &CellRange) -> bool {
    r.r0 == r.r1 && r.c0 == r.c1
}

pub fn intersects(a: &CellRange, b: &CellRange) -> bool {
    a.r0 <= b.r1 && b.r0 <= a.r1 && a.c0 <= b.c1 && b.c0 <= a.c1
}

/// `inner` lies wholly inside `outer`.
pub fn contains(outer: &CellRange, inner: &CellRange) -> bool {
    outer.r0 <= inner.r0 && inner.r1 <= outer.r1 && outer.c0 <= inner.c0 && inner.c1 <= outer.c1
}

/// The first merge that `range` cuts through: it intersects the range but is not inside it.
pub fn partial_overlap<'a>(merges: &'a [CellRange], range: &CellRange) -> Option<&'a CellRange> {
    merges
        .iter()
        .find(|m| intersects(m, range) && !contains(range, m))
}

/// The merge hiding (r, c), if (r, c) is a non-anchor cell of one.
pub fn hidden_owner(merges: &[CellRange], r: u32, c: u32) -> Option<CellRange> {
    merges
        .iter()
        .find(|m| m.r0 <= r && r <= m.r1 && m.c0 <= c && c <= m.c1 && (r, c) != (m.r0, m.c0))
        .copied()
}

/// Sort merges by `(r0, c0)` (then the far corner), drop duplicates and one-cell areas.
pub fn normalise(merges: &mut Vec<CellRange>) {
    merges.retain(|m| !is_one_cell(m));
    merges.sort_by_key(|m| (m.r0, m.c0, m.r1, m.c1));
    merges.dedup();
}

/// Lines `lo..=hi` after inserting or deleting `count` lines at `at`; `None` when all are deleted.
pub(crate) fn shift_line(
    lo: u32,
    hi: u32,
    at: u32,
    count: u32,
    insert: bool,
) -> Option<(u32, u32)> {
    let end = at.saturating_add(count);
    if insert {
        Some(if lo >= at {
            (lo.saturating_add(count), hi.saturating_add(count))
        } else if hi >= at {
            (lo, hi.saturating_add(count))
        } else {
            (lo, hi)
        })
    } else {
        let len = hi - lo + 1;
        let gone = (hi.min(end.saturating_sub(1)) + 1).saturating_sub(lo.max(at));
        if gone >= len {
            return None;
        }
        let start = if lo >= end { lo - count } else { lo.min(at) };
        Some((start, start + len - gone - 1))
    }
}

/// `range` after inserting (`insert`) or deleting `count` rows or columns at `at`.
///
/// Insert: a range starting at or after `at` moves; one that `at` falls inside (after its
/// first line, up to its last) grows; one before `at` stays. Delete: the deleted lines leave
/// every range they cross; `None` when no line is left.
pub fn shift_range(
    range: &CellRange,
    axis: crate::sheet::shift::Axis,
    at: u32,
    count: u32,
    insert: bool,
) -> Option<CellRange> {
    use crate::sheet::shift::Axis;
    let line = |lo: u32, hi: u32| shift_line(lo, hi, at, count, insert);
    match axis {
        Axis::Rows => line(range.r0, range.r1).map(|(r0, r1)| CellRange { r0, r1, ..*range }),
        Axis::Cols => line(range.c0, range.c1).map(|(c0, c1)| CellRange { c0, c1, ..*range }),
    }
}

/// The merges after an insert or delete ([`shift_range`]); one left with a single cell is dropped.
pub fn shift(
    merges: &[CellRange],
    axis: crate::sheet::shift::Axis,
    at: u32,
    count: u32,
    insert: bool,
) -> Vec<CellRange> {
    let mut out: Vec<CellRange> = merges
        .iter()
        .filter_map(|m| shift_range(m, axis, at, count, insert))
        .collect();
    normalise(&mut out);
    out
}

/// `B2` for a cell.
pub fn a1_cell(r: u32, c: u32) -> String {
    format!("{}{}", column_letters(c), r + 1)
}

/// `B2:C3` for a range, `B2` for one cell.
pub fn a1(r: &CellRange) -> String {
    if is_one_cell(r) {
        a1_cell(r.r0, r.c0)
    } else {
        format!("{}:{}", a1_cell(r.r0, r.c0), a1_cell(r.r1, r.c1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a1_names() {
        let r = CellRange {
            r0: 1,
            c0: 1,
            r1: 2,
            c1: 2,
        };
        assert_eq!(a1(&r), "B2:C3");
        assert_eq!(a1_cell(0, 701), "ZZ1");
        assert_eq!(a1(&CellRange { r1: 1, c1: 1, ..r }), "B2");
    }
}
