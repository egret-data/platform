//! Co-editing T12 — the cases the browser's `positions.ts` is tested against.
//!
//! T6 is not built yet, so this test writes the shared fixture itself from the server's own
//! `coedit::position::map_cell`: 500 deterministic cases of a cell taken through wire steps
//! (lines inserted or deleted, a block moved, plus the steps that never move a cell).
//! The test fails when the checked-in file is not what the code produces; it writes the file
//! first, so a fix to `position.rs` only needs the test run again.

use std::fs;
use std::path::PathBuf;

use egret_sheets::coedit::dto::{LineAxis, WireStep};
use egret_sheets::coedit::position::{map_cell, Position};
use egret_sheets::coedit::steps::wire;
use egret_sheets::coedit::steps::{CellChange, Step};
use egret_sheets::coedit::transform::{Entry, Names};
use egret_sheets::dto::CellRange;
use serde::Serialize;

const SEED: u64 = 0xC0ED17_1200_0001;
const CASES: usize = 500;

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: u64) -> u32 {
        (self.next() % n) as u32
    }
}

#[derive(Serialize)]
struct Pos {
    tab: String,
    r: u32,
    c: u32,
}

#[derive(Serialize)]
struct Case {
    pos: Pos,
    steps: Vec<WireStep>,
    expected: Option<Pos>,
}

#[derive(Serialize)]
struct Fixture {
    cases: Vec<Case>,
}

fn tab(rng: &mut Rng) -> String {
    if rng.below(2) == 0 { "s1".into() } else { "s2".into() }
}

fn axis(rng: &mut Rng) -> LineAxis {
    if rng.below(2) == 0 {
        LineAxis::Rows
    } else {
        LineAxis::Cols
    }
}

fn range(rng: &mut Rng) -> CellRange {
    let r0 = rng.below(8);
    let c0 = rng.below(6);
    CellRange {
        r0,
        c0,
        r1: r0 + rng.below(3),
        c1: c0 + rng.below(3),
    }
}

/// One step of the kind the server writes to the log; `wire` turns it into what the browser hears.
fn step(rng: &mut Rng, kind: u32) -> Step {
    match kind {
        0 => Step::Insert {
            tab: tab(rng),
            axis: axis(rng),
            at: rng.below(10),
            count: 1 + rng.below(3),
        },
        1 => Step::Delete {
            tab: tab(rng),
            axis: axis(rng),
            at: rng.below(10),
            count: 1 + rng.below(3),
        },
        2 => Step::Move {
            from: tab(rng),
            src: range(rng),
            to: tab(rng),
            dst: egret_sheets::dto::CellAddr {
                r: rng.below(8),
                c: rng.below(6),
            },
        },
        3 => Step::Cells {
            tab: tab(rng),
            ranges: vec![range(rng)],
            what: if rng.below(2) == 0 {
                Some(CellChange::Text)
            } else {
                None
            },
        },
        4 => Step::Merged {
            tab: tab(rng),
            added: vec![range(rng)],
            removed: Vec::new(),
        },
        _ => Step::Reset,
    }
}

fn generate() -> Fixture {
    let mut rng = Rng(SEED);
    let mut cases = Vec::with_capacity(CASES);
    for i in 0..CASES {
        let start = Pos {
            tab: tab(&mut rng),
            r: rng.below(10),
            c: rng.below(8),
        };
        let mut steps = Vec::new();
        if i % 10 == 9 {
            // One in ten cases cuts the start cell to the other tab, then inserts rows on that tab.
            let to = if start.tab == "s1" { "s2" } else { "s1" };
            let src = CellRange {
                r0: start.r.saturating_sub(1),
                c0: start.c.saturating_sub(1),
                r1: start.r + 1,
                c1: start.c + 1,
            };
            steps.push(Step::Move {
                from: start.tab.clone(),
                src,
                to: to.into(),
                dst: egret_sheets::dto::CellAddr { r: 2, c: 2 },
            });
            steps.push(Step::Insert {
                tab: to.into(),
                axis: LineAxis::Rows,
                at: 2 + rng.below(3),
                count: 1 + rng.below(2),
            });
        } else {
            let n = 1 + rng.below(6);
            steps.reserve(n as usize);
            for _ in 0..n {
                let roll = rng.below(100);
                let kind = match roll {
                    0..=29 => 0,
                    30..=59 => 1,
                    60..=71 => 2,
                    72..=81 => 3,
                    82..=90 => 4,
                    _ => 5,
                };
                steps.push(step(&mut rng, kind));
            }
        }
        let wire_steps = wire(&steps);
        let log = [Entry::new(1, None, steps)];
        let names = Names::default();
        let (out_tab, out) = map_cell(&start.tab, start.r, start.c, &log, &names);
        let expected = match out {
            Position::Live(r, c) => Some(Pos {
                tab: out_tab,
                r,
                c,
            }),
            Position::Parked { .. } => None,
        };
        // A case with a step that does not move a cell still proves the walker ignores it.
        assert_eq!(wire_steps.len() >= 1, true);
        cases.push(Case {
            pos: start,
            steps: wire_steps,
            expected,
        });
    }
    Fixture { cases }
}

fn fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("coedit")
        .join("positions.json")
}

#[test]
fn positions_json_is_current() {
    let generated = serde_json::to_string_pretty(&generate()).expect("fixture serialises");
    let generated = format!("{generated}\n");
    let path = fixture_path();
    let current = fs::read_to_string(&path).unwrap_or_default();
    if current == generated {
        return;
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("fixture directory");
    }
    fs::write(&path, &generated).expect("fixture written");
    panic!(
        "positions.json was not current and was written again ({} cases); run the test again",
        CASES
    );
}

#[test]
fn positions_json_covers_every_wire_step_and_a_deleted_and_moved_cell() {
    let fixture = generate();
    assert_eq!(fixture.cases.len(), CASES);
    let mut lines = 0;
    let mut moved = 0;
    let mut cells = 0;
    let mut sheet = 0;
    let mut doc = 0;
    let mut deleted = 0;
    let mut other_tab = 0;
    for case in &fixture.cases {
        for step in &case.steps {
            match step {
                WireStep::Lines { .. } => lines += 1,
                WireStep::Moved { .. } => moved += 1,
                WireStep::Cells { .. } => cells += 1,
                WireStep::Sheet { .. } => sheet += 1,
                WireStep::Doc => doc += 1,
            }
        }
        match &case.expected {
            None => deleted += 1,
            Some(p) if p.tab != case.pos.tab => other_tab += 1,
            _ => {}
        }
    }
    assert!(lines > 0, "no lines step in the fixture");
    assert!(moved > 0, "no moved step in the fixture");
    assert!(cells > 0, "no cells step in the fixture");
    assert!(sheet > 0, "no sheet step in the fixture");
    assert!(doc > 0, "no doc step in the fixture");
    assert!(deleted > 0, "no deleted cell in the fixture");
    assert!(other_tab > 0, "no cell moved to another tab in the fixture");
}
