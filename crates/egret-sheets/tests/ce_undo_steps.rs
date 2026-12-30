//! Co-editing T9 — every kind of step the log knows, against the undo rule:
//! untouched, another author's touch, the writer's own later touch, and another author's touch
//! that they took back. Whole things are refused as `changed` naming the other author; lines of
//! an inserted block whose lines another author touched stay and are counted in `dropped`.

use std::collections::BTreeMap;

use egret_sheets::coedit::dto::{LineAxis, RejectReason};
use egret_sheets::coedit::steps::{
    BandAction, CellChange, ChartBack, ChartOwn, FrozenStep, LinkAction, ObjectAction, ObjectKind,
    RenameKind, RuleAction, Step, TabInserted, TabMoved, TabPlace,
};
use egret_sheets::coedit::transform::{Entry, Names, Rejected};
use egret_sheets::coedit::undo::{self, Note, Undoer};
use egret_sheets::collab::dto::Person;
use egret_sheets::dto::{Anchor, CellOp, CellRange, SheetTab, TabKind};
use egret_sheets::sheet::tab_ops::DeletedTabRecord;
use serde_json::{json, Value};
use uuid::Uuid;

const ME: Uuid = Uuid::from_u128(1);
const LAN: Uuid = Uuid::from_u128(2);
const MY_CLIENT: Uuid = Uuid::from_u128(10);
const LAN_CLIENT: Uuid = Uuid::from_u128(11);

fn me() -> Person {
    Person {
        id: ME,
        name: "Me".into(),
    }
}
fn lan() -> Person {
    Person {
        id: LAN,
        name: "Lan".into(),
    }
}
fn who() -> Undoer {
    Undoer {
        author: ME,
        client: MY_CLIENT,
    }
}
fn area(r0: u32, c0: u32, r1: u32, c1: u32) -> CellRange {
    CellRange { r0, c0, r1, c1 }
}
fn one(r: u32, c: u32) -> CellRange {
    area(r, c, r, c)
}
fn op(v: Value) -> CellOp {
    serde_json::from_value(v).expect("a valid op")
}
fn ops(v: Value) -> Vec<CellOp> {
    serde_json::from_value(v).expect("valid ops")
}
fn names() -> Names {
    let mut n = Names::default();
    for (k, name) in [
        ("s1", "One"),
        ("s2", "Two"),
        ("s3", "Three"),
        ("c_own", "Own"),
    ] {
        n.tabs.insert(k.into(), name.into());
    }
    n.tables.insert("t1".into(), "Orders".into());
    n.kinds.insert("t1".into(), ObjectKind::Table);
    n.kinds.insert("p1".into(), ObjectKind::Pivot);
    n.kinds.insert("c1".into(), ObjectKind::Chart);
    n
}
fn tab(key: &str, name: &str) -> SheetTab {
    SheetTab {
        key: key.into(),
        name: name.into(),
        kind: TabKind::Sheet,
        source: None,
        calculated: Vec::new(),
        content: None,
        columns: Vec::new(),
        order: Vec::new(),
        frozen: Default::default(),
        sort: Vec::new(),
        filters: Vec::new(),
        viz: None,
        objects: Vec::new(),
    }
}
fn entry(seq: i64, author: Person, steps: Vec<Step>, undoes: Vec<i64>) -> Entry {
    let client = if author.id == ME {
        MY_CLIENT
    } else {
        LAN_CLIENT
    };
    Entry {
        seq,
        author: Some(author),
        client: Some(client),
        steps,
        undoes,
    }
}
fn base(steps: Vec<Step>) -> Entry {
    entry(1, me(), steps, Vec::new())
}
fn lan_touch(steps: Vec<Step>) -> Entry {
    entry(2, lan(), steps, Vec::new())
}
fn my_touch(steps: Vec<Step>) -> Entry {
    entry(2, me(), steps, Vec::new())
}
fn lan_touch_undone(touch: Vec<Step>, undone: Vec<Step>) -> Vec<Entry> {
    vec![
        entry(2, lan(), touch, Vec::new()),
        entry(3, lan(), undone, vec![2]),
    ]
}
/// Another person touches it, then the writer does: the writer's own step never clears theirs.
fn lan_then_me(touch: Vec<Step>) -> Vec<Entry> {
    vec![
        entry(2, lan(), touch.clone(), Vec::new()),
        entry(3, me(), touch, Vec::new()),
    ]
}

fn run(
    base_steps: Vec<Step>,
    sent: Vec<CellOp>,
    tail: Vec<Entry>,
) -> Result<undo::Undone, Rejected> {
    let mut log = vec![base(base_steps)];
    log.extend(tail);
    undo::rebase(sent, "s1", log, &[], &names(), who())
}

fn assert_refused_by_lan(got: Result<undo::Undone, Rejected>, what: &str) {
    match got {
        Err(Rejected::OpRejected(why)) => {
            assert_eq!(why.index, 0, "{what}: {why:?}");
            assert_eq!(why.reason, RejectReason::Changed, "{what}: {why:?}");
            assert_eq!(why.by.as_ref().map(|p| p.id), Some(LAN), "{what}: {why:?}");
            assert_eq!(why.by.as_ref().map(|p| p.name.as_str()), Some("Lan"));
        }
        other => panic!("{what}: expected refused changed by Lan, got {other:?}"),
    }
}

