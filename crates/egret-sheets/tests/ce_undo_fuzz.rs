//! Co-editing T9 — fuzz: two people write one sheet, then one of them takes back every write of
//! theirs, newest first. What the other one wrote last stays as it was.
//!
//! Who wrote a cell last is kept apart from the code under test: a cell-by-cell map built from the
//! steps of each write. `SHEETS_FUZZ_SEED` replays one seed.

// Only the generator of the shared helpers is used here.
#[allow(dead_code)]
mod ce_common;

use std::collections::{BTreeMap, BTreeSet};

use ce_common::{rng, Rng};
use egret_sheets::coedit::dto::LineAxis;
use egret_sheets::coedit::steps::{steps_of, CellChange, Step};
use egret_sheets::coedit::transform::{rebase_in, Entry, Names};
use egret_sheets::coedit::undo::{self, Undoer};
use egret_sheets::collab::dto::Person;
use egret_sheets::dto::*;
use egret_sheets::sheet::content::{Grid, GridCell, MAX_ROWS};
use egret_sheets::sheet::ops::{apply_in, Env, ObjectMap};
use egret_sheets::sheet::pivot_ops::Pivots;
use serde_json::{json, Value};
use uuid::Uuid;

const ROUNDS: u64 = 20_000;
const ROWS: u32 = 6;
const COLS: u32 = 4;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Who {
    Me,
    Other,
}

fn person(who: Who) -> Person {
    Person {
        id: Uuid::from_u128(who as u128 + 1),
        name: format!("{who:?}"),
    }
}

fn undoer() -> Undoer {
    Undoer {
        author: person(Who::Me).id,
        client: Uuid::from_u128(77),
    }
}

fn op(v: Value) -> CellOp {
    serde_json::from_value(v).expect("a valid op")
}

/// One op of `who`. Every typed text is new, so a text names one write.
fn random(g: &mut Rng, who: Who, typed: &mut u32) -> CellOp {
    let r0 = g.range(0, ROWS - 1);
    let c0 = g.range(0, COLS - 1);
    let area = rng(r0, c0, g.range(r0, ROWS - 1), g.range(c0, COLS - 1));
    let mut text = || {
        *typed += 1;
        format!("{who:?}-{typed}")
    };
    let line = |g: &mut Rng, of: u32| (g.range(0, of - 1), g.range(1, 2));
    op(match g.below(12) {
        0 | 1 => json!({ "op": "set", "r": r0, "c": c0, "input": text() }),
        2 => json!({ "op": "set_range", "r": r0, "c": c0,
                     "inputs": [[text(), text()], [text()]] }),
        3 => json!({ "op": "set_all", "range": area, "input": text() }),
        4 => json!({ "op": "clear", "range": area, "what": "contents" }),
        5 => json!({ "op": "format", "range": area, "style": { "b": g.chance(2) } }),
        6 => {
            let (at, count) = line(g, ROWS);
            json!({ "op": "insert_rows", "at": at, "count": count })
        }
        7 => {
            let (at, count) = line(g, ROWS);
            json!({ "op": "delete_rows", "at": at, "count": count })
        }
        8 => {
            let (at, count) = line(g, COLS);
            json!({ "op": "insert_cols", "at": at, "count": count })
        }
        9 => {
            let (at, count) = line(g, COLS);
            json!({ "op": "delete_cols", "at": at, "count": count })
        }
        10 => json!({ "op": "move",
                      "src": { "tab": "s1", "range": rng(r0, c0, r0, area.c1) },
                      "dst": { "r": g.range(0, ROWS - 1), "c": g.range(0, COLS - 1) } }),
        _ => json!({ "op": "set", "r": r0, "c": c0, "input": "" }),
    })
}

fn tab() -> SheetTab {
    serde_json::from_value(json!({ "key": "s1", "name": "Sheet1", "kind": "sheet" }))
        .expect("a sheet")
}

