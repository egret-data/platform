//! Links of extracted blocks (G6): what keeps a block on a sheet tied to its table, so it can be
//! updated. A link moves with row and column edits as a merge does, goes with its whole block when
//! that is moved, cleared or deleted, and never leaves its sheet by a copy.
//!
//! Every change here answers with the ops that undo it.

use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::dto::{CellOp, CellRange, ExtractLink, Relink};
use crate::session::SessionSigner;
use crate::sheet::content::{Grid, MAX_COLS, MAX_ROWS};
use crate::sheet::merges::{self, contains, intersects};
use crate::sheet::shift::Axis;

/// Links one sheet may hold.
pub const MAX_LINKS: usize = 50;
const MAX_ID_CHARS: usize = 64;

pub fn new_id() -> String {
    format!("x{}", &uuid::Uuid::new_v4().simple().to_string()[..12])
}

/// The step that puts `link` back over the cells its block has now.
fn relink(grid: &Grid, key: &str, link: ExtractLink) -> CellOp {
    let cells = cells_hash(grid, &link.range);
    CellOp::ExtractRelink {
        tab: Some(key.to_string()),
        step: Some(Box::new(Relink { link, cells })),
        // The route seals what it answers with ([`seal`]).
        seal: String::new(),
    }
}

/// A hash of the inputs in `range`, wherever that is.
pub fn cells_hash(grid: &Grid, range: &CellRange) -> String {
    let mut hash = Sha256::new();
    let rows = grid
        .cells
        .range((range.r0, 0)..=(range.r1.max(range.r0), u32::MAX));
    for (&(r, c), x) in rows {
        if (range.c0..=range.c1).contains(&c) && !x.input.is_empty() {
            for n in [r - range.r0, c - range.c0, x.input.len() as u32] {
                hash.update(n.to_le_bytes());
            }
            hash.update(x.input.as_bytes());
        }
    }
    hex::encode(&hash.finalize()[..16])
}

/// Seal the links of `inverse`, the undo of `user`'s edit, so that only it can put them back.
pub fn seal(inverse: &mut [CellOp], signer: &SessionSigner, wb: Uuid, user: Uuid) {
    for op in inverse {
        if let CellOp::ExtractRelink {
            tab: Some(tab),
            seal,
            step,
        } = op
        {
            let text = serde_json::to_string(step).expect("a link serializes");
            *seal = signer.seal_undo(wb, user, tab, &text);
        }
    }
}

/// Open the links of `ops`. `Err` is the first op that no undo step of `user` recorded for its
/// sheet.
pub fn unseal(
    ops: &mut [CellOp],
    default_tab: &str,
    signer: &SessionSigner,
    wb: Uuid,
    user: Uuid,
) -> Result<(), usize> {
    for (index, op) in ops.iter_mut().enumerate() {
        if let CellOp::ExtractRelink { tab, seal, step } = op {
            let tab = tab.as_deref().unwrap_or(default_tab);
            let text = signer.open_undo(seal, wb, user, tab).ok_or(index)?;
            *step = serde_json::from_str(&text).map_err(|_| index)?;
        }
    }
    Ok(())
}

fn unlink_op(key: &str, id: &str) -> CellOp {
    CellOp::ExtractUnlink {
        tab: Some(key.to_string()),
        id: id.to_string(),
    }
}

pub fn find<'g>(grid: &'g Grid, id: &str) -> Result<&'g ExtractLink, String> {
    let found = grid.extracts.iter().find(|l| l.id == id);
    found.ok_or_else(|| format!("No extract `{id}` on this sheet"))
}

/// Forget link `id`; its cells stay.
pub fn unlink(grid: &mut Grid, key: &str, id: &str) -> Result<CellOp, String> {
    let link = find(grid, id)?.clone();
    grid.extracts.retain(|l| l.id != id);
    Ok(relink(grid, key, link))
}