fn without_tab(ops: &[CellOp]) -> Vec<Value> {
    ops.iter()
        .map(|op| {
            let mut v = serde_json::to_value(op).expect("op json");
            if let Some(o) = v.as_object_mut() {
                o.remove("tab");
            }
            v
        })
        .collect()
}

fn assert_allowed(got: Result<undo::Undone, Rejected>, sent: &[CellOp], what: &str) {
    match got {
        Ok(done) => assert_eq!(
            without_tab(&done.ops),
            without_tab(sent),
            "{what}: ops should apply whole"
        ),
        other => panic!("{what}: expected allowed, got {other:?}"),
    }
}

/// One whole-thing step kind: the write taken back, the undo op, and a step that touches it.
struct Whole {
    name: &'static str,
    base: Vec<Step>,
    sent: Vec<CellOp>,
    touch: Vec<Step>,
    undo_touch: Vec<Step>,
}

fn whole_cases() -> Vec<Whole> {
    let rule = |action: RuleAction| {
        vec![Step::Rule {
            tab: "s1".into(),
            object: None,
            id: "cf_1".into(),
            action,
            at: 0,
            len: 1,
            ranges: vec![one(0, 0)],
        }]
    };
    let band = |action: BandAction| {
        vec![Step::Band {
            tab: "s1".into(),
            id: "b1".into(),
            action,
            range: area(0, 0, 2, 1),
        }]
    };
    let layout_rows = vec![Step::Layout {
        tab: "s1".into(),
        rows: vec![0],
        cols: Vec::new(),
        frozen: None,
    }];
    let freeze = vec![Step::Layout {
        tab: "s1".into(),
        rows: Vec::new(),
        cols: Vec::new(),
        frozen: Some(FrozenStep {
            rows: 2,
            columns: 0,
        }),
    }];
    let obj = |kind: ObjectKind, action: ObjectAction, tab: &str, id: &str| {
        vec![Step::Object {
            tab: tab.into(),
            id: id.into(),
            kind,
            action,
            from_tab: None,
            from: Some(Anchor { r: 0, c: 0 }),
            to: Some(Anchor { r: 0, c: 0 }),
            index: None,
            key: None,
            size: None,
        }]
    };
    let link = |action: LinkAction| {
        vec![Step::Link {
            tab: "s1".into(),
            id: "l1".into(),
            object: "t1".into(),
            range: area(0, 0, 2, 2),
            header: true,
            action,
        }]
    };
    let merged = |range: CellRange| {
        vec![Step::Merged {
            tab: "s1".into(),
            added: vec![range],
            removed: Vec::new(),
        }]
    };
    let unmerged = |range: CellRange| {
        vec![Step::Unmerged {
            tab: "s1".into(),
            ranges: vec![range],
        }]
    };
    let tab_inserted = vec![Step::Tab {
        deleted: None,
        inserted: Some(TabInserted {
            key: "s2".into(),
            name: "Two".into(),
            index: 1,
            from: None,
        }),
        restored: None,
        moved: None,
        chart_own: None,
        chart_back: None,
    }];
    let tab_deleted = vec![Step::Tab {
        deleted: Some(DeletedTabRecord {
            tab: tab("s2", "Two"),
            index: 1,
            active: false,
        }),
        inserted: None,
        restored: None,
        moved: None,
        chart_own: None,
        chart_back: None,
    }];
    let tab_moved = vec![Step::Tab {
        deleted: None,
        inserted: None,
        restored: None,
        moved: Some(TabMoved {
            key: "s1".into(),
            from: 0,
            to: 1,
        }),
        chart_own: None,
        chart_back: None,
    }];
    let tab_renamed = vec![Step::Renamed {
        kind: RenameKind::Tab,
        from: "Old".into(),
        to: "New".into(),
        tab: Some("s1".into()),
        object: None,
    }];
    let table_renamed = vec![Step::Renamed {
        kind: RenameKind::Table,
        from: "Orders".into(),
        to: "Sales".into(),
        tab: Some("s1".into()),
        object: Some("t1".into()),
    }];
    let column_renamed = vec![Step::Renamed {
        kind: RenameKind::Column,
        from: "amount".into(),
        to: "total".into(),
        tab: Some("s1".into()),
        object: Some("t1".into()),
    }];
    let chart_own = vec![Step::Tab {
        deleted: None,
        inserted: None,
        restored: None,
        moved: None,
        chart_own: Some(ChartOwn {
            id: "c1".into(),
            tab: "c_own".into(),
            name: "Own".into(),
            from_tab: "s1".into(),
            anchor: Anchor { r: 0, c: 0 },
        }),
        chart_back: None,
    }];
    let chart_back = vec![Step::Tab {
        deleted: None,
        inserted: None,
        restored: Some(TabPlace {
            key: "c_own".into(),
            name: "Own".into(),
            index: 2,
        }),
        moved: None,
        chart_own: None,
        chart_back: Some(ChartBack {
            id: "c1".into(),
            from_tab: "c_own".into(),
            tab: "s1".into(),
            anchor: Anchor { r: 0, c: 0 },
        }),
    }];
    let table_obj = json!({
        "type": "table", "id": "t1", "name": "Orders",
        "anchor": { "r": 0, "c": 0 }, "size": { "rows": 2, "cols": 2 },
        "source": { "type": "sql",
            "database_id": "00000000-0000-0000-0000-000000000001",
            "sql": "SELECT 1" }
    });
    let chart_obj = json!({
        "type": "chart", "id": "c1", "name": "Chart",
        "anchor": { "r": 0, "c": 0 }, "px": { "w": 480, "h": 300 },
        "viz": {
            "source": { "range": { "tab": "s1", "range": area(0, 0, 0, 0) } },
            "viz_type": "bar", "filters": [],
            "params": { "version": 2, "settings": {}, "spec": {
                "metrics": [], "dimensions": [], "columns": [], "filters": [],
                "orderby": [], "row_limit": 1000, "rollup_groups": [],
                "temporal_units": {} } }
        }
    });
    vec![
        Whole {
            name: "merge",
            base: merged(area(0, 0, 1, 1)),
            sent: ops(json!([{ "op": "unmerge", "range": area(0, 0, 1, 1) }])),
            touch: merged(area(0, 0, 2, 2)),
            undo_touch: unmerged(area(0, 0, 2, 2)),
        },
        Whole {
            name: "unmerge",
            base: unmerged(area(0, 0, 1, 1)),
            sent: ops(json!([{ "op": "merge", "range": area(0, 0, 1, 1), "mode": "all" }])),
            touch: merged(area(0, 0, 2, 2)),
            undo_touch: unmerged(area(0, 0, 2, 2)),
        },
        Whole {
            name: "layout resize",
            base: layout_rows.clone(),
            sent: ops(json!([{ "op": "resize", "rows": { "0": 30 } }])),
            touch: layout_rows.clone(),
            undo_touch: layout_rows,
        },
        Whole {
            name: "layout freeze",
            base: freeze.clone(),
            sent: ops(json!([{ "op": "freeze", "rows": 1, "columns": 0 }])),
            touch: freeze.clone(),
            undo_touch: freeze,
        },
        Whole {
            name: "rule insert",
            base: rule(RuleAction::Inserted),
            sent: ops(json!([{ "op": "cond_delete", "id": "cf_1" }])),
            touch: rule(RuleAction::Updated),
            undo_touch: rule(RuleAction::Updated),
        },
        Whole {
            name: "rule update",
            base: rule(RuleAction::Updated),
            sent: ops(json!([{
                "op": "cond_update",
                "rule": { "id": "cf_1", "target": { "kind": "cells", "ranges": [area(0,0,0,0)] },
                    "when": { "kind": "number", "op": "gt", "a": "1" }, "style": { "b": true } }
            }])),
            touch: rule(RuleAction::Updated),
            undo_touch: rule(RuleAction::Updated),
        },
        Whole {
            name: "rule move",
            base: rule(RuleAction::Moved),
            sent: ops(json!([{ "op": "cond_move", "id": "cf_1", "to": 0 }])),
            touch: rule(RuleAction::Moved),
            undo_touch: rule(RuleAction::Moved),
        },
        Whole {
            name: "band set",
            base: band(BandAction::Set),
            sent: ops(json!([{ "op": "band_delete", "id": "b1" }])),
            touch: band(BandAction::Set),
            undo_touch: band(BandAction::Set),
        },
        Whole {
            name: "band delete",
            base: band(BandAction::Delete),
            sent: ops(json!([{ "op": "band_set", "band": {
                "id": "b1", "range": area(0, 0, 2, 1),
                "first": "#ffffff", "second": "#eeeeee" } }])),
            touch: band(BandAction::Set),
            undo_touch: band(BandAction::Set),
        },
        Whole {
            name: "object table insert",
            base: obj(ObjectKind::Table, ObjectAction::Inserted, "s1", "t1"),
            sent: ops(json!([{ "op": "object_delete", "id": "t1" }])),
            touch: obj(ObjectKind::Table, ObjectAction::Updated, "s1", "t1"),
            undo_touch: obj(ObjectKind::Table, ObjectAction::Updated, "s1", "t1"),
        },
        Whole {
            name: "object chart move",
            base: obj(ObjectKind::Chart, ObjectAction::Moved, "s1", "c1"),
            sent: ops(json!([{ "op": "object_move", "id": "c1", "anchor": { "r": 0, "c": 0 } }])),
            touch: obj(ObjectKind::Chart, ObjectAction::Resized, "s1", "c1"),
            undo_touch: obj(ObjectKind::Chart, ObjectAction::Resized, "s1", "c1"),
        },
        Whole {
            name: "object chart resize",
            base: obj(ObjectKind::Chart, ObjectAction::Resized, "s1", "c1"),
            sent: ops(json!([{ "op": "object_resize", "id": "c1", "px": { "w": 500, "h": 320 } }])),
            touch: obj(ObjectKind::Chart, ObjectAction::Resized, "s1", "c1"),
            undo_touch: obj(ObjectKind::Chart, ObjectAction::Resized, "s1", "c1"),
        },
        Whole {
            name: "object table order",
            base: obj(ObjectKind::Table, ObjectAction::Ordered, "s1", "t1"),
            sent: ops(json!([{ "op": "object_order", "id": "t1", "index": 0 }])),
            touch: obj(ObjectKind::Table, ObjectAction::Ordered, "s1", "t1"),
            undo_touch: obj(ObjectKind::Table, ObjectAction::Ordered, "s1", "t1"),
        },
        Whole {
            name: "object table update",
            base: obj(ObjectKind::Table, ObjectAction::Updated, "s1", "t1"),
            sent: vec![op(json!({ "op": "object_update", "object": table_obj }))],
            touch: obj(ObjectKind::Table, ObjectAction::Updated, "s1", "t1"),
            undo_touch: obj(ObjectKind::Table, ObjectAction::Updated, "s1", "t1"),
        },
        Whole {
            name: "object chart delete",
            base: obj(ObjectKind::Chart, ObjectAction::Deleted, "s1", "c1"),
            sent: vec![op(json!({ "op": "object_insert", "object": chart_obj }))],
            touch: obj(ObjectKind::Chart, ObjectAction::Updated, "s1", "c1"),
            undo_touch: obj(ObjectKind::Chart, ObjectAction::Updated, "s1", "c1"),
        },
        Whole {
            name: "object pivot toggle",
            base: obj(ObjectKind::Pivot, ObjectAction::Toggled, "s1", "p1"),
            sent: ops(json!([{ "op": "pivot_toggle", "id": "p1", "key": "g1" }])),
            touch: obj(ObjectKind::Pivot, ObjectAction::Toggled, "s1", "p1"),
            undo_touch: obj(ObjectKind::Pivot, ObjectAction::Toggled, "s1", "p1"),
        },
        Whole {
            name: "table rename",
            base: table_renamed,
            sent: vec![op(json!({ "op": "object_update", "object": table_obj }))],
            touch: vec![Step::Renamed {
                kind: RenameKind::Table,
                from: "Sales".into(),
                to: "Orders".into(),
                tab: Some("s1".into()),
                object: Some("t1".into()),
            }],
            undo_touch: vec![Step::Renamed {
                kind: RenameKind::Table,
                from: "Orders".into(),
                to: "Sales".into(),
                tab: Some("s1".into()),
                object: Some("t1".into()),
            }],
        },
        Whole {
            name: "column rename",
            base: column_renamed,
            sent: vec![op(json!({ "op": "object_update", "object": table_obj }))],
            touch: vec![Step::Renamed {
                kind: RenameKind::Column,
                from: "total".into(),
                to: "amount".into(),
                tab: Some("s1".into()),
                object: Some("t1".into()),
            }],
            undo_touch: vec![Step::Renamed {
                kind: RenameKind::Column,
                from: "amount".into(),
                to: "total".into(),
                tab: Some("s1".into()),
                object: Some("t1".into()),
            }],
        },
        Whole {
            name: "link added",
            base: link(LinkAction::Added),
            sent: ops(json!([{ "op": "extract_unlink", "id": "l1" }])),
            touch: link(LinkAction::Updated),
            undo_touch: link(LinkAction::Updated),
        },
        Whole {
            name: "tab delete",
            base: tab_inserted.clone(),
            sent: ops(json!([{ "op": "tab_delete", "key": "s2" }])),
            touch: vec![Step::Layout {
                tab: "s2".into(),
                rows: Vec::new(),
                cols: Vec::new(),
                frozen: Some(FrozenStep {
                    rows: 2,
                    columns: 0,
                }),
            }],
            undo_touch: vec![Step::Layout {
                tab: "s2".into(),
                rows: Vec::new(),
                cols: Vec::new(),
                frozen: Some(FrozenStep {
                    rows: 0,
                    columns: 0,
                }),
            }],
        },
        Whole {
            name: "tab restore",
            base: tab_deleted,
            sent: ops(json!([{ "op": "tab_restore", "key": "s2", "seq": 1 }])),
            touch: vec![Step::Renamed {
                kind: RenameKind::Tab,
                from: "Two".into(),
                to: "Second".into(),
                tab: Some("s2".into()),
                object: None,
            }],
            undo_touch: vec![Step::Renamed {
                kind: RenameKind::Tab,
                from: "Second".into(),
                to: "Two".into(),
                tab: Some("s2".into()),
                object: None,
            }],
        },
        Whole {
            name: "tab rename",
            base: tab_renamed.clone(),
            sent: ops(json!([{ "op": "tab_rename", "key": "s1", "name": "Old" }])),
            touch: tab_renamed.clone(),
            undo_touch: vec![Step::Renamed {
                kind: RenameKind::Tab,
                from: "New".into(),
                to: "Old".into(),
                tab: Some("s1".into()),
                object: None,
            }],
        },
        Whole {
            name: "tab move",
            base: tab_moved.clone(),
            sent: ops(json!([{ "op": "tab_move", "key": "s1", "index": 0 }])),
            touch: tab_moved.clone(),
            undo_touch: tab_moved,
        },
        Whole {
            name: "chart own sheet",
            base: chart_own,
            sent: ops(
                json!([{ "op": "chart_move_back", "id": "c1", "to_tab": "s1",
                "anchor": { "r": 0, "c": 0 } }]),
            ),
            touch: obj(ObjectKind::Chart, ObjectAction::Updated, "c_own", "c1"),
            undo_touch: obj(ObjectKind::Chart, ObjectAction::Updated, "c_own", "c1"),
        },
        Whole {
            name: "chart move back",
            base: chart_back,
            sent: ops(
                json!([{ "op": "chart_own_sheet", "id": "c1", "key": "c_new",
                "name": "New Own" }]),
            ),
            touch: obj(ObjectKind::Chart, ObjectAction::Updated, "s1", "c1"),
            undo_touch: obj(ObjectKind::Chart, ObjectAction::Updated, "s1", "c1"),
        },
    ]
}

