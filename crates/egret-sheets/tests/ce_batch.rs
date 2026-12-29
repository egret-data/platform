//! Co-editing — a write of several ops moved past several committed line ops. The committed log
//! has to follow the batch op by op, or the second op of a batch is read in the wrong place.

#[allow(dead_code)]
mod ce_common;

use std::collections::{BTreeMap, BTreeSet};

use ce_common::Rng;
use egret_sheets::coedit::dto::LineAxis;
use egret_sheets::coedit::steps::{steps_of, Step};
use egret_sheets::coedit::transform::{rebase_in, Entry, Names, Rejected};
use egret_sheets::dto::*;
use egret_sheets::sheet::content::{Grid, GridCell, MAX_ROWS};
use egret_sheets::sheet::ops::{apply_in, Env, ObjectMap};
use egret_sheets::sheet::pivot_ops::Pivots;
use serde_json::{json, Value};

/// Rounds in CI; `CE_BATCH_ROUNDS=40000` for a long run.
const ROUNDS: u64 = 3_000;
const LINES: u64 = 12;

fn doc() -> WorkbookDoc {
    serde_json::from_value(json!({ "schema": 2, "active_tab": "s1",
        "tabs": [{ "key": "s1", "name": "Sheet1", "kind": "sheet" }] }))
    .unwrap()
}

fn apply(grid: &mut Grid, ops: &[CellOp]) -> Vec<Step> {
    let doc = doc();
    let names: BTreeMap<String, String> = [("s1".to_string(), "Sheet1".to_string())].into();
    let (data_tabs, values) = (BTreeSet::new(), BTreeMap::new());
    let (footprints, pivots) = (BTreeMap::new(), Pivots::default());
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
    let mut grids: BTreeMap<String, &mut Grid> = [("s1".to_string(), grid)].into();
    let applied = apply_in(&mut grids, &env, "s1", ops, &mut objects).expect("the ops apply");
    steps_of(ops, &applied, &doc, &doc)
}

#[derive(Clone, Copy)]
struct Along {
    cols: bool,
}

impl Along {
    fn at(&self, line: u64) -> (u32, u32) {
        if self.cols {
            (0, line as u32)
        } else {
            (line as u32, 0)
        }
    }

    fn set(&self, line: u64, input: &str) -> Value {
        let (r, c) = self.at(line);
        json!({ "op": "set", "tab": "s1", "r": r, "c": c, "input": input })
    }

    fn lines(&self, insert: bool, at: u64, count: u64) -> Value {
        let op = match (insert, self.cols) {
            (true, false) => "insert_rows",
            (false, false) => "delete_rows",
            (true, true) => "insert_cols",
            (false, true) => "delete_cols",
        };
        json!({ "op": op, "tab": "s1", "at": at, "count": count })
    }

    fn grid(&self) -> Grid {
        let mut grid = Grid::default();
        for id in 0..LINES {
            let cell = GridCell {
                input: format!("id{id}"),
                style: Default::default(),
            };
            grid.cells.insert(self.at(id), cell);
        }
        grid
    }

    /// The texts in the order of the lines.
    fn texts(&self, grid: &Grid) -> Vec<String> {
        let mut cells: Vec<(u32, String)> = grid
            .cells
            .iter()
            .filter(|(_, c)| !c.input.is_empty())
            .map(|((r, c), v)| (if self.cols { *c } else { *r }, v.input.clone()))
            .collect();
        cells.sort();
        cells.into_iter().map(|(_, v)| v).collect()
    }
}

fn ops(list: Vec<Value>) -> Vec<CellOp> {
    serde_json::from_value(Value::Array(list)).unwrap()
}

/// Commits `committed` one write each, then `late`, written on the first state.
fn replay(along: Along, committed: Vec<Vec<Value>>, late: Vec<Value>) -> Vec<String> {
    let mut grid = along.grid();
    let mut log = Vec::new();
    for (seq, write) in committed.into_iter().enumerate() {
        let steps = apply(&mut grid, &ops(write));
        log.push(Entry::new(seq as i64 + 1, None, steps));
    }
    let got = rebase_in(ops(late), "s1", &log, &Names::from_doc(&doc())).unwrap();
    apply(&mut grid, &got.ops);
    along.texts(&grid)
}