/// Put `link` on the sheet, in place of the one with its id. A link gives no right to anything:
/// an update asks for every permission again.
pub fn attach(grid: &mut Grid, key: &str, link: &ExtractLink) -> Result<CellOp, String> {
    let r = &link.range;
    if r.r0 > r.r1 || r.c0 > r.c1 || r.r1 >= MAX_ROWS || r.c1 >= MAX_COLS {
        return Err("The extract is not a range inside the sheet".into());
    }
    let id_ok = |s: &str| !s.is_empty() && s.chars().count() <= MAX_ID_CHARS;
    if !id_ok(&link.id) || !id_ok(&link.object) {
        return Err(format!(
            "An extract's ids have 1 to {MAX_ID_CHARS} characters"
        ));
    }
    if link.columns.is_empty() || link.columns.len() > MAX_COLS as usize {
        return Err(format!("An extract has 1 to {MAX_COLS} columns"));
    }
    let old = grid.extracts.iter().position(|l| l.id == link.id);
    let old = old.map(|i| grid.extracts.remove(i));
    if let Some(l) = in_the_way(grid, r, None) {
        return Err(format!("Another extract is in {}", merges::a1(&l.range)));
    }
    room(grid)?;
    grid.extracts.push(link.clone());
    Ok(match old {
        Some(l) => relink(grid, key, l),
        None => unlink_op(key, &link.id),
    })
}

/// Whether one more link fits.
pub fn room(grid: &Grid) -> Result<(), String> {
    match grid.extracts.len() < MAX_LINKS {
        true => Ok(()),
        false => Err(format!("A sheet holds at most {MAX_LINKS} linked extracts")),
    }
}

/// A linked block that shares a cell with `range`, `own` left out.
pub fn in_the_way<'g>(
    grid: &'g Grid,
    range: &CellRange,
    own: Option<&str>,
) -> Option<&'g ExtractLink> {
    let mut all = grid.extracts.iter();
    all.find(|l| intersects(&l.range, range) && Some(l.id.as_str()) != own)
}

/// Take the links whose whole block is in `range` off the sheet.
fn take(grid: &mut Grid, range: &CellRange) -> Vec<ExtractLink> {
    let (gone, stay) = std::mem::take(&mut grid.extracts)
        .into_iter()
        .partition(|l| contains(range, &l.range));
    grid.extracts = stay;
    gone
}

/// The contents of `range` were cleared: a block that is gone has nothing left to update.
pub fn cleared(grid: &mut Grid, key: &str, range: &CellRange) -> Vec<CellOp> {
    let gone = take(grid, range).into_iter();
    gone.map(|l| relink(grid, key, l)).collect()
}

/// The steps that put back the links whose blocks a delete of the lines `at..end` crosses, for
/// before it happens: inserting the lines again does not restore those.
pub fn crossed(grid: &Grid, key: &str, axis: Axis, at: u32, end: u32) -> Vec<CellOp> {
    let hit = |l: &&ExtractLink| {
        let (lo, hi) = match axis {
            Axis::Rows => (l.range.r0, l.range.r1),
            Axis::Cols => (l.range.c0, l.range.c1),
        };
        lo < end && hi >= at
    };
    let all = grid.extracts.iter().filter(hit);
    all.map(|l| relink(grid, key, l.clone())).collect()
}

/// Rows or columns were inserted or deleted. The undo of an insert is a delete, which moves and
/// shrinks the links back.
pub fn lines(grid: &mut Grid, axis: Axis, at: u32, count: u32, insert: bool) {
    grid.extracts.retain_mut(
        |l| match merges::shift_range(&l.range, axis, at, count, insert) {
            Some(r) => {
                if axis == Axis::Cols {
                    cut_columns(l, at, count, insert);
                }
                l.range = r;
                true
            }
            None => false,
        },
    );
}

/// Columns inserted into or deleted from the block of `l`: the ones that stay keep their data on
/// the next update. An inserted column has no id and stays empty then.
fn cut_columns(l: &mut ExtractLink, at: u32, count: u32, insert: bool) {
    let (from, len) = (l.range.c0, l.columns.len());
    if insert {
        if at > from && at <= l.range.c1 {
            let i = ((at - from) as usize).min(len);
            let new = (0..count).map(|_| String::new());
            l.columns.splice(i..i, new);
        }
        return;
    }
    let i = (at.saturating_sub(from) as usize).min(len);
    let end = (at.saturating_add(count).saturating_sub(from) as usize).min(len);
    l.columns.drain(i..end);
}