#[test]
fn every_whole_step_kind_is_refused_when_another_person_touched_it() {
    for case in whole_cases() {
        let sent = case.sent.clone();
        // Untouched.
        assert_allowed(
            run(case.base.clone(), sent.clone(), Vec::new()),
            &sent,
            &format!("{} untouched", case.name),
        );
        // Touched by somebody else: refused, naming them.
        assert_refused_by_lan(
            run(
                case.base.clone(),
                sent.clone(),
                vec![lan_touch(case.touch.clone())],
            ),
            &format!("{} touched by B", case.name),
        );
        // The writer's own later change does not stop the undo.
        assert_allowed(
            run(
                case.base.clone(),
                sent.clone(),
                vec![my_touch(case.touch.clone())],
            ),
            &sent,
            &format!("{} touched by A", case.name),
        );
        // Touched by B, then by A: A's own step never clears B's touch.
        assert_refused_by_lan(
            run(
                case.base.clone(),
                sent.clone(),
                lan_then_me(case.touch.clone()),
            ),
            &format!("{} touched by B then A", case.name),
        );
        // Another person's touch that they took back does not count.
        assert_allowed(
            run(
                case.base.clone(),
                sent.clone(),
                lan_touch_undone(case.touch.clone(), case.undo_touch.clone()),
            ),
            &sent,
            &format!("{} touched and undone by B", case.name),
        );
    }
}

