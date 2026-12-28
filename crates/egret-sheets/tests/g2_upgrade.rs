//! G2 T3 — deterministic upgrade of schema-1 documents (plan 2026-12-24-r5-sheets-g2-doc-v3-plan.md T3).
//! Pure: no database.

use egret_sheets::doc;
use egret_sheets::{SheetObject, TabKind, WorkbookDoc};
use serde_json::{json, Value};

fn load(name: &str) -> Value {
    let p = format!("{}/tests/fixtures/g2/{name}", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_str(&std::fs::read_to_string(p).expect("fixture")).expect("json")
}

fn up(v: Value) -> WorkbookDoc {
    doc::upgrade(doc::parse(v).expect("a valid schema-1 document"))
}

fn data(key: &str, name: &str) -> Value {
    json!({ "key": key, "name": name, "kind": "data",
            "source": { "type": "sql", "database_id": "00000000-0000-0000-0000-000000000001", "sql": "SELECT 1" },
            "columns": [{ "id": "a", "width": 100 }] })
}

fn doc1(tabs: Vec<Value>) -> Value {
    json!({ "schema": 1, "active_tab": tabs[0]["key"], "tabs": tabs })
}

#[test]
fn all_four_kinds_upgrade_to_the_expected_document() {
    let out = up(load("upgrade_all_kinds.in.json"));
    let want: Value = load("upgrade_all_kinds.out.json");
    assert_eq!(serde_json::to_value(&out).unwrap(), want);
}

#[test]
fn the_upgrade_is_idempotent_and_byte_identical_between_runs() {
    let a = up(load("upgrade_all_kinds.in.json"));
    let b = up(load("upgrade_all_kinds.in.json"));
    assert_eq!(
        serde_json::to_string(&a).unwrap(),
        serde_json::to_string(&b).unwrap()
    );
    assert_eq!(doc::upgrade(a.clone()), a);
}

#[test]
fn the_upgraded_document_is_valid_schema_2() {
    let out = up(load("upgrade_all_kinds.in.json"));
    assert_eq!(out.schema, 2);
    doc::validate(&out).expect("valid");
    assert!(out.tabs.iter().all(|t| t.kind == TabKind::Sheet));
    // And it survives a JSON round trip through the strict parser.
    doc::parse(serde_json::to_value(&out).unwrap()).expect("reparses");
}

#[test]
fn host_keys_skip_keys_already_in_use() {
    let out = up(doc1(vec![
        json!({ "key": "s1", "name": "A", "kind": "sheet" }),
        json!({ "key": "s2", "name": "B", "kind": "sheet" }),
        data("t1", "Orders"),
    ]));
    let keys: Vec<&str> = out.tabs.iter().map(|t| t.key.as_str()).collect();
    assert_eq!(keys, ["s1", "s2", "s3"]);
    assert_eq!(out.tabs[2].objects[0].id(), "t1");
}

#[test]
fn two_data_tabs_named_alike_get_unique_names() {
    let out = up(doc1(vec![data("t1", "Orders"), data("t2", "Orders")]));
    let names: Vec<&str> = out.tabs.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, ["Orders", "Orders (2)"]);
    let objs: Vec<&str> = out.tabs.iter().map(|t| t.objects[0].name()).collect();
    assert_eq!(objs, ["Orders", "Orders (2)"]);
    doc::validate(&out).expect("valid");
}

#[test]
fn a_sanitised_name_that_meets_a_sheet_tab_is_renamed() {
    let out = up(doc1(vec![
        data("t1", "A/B"),
        json!({ "key": "s1", "name": "a_b", "kind": "sheet" }),
    ]));
    assert_eq!(out.tabs[0].name, "A_B (2)");
    assert_eq!(out.tabs[1].name, "a_b");
    doc::validate(&out).expect("valid");
}

#[test]
fn a_pivot_named_with_forbidden_characters_is_sanitised() {
    let out = up(load("upgrade_all_kinds.in.json"));
    let pivot_host = out
        .tabs
        .iter()
        .find(|t| t.objects.iter().any(|o| o.id() == "t2"))
        .unwrap();
    assert_eq!(pivot_host.name, "Q1_Q2");
}

