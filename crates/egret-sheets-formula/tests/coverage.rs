//! Golden coverage (spec S2-14): every published function has at least 8 golden cases on every path
//! the registry gives it. Cases come from cases.tsv, the batch files (g6_*.tsv), tab_cases.tsv and
//! hand.tsv; a case whose `fn` is
//! `INDEX,MATCH` counts for both functions.

mod support;

use egret_sheets_formula::registry::{self, Path, RefusedReason};
use std::collections::BTreeMap;
use support::golden::{self, Paths};

const MIN_CASES: usize = 8;

/// Function/path pairs the registry publishes but no golden can cover yet, with the reason.
/// An entry that reaches MIN_CASES fails the test so it is removed.
const KNOWN_GAPS: &[(&str, Path, &str)] = &[];

fn counts() -> BTreeMap<(String, &'static str), usize> {
    let mut n = BTreeMap::new();
    let mut add = |fns: &[String], p: Paths| {
        for f in fns {
            if p.data {
                *n.entry((f.clone(), "data")).or_insert(0) += 1;
            }
            if p.sheet {
                *n.entry((f.clone(), "sheet")).or_insert(0) += 1;
            }
        }
    };
    for c in golden::all_row_cases()
        .iter()
        .chain(&golden::hand_cases().cases)
    {
        add(&c.fns, c.paths);
    }
    for c in golden::tab_cases().cases {
        add(&c.fns, c.paths);
    }
    n
}

#[test]
fn every_registry_function_has_eight_cases_per_path() {
    let n = counts();
    let mut missing = Vec::new();
    let mut stale = Vec::new();
    for doc in registry::all() {
        for p in doc.paths {
            let have = n
                .get(&(doc.name.to_string(), p.as_str()))
                .copied()
                .unwrap_or(0);
            let gap = KNOWN_GAPS
                .iter()
                .any(|(f, gp, _)| *f == doc.name && gp == p);
            if have < MIN_CASES && !gap {
                missing.push(format!(
                    "{} on {}: {have} of {MIN_CASES}",
                    doc.name,
                    p.as_str()
                ));
            }
            if have >= MIN_CASES && gap {
                stale.push(format!(
                    "{} on {}: has {have}, drop it from KNOWN_GAPS",
                    doc.name,
                    p.as_str()
                ));
            }
        }
    }
    assert!(
        missing.is_empty() && stale.is_empty(),
        "golden coverage:\n{}\n{}",
        missing.join("\n"),
        stale.join("\n")
    );
}

#[test]
fn goldens_only_name_registry_functions_and_paths() {
    for ((f, p), _) in counts() {
        // A function refused as Differs after its rows were written keeps them: they hold the cases
        // that refused it, and the IronCalc check still runs them (G6 QA round: PRICE, YIELD, COUP*).
        if registry::refused_reason(&f) == Some(RefusedReason::Differs) {
            continue;
        }
        let doc =
            registry::lookup(&f).unwrap_or_else(|| panic!("golden fn {f} is not in the registry"));
        assert!(
            doc.paths.iter().any(|rp| rp.as_str() == p),
            "golden has {f} on {p}, but the registry does not publish it there"
        );
    }
    for (f, p, why) in KNOWN_GAPS {
        assert!(
            registry::lookup(f).is_some() && !why.is_empty(),
            "KNOWN_GAPS {f} {p:?}"
        );
    }
}

#[test]
fn every_registry_function_has_a_blank_and_an_error_case() {
    // A blank input (an empty base cell or a blank-row fixture) and an error input (`/0`) or result per function.
    let row = golden::all_row_cases();
    let tab = golden::tab_cases().cases;
    let mut missing = Vec::new();
    for doc in registry::all() {
        let name = doc.name.to_string();
        let rows: Vec<_> = row.iter().filter(|c| c.fns.contains(&name)).collect();
        let tabs: Vec<_> = tab.iter().filter(|c| c.fns.contains(&name)).collect();
        let blank = rows.iter().any(|c| {
            golden::BASE_COLUMNS.iter().any(|(col, _)| {
                c.formula.contains(&format!("[@{col}]")) && !c.inputs.contains_key(*col)
            })
        }) || tabs.iter().any(|c| {
            c.tables["base"]["rows"].as_array().is_some_and(|r| {
                r.iter()
                    .any(|r| r.as_array().is_some_and(|r| r.iter().any(|v| v.is_null())))
            })
        });
        let error = rows
            .iter()
            .any(|c| c.formula.contains("/0") || matches!(c.expected, golden::Cell::Err { .. }))
            || tabs.iter().any(|c| {
                c.expected
                    .iter()
                    .any(|e| matches!(e, golden::Cell::Err { .. }))
            });
        if !blank {
            missing.push(format!("{name}: no case with a blank input"));
        }
        if !error {
            missing.push(format!("{name}: no case with an error"));
        }
    }
    assert!(missing.is_empty(), "{}", missing.join("\n"));
}