/// Applies `ops`, or nothing when one of them is refused.
fn apply(grid: &mut Grid, ops: &[CellOp]) -> Option<(Vec<CellOp>, Vec<Step>)> {
    let doc = WorkbookDoc {
        schema: 2,
        tabs: vec![tab()],
        active_tab: "s1".into(),
    };
    let names = BTreeMap::from([("s1".to_string(), "Sheet1".to_string())]);
    let (data_tabs, values, footprints) = (BTreeSet::new(), BTreeMap::new(), BTreeMap::new());
    let pivots = Pivots::default();
    let env = Env {
        data_tabs: &data_tabs,
        names: &names,
        values: &values,
        max_rows: MAX_ROWS,
        footprints: &footprints,
        pivots: &pivots,
    };
    let mut objects = ObjectMap::new();
    objects.insert("s1".to_string(), Vec::new());
    let mut next = grid.clone();
    let mut grids = BTreeMap::from([("s1".to_string(), &mut next)]);
    let applied = apply_in(&mut grids, &env, "s1", ops, &mut objects).ok()?;
    let steps = steps_of(ops, &applied, &doc, &doc);
    *grid = next;
    Some((applied.inverse, steps))
}

// ── who wrote each cell last ────────────────────────────────────────────────

type Owners = BTreeMap<(u32, u32), Who>;

/// Where line `l` is after the step; `None` when it went.
fn shifted(l: u32, insert: bool, at: u32, count: u32) -> Option<u32> {
    match (insert, l) {
        (true, l) if l >= at => Some(l + count),
        (false, l) if l >= at + count => Some(l - count),
        (false, l) if l >= at => None,
        _ => Some(l),
    }
}

fn place(step: &Step, (r, c): (u32, u32)) -> Option<(u32, u32)> {
    match step {
        Step::Insert {
            axis, at, count, ..
        }
        | Step::Delete {
            axis, at, count, ..
        } => {
            let insert = matches!(step, Step::Insert { .. });
            match axis {
                LineAxis::Rows => Some((shifted(r, insert, *at, *count)?, c)),
                LineAxis::Cols => Some((r, shifted(c, insert, *at, *count)?)),
            }
        }
        _ => Some((r, c)),
    }
}

