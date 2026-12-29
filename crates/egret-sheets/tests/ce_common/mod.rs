//! Co-editing T6: shared random generator for the fuzz. Reaches every `CellOp` tag.

use egret_sheets::dto::*;
use serde_json::{json, Value};

pub struct Rng(pub u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }

    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    pub fn below(&mut self, n: u64) -> u32 {
        (self.next() % n) as u32
    }

    pub fn range(&mut self, lo: u32, hi: u32) -> u32 {
        if hi <= lo {
            return lo;
        }
        lo + self.below(u64::from(hi - lo + 1))
    }

    pub fn chance(&mut self, n: u32) -> bool {
        self.below(u64::from(n.max(1))) == 0
    }
}

fn op(v: Value) -> CellOp {
    serde_json::from_value(v).expect("the generator builds a valid op")
}

pub fn rng(r0: u32, c0: u32, r1: u32, c1: u32) -> CellRange {
    CellRange { r0, c0, r1, c1 }
}

fn addr(r: u32, c: u32) -> Value {
    json!({ "r": r, "c": c })
}

fn tab(g: &mut Rng) -> &'static str {
    if g.chance(4) {
        "s2"
    } else {
        "s1"
    }
}

fn value(g: &mut Rng) -> String {
    match g.below(6) {
        0 => "x".into(),
        1 => "y".into(),
        2 => "1".into(),
        3 => "2".into(),
        _ => "z".into(),
    }
}

fn table_json(id: &str, r: u32, c: u32) -> Value {
    json!({ "type": "table", "id": id, "name": format!("Table {id}"), "anchor": { "r": r, "c": c },
            "size": { "rows": 2, "cols": 2 },
            "source": { "type": "sql",
                "database_id": "00000000-0000-0000-0000-000000000001",
                "sql": "SELECT 1" } })
}

fn rule_json(id: &str, range: CellRange) -> Value {
    json!({ "id": id, "target": { "kind": "cells", "ranges": [range] },
            "when": { "kind": "number", "op": "gt", "a": "5" },
            "style": { "fill": "#ff0000" } })
}

fn band_json(id: &str, range: CellRange) -> Value {
    json!({ "id": id, "range": range, "first": "#ffffff", "second": "#eeeeee" })
}