/// `range` after `count` rows or columns were inserted or deleted at `at`; `None` when no cell
/// of it is left. The same rule [`lines`] applies to every link.
pub fn range_after_lines(
    range: &CellRange,
    axis: Axis,
    at: u32,
    count: u32,
    insert: bool,
) -> Option<CellRange> {
    merges::shift_range(range, axis, at, count, insert)
}

/// `link` after `count` rows or columns were inserted or deleted at `at` of its sheet; `None`
/// when no cell of its block is left. The same rule [`lines`] applies to every link.
pub fn follow_lines(
    link: &ExtractLink,
    axis: Axis,
    at: u32,
    count: u32,
    insert: bool,
) -> Option<ExtractLink> {
    let range = merges::shift_range(&link.range, axis, at, count, insert)?;
    let mut next = link.clone();
    if axis == Axis::Cols {
        cut_columns(&mut next, at, count, insert);
    }
    next.range = range;
    Some(next)
}

/// `link` on `link_tab` after its block was cut from `src` of sheet `from` and pasted at `dst` of
/// sheet `to`: the whole block follows; a block only partly in `src` stays where it is.
pub fn follow_move(
    link_tab: &str,
    link: &ExtractLink,
    from: &str,
    to: &str,
    src: CellRange,
    dst: crate::dto::CellAddr,
) -> (String, ExtractLink) {
    if link_tab != from || !contains(&src, &link.range) {
        return (link_tab.to_string(), link.clone());
    }
    let dr = i64::from(dst.r) - i64::from(src.r0);
    let dc = i64::from(dst.c) - i64::from(src.c0);
    let by = |v: u32, d: i64| (i64::from(v) + d) as u32;
    let mut next = link.clone();
    next.range = CellRange {
        r0: by(next.range.r0, dr),
        c0: by(next.range.c0, dc),
        r1: by(next.range.r1, dr),
        c1: by(next.range.c1, dc),
    };
    (to.to_string(), next)
}

/// Whether an insert would push a block over the sheet's edge.
pub fn pushed_off(grid: &Grid, axis: Axis, over: impl Fn(u32) -> bool) -> bool {
    grid.extracts.iter().any(|l| {
        over(match axis {
            Axis::Rows => l.range.r1,
            Axis::Cols => l.range.c1,
        })
    })
}

/// The links a move carries, taken off their sheet before anything is written.
pub fn lift(grid: &mut Grid, range: &CellRange) -> Vec<Relink> {
    let gone = take(grid, range).into_iter();
    gone.map(|link| Relink {
        cells: cells_hash(grid, &link.range),
        link,
    })
    .collect()
}

/// `lifted` links of sheet `from` arrive on sheet `to`, their blocks moved by (`dr`, `dc`).
/// `covered` are the steps for the links of the blocks they cover, taken before the move.
pub fn land(
    grid: &mut Grid,
    lifted: Vec<Relink>,
    covered: Vec<CellOp>,
    (from, to): (&str, &str),
    (dr, dc): (i64, i64),
) -> Result<Vec<CellOp>, String> {
    let mut undo = Vec::new();
    let mut back = covered;
    for old in lifted {
        room(grid)?;
        let by = |v: u32, d: i64| (i64::from(v) + d) as u32;
        let mut l = old.link.clone();
        l.range = CellRange {
            r0: by(l.range.r0, dr),
            c0: by(l.range.c0, dc),
            r1: by(l.range.r1, dr),
            c1: by(l.range.c1, dc),
        };
        undo.push(unlink_op(to, &l.id));
        back.push(CellOp::ExtractRelink {
            tab: Some(from.to_string()),
            seal: String::new(),
            step: Some(Box::new(old)),
        });
        grid.extracts.push(l);
    }
    undo.append(&mut back);
    Ok(undo)
}