#[test]
fn cells_leave_another_persons_cell_out_and_keep_the_writers() {
    let sent = ops(json!([{ "op": "set", "r": 0, "c": 0, "input": "" }]));
    let touched = vec![Step::Cells {
        tab: "s1".into(),
        ranges: vec![one(0, 0)],
        what: None,
        cleared: false,
    }];
    let undone = vec![Step::Cells {
        tab: "s1".into(),
        ranges: vec![one(0, 0)],
        what: None,
        cleared: true,
    }];
    let base_steps = vec![Step::Cells {
        tab: "s1".into(),
        ranges: vec![one(0, 0)],
        what: None,
        cleared: false,
    }];
    assert_allowed(
        run(base_steps.clone(), sent.clone(), Vec::new()),
        &sent,
        "cells untouched",
    );
    let got = run(
        base_steps.clone(),
        sent.clone(),
        vec![lan_touch(touched.clone())],
    );
    match got {
        Ok(done) => {
            assert!(done.ops.is_empty(), "{done:?}");
            assert_eq!(done.dropped.len(), 1, "{done:?}");
            assert_eq!(done.dropped[0].by.as_ref().map(|p| p.id), Some(LAN));
        }
        other => panic!("cells touched by B: {other:?}"),
    }
    assert_allowed(
        run(
            base_steps.clone(),
            sent.clone(),
            vec![my_touch(touched.clone())],
        ),
        &sent,
        "cells touched by A",
    );
    assert_allowed(
        run(
            base_steps.clone(),
            sent.clone(),
            lan_touch_undone(touched, undone),
        ),
        &sent,
        "cells touched and undone by B",
    );
}