#[test]
fn a_long_name_is_cut_to_the_limit_and_stays_valid() {
    let long = "x".repeat(60);
    let out = up(doc1(vec![data("t1", &long), data("t2", &long)]));
    doc::validate(&out).expect("valid");
    assert!(out.tabs.iter().all(|t| t.name.chars().count() <= 31));
    assert_ne!(out.tabs[0].name, out.tabs[1].name);
}

#[test]
fn a_pivot_over_a_data_tab_still_resolves_by_the_same_id() {
    let out = up(load("upgrade_all_kinds.in.json"));
    let viz = out
        .tabs
        .iter()
        .flat_map(|t| &t.objects)
        .find_map(|o| match o {
            SheetObject::Pivot { id, viz, .. } if id == "t2" => Some(viz),
            _ => None,
        })
        .expect("pivot");
    assert_eq!(
        serde_json::to_value(&viz.source).unwrap(),
        json!({ "tab": "t1" })
    );
    assert!(out
        .tabs
        .iter()
        .flat_map(|t| &t.objects)
        .any(|o| o.id() == "t1"));
}

#[test]
fn the_active_tab_follows_a_migrated_tab_to_its_host() {
    let out = up(load("upgrade_all_kinds.in.json"));
    let host = out
        .tabs
        .iter()
        .find(|t| t.key == out.active_tab)
        .expect("active exists");
    assert!(host.objects.iter().any(|o| o.id() == "t2"));
}

#[test]
fn sheet_tabs_are_unchanged_and_keep_their_position() {
    let out = up(load("upgrade_all_kinds.in.json"));
    assert_eq!(out.tabs[0].key, "s1");
    assert_eq!(out.tabs[0].content.as_deref(), Some("sha256:aa"));
    assert!(out.tabs[0].objects.is_empty());
    assert_eq!(out.tabs.len(), 4);
}

#[test]
fn a_chart_is_anchored_at_b2_not_a1() {
    let out = up(load("upgrade_all_kinds.in.json"));
    let chart = out
        .tabs
        .iter()
        .flat_map(|t| &t.objects)
        .find(|o| o.id() == "t3")
        .unwrap();
    match chart {
        SheetObject::Chart { anchor, px, .. } => {
            assert_eq!((anchor.r, anchor.c), (1, 1));
            assert_eq!((px.w, px.h), (640, 360));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_table_fills_its_sheet_and_counts_only_visible_columns() {
    let out = up(load("upgrade_all_kinds.in.json"));
    match out
        .tabs
        .iter()
        .flat_map(|t| &t.objects)
        .find(|o| o.id() == "t1")
        .unwrap()
    {
        SheetObject::Table {
            fill_sheet,
            size,
            anchor,
            ..
        } => {
            assert!(*fill_sheet);
            assert_eq!((size.rows, size.cols), (15, 2));
            assert_eq!((anchor.r, anchor.c), (0, 0));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_document_without_data_tabs_is_only_bumped_to_schema_2() {
    let out = up(doc1(vec![
        json!({ "key": "s1", "name": "A", "kind": "sheet" }),
    ]));
    assert_eq!(out.schema, 2);
    assert_eq!(out.tabs.len(), 1);
    assert!(out.tabs[0].objects.is_empty());
}

/// A workbook at every limit of schema 1 (20 tabs, one document of 1 MiB) is still one that can
/// be saved after the upgrade: the sheets and objects around its tabs do not count against it.
#[test]
fn a_document_at_the_schema_1_limits_is_valid_after_the_upgrade() {
    let tabs: Vec<Value> = (0..doc::MAX_TABS)
        .map(|i| {
            let mut t = data(&format!("t{i}"), &"\u{1EC7}".repeat(31));
            t["columns"] = (0..doc::MAX_COLUMNS_PER_TAB)
                .map(|c| json!({ "id": format!("c{c}"), "width": 100 }))
                .collect();
            t
        })
        .collect();
    let mut v = doc1(tabs);
    // Filled up to the last byte through the query of the first tab.
    let len = |v: &Value| {
        let d: WorkbookDoc = serde_json::from_value(v.clone()).unwrap();
        serde_json::to_vec(&d).unwrap().len()
    };
    let room = doc::MAX_DOC_BYTES - len(&v);
    v["tabs"][0]["source"]["sql"] = json!(format!("SELECT 1{}", " ".repeat(room)));
    assert_eq!(len(&v), doc::MAX_DOC_BYTES);
    let out = up(v);
    doc::validate(&out).expect("a workbook that could be saved before can be saved now");
}