fn own(owners: &mut Owners, steps: &[Step], who: Who) {
    for step in steps {
        match step {
            Step::Insert { .. } | Step::Delete { .. } => {
                *owners = owners
                    .iter()
                    .filter_map(|(at, w)| Some((place(step, *at)?, *w)))
                    .collect();
            }
            Step::Move { src, dst, .. } => {
                let mut block = Vec::new();
                for r in src.r0..=src.r1 {
                    for c in src.c0..=src.c1 {
                        let to = (dst.r + r - src.r0, dst.c + c - src.c0);
                        block.push((to, owners.remove(&(r, c))));
                        // The place I cut from is empty by my own doing.
                        if who == Who::Me {
                            owners.insert((r, c), Who::Me);
                        }
                    }
                }
                for (to, was) in block {
                    // What was nobody's was put here by the one who cut it. A cell I carried off
                    // is mine to carry back, so nothing is claimed for it where it landed.
                    let was = if who == Who::Me {
                        Who::Me
                    } else {
                        was.unwrap_or(who)
                    };
                    owners.insert(to, was);
                }
            }
            Step::Cells { ranges, what, .. } => {
                if matches!(what, Some(CellChange::Style | CellChange::Rewrite)) {
                    continue;
                }
                for x in ranges {
                    for r in x.r0..=x.r1 {
                        for c in x.c0..=x.c1 {
                            owners.insert((r, c), who);
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

fn input(grid: &Grid, at: (u32, u32)) -> String {
    grid.cells
        .get(&at)
        .map(|c| c.input.clone())
        .unwrap_or_default()
}

// ── one round ───────────────────────────────────────────────────────────────

#[derive(Default)]
struct Seen {
    undone: u64,
    refused: u64,
    theirs: u64,
    late: u64,
}

struct Sheet {
    grid: Grid,
    log: Vec<Entry>,
    owners: Owners,
}

impl Sheet {
    fn push(&mut self, who: Who, steps: Vec<Step>, undoes: Vec<i64>) -> i64 {
        let seq = self.log.len() as i64 + 1;
        own(&mut self.owners, &steps, who);
        self.log.push(Entry {
            seq,
            author: Some(person(who)),
            client: Some(match who {
                Who::Me => undoer().client,
                Who::Other => Uuid::from_u128(88),
            }),
            steps,
            undoes,
        });
        seq
    }
}

fn round(seed: u64, both: bool, seen: &mut Seen) -> Result<(), String> {
    let mut g = Rng::new(seed);
    let mut sheet = Sheet {
        grid: Grid::default(),
        log: Vec::new(),
        owners: Owners::new(),
    };
    for r in 0..ROWS {
        for c in 0..COLS {
            if !g.chance(3) {
                let input = format!("start-{r}-{c}");
                let cell = GridCell {
                    input,
                    style: Default::default(),
                };
                sheet.grid.cells.insert((r, c), cell);
            }
        }
    }
    let start = sheet.grid.clone();
    let names = Names::default();
    let mut typed = 0;
    let mut mine: Vec<(i64, Vec<CellOp>)> = Vec::new();
    let mut story = Vec::new();

    for _ in 0..g.range(2, 8) {
        let who = if both && g.chance(2) {
            Who::Other
        } else {
            Who::Me
        };
        let mut ops = vec![random(&mut g, who, &mut typed)];
        // Some writes were made on an older rev, so a delete splits around the other's lines.
        if both && !sheet.log.is_empty() && g.chance(4) {
            let back = g.range(1, sheet.log.len().min(3) as u32) as usize;
            let tail = &sheet.log[sheet.log.len() - back..];
            match rebase_in(ops, "s1", tail, &names) {
                Ok(moved) => ops = moved.ops,
                Err(_) => continue,
            }
            seen.late += 1;
        }
        let Some((inverse, steps)) = apply(&mut sheet.grid, &ops) else {
            continue;
        };
        story.push(format!("{who:?} {ops:?}"));
        let seq = sheet.push(who, steps, Vec::new());
        if who == Who::Me {
            mine.push((seq, inverse));
        }
    }

    // What the other one wrote last, and where it is.
    let mut theirs: Vec<((u32, u32), String)> = sheet
        .owners
        .iter()
        .filter(|(_, w)| **w == Who::Other)
        .map(|(at, _)| (*at, input(&sheet.grid, *at)))
        .collect();
    seen.theirs += theirs.len() as u64;

    for (seq, inverse) in mine.into_iter().rev() {
        let tail = sheet.log[seq as usize - 1..].to_vec();
        let earlier = &sheet.log[..seq as usize - 1];
        let Ok(done) = undo::rebase(inverse, "s1", tail, earlier, &names, undoer()) else {
            seen.refused += 1;
            continue;
        };
        if done.ops.is_empty() {
            continue;
        }
        let Some((_, steps)) = apply(&mut sheet.grid, &done.ops) else {
            seen.refused += 1;
            continue;
        };
        seen.undone += 1;
        story.push(format!("undo of {seq}: {:?}", done.ops));
        for step in &steps {
            let mut next = Vec::new();
            for (at, text) in theirs {
                match place(step, at) {
                    Some(at) => next.push((at, text)),
                    None if text.is_empty() => {}
                    None => return Err(format!("{text} was deleted\n{}", story.join("\n"))),
                }
            }
            theirs = next;
        }
        sheet.push(Who::Me, steps, vec![seq]);
    }

    for (at, text) in &theirs {
        let now = input(&sheet.grid, *at);
        if now != *text {
            let story = story.join("\n");
            return Err(format!("{at:?} was {text:?}, is {now:?}\n{story}"));
        }
    }
    if !both {
        let text = |g: &Grid| -> BTreeMap<(u32, u32), String> {
            g.cells
                .iter()
                .filter(|(_, c)| !c.input.is_empty())
                .map(|(at, c)| (*at, c.input.clone()))
                .collect()
        };
        if text(&sheet.grid) != text(&start) {
            return Err(format!("not as at the start\n{}", story.join("\n")));
        }
    }
    Ok(())
}

fn run(both: bool) -> Seen {
    let one = std::env::var("SHEETS_FUZZ_SEED")
        .ok()
        .and_then(|v| v.parse::<u64>().ok());
    let seeds = one.map_or(0..ROUNDS, |s| s..s + 1);
    let mut seen = Seen::default();
    for seed in seeds {
        if let Err(e) = round(seed, both, &mut seen) {
            panic!("SHEETS_FUZZ_SEED={seed}: {e}");
        }
    }
    if one.is_none() {
        println!(
            "undone {} refused {} others' cells {} late writes {}",
            seen.undone, seen.refused, seen.theirs, seen.late
        );
    }
    seen
}

#[test]
fn undo_of_everything_by_one_person_leaves_the_others_cells() {
    let seen = run(true);
    // The run means something: most undos happen, over many cells of the other person.
    assert!(seen.undone > 10 * seen.refused);
    assert!(seen.theirs > ROUNDS && seen.late > ROUNDS / 10);
}

#[test]
fn undo_of_everything_alone_brings_the_sheet_back() {
    run(false);
}