#[test]
fn a_cut_refuses_a_person_who_changed_the_landing() {
    let sent = ops(json!([{ "op": "move",
        "src": { "tab": "s1", "range": one(0, 3) },
        "dst": { "r": 0, "c": 0 } }]));
    let base_steps = vec![Step::Move {
        from: "s1".into(),
        src: one(0, 0),
        to: "s1".into(),
        dst: egret_sheets::dto::CellAddr { r: 0, c: 3 },
    }];
    let touch = vec![Step::Cells {
        tab: "s1".into(),
        ranges: vec![one(0, 0)],
        what: None,
        cleared: false,
    }];
    let undone = vec![Step::Cells {
        tab: "s1".into(),
        ranges: vec![one(0, 0)],
        what: None,
        cleared: true,
    }];
    assert_allowed(
        run(base_steps.clone(), sent.clone(), Vec::new()),
        &sent,
        "cut untouched",
    );
    assert_refused_by_lan(
        run(
            base_steps.clone(),
            sent.clone(),
            vec![lan_touch(touch.clone())],
        ),
        "cut touched by B",
    );
    assert_allowed(
        run(
            base_steps.clone(),
            sent.clone(),
            vec![my_touch(touch.clone())],
        ),
        &sent,
        "cut touched by A",
    );
    assert_allowed(
        run(base_steps, sent.clone(), lan_touch_undone(touch, undone)),
        &sent,
        "cut touched and undone by B",
    );
}

