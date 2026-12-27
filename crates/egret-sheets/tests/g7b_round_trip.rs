//! G7b B8: a sheet that goes to XLSX and back is the same sheet, also when LibreOffice saved it in
//! between. Whatever differs and is not in the plan's table "XLSX: what is kept" is a bug.
//! Hostile files over HTTP are in `g7b_import_formats.rs`.

mod xlsx_common;

use egret_sheets::import::{
    convert_with_formats, detect, read_xlsx_with_formats, ImportCommit, ImportCommitColumn, Limits,
};
use egret_sheets::sheet::content::{Grid, StoredFrozen, StyleAttrs};
use egret_sheets::{Banding, CellRange, CondRule, CondWhen};
use serde_json::json;
use xlsx_common::*;

fn fixture(name: &str) -> Vec<u8> {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn band(id: &str, range: CellRange, header: Option<&str>) -> Banding {
    let v = json!({ "id": id, "range": range, "header": header, "first": "#f0f9ff",
                    "second": "#e0f2fe" });
    serde_json::from_value(v).unwrap()
}

/// What a file says of alternating colours: the fill of every cell without its own.
fn as_fills(g: &Grid) -> Grid {
    let mut out = g.clone();
    for b in std::mem::take(&mut out.banding) {
        for r in b.range.r0..=b.range.r1 {
            let n = r - b.range.r0;
            let fill = match &b.header {
                Some(h) if n == 0 => h,
                Some(_) => [&b.second, &b.first][n as usize % 2],
                None => [&b.first, &b.second][n as usize % 2],
            };
            for c in b.range.c0..=b.range.c1 {
                let style = &mut out.cells.entry((r, c)).or_default().style;
                style.fill.get_or_insert_with(|| fill.clone());
            }
        }
    }
    out
}

/// The report of B7 with rules of every kind and alternating colours.
fn report() -> Grid {
    let mut g = everything();
    let end = g.cells.keys().map(|k| k.0).max().unwrap() + 1;
    for r in end..end + 8 {
        put(&mut g, r, 0, &format!("'row {r}"), StyleAttrs::default());
        put(&mut g, r, 1, &(r * 3).to_string(), StyleAttrs::default());
    }
    let on = [area(end, 1, end + 7, 1), area(0, 5, 3, 6)];
    let mut rules = every_kind(&on);
    rules.iter_mut().step_by(4).for_each(|r| r.stop = true);
    g.cond_formats = rules;
    g.banding = vec![
        band("a", area(end, 0, end + 7, 1), Some("#0369a1")),
        band("b", area(1, 0, 2, 3), None),
    ];
    g
}

#[test]
fn egret_to_xlsx_to_egret() {
    let g = report();
    let (bytes, w) = write(&styled(&g, None, 1_000_000));
    assert!(w.warnings.is_empty(), "{:?}", w.warnings);
    assert_same(&import(&bytes, Some(false)), &as_fills(&g), "the report");
    // What came back goes out as the same file.
    let back = import(&bytes, Some(false));
    let again = export(&back);
    for name in ["xl/worksheets/sheet1.xml", "xl/styles.xml"] {
        assert_eq!(part(&again, name), part(&bytes, name), "{name}");
    }
}

fn assert_same(got: &Grid, want: &Grid, what: &str) {
    let want = plain_spelling(want);
    for k in want.cells.keys().chain(got.cells.keys()) {
        assert_eq!(got.cells.get(k), want.cells.get(k), "{what}: cell {k:?}");
    }
    assert_eq!(got.merges, want.merges, "{what}");
    assert_eq!(got.col_widths, want.col_widths, "{what}");
    assert_eq!(got.row_heights, want.row_heights, "{what}");
    assert_eq!(got.frozen, want.frozen, "{what}");
    assert_eq!(rules_of(got), rules_of(&want), "{what}");
    assert!(got.banding.is_empty(), "{what}");
}

#[test]
fn two_hundred_random_sheets_come_back_equal() {
    for seed in 0..200 {
        let mut g = random_sheet(seed);
        let r = &mut Rng(seed + 1_000);
        let (rows, cols) = *g.cells.keys().next_back().unwrap();
        if r.one_in(2) {
            let (r0, c0) = (r.below(rows), r.below(cols + 1));
            let on = area(r0, c0, r0 + r.below(rows - r0), c0 + r.below(cols + 1 - c0));
            let header = r.one_in(2).then_some("#0369a1");
            g.banding = vec![band("b", on, header)];
        }
        let bytes = export(&g);
        for header in [Some(false), None] {
            assert_same(
                &import(&bytes, header),
                &as_fills(&g),
                &format!("seed {seed}"),
            );
        }
    }
}

// ── LibreOffice in between ──────────────────────────────────────────────────

/// A sheet LibreOffice can hold without a change: its own defaults written out, one rule per
/// kind it has.
fn plain_report() -> Grid {
    let mut g = Grid::default();
    let bold = StyleAttrs {
        b: true,
        fill: Some("#fde68a".into()),
        size: Some(14),
        font: Some("Arial".into()),
        ..StyleAttrs::default()
    };
    put(&mut g, 0, 0, "Doanh thu", bold.clone());
    put(&mut g, 0, 1, "", bold);
    g.merges.push(area(0, 0, 0, 1));
    for r in 1..10 {
        put(&mut g, r, 0, &format!("vùng {r}"), StyleAttrs::default());
        let mut s = StyleAttrs {
            num_fmt: Some("#,##0.00".into()),
            ..StyleAttrs::default()
        };
        if r == 9 {
            s.borders.top = side(egret_sheets::BorderStyle::Double, "#112233");
        }
        put(&mut g, r, 1, &(f64::from(r) * 1250.5).to_string(), s);
    }
    g.frozen = StoredFrozen {
        rows: 1,
        columns: 1,
    };
    let (names, amounts) = ([area(1, 0, 9, 0)], [area(1, 1, 9, 1)]);
    let point = |kind: &str, color: &str| json!({ "kind": kind, "color": color });
    let mut mid = point("percentile", "#ffeb84");
    mid["value"] = json!("50");
    g.cond_formats = vec![
        rule("a", &amounts, number("gt", "5000", None)),
        rule("b", &amounts, number("between", "1000", Some("3000"))),
        rule("c", &names, text("contains", "vùng 3")),
        rule("d", &names, text("starts_with", "x")),
        rule("e", &amounts, formula("=$B2>AVERAGE($B$2:$B$10)")),
        rule(
            "f",
            &amounts,
            json!({ "kind": "scale", "min": point("min", "#f8696b"),
                                     "mid": mid, "max": point("max", "#63be7b") }),
        ),
        rule("g", &names, json!({ "kind": "not_empty" })),
    ];
    g
}

/// What must survive: values, bold, fill, number format, merges, panes and rules with their order.
fn assert_survived(got: &Grid, want: &Grid) {
    let seen = |g: &Grid| -> Vec<_> {
        g.cells
            .iter()
            .filter(|(_, c)| !c.input.is_empty() || c.style.fill.is_some())
            .map(|(k, c)| {
                let s = &c.style;
                let input = c.input.trim_start_matches('\'').to_string();
                (*k, input, s.b, s.fill.clone(), s.num_fmt.clone())
            })
            .collect()
    };
    assert_eq!(seen(got), seen(want));
    assert_eq!(got.merges, want.merges);
    assert_eq!(got.frozen, want.frozen);
    let double = |g: &Grid| g.cells[&(9, 1)].style.borders.top.clone();
    assert_eq!(double(got), double(want));
    // LibreOffice numbers rules anew, range by range: their order counts only on the same cells.
    // It has no "not empty" and writes the formula such a rule has in the file.
    let by_range = |mut rules: Vec<CondRule>| {
        rules.sort_by_key(|r| serde_json::to_string(&r.target).unwrap());
        for r in &mut rules {
            if r.when == CondWhen::NotEmpty {
                let formula = "=LEN(TRIM(A2))>0".into();
                r.when = CondWhen::Formula { formula };
            }
        }
        rules
    };
    assert_eq!(by_range(rules_of(got)), by_range(rules_of(want)));
}

/// `fixtures/xlsx/libreoffice.xlsx` is [`plain_report`] opened and saved by LibreOffice; the
/// README there says how.
#[test]
fn a_file_libreoffice_saved_comes_back() {
    let got = import_loosely(&fixture("xlsx/libreoffice.xlsx"));
    assert_survived(&got, &plain_report());
}

/// The same with the LibreOffice of `just sheets-golden`, now. Needs Docker and its image:
/// `KEEP_IMAGE=1 just sheets-golden`, then
/// `cargo test -p egret-sheets --test g7b_round_trip -- --ignored`. `EGRET_WRITE_FIXTURE=1` keeps the
/// file as the fixture of the test above.
#[test]
#[ignore = "needs Docker and the image egret-sheets-golden"]
fn libreoffice_opens_and_saves_our_file() {
    let d = tmp();
    std::fs::write(d.0.join("in.xlsx"), export(&plain_report())).unwrap();
    let user = std::process::Command::new("id").arg("-u").output().unwrap();
    let user = String::from_utf8(user.stdout).unwrap();
    let out = std::process::Command::new("docker")
        .args([
            "run",
            "--rm",
            "--network",
            "none",
            "--memory",
            "2g",
            "--user",
            user.trim(),
        ])
        .args(["-v", &format!("{}:/w", d.0.display()), "-w", "/w"])
        .args(["--entrypoint", "soffice", "egret-sheets-golden"])
        .args(["-env:UserInstallation=file:///tmp/profile", "--headless"])
        .args([
            "--convert-to",
            "xlsx:Calc MS Excel 2007 XML",
            "--outdir",
            "/w/out",
            "/w/in.xlsx",
        ])
        .output()
        .expect("docker runs");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let bytes = std::fs::read(d.0.join("out/in.xlsx")).expect("LibreOffice saved it");
    assert_survived(&import_loosely(&bytes), &plain_report());
    if std::env::var_os("EGRET_WRITE_FIXTURE").is_some() {
        let to = format!(
            "{}/tests/fixtures/xlsx/libreoffice.xlsx",
            env!("CARGO_MANIFEST_DIR")
        );
        std::fs::write(to, &bytes).unwrap();
    }
}

/// [`import`] of a file that is not ours: it may lose a look, never a rule.
fn import_loosely(bytes: &[u8]) -> Grid {
    let d = tmp();
    let p = d.0.join("i.xlsx");
    std::fs::write(&p, bytes).unwrap();
    let (_, s, f) = read_xlsx_with_formats(&p, None, &Limits::new(100, 200_000)).expect("reads");
    let f = f.expect("formats are readable");
    assert!(f.losses.rules.is_empty(), "{:?}", f.losses.rules);
    let det = detect(&s);
    let c = ImportCommit {
        sheet: None,
        header: false,
        columns: det
            .columns
            .iter()
            .map(|c| ImportCommitColumn {
                index: c.index,
                r#type: c.detected,
                name: c.name.clone(),
            })
            .collect(),
        date_order: det.date_order,
        decimal_sep: det.decimal_sep,
        tab_name: "x".into(),
    };
    let (content, _) = convert_with_formats(&s, &c, Some(&f)).expect("converts");
    Grid::from_content(&content).unwrap()
}

/// A file from before G7b: values as ever, and what it looks like survives a round of its own.
#[test]
fn import_vi_still_imports() {
    let g = import_loosely(&fixture("import/import_vi.xlsx"));
    let text: Vec<&str> = g.cells.values().map(|c| c.input.as_str()).collect();
    assert!(text.iter().any(|t| !t.is_ascii()), "{text:?}");
    assert!(g.cond_formats.is_empty());
    let again = import_loosely(&export(&g));
    let inputs = |g: &Grid| -> Vec<_> {
        let cells = g.cells.iter().filter(|(_, c)| !c.input.is_empty());
        cells.map(|(k, c)| (*k, c.input.clone())).collect()
    };
    assert_eq!(inputs(&again).len(), inputs(&g).len());
}
