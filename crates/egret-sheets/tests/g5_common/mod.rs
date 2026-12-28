//! Two sheets, their grids and objects in memory, for the pure tests of G5 (plan
//! 2026-12-25-r5-sheets-g5-floating-charts-plan.md).
#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};

use egret_sheets::sheet::content::{Grid, MAX_ROWS};
use egret_sheets::sheet::ops::{apply_in, Applied, Env, ObjectMap, OpFailure};
use egret_sheets::sheet::pivot_ops::Pivots;
use egret_sheets::CellOp;
use serde_json::{json, Value};

pub fn viz() -> Value {
    json!({ "source": { "range": { "tab": "s1", "headers": true,
                                   "range": { "r0": 0, "c0": 0, "r1": 2, "c1": 1 } } },
            "viz_type": "bar", "filters": [],
            "params": { "version": 2, "settings": {}, "spec": {
                "metrics": [], "dimensions": [], "columns": [], "filters": [], "orderby": [],
                "row_limit": 1000, "rollup_groups": [], "temporal_units": {} } } })
}

pub fn chart_at(id: &str, (r, c): (u32, u32), (w, h): (u32, u32)) -> Value {
    json!({ "type": "chart", "id": id, "name": format!("Chart {id}"),
            "anchor": { "r": r, "c": c }, "px": { "w": w, "h": h }, "viz": viz() })
}

pub fn chart(id: &str) -> Value {
    chart_at(id, (1, 1), (480, 300))
}

/// `chart` on a sheet of its own, with the way home.
pub fn own(id: &str) -> Value {
    let mut c = chart(id);
    c["fill_sheet"] = json!(true);
    c["home"] = json!({ "tab": "s1", "anchor": { "r": 1, "c": 1 } });
    c
}

pub fn table_at(id: &str, (r, c): (u32, u32), (rows, cols): (u32, u32)) -> Value {
    json!({ "type": "table", "id": id, "name": format!("Table {id}"), "anchor": { "r": r, "c": c },
            "size": { "rows": rows, "cols": cols },
            "source": { "type": "sql", "database_id": "00000000-0000-0000-0000-000000000001",
                        "sql": "SELECT 1" } })
}

/// The sheets `s1` and `s2`.
#[derive(Clone)]
pub struct World {
    pub g1: Grid,
    pub g2: Grid,
    pub objects: ObjectMap,
    pub max_rows: u32,
}

impl World {
    pub fn with(s1: &[Value], s2: &[Value]) -> Self {
        let list = |l: &[Value]| {
            l.iter()
                .map(|o| serde_json::from_value(o.clone()).expect("object"))
                .collect()
        };
        Self {
            g1: Grid::default(),
            g2: Grid::default(),
            objects: [("s1".into(), list(s1)), ("s2".into(), list(s2))].into(),
            max_rows: MAX_ROWS,
        }
    }

    pub fn apply(&mut self, ops: &[CellOp], pivots: &Pivots) -> Result<Applied, OpFailure> {
        let data = BTreeSet::new();
        let names: BTreeMap<String, String> = [
            ("s1".into(), "Sheet 1".into()),
            ("s2".into(), "Sheet 2".into()),
        ]
        .into();
        let (values, footprints) = (BTreeMap::new(), BTreeMap::new());
        let env = Env {
            data_tabs: &data,
            names: &names,
            values: &values,
            max_rows: self.max_rows,
            footprints: &footprints,
            pivots,
        };
        let mut grids: BTreeMap<String, &mut Grid> = BTreeMap::new();
        grids.insert("s1".into(), &mut self.g1);
        grids.insert("s2".into(), &mut self.g2);
        apply_in(&mut grids, &env, "s1", ops, &mut self.objects)
    }

    pub fn try_run(&mut self, ops: Value) -> Result<Applied, OpFailure> {
        let ops: Vec<CellOp> = serde_json::from_value(ops).expect("ops");
        self.apply(&ops, Pivots::none())
    }

    #[track_caller]
    pub fn run(&mut self, ops: Value) -> Applied {
        self.try_run(ops).expect("the ops apply")
    }

    /// Everything the ops can change, to compare.
    pub fn state(&self) -> (Value, Grid, Grid) {
        let objects = serde_json::to_value(&self.objects).unwrap();
        (objects, self.g1.clone(), self.g2.clone())
    }

    /// Runs `ops`, undoes them, does them again and undoes them again: each time everything is
    /// exactly as it was. Leaves the world as after `ops` and returns what they did.
    #[track_caller]
    pub fn there_and_back(&mut self, ops: Value, pivots: &Pivots) -> Applied {
        let ops: Vec<CellOp> = serde_json::from_value(ops).expect("ops");
        let before = self.state();
        let done = self.apply(&ops, pivots).expect("the ops apply");
        let after = self.state();
        let mut inverse = done.inverse.clone();
        for step in ["undo", "redo", "second undo", "second redo"] {
            inverse = self.apply(&inverse, pivots).expect(step).inverse;
            let want = if step.ends_with("undo") {
                &before
            } else {
                &after
            };
            assert_eq!(&self.state(), want, "{step}");
        }
        done
    }

    pub fn ids(&self, tab: &str) -> Vec<&str> {
        self.objects[tab].iter().map(|o| o.id()).collect()
    }

    pub fn object(&self, id: &str) -> Value {
        let found = self.objects.values().flatten().find(|o| o.id() == id);
        serde_json::to_value(found.expect("the object")).unwrap()
    }
}