/// One valid op of `tag`, on small coordinates inside a 6×4 sheet.
pub fn gen_tag_op(g: &mut Rng, tag: &str) -> CellOp {
    let rows = 6;
    let cols = 4;
    let r0 = g.range(0, rows - 1);
    let c0 = g.range(0, cols - 1);
    let r1 = g.range(r0, rows - 1);
    let c1 = g.range(c0, cols - 1);
    let range = rng(r0, c0, r1, c1);
    let two = {
        let rr = g.range(0, rows - 2);
        let cc = g.range(0, cols - 2);
        rng(rr, cc, rr + 1, cc + 1)
    };
    let t = tab(g);
    let oid = ["t1", "t2"][g.below(2) as usize];
    let cf = ["cf_1", "cf_2"][g.below(2) as usize];
    let band_id = ["b1", "b2"][g.below(2) as usize];
    let sheet_key = ["s3", "s4", "s5"][g.below(3) as usize];
    let sheet_name = match sheet_key {
        "s3" => "Three",
        "s4" => "Four",
        _ => "Five",
    };
    match tag {
        "set" => op(json!({ "op": tag, "tab": t, "r": r0, "c": c0, "input": value(g) })),
        "set_range" => op(json!({ "op": tag, "tab": t, "r": r0, "c": c0,
            "inputs": [[value(g), value(g)], [value(g)]] })),
        "set_all" => op(json!({ "op": tag, "tab": t, "range": range, "input": value(g) })),
        "copy" => {
            let mode = ["all", "formulas", "formats", "values"][g.below(4) as usize];
            op(json!({ "op": tag, "tab": t,
                "src": { "tab": t, "range": range }, "dst": range, "mode": mode }))
        }
        "move" => op(json!({ "op": tag, "tab": t,
            "src": { "tab": t, "range": rng(r0, c0, r0.min(rows - 1), c0) },
            "dst": addr(g.below(rows as u64), g.below(cols as u64)) })),
        "fill" => {
            let rr = g.range(0, rows - 2);
            let cc = g.range(0, cols - 1);
            op(json!({ "op": tag, "tab": t, "src": rng(rr, cc, rr, cc),
                "dst": rng(rr, cc, rr + 1, cc), "series": false }))
        }
        "clear" => {
            let what = ["contents", "formats", "all"][g.below(3) as usize];
            op(json!({ "op": tag, "tab": t, "range": range, "what": what }))
        }
        "format" => op(json!({ "op": tag, "tab": t, "range": range,
            "style": { "b": g.chance(2) } })),
        "insert_rows" => op(
            json!({ "op": tag, "tab": t, "at": g.below(rows as u64 + 1), "count": 1 + g.below(2) }),
        ),
        "delete_rows" => {
            op(json!({ "op": tag, "tab": t, "at": g.below(rows as u64), "count": 1 + g.below(2) }))
        }
        "insert_cols" => op(
            json!({ "op": tag, "tab": t, "at": g.below(cols as u64 + 1), "count": 1 + g.below(2) }),
        ),
        "delete_cols" => {
            op(json!({ "op": tag, "tab": t, "at": g.below(cols as u64), "count": 1 + g.below(2) }))
        }
        "resize" => op(json!({ "op": tag, "tab": t,
            "rows": { r0.to_string(): 20 + g.below(40) },
            "cols": { c0.to_string(): 60 + g.below(80) } })),
        "freeze" => op(
            json!({ "op": tag, "tab": t, "rows": g.below(rows as u64), "columns": g.below(cols as u64) }),
        ),
        "borders" => op(
            json!({ "op": tag, "tab": t, "range": range, "preset": "all",
            "side": { "style": "thin", "color": "#000000" } }),
        ),
        "merge" => op(json!({ "op": tag, "tab": t, "range": two, "mode": "all" })),
        "unmerge" => op(json!({ "op": tag, "tab": t, "range": range })),
        "object_insert" => op(json!({ "op": tag, "tab": t,
            "object": table_json(oid, 6, c0) })),
        "object_move" => op(json!({ "op": tag, "tab": t, "id": "t1", "anchor": addr(6, 0) })),
        "object_order" => op(json!({ "op": tag, "tab": t, "id": "t1", "index": g.below(3) })),
        "object_resize" => op(json!({ "op": tag, "tab": t, "id": "t1",
            "size": { "rows": 1 + g.below(4), "cols": 1 + g.below(4) } })),
        "object_update" => op(json!({ "op": tag, "tab": t,
            "object": table_json("t1", 10, 0) })),
        "object_delete" => op(json!({ "op": tag, "tab": t, "id": "t1" })),
        "comment_attach" => op(json!({ "op": tag, "tab": t,
            "items": [{ "thread": "00000000-0000-0000-0000-000000000001",
                        "r": r0, "c": c0 }] })),
        "pivot_toggle" => op(json!({ "op": tag, "tab": t, "id": "p1",
            "key": "0123456789abcdef" })),
        "extract" => op(json!({ "op": tag, "object": "t1", "source_session": null,
            "review": "r", "at": addr(r0, c0), "header": false, "link": false,
            "skip_columns": [], "accept_unknown": [] })),
        "extract_update" => op(json!({ "op": tag, "id": "x1", "source_session": null,
            "review": "r", "skip_columns": [], "accept_unknown": [] })),
        "extract_unlink" => op(json!({ "op": tag, "tab": t, "id": "x1" })),
        "extract_relink" => {
            let range = rng(8, 2, 8, 2);
            let cells = egret_sheets::extract::links::cells_hash(
                &egret_sheets::sheet::content::Grid::default(),
                &range,
            );
            CellOp::ExtractRelink {
                tab: Some(t.to_string()),
                seal: "seal".into(),
                step: Some(Box::new(Relink {
                    link: ExtractLink {
                        id: "x1".into(),
                        object: "t1".into(),
                        range,
                        header: false,
                        columns: vec!["a".into()],
                        at: chrono::DateTime::<chrono::Utc>::from_timestamp(0, 0).expect("epoch"),
                    },
                    cells,
                })),
            }
        }
        "explode" => op(json!({ "op": tag, "object": "t1", "source_session": null,
            "review": "r", "header": false, "skip_columns": [], "accept_unknown": [] })),
        "cond_insert" => op(json!({ "op": tag, "tab": t,
            "rule": rule_json(cf, range), "at": 0 })),
        "cond_update" => op(json!({ "op": tag, "tab": t,
            "rule": rule_json(cf, range) })),
        "cond_delete" => op(json!({ "op": tag, "tab": t, "id": cf })),
        "cond_move" => op(json!({ "op": tag, "tab": t, "id": cf, "to": 0 })),
        "band_set" => op(json!({ "op": tag, "tab": t,
            "band": band_json(band_id, range) })),
        "band_delete" => op(json!({ "op": tag, "tab": t, "id": band_id })),
        "tab_insert" => op(json!({ "op": tag, "key": sheet_key, "name": sheet_name,
            "index": g.below(3) })),
        "tab_duplicate" => op(json!({ "op": tag, "from": "s2", "key": sheet_key,
            "name": sheet_name, "ids": {} })),
        "tab_rename" => op(json!({ "op": tag, "key": "s1", "name": "Renamed" })),
        "tab_move" => op(json!({ "op": tag, "key": "s1", "index": g.below(2) })),
        "tab_delete" => op(json!({ "op": tag, "key": "s2" })),
        "tab_restore" => op(json!({ "op": tag, "key": sheet_key, "seq": 1 })),
        "chart_own_sheet" => op(json!({ "op": tag, "id": "c1", "key": sheet_key,
            "name": "Chart 1" })),
        "chart_move_back" => op(json!({ "op": tag, "id": "c2", "to_tab": "s1",
            "anchor": addr(0, 0) })),
        other => panic!("no generator for tag {other}"),
    }
}

/// One random op of any tag.
pub fn random_op(g: &mut Rng) -> CellOp {
    let tags = CELL_OP_TAGS;
    let tag = tags[g.below(tags.len() as u64) as usize];
    gen_tag_op(g, tag)
}