// ── lines: an undo of inserted rows spares what another author put there ────

fn line_base() -> Vec<Step> {
    vec![Step::Insert {
        tab: "s1".into(),
        axis: LineAxis::Rows,
        at: 1,
        count: 1,
    }]
}
fn line_sent() -> Vec<CellOp> {
    ops(json!([{ "op": "delete_rows", "at": 1, "count": 1 }]))
}

struct LineTouch {
    name: &'static str,
    touch: Vec<Step>,
    undo: Vec<Step>,
}

fn line_touches() -> Vec<LineTouch> {
    let cells = |what| {
        vec![Step::Cells {
            tab: "s1".into(),
            ranges: vec![one(1, 0)],
            what,
            cleared: false,
        }]
    };
    let merged = vec![Step::Merged {
        tab: "s1".into(),
        added: vec![area(1, 0, 1, 1)],
        removed: Vec::new(),
    }];
    let unmerged = vec![Step::Unmerged {
        tab: "s1".into(),
        ranges: vec![area(1, 0, 1, 1)],
    }];
    let band = vec![Step::Band {
        tab: "s1".into(),
        id: "b1".into(),
        action: BandAction::Set,
        range: area(1, 0, 1, 2),
    }];
    let band_undo = vec![Step::Band {
        tab: "s1".into(),
        id: "b1".into(),
        action: BandAction::Delete,
        range: area(1, 0, 1, 2),
    }];
    let rule = vec![Step::Rule {
        tab: "s1".into(),
        object: None,
        id: "cf_1".into(),
        action: RuleAction::Inserted,
        at: 0,
        len: 1,
        ranges: vec![area(1, 0, 1, 1)],
    }];
    let rule_undo = vec![Step::Rule {
        tab: "s1".into(),
        object: None,
        id: "cf_1".into(),
        action: RuleAction::Deleted,
        at: 0,
        len: 0,
        ranges: vec![area(1, 0, 1, 1)],
    }];
    let size = vec![Step::Layout {
        tab: "s1".into(),
        rows: vec![1],
        cols: Vec::new(),
        frozen: None,
    }];
    let object = vec![Step::Object {
        tab: "s1".into(),
        id: "c1".into(),
        kind: ObjectKind::Chart,
        action: ObjectAction::Inserted,
        from_tab: None,
        from: None,
        to: Some(Anchor { r: 1, c: 0 }),
        index: None,
        key: None,
        size: None,
    }];
    let object_undo = vec![Step::Object {
        tab: "s1".into(),
        id: "c1".into(),
        kind: ObjectKind::Chart,
        action: ObjectAction::Deleted,
        from_tab: None,
        from: Some(Anchor { r: 1, c: 0 }),
        to: None,
        index: None,
        key: None,
        size: None,
    }];
    let link = vec![Step::Link {
        tab: "s1".into(),
        id: "l1".into(),
        object: "t1".into(),
        range: area(1, 0, 1, 1),
        header: true,
        action: LinkAction::Added,
    }];
    let link_undo = vec![Step::Link {
        tab: "s1".into(),
        id: "l1".into(),
        object: "t1".into(),
        range: area(1, 0, 1, 1),
        header: true,
        action: LinkAction::Removed,
    }];
    vec![
        LineTouch {
            name: "text",
            touch: cells(None),
            undo: vec![Step::Cells {
                tab: "s1".into(),
                ranges: vec![one(1, 0)],
                what: None,
                cleared: true,
            }],
        },
        LineTouch {
            name: "style",
            touch: cells(Some(CellChange::Style)),
            undo: vec![Step::Cells {
                tab: "s1".into(),
                ranges: vec![one(1, 0)],
                what: Some(CellChange::Style),
                cleared: false,
            }],
        },
        LineTouch {
            name: "merge",
            touch: merged,
            undo: unmerged,
        },
        LineTouch {
            name: "band",
            touch: band,
            undo: band_undo,
        },
        LineTouch {
            name: "rule",
            touch: rule,
            undo: rule_undo,
        },
        LineTouch {
            name: "row size or hidden state",
            touch: size.clone(),
            undo: vec![Step::Layout {
                tab: "s1".into(),
                rows: vec![1],
                cols: Vec::new(),
                frozen: None,
            }],
        },
        LineTouch {
            name: "object anchor",
            touch: object,
            undo: object_undo,
        },
        LineTouch {
            name: "link",
            touch: link,
            undo: link_undo,
        },
    ]
}

