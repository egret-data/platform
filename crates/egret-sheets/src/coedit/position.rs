//! Co-editing T3: where a cell is after the steps of the writes since its base rev.
//!
//! T9 undo walks the log with this: a cell deleted by a write at `seq` is `Parked` at that write
//! with its offset inside the deleted lines, so an undo of that delete can bring it back; every
//! other cell is `Live` at its current row and column (and tab, when a cut block moved it).

use crate::coedit::dto::LineAxis;
use crate::coedit::steps::Step;
use crate::coedit::transform::{Entry, Names};
use crate::dto::CellAddr;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Position {
    /// The cell is at `(r, c)` on the tab the walk is on.
    Live(u32, u32),
    /// A delete of lines at log entry `seq` took the cell with it; `offset` is its place inside
    /// the deleted band: its row offset from the first deleted row (or column offset from the
    /// first deleted column), keeping the other coordinate.
    Parked { seq: i64, offset: CellAddr },
}

/// Where cell `(r, c)` of `tab` ends up after `log`, and on which tab key (a `Move` across sheets
/// changes the tab).
pub fn map_cell(tab: &str, r: u32, c: u32, log: &[Entry], _names: &Names) -> (String, Position) {
    let mut cur_tab = tab.to_string();
    let mut pos = Position::Live(r, c);
    for entry in log {
        for step in &entry.steps {
            (cur_tab, pos) = apply_step(cur_tab, pos, entry.seq, step);
        }
    }
    (cur_tab, pos)
}

/// One step of the walk. A parked cell stays parked: T9 decides whether the delete was undone;
/// this walk only reports where the delete parked it.
pub fn apply_step(tab: String, pos: Position, seq: i64, step: &Step) -> (String, Position) {
    let Position::Live(r, c) = pos else {
        return (tab, pos);
    };
    match step {
        Step::Insert {
            tab: st,
            axis,
            at,
            count,
        } if st.as_str() == tab.as_str() => {
            let (nr, nc) = match axis {
                LineAxis::Rows => {
                    if r >= *at {
                        (r.saturating_add(*count), c)
                    } else {
                        (r, c)
                    }
                }
                LineAxis::Cols => {
                    if c >= *at {
                        (r, c.saturating_add(*count))
                    } else {
                        (r, c)
                    }
                }
            };
            (tab, Position::Live(nr, nc))
        }
        Step::Delete {
            tab: st,
            axis,
            at,
            count,
        } if st.as_str() == tab.as_str() => {
            let end = at.saturating_add(*count);
            match axis {
                LineAxis::Rows => {
                    if r >= *at && r < end {
                        (
                            tab,
                            Position::Parked {
                                seq,
                                offset: CellAddr { r: r - *at, c },
                            },
                        )
                    } else {
                        let nr = if r >= end { r - *count } else { r };
                        (tab, Position::Live(nr, c))
                    }
                }
                LineAxis::Cols => {
                    if c >= *at && c < end {
                        (
                            tab,
                            Position::Parked {
                                seq,
                                offset: CellAddr { r, c: c - *at },
                            },
                        )
                    } else {
                        let nc = if c >= end { c - *count } else { c };
                        (tab, Position::Live(r, nc))
                    }
                }
            }
        }
        Step::Move { from, src, to, dst } if from.as_str() == tab.as_str() => {
            if r >= src.r0 && r <= src.r1 && c >= src.c0 && c <= src.c1 {
                (
                    to.clone(),
                    Position::Live(dst.r + (r - src.r0), dst.c + (c - src.c0)),
                )
            } else {
                (tab, pos)
            }
        }
        _ => (tab, pos),
    }
}