fn ids(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

/// QA's repro of T6: the set was dropped though its line lives.
#[test]
fn a_set_after_an_insert_in_its_batch_passes_two_committed_line_ops() {
    for cols in [false, true] {
        let a = Along { cols };
        let committed = vec![vec![a.lines(true, 0, 5)], vec![a.lines(false, 10, 1)]];
        let got = replay(a, committed, vec![a.lines(true, 8, 1), a.set(6, "C")]);
        let want = [
            "id0", "id1", "id2", "id3", "id4", "C", "id7", "id8", "id9", "id10", "id11",
        ];
        assert_eq!(got, ids(&want), "cols {cols}");
    }
}

#[test]
fn a_delete_after_an_insert_in_its_batch_passes_two_committed_line_ops() {
    for cols in [false, true] {
        let a = Along { cols };
        let committed = vec![vec![a.lines(true, 0, 5)], vec![a.lines(false, 10, 1)]];
        let late = vec![a.lines(true, 8, 1), a.lines(false, 6, 1)];
        let got = replay(a, committed, late);
        let want = [
            "id0", "id1", "id2", "id3", "id4", "id7", "id8", "id9", "id10", "id11",
        ];
        assert_eq!(got, ids(&want), "cols {cols}");
    }
}

/// A committed insert and the batch's insert at one place: the committed lines come first.
#[test]
fn two_inserts_at_one_place_keep_the_committed_lines_first() {
    let a = Along { cols: false };
    let committed = vec![
        vec![a.lines(true, 3, 1), a.set(3, "theirs")],
        vec![a.lines(false, 9, 1)],
    ];
    let late = vec![a.lines(true, 3, 1), a.set(3, "mine"), a.set(4, "three")];
    let got = replay(a, committed, late);
    let want = [
        "id0", "id1", "id2", "theirs", "mine", "three", "id4", "id5", "id6", "id7", "id9", "id10",
        "id11",
    ];
    assert_eq!(got, ids(&want));
}

/// Two to three clients write up to `most` ops each on the same base; an oracle follows every
/// line by identity.
fn fuzz(along: Along, rounds: u64, most: u32) {
    for seed in 0..rounds {
        let mut g = Rng::new(seed.wrapping_mul(7919) + 1);
        let base: Vec<u64> = (0..LINES).collect();
        let mut grid = along.grid();
        let mut server = base.clone();
        let mut text: BTreeMap<u64, String> = base.iter().map(|&i| (i, format!("id{i}"))).collect();
        let mut next_id = 100;
        let mut log: Vec<Entry> = Vec::new();
        // An insert whose place was deleted has no one right place.
        let mut exact_order = true;
        let mut trace = String::new();
        for client in 0..2 + g.below(2) {
            let mut view = base.clone();
            let mut batch = Vec::new();
            // (kind, line ids, the line an insert goes before, the text of a set)
            let mut edits: Vec<(u8, Vec<u64>, Option<u64>, String)> = Vec::new();
            for k in 0..1 + g.below(u64::from(most)) {
                match g.below(3) {
                    0 => {
                        let line = u64::from(g.below(view.len() as u64));
                        let v = format!("c{client}-{k}");
                        batch.push(along.set(line, &v));
                        edits.push((0, vec![view[line as usize]], None, v));
                    }
                    1 => {
                        let at = u64::from(g.below(view.len() as u64));
                        let count = 1 + u64::from(g.below(2));
                        batch.push(along.lines(true, at, count));
                        let new: Vec<u64> = (next_id..next_id + count).collect();
                        next_id += count;
                        let anchor = view[at as usize];
                        view.splice(at as usize..at as usize, new.iter().copied());
                        edits.push((1, new, Some(anchor), String::new()));
                    }
                    _ => {
                        if view.len() < 6 {
                            continue;
                        }
                        let at = u64::from(g.below(view.len() as u64 - 3));
                        let count = 1 + u64::from(g.below(3));
                        batch.push(along.lines(false, at, count));
                        let gone = view.drain(at as usize..(at + count) as usize).collect();
                        edits.push((2, gone, None, String::new()));
                    }
                }
            }
            if batch.is_empty() {
                continue;
            }
            for (kind, lines, anchor, v) in &edits {
                match kind {
                    0 => {
                        if server.contains(&lines[0]) {
                            text.insert(lines[0], v.clone());
                        }
                    }
                    1 => {
                        let at = server.iter().position(|x| Some(*x) == *anchor);
                        exact_order &= at.is_some();
                        let at = at.unwrap_or(server.len());
                        server.splice(at..at, lines.iter().copied());
                    }
                    _ => server.retain(|x| !lines.contains(x)),
                }
            }
            trace.push_str(&format!(
                "\n client {client}: {}",
                Value::Array(batch.clone())
            ));
            let got = rebase_in(ops(batch), "s1", &log, &Names::from_doc(&doc()))
                .unwrap_or_else(|e| panic!("seed {seed}: {e:?}{trace}"));
            let steps = apply(&mut grid, &got.ops);
            log.push(Entry::new(client as i64 + 1, None, steps));
            let mut want: Vec<String> = server
                .iter()
                .filter_map(|id| text.get(id).cloned())
                .collect();
            let mut have = along.texts(&grid);
            if !exact_order {
                want.sort();
                have.sort();
            }
            assert_eq!(have, want, "cols {} seed {seed}{trace}", along.cols);
        }
    }
}

fn rounds() -> u64 {
    std::env::var("CE_BATCH_ROUNDS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(ROUNDS)
}

#[test]
fn batches_of_row_ops_keep_every_row_its_own_text() {
    fuzz(Along { cols: false }, rounds(), 3);
}

#[test]
fn batches_of_column_ops_keep_every_column_its_own_text() {
    fuzz(Along { cols: true }, rounds(), 3);
}

#[test]
fn long_batches_keep_every_row_its_own_text() {
    fuzz(Along { cols: false }, rounds() / 3, 8);
}

/// 500 ops, a line op before every set, against 500 committed line ops. `--release --no-capture`
/// prints the time.
#[test]
fn measure_a_500_op_batch_of_line_ops() {
    let a = Along { cols: false };
    let mut grid = a.grid();
    let mut log = Vec::new();
    for seq in 0..500 {
        let steps = apply(&mut grid, &ops(vec![a.lines(seq % 2 == 0, 5, 1)]));
        log.push(Entry::new(seq + 1, None, steps));
    }
    let batch: Vec<Value> = (0..250)
        .flat_map(|i| [a.lines(true, 3, 1), a.set(i % 10, "x")])
        .collect();
    let started = std::time::Instant::now();
    let got = rebase_in(ops(batch), "s1", &log, &Names::from_doc(&doc())).unwrap();
    println!("500 ops past 500 line ops: {:?}", started.elapsed());
    assert_eq!(got.ops.len(), 500);
}

/// `n` committed steps: line inserts, cell writes, or one of each in turn.
fn walked(n: i64, line: fn(i64) -> bool) -> Vec<Entry> {
    (0..n)
        .map(|i| {
            let step = if line(i) {
                Step::Insert {
                    tab: "s1".into(),
                    axis: LineAxis::Rows,
                    at: 0,
                    count: 1,
                }
            } else {
                Step::Cells {
                    tab: "s2".into(),
                    ranges: vec![CellRange {
                        r0: 0,
                        c0: 0,
                        r1: 0,
                        c1: 0,
                    }],
                    what: None,
                    cleared: Default::default(),
                }
            };
            Entry::new(i + 1, None, vec![step])
        })
        .collect()
}

fn moved(batch: Vec<Value>, log: &[Entry]) -> Result<usize, Rejected> {
    rebase_in(ops(batch), "s1", log, &Names::from_doc(&doc())).map(|r| r.ops.len())
}

fn texts(n: u32, input: &str) -> Vec<Value> {
    let a = Along { cols: false };
    (0..n).map(|i| a.set(u64::from(i) + 20, input)).collect()
}

/// The walk runs inside the workbook's lane: a write whose ops times log steps is too long is
/// refused before it starts.
#[test]
fn a_walk_too_long_for_the_lane_is_version_too_old() {
    let lines: fn(i64) -> bool = |_| true;
    let cells: fn(i64) -> bool = |_| false;
    let both: fn(i64) -> bool = |i| i % 2 == 0;
    let refused = |head| Err(Rejected::VersionTooOld { current_rev: head });

    assert_eq!(moved(texts(500, "x"), &walked(1500, lines)), Ok(500));
    assert_eq!(moved(texts(500, "x"), &walked(1501, lines)), refused(1501));
    assert_eq!(moved(texts(1, "x"), &walked(5000, lines)), Ok(1));

    // Every row of a pasted grid walks the log, and every cell is looked at at a line step.
    let grid = |rows: usize, cols: usize| {
        vec![json!({ "op": "set_range", "tab": "s1", "r": 0, "c": 0,
            "inputs": vec![vec!["x"; cols]; rows] })]
    };
    assert_eq!(moved(grid(1000, 1), &walked(666, lines)), Ok(1));
    assert_eq!(moved(grid(1000, 1), &walked(667, lines)), refused(667));
    assert_eq!(moved(grid(100, 80), &walked(700, lines)), refused(700));
    assert_eq!(moved(grid(100, 80), &walked(5000, cells)), Ok(1));

    // A formula is read again at every line step, and at no cell step.
    assert_eq!(
        moved(texts(100, "=A1"), &walked(5000, lines)),
        refused(5000)
    );
    assert_eq!(moved(texts(100, "=A1"), &walked(5000, cells)), Ok(100));

    // An op that keeps the areas written since pays for them again at every line step.
    let merges: Vec<Value> = (0..500)
        .map(|i| {
            json!({ "op": "merge", "tab": "s1", "mode": "all",
                "range": { "r0": 20 + 2 * i, "c0": 0, "r1": 21 + 2 * i, "c1": 1 } })
        })
        .collect();
    assert_eq!(moved(merges.clone(), &walked(1000, both)), refused(1000));
    assert_eq!(moved(merges[..10].to_vec(), &walked(1000, both)), Ok(10));
    assert_eq!(moved(texts(500, "x"), &walked(1000, both)), Ok(500));
}

/// Ten minutes offline: hundreds of queued cells, past the thousands of cells others typed. Passing
/// a cell write costs little; it is line, move and sheet steps that are walked at full price.
#[test]
fn a_writer_back_from_offline_is_not_refused_for_others_cells() {
    let cells: fn(i64) -> bool = |_| false;
    assert_eq!(moved(texts(300, "x"), &walked(4001, cells)), Ok(300));
    assert_eq!(moved(texts(500, "x"), &walked(5000, cells)), Ok(500));
}

/// Looking for merges that are gone again costs no more on a log full of merges.
#[test]
fn a_write_past_thousands_of_merges_is_quick() {
    let log: Vec<Entry> = (0..5000u32)
        .map(|i| {
            let step = Step::Merged {
                tab: "s1".into(),
                added: vec![CellRange {
                    r0: 1000 + i,
                    c0: 0,
                    r1: 1000 + i,
                    c1: 1,
                }],
                removed: Vec::new(),
            };
            Entry::new(i64::from(i) + 1, None, vec![step])
        })
        .collect();
    let started = std::time::Instant::now();
    assert_eq!(moved(texts(150, "x"), &log), Ok(150));
    let took = started.elapsed();
    println!("150 cells past 5,000 merges: {took:?}");
    let most = if cfg!(debug_assertions) { 2000 } else { 200 };
    assert!(took.as_millis() < most, "{took:?}");
}

/// A table or a pivot that was placed and is gone again keeps no one from the cells it covered.
#[test]
fn a_late_write_where_an_object_was_placed_and_removed_is_written() {
    use egret_sheets::coedit::steps::{ObjectAction, ObjectKind};
    for kind in [ObjectKind::Table, ObjectKind::Pivot] {
        let object = |action| Step::Object {
            tab: "s1".into(),
            id: "o1".into(),
            kind,
            action,
            from: None,
            to: None,
            from_tab: None,
            index: None,
            key: None,
            size: None,
        };
        let log = [ObjectAction::Inserted, ObjectAction::Deleted];
        let log: Vec<Entry> = (1..)
            .zip(log)
            .map(|(seq, action)| Entry::new(seq, None, vec![object(action)]))
            .collect();
        assert_eq!(moved(texts(3, "keep"), &log), Ok(3), "{kind:?}");
    }
}