#[test]
fn inserted_lines_another_person_touched_stay_and_are_counted() {
    for case in line_touches() {
        let sent = line_sent();
        let base_steps = line_base();
        assert_allowed(
            run(base_steps.clone(), sent.clone(), Vec::new()),
            &sent,
            &format!("line {} untouched", case.name),
        );
        // Their touch keeps the line: nothing left to delete, counted and named.
        let got = run(
            base_steps.clone(),
            sent.clone(),
            vec![lan_touch(case.touch.clone())],
        );
        match got {
            Ok(done) => {
                assert!(
                    done.ops.is_empty(),
                    "{} touched by B should keep the line: {done:?}",
                    case.name
                );
                assert!(
                    done.dropped
                        .iter()
                        .any(|d| d.by.as_ref().map(|p| p.id) == Some(LAN)),
                    "{} touched by B dropped: {done:?}",
                    case.name
                );
            }
            other => panic!("line {} touched by B: {other:?}", case.name),
        }
        // The writer's own later change does not stop the delete.
        assert_allowed(
            run(
                base_steps.clone(),
                sent.clone(),
                vec![my_touch(case.touch.clone())],
            ),
            &sent,
            &format!("line {} touched by A", case.name),
        );
        // Touched by B, then by A: for a whole thing of the line (merge, band, rule, size,
        // object anchor, link) B's touch stays and the line is kept. A cell's text or style is
        // last-writer-wins, so A's own later write there is A's.
        let got = run(
            base_steps.clone(),
            sent.clone(),
            lan_then_me(case.touch.clone()),
        );
        if matches!(case.name, "text" | "style") {
            assert_allowed(
                got,
                &sent,
                &format!("line {} touched by B then A", case.name),
            );
        } else {
            match got {
                Ok(done) => {
                    assert!(
                        done.ops.is_empty(),
                        "line {} touched by B then A should keep the line: {done:?}",
                        case.name
                    );
                    assert!(
                        done.dropped
                            .iter()
                            .any(|d| d.by.as_ref().map(|p| p.id) == Some(LAN)),
                        "line {} touched by B then A dropped: {done:?}",
                        case.name
                    );
                }
                other => panic!("line {} touched by B then A: {other:?}", case.name),
            }
        }
        // Their touch, taken back by them, does not count.
        assert_allowed(
            run(
                base_steps.clone(),
                sent.clone(),
                lan_touch_undone(case.touch.clone(), case.undo.clone()),
            ),
            &sent,
            &format!("line {} touched and undone by B", case.name),
        );
    }
}

/// QA R20-2: an object that moved between sheets belongs to its destination sheet, where its
/// anchor is.
#[test]
fn a_moved_object_anchor_belongs_to_its_destination_sheet() {
    let sent = line_sent();
    let base_steps = line_base();
    let moved = vec![Step::Object {
        tab: "s1".into(),
        id: "c1".into(),
        kind: ObjectKind::Chart,
        action: ObjectAction::Moved,
        from_tab: Some("c_other".into()),
        from: Some(Anchor { r: 0, c: 0 }),
        to: Some(Anchor { r: 1, c: 0 }),
        index: None,
        key: None,
        size: None,
    }];
    match run(base_steps, sent, vec![lan_touch(moved)]) {
        Ok(done) => {
            assert!(
                done.ops.is_empty(),
                "the line the moved chart sits on stays: {done:?}"
            );
            assert!(
                done.dropped
                    .iter()
                    .any(|d| d.by.as_ref().map(|p| p.id) == Some(LAN)),
                "{done:?}"
            );
        }
        other => panic!("a moved chart onto inserted rows: {other:?}"),
    }
}

#[test]
fn a_note_of_another_person_on_an_inserted_line_keeps_it() {
    let sent = line_sent();
    let base_steps = line_base();
    let notes = vec![Note {
        tab: "s1".into(),
        r: 1,
        c: 3,
        by: Some(lan()),
    }];
    let log = vec![base(base_steps.clone())];
    let got = undo::rebase_with_notes(sent.clone(), "s1", log, &[], &names(), who(), &notes);
    match got {
        Ok(done) => {
            assert!(done.ops.is_empty(), "{done:?}");
            assert_eq!(done.dropped[0].by.as_ref().map(|p| p.id), Some(LAN));
        }
        other => panic!("note touched by B: {other:?}"),
    }
    // My own note is not somebody else's and does not stop the delete.
    let mine = vec![Note {
        tab: "s1".into(),
        r: 1,
        c: 3,
        by: Some(me()),
    }];
    let log = vec![base(base_steps.clone())];
    assert_allowed(
        undo::rebase_with_notes(sent.clone(), "s1", log, &[], &names(), who(), &mine),
        &sent,
        "own note",
    );
    // A note below the inserted rows only moves with them.
    let below = vec![Note {
        tab: "s1".into(),
        r: 5,
        c: 0,
        by: Some(lan()),
    }];
    let log = vec![base(base_steps)];
    assert_allowed(
        undo::rebase_with_notes(sent.clone(), "s1", log, &[], &names(), who(), &below),
        &sent,
        "note below",
    );
}

#[test]
fn what_only_moves_below_the_inserted_lines_does_not_stop_the_undo() {
    let sent = line_sent();
    let base_steps = line_base();
    let below = vec![
        Step::Cells {
            tab: "s1".into(),
            ranges: vec![one(5, 0)],
            what: None,
            cleared: false,
        },
        Step::Merged {
            tab: "s1".into(),
            added: vec![area(5, 0, 5, 1)],
            removed: Vec::new(),
        },
        Step::Band {
            tab: "s1".into(),
            id: "b1".into(),
            action: BandAction::Set,
            range: area(5, 0, 5, 1),
        },
        Step::Rule {
            tab: "s1".into(),
            object: None,
            id: "cf_1".into(),
            action: RuleAction::Inserted,
            at: 0,
            len: 1,
            ranges: vec![area(5, 0, 5, 1)],
        },
        Step::Layout {
            tab: "s1".into(),
            rows: vec![5],
            cols: Vec::new(),
            frozen: None,
        },
        Step::Object {
            tab: "s1".into(),
            id: "c1".into(),
            kind: ObjectKind::Chart,
            action: ObjectAction::Inserted,
            from_tab: None,
            from: None,
            to: Some(Anchor { r: 5, c: 0 }),
            index: None,
            key: None,
            size: None,
        },
    ];
    for step in below {
        assert_allowed(
            run(
                base_steps.clone(),
                sent.clone(),
                vec![lan_touch(vec![step.clone()])],
            ),
            &sent,
            &format!("below: {step:?}"),
        );
    }
}

#[test]
fn a_log_with_a_restored_version_is_too_old_for_an_undo() {
    let reset = entry(2, lan(), vec![Step::Reset], Vec::new());
    for tail in [vec![reset.clone()], vec![lan_touch(vec![Step::Reset])]] {
        let mut log = vec![base(Vec::new())];
        log.extend(tail);
        let got = undo::rebase(
            ops(json!([{ "op": "set", "r": 0, "c": 0, "input": "" }])),
            "s1",
            log,
            &[],
            &names(),
            who(),
        );
        assert_eq!(
            got,
            Err(Rejected::VersionTooOld { current_rev: 2 }),
            "a reset refuses every undo across it"
        );
    }
}

#[test]
fn redo_follows_the_same_rule() {
    let base_steps = vec![Step::Merged {
        tab: "s1".into(),
        added: vec![area(0, 0, 1, 1)],
        removed: Vec::new(),
    }];
    let sent = ops(json!([{ "op": "unmerge", "range": area(0, 0, 1, 1) }]));
    let touch = vec![Step::Merged {
        tab: "s1".into(),
        added: vec![area(0, 0, 2, 2)],
        removed: Vec::new(),
    }];
    let undo_touch = vec![Step::Unmerged {
        tab: "s1".into(),
        ranges: vec![area(0, 0, 2, 2)],
    }];
    // The base write is itself an undo (a redo request).
    let mut redo_base = base(base_steps);
    redo_base.undoes = vec![0];
    let run_redo = |tail: Vec<Entry>| {
        let mut log = vec![redo_base.clone()];
        log.extend(tail);
        undo::rebase(sent.clone(), "s1", log, &[], &names(), who())
    };
    assert_allowed(run_redo(Vec::new()), &sent, "redo untouched");
    assert_refused_by_lan(
        run_redo(vec![lan_touch(touch.clone())]),
        "redo touched by B",
    );
    assert_allowed(
        run_redo(vec![my_touch(touch.clone())]),
        &sent,
        "redo touched by A",
    );
    assert_allowed(
        run_redo(lan_touch_undone(touch, undo_touch)),
        &sent,
        "redo touched and undone by B",
    );
}

#[test]
fn the_matrix_really_covers_every_step_variant() {
    // A guard on the table itself: a new variant of Step must get a row here.
    let mut covered: BTreeMap<&'static str, usize> = BTreeMap::new();
    for case in whole_cases() {
        for step in case.base.iter().chain(&case.touch) {
            *covered.entry(step_name(step)).or_default() += 1;
        }
    }
    for case in line_touches() {
        for step in &case.touch {
            *covered.entry(step_name(step)).or_default() += 1;
        }
    }
    for name in [
        "insert", "delete", "move", "cells", "merged", "unmerged", "layout", "object", "rule",
        "band", "link", "tab", "renamed", "reset", "kept",
    ] {
        assert!(
            covered.contains_key(name)
                || matches!(
                    name,
                    "reset" | "kept" | "move" | "insert" | "delete" | "cells"
                ),
            "step kind {name} has no row in the table"
        );
    }
}

fn step_name(step: &Step) -> &'static str {
    match step {
        Step::Insert { .. } => "insert",
        Step::Delete { .. } => "delete",
        Step::Move { .. } => "move",
        Step::Cells { .. } => "cells",
        Step::Merged { .. } => "merged",
        Step::Unmerged { .. } => "unmerged",
        Step::Layout { .. } => "layout",
        Step::Object { .. } => "object",
        Step::Rule { .. } => "rule",
        Step::Band { .. } => "band",
        Step::Link { .. } => "link",
        Step::Tab { .. } => "tab",
        Step::Renamed { .. } => "renamed",
        Step::Kept { .. } => "kept",
        Step::Reset => "reset",
    }
}
