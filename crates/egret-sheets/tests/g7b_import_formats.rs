//! G7b B6: an XLSX import keeps the file's formats (plan "XLSX: what is kept"). Files are built
//! here from hand-written parts. The HTTP tests are DB-gated on `egret_test`.

mod common;

use std::io::{Cursor, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::{fixture_with, Fixture};
use egret_sheets::import::detect::preview_cell;
use egret_sheets::import::store::ImportService;
use egret_sheets::import::xlsx_formats::RawFormats;
use egret_sheets::import::{
    convert, convert_with_formats, detect, read_csv, read_xlsx, read_xlsx_with_formats, CsvOpts,
    DateOrder, ImportColumnType as T, ImportCommit, ImportCommitColumn, ImportSheetInfo,
    ImportWarning, ImportWarningCode as W, Limits, RawSheet, SheetContent,
};
use egret_sheets::sheet::content::{canonical_bytes, Grid, StyleAttrs};
use egret_sheets::sheet::model::SheetModel;
use egret_sheets::{BorderStyle, Cell, CellRange, HAlign, VAlign, Wrap};
use egret_storage::MemStore;
use serde_json::{json, Value};
use tower::ServiceExt;
use uuid::Uuid;

// ── building files ──────────────────────────────────────────────────────────

const NS: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
const RNS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const PNS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";

/// `cellXfs`: 0 plain, 1 bold red on yellow with a thin blue bottom border, 2 `#,##0.00`,
/// 3 `dd/mm/yyyy`, 4 fill only, 5 centred/middle/wrapped 14 pt Arial, 6 text (`@`), 7 `0.0%`,
/// 8 italic, 9 built-in date 14, 10 rotated (dropped), 11 hair border (changed),
/// 12 `000`.
fn styles() -> String {
    format!(
        r##"<?xml version="1.0"?><styleSheet xmlns="{NS}">
<numFmts count="3"><numFmt numFmtId="170" formatCode="dd/mm/yyyy"/><numFmt numFmtId="171" formatCode="0.0%"/><numFmt numFmtId="172" formatCode="000"/></numFmts>
<fonts count="4"><font><sz val="11"/><name val="Calibri"/></font>
<font><b/><sz val="11"/><color rgb="FFFF0000"/><name val="Calibri"/></font>
<font><sz val="14"/><name val="Arial"/></font><font><i/><sz val="11"/><name val="Calibri"/></font></fonts>
<fills count="4"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill>
<fill><patternFill patternType="solid"><fgColor rgb="FFFFFF00"/></patternFill></fill>
<fill><patternFill patternType="solid"><fgColor rgb="FF00FF00"/></patternFill></fill></fills>
<borders count="3"><border/><border><left/><right/><top/><bottom style="thin"><color rgb="FF0000FF"/></bottom></border>
<border><left/><right/><top style="hair"/><bottom/></border></borders>
<cellXfs count="13"><xf/><xf fontId="1" fillId="2" borderId="1"/><xf numFmtId="4"/><xf numFmtId="170"/><xf fillId="3"/>
<xf fontId="2"><alignment horizontal="center" vertical="center" wrapText="1"/></xf><xf numFmtId="49"/><xf numFmtId="171"/>
<xf fontId="3"/><xf numFmtId="14"/><xf fillId="3"><alignment textRotation="45"/></xf><xf borderId="2"/><xf numFmtId="172"/></cellXfs>
<dxfs count="1"><dxf><fill><patternFill><bgColor rgb="FFFF0000"/></patternFill></fill></dxf></dxfs>
</styleSheet>"##
    )
}

fn sheet(body: &str) -> String {
    format!(r#"<?xml version="1.0"?><worksheet xmlns="{NS}">{body}</worksheet>"#)
}

fn book_with(styles: &str, sheet: &str) -> Vec<u8> {
    book_in(styles, sheet, false)
}

/// `date1904`: the workbook counts days from 1904 (old Excel for Mac).
fn book_in(styles: &str, sheet: &str, date1904: bool) -> Vec<u8> {
    let system = if date1904 {
        r#"<workbookPr date1904="1"/>"#
    } else {
        ""
    };
    let mut z = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    let ct = r#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/></Types>"#;
    let parts = [
        ("[Content_Types].xml", ct.to_string()),
        (
            "_rels/.rels",
            format!(
                r#"<?xml version="1.0"?><Relationships xmlns="{PNS}"><Relationship Id="rId1" Type="{RNS}/officeDocument" Target="xl/workbook.xml"/></Relationships>"#
            ),
        ),
        (
            "xl/workbook.xml",
            format!(
                r#"<?xml version="1.0"?><workbook xmlns="{NS}" xmlns:r="{RNS}">{system}<sheets><sheet name="Data" sheetId="1" r:id="rId1"/></sheets></workbook>"#
            ),
        ),
        (
            "xl/_rels/workbook.xml.rels",
            format!(
                r#"<?xml version="1.0"?><Relationships xmlns="{PNS}"><Relationship Id="rId1" Type="{RNS}/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Type="{RNS}/styles" Target="styles.xml"/></Relationships>"#
            ),
        ),
        ("xl/styles.xml", styles.to_string()),
        ("xl/worksheets/sheet1.xml", sheet.to_string()),
    ];
    for (name, body) in parts {
        z.start_file(name, opts).unwrap();
        z.write_all(body.as_bytes()).unwrap();
    }
    z.finish().unwrap().into_inner()
}

fn book(body: &str) -> Vec<u8> {
    book_with(&styles(), &sheet(body))
}

fn n(r: &str, s: u32, v: f64) -> String {
    format!(r#"<c r="{r}" s="{s}"><v>{v}</v></c>"#)
}
fn t(r: &str, s: u32, v: &str) -> String {
    format!(r#"<c r="{r}" s="{s}" t="inlineStr"><is><t>{v}</t></is></c>"#)
}
fn e(r: &str, s: u32) -> String {
    format!(r#"<c r="{r}" s="{s}"/>"#)
}
fn row(r: u32, cells: &[String]) -> String {
    format!(r#"<row r="{r}">{}</row>"#, cells.concat())
}

// ── reading them ────────────────────────────────────────────────────────────

struct Tmp(PathBuf);
impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
static SEQ: AtomicU32 = AtomicU32::new(0);
fn tmp(bytes: &[u8]) -> Tmp {
    let p = std::env::temp_dir().join(format!(
        "egret-g7b6-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::write(&p, bytes).unwrap();
    Tmp(p)
}

fn lim() -> Limits {
    Limits::new(100, 200_000)
}

fn read(bytes: &[u8]) -> (Vec<ImportSheetInfo>, RawSheet, Option<RawFormats>) {
    let f = tmp(bytes);
    read_xlsx_with_formats(&f.0, None, &lim()).expect("reads")
}

fn commit_of(s: &RawSheet, header: Option<bool>) -> ImportCommit {
    let det = detect(s);
    ImportCommit {
        sheet: None,
        header: header.unwrap_or(det.header),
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
        tab_name: "Imported".into(),
    }
}

/// Import as the dialog does by default, after `tune` changed the choices.
fn import_with(
    bytes: &[u8],
    tune: impl FnOnce(&mut ImportCommit),
) -> (Grid, SheetContent, Vec<ImportWarning>) {
    let (_, s, f) = read(bytes);
    let mut c = commit_of(&s, None);
    tune(&mut c);
    let (content, w) = convert_with_formats(&s, &c, f.as_ref()).expect("converts");
    (Grid::from_content(&content).unwrap(), content, w)
}

fn import(bytes: &[u8]) -> (Grid, SheetContent, Vec<ImportWarning>) {
    import_with(bytes, |_| {})
}

fn style(g: &Grid, r: u32, c: u32) -> StyleAttrs {
    g.cells
        .get(&(r, c))
        .map(|x| x.style.clone())
        .unwrap_or_default()
}
fn input(g: &Grid, r: u32, c: u32) -> &str {
    g.cells.get(&(r, c)).map_or("", |x| x.input.as_str())
}
fn warning(ws: &[ImportWarning], code: W) -> Option<&ImportWarning> {
    ws.iter().find(|w| w.code == code)
}
fn area(r0: u32, c0: u32, r1: u32, c1: u32) -> CellRange {
    CellRange { r0, c0, r1, c1 }
}

// ── what arrives ────────────────────────────────────────────────────────────

fn full() -> Vec<u8> {
    book(&format!(
        r#"<sheetViews><sheetView workbookViewId="0"><pane xSplit="1" ySplit="2" topLeftCell="B3" state="frozen"/></sheetView></sheetViews>
<cols><col min="2" max="2" width="30" customWidth="1"/><col min="3" max="3" width="9" hidden="1"/></cols>
<sheetData>{}{}<row r="3" ht="30" customHeight="1">{}</row>{}</sheetData>
<mergeCells count="1"><mergeCell ref="A4:B5"/></mergeCells>
<conditionalFormatting sqref="B2:B9"><cfRule type="cellIs" dxfId="0" priority="1" operator="greaterThan"><formula>5</formula></cfRule>
<cfRule type="expression" dxfId="0" priority="2"><formula>B2&gt;1</formula></cfRule>
<cfRule type="expression" dxfId="0" priority="4"><formula>INDIRECT("A1")&gt;1</formula></cfRule>
<cfRule type="dataBar" priority="3"><dataBar><cfvo type="min"/><cfvo type="max"/><color rgb="FF638EC6"/></dataBar></cfRule></conditionalFormatting>"#,
        row(
            1,
            &[t("A1", 1, "Name"), t("B1", 5, "Amount"), t("C1", 0, "Day")]
        ),
        row(
            2,
            &[t("A2", 8, "x"), n("B2", 2, 1234.5), n("C2", 3, 45350.0)]
        ),
        [t("A3", 0, "y"), n("B3", 2, 7.0), e("C3", 4)].concat(),
        row(4, &[t("A4", 1, "Total"), e("B4", 1)]),
    ))
}

#[test]
fn styles_merges_widths_and_rules_arrive() {
    let (g, _, w) = import(&full());
    let a1 = style(&g, 0, 0);
    assert!(a1.b);
    assert_eq!(a1.color.as_deref(), Some("#ff0000"));
    assert_eq!(a1.fill.as_deref(), Some("#ffff00"));
    let bottom = a1.borders.bottom.as_ref().expect("bottom border");
    assert_eq!(
        (bottom.style, bottom.color.as_str()),
        (BorderStyle::Thin, "#0000ff")
    );
    assert!(a1.borders.top.is_none() && a1.borders.left.is_none() && a1.borders.right.is_none());
    let b1 = style(&g, 0, 1);
    assert_eq!(b1.font.as_deref(), Some("Arial"));
    assert_eq!(b1.size, Some(14));
    assert_eq!(b1.halign(), Some(HAlign::Center));
    assert_eq!(b1.v, Some(VAlign::Middle));
    assert_eq!(b1.wrap, Some(Wrap::Wrap));
    assert!(!b1.b, "the header row looks as it does in the file");
    assert!(style(&g, 0, 2).is_default());
    assert!(style(&g, 1, 0).i);
    assert_eq!(style(&g, 1, 1).num_fmt.as_deref(), Some("#,##0.00"));
    assert_eq!(input(&g, 1, 1), "1234.5");
    assert_eq!(style(&g, 1, 2).num_fmt.as_deref(), Some("dd/mm/yyyy"));
    assert_eq!(input(&g, 1, 2), "45350");
    assert_eq!(style(&g, 2, 2).fill.as_deref(), Some("#00ff00"));
    assert_eq!(input(&g, 2, 2), "", "a styled empty cell stays empty");
    assert_eq!(g.merges, [area(3, 0, 4, 1)]);
    assert_eq!(g.col_widths.get(&1), Some(&210));
    assert_eq!(g.col_widths.get(&2), Some(&0), "hidden");
    assert_eq!(g.row_heights.get(&2), Some(&40));
    assert_eq!((g.frozen.rows, g.frozen.columns), (2, 1));
    assert!(warning(&w, W::MergedCells).is_none(), "{w:?}");
    let red = json!({ "fill": "#ff0000" });
    assert_eq!(
        rules(&g),
        [
            json!({ "id": "cf_1", "target": on(&[(1, 1, 8, 1)]), "style": red,
                    "when": { "kind": "number", "op": "gt", "a": "5" } }),
            json!({ "id": "cf_2", "target": on(&[(1, 1, 8, 1)]), "style": red,
                    "when": { "kind": "formula", "formula": "=B2>1" } }),
        ]
    );
    let r = warning(&w, W::RulesDropped).expect("rules notice");
    assert_eq!(r.count, Some(2));
    assert_eq!(
        r.message,
        "2 conditional formatting rules were left out: custom formulas, data bars."
    );
}

// ── rules ───────────────────────────────────────────────────────────────────

fn rules(g: &Grid) -> Vec<Value> {
    let list = g.cond_formats.iter();
    list.map(|r| serde_json::to_value(r).unwrap()).collect()
}

fn on(ranges: &[(u32, u32, u32, u32)]) -> Value {
    let ranges: Vec<CellRange> = ranges.iter().map(|r| area(r.0, r.1, r.2, r.3)).collect();
    json!({ "kind": "cells", "ranges": ranges })
}

/// A file with values in A1:D3 and these `<cfRule>`s on `sqref`.
fn ruled(sqref: &str, rules: &str) -> Vec<u8> {
    let cells = |r: u32| ["A", "B", "C", "D"].map(|c| n(&format!("{c}{r}"), 0, f64::from(r)));
    let rows: String = (1..4).map(|r| row(r, &cells(r))).collect();
    book(&format!(
        r#"<sheetData>{rows}</sheetData><conditionalFormatting sqref="{sqref}">{rules}</conditionalFormatting>"#
    ))
}

fn expression(priority: u32, f: &str) -> String {
    format!(
        r#"<cfRule type="expression" dxfId="0" priority="{priority}"><formula>{f}</formula></cfRule>"#
    )
}

fn formulas(g: &Grid) -> Vec<String> {
    let list = rules(g).into_iter();
    list.filter_map(|r| r["when"]["formula"].as_str().map(str::to_string))
        .collect()
}

#[test]
fn rules_keep_their_order_and_stop_and_a_file_with_only_rules_has_a_look() {
    let text = |p: u32, kind: &str, text: &str| {
        format!(
            r#"<cfRule type="{kind}" dxfId="0" priority="{p}" stopIfTrue="1" text="{text}"><formula>1</formula></cfRule>"#
        )
    };
    let (g, _, w) = import(&ruled(
        "A1:B2 D3",
        &[
            text(9, "containsText", "a~*b*"),
            text(2, "beginsWith", "a~*b"),
            r#"<cfRule type="cellIs" dxfId="0" priority="5" operator="equal"><formula>"say ""x"""</formula></cfRule>"#.into(),
            r#"<cfRule type="cellIs" dxfId="0" priority="6" operator="notEqual"><formula>"x"</formula></cfRule>"#.into(),
            expression(1, "AND(ISNUMBER(A1),A1&lt;=2.50)"),
            expression(3, "AND(ISNUMBER(A1),A1&lt;=B1)"),
            r#"<cfRule type="colorScale" priority="4" stopIfTrue="1"><colorScale><cfvo type="min"/><cfvo type="num" val="7"/><color rgb="FFABCDEF"/><color rgb="FF63BE7B"/></colorScale></cfRule>"#.into(),
        ]
        .concat(),
    ));
    assert_eq!(warning(&w, W::RulesDropped), None);
    let got: Vec<(Value, bool)> = rules(&g)
        .into_iter()
        .map(|r| {
            assert_eq!(r["target"], on(&[(0, 0, 1, 1), (2, 3, 2, 3)]));
            (r["when"].clone(), r["stop"] == true)
        })
        .collect();
    let formula = |f: &str| json!({ "kind": "formula", "formula": f });
    let text = |op: &str, v: &str| json!({ "kind": "text", "op": op, "value": v });
    let scale = json!({ "kind": "scale", "min": { "kind": "min", "color": "#abcdef" },
                        "max": { "kind": "number", "value": "7", "color": "#63be7b" } });
    assert_eq!(
        got,
        [
            // What our own files say for "Egret's number rule".
            (json!({ "kind": "number", "op": "lte", "a": "2.50" }), false),
            (text("starts_with", "a~*b"), true),
            (formula("=AND(ISNUMBER(A1),A1<=B1)"), false),
            (scale, false),
            (text("equals", "say \"x\""), false),
            (formula("=A1<>(\"x\")"), false),
            (text("contains", "a*b*"), true),
        ]
    );
    assert!(!style(&g, 0, 0).b, "no bold header of ours");
    assert_eq!(g.frozen.rows, 0);
}

#[test]
fn rule_with_unsupported_function_is_dropped_and_counted() {
    let (g, _, w) = import(&ruled(
        "A1:A3",
        &[
            expression(1, "INDIRECT(&quot;A1&quot;)&gt;1"),
            expression(2, "A1&gt;_xlfn.XLOOKUP(1,B:B,C:C)"),
            expression(3, "FACT(A1+1)&gt;1"),
            expression(4, "Table1[Amount]&gt;1"),
            r#"<cfRule type="colorScale" priority="5"><colorScale><cfvo type="percent" val="400"/><cfvo type="max"/><color rgb="FFFFFFFF"/><color rgb="FF63BE7B"/></colorScale></cfRule>"#.into(),
        ]
        .concat(),
    ));
    assert_eq!(formulas(&g), ["=A1>XLOOKUP(1,B:B,C:C)"]);
    assert_eq!(g.cond_formats.len(), 1);
    let r = warning(&w, W::RulesDropped).expect("a notice");
    assert_eq!(r.count, Some(4));
    assert_eq!(
        r.message,
        "4 conditional formatting rules were left out: custom formulas, colour scales."
    );
}

/// Only one worksheet is imported. Its own name goes: the tab can get another one.
#[test]
fn rule_reading_another_sheet_is_dropped() {
    let (g, _, w) = import(&ruled(
        "A1:A3",
        &[
            expression(1, "A1&gt;Rates!$A$1"),
            expression(2, "A1&gt;Data!$B$1+SUM('data'!C:C)"),
        ]
        .concat(),
    ));
    assert_eq!(formulas(&g), ["=A1>$B$1+SUM(C:C)"]);
    assert_eq!(warning(&w, W::RulesDropped).unwrap().count, Some(1));
}

#[test]
fn rules_follow_the_chosen_columns() {
    let file = ruled(
        "A1:B3 D1:D3",
        &[
            r#"<cfRule type="cellIs" dxfId="0" priority="1" operator="greaterThan"><formula>5</formula></cfRule>"#.into(),
            expression(2, "A1&gt;$D$1"),
            expression(3, "$C1&gt;1"),
        ]
        .concat(),
    );
    let pick = |keep: &[usize]| {
        let keep = keep.to_vec();
        let (g, _, w) = import_with(&file, |c| {
            c.columns = keep.iter().map(|i| c.columns[*i].clone()).collect();
        });
        let targets: Vec<Value> = rules(&g).iter().map(|r| r["target"].clone()).collect();
        (targets, formulas(&g), warning(&w, W::RulesDropped).cloned())
    };
    let (targets, f, w) = pick(&[0, 1, 2, 3]);
    assert_eq!(targets, vec![on(&[(0, 0, 2, 1), (0, 3, 2, 3)]); 3]);
    assert_eq!(
        (f.as_slice(), w),
        (&["=A1>$D$1".into(), "=$C1>1".into()][..], None)
    );
    // Without B: the ranges close up. Without C: the rule that reads it goes, with a notice.
    let (targets, f, w) = pick(&[0, 2, 3]);
    assert_eq!(targets, vec![on(&[(0, 0, 2, 0), (0, 2, 2, 2)]); 3]);
    assert_eq!(
        (f.as_slice(), w),
        (&["=A1>$C$1".into(), "=$B1>1".into()][..], None)
    );
    let (targets, f, w) = pick(&[0, 1, 3]);
    assert_eq!(targets, vec![on(&[(0, 0, 2, 1), (0, 2, 2, 2)]); 2]);
    assert_eq!(f, ["=A1>$C$1"]);
    let w = w.expect("a notice");
    assert_eq!(w.count, Some(1));
    assert!(w.message.ends_with("left out: custom formulas."), "{w:?}");
    // None of its cells: nothing to tell.
    let (targets, _, w) = pick(&[2]);
    assert_eq!((targets.len(), w), (0, None));
    // In another order: D, B, A.
    let (targets, f, w) = pick(&[3, 1, 0]);
    assert_eq!(targets, [on(&[(0, 1, 2, 2), (0, 0, 2, 0)])]);
    assert_eq!((f.len(), w.unwrap().count), (0, Some(2)));
}

/// Excel 2010 and later write some rules only in the extension list: they are counted too. A
/// data bar there repeats one from the main list and is counted once.
#[test]
fn rules_in_the_extension_list_are_counted() {
    let x14 = "http://schemas.microsoft.com/office/spreadsheetml/2009/9/main";
    let (_, _, w) = import(&book(&format!(
        r#"<sheetData>{}</sheetData>
<conditionalFormatting sqref="A1"><cfRule type="dataBar" priority="1"><dataBar><cfvo type="min"/><cfvo type="max"/><color rgb="FF638EC6"/></dataBar></cfRule></conditionalFormatting>
<extLst><ext><x14:conditionalFormattings xmlns:x14="{x14}"><x14:conditionalFormatting>
<x14:cfRule type="dataBar" id="{{1}}"><x14:dataBar/></x14:cfRule><x14:cfRule type="iconSet" priority="2" id="{{2}}"/>
<x14:cfRule type="expression" priority="3" id="{{3}}"/></x14:conditionalFormatting></x14:conditionalFormattings></ext></extLst>"#,
        row(1, &[n("A1", 2, 1.0)]),
    )));
    let r = warning(&w, W::RulesDropped).expect("rules notice");
    assert_eq!(r.count, Some(3), "{r:?}");
    assert!(r.message.contains("data bars") && r.message.contains("icon sets"));
}

#[test]
fn a_column_the_user_retyped_drops_its_number_format() {
    let file = book(&format!(
        "<sheetData>{}{}{}</sheetData>",
        row(
            1,
            &[
                n("A1", 2, 5.0),
                n("B1", 3, 45350.0),
                n("C1", 7, 0.25),
                n("D1", 2, 0.5)
            ]
        ),
        row(
            2,
            &[
                n("A2", 2, 6.0),
                n("B2", 3, 45351.0),
                n("C2", 7, 0.5),
                n("D2", 2, 1.5)
            ]
        ),
        row(
            3,
            &[
                e("A3", 2),
                n("B3", 3, 45352.0),
                n("C3", 7, 0.5),
                n("D3", 2, 1.5)
            ]
        ),
    ));
    let (g, _, _) = import(&file);
    let fmt = |g: &Grid, r, c| style(g, r, c).num_fmt;
    assert_eq!(fmt(&g, 0, 0).as_deref(), Some("#,##0.00"), "not retyped");
    assert_eq!(fmt(&g, 0, 2).as_deref(), Some("0.0%"), "not retyped");
    let (g, _, _) = import_with(&file, |c| {
        for (i, ty) in [T::Text, T::Datetime, T::Number, T::Percent]
            .into_iter()
            .enumerate()
        {
            c.columns[i].r#type = ty;
        }
    });
    assert_eq!(fmt(&g, 0, 0), None, "number read as text");
    assert_eq!(input(&g, 0, 0), "'5");
    assert_eq!(fmt(&g, 2, 0), None, "an empty cell of that column too");
    assert_eq!(fmt(&g, 0, 1).as_deref(), Some("yyyy-mm-dd hh:mm:ss"));
    assert_eq!(fmt(&g, 0, 2), None, "percent read as a plain number");
    assert_eq!(
        fmt(&g, 0, 3).as_deref(),
        Some("0%"),
        "number read as percent"
    );
}

/// Dates with a time in a column read as dates lose the time, so its format goes too.
#[test]
fn a_time_format_goes_when_the_column_is_read_as_a_date() {
    let st = styles().replace("dd/mm/yyyy", "dd/mm/yyyy hh:mm");
    let file = book_with(
        &st,
        &sheet(&format!(
            "<sheetData>{}</sheetData>",
            row(1, &[n("A1", 3, 45350.5)])
        )),
    );
    let (g, _, _) = import(&file);
    assert_eq!(style(&g, 0, 0).num_fmt.as_deref(), Some("dd/mm/yyyy hh:mm"));
    let (g, _, _) = import_with(&file, |c| c.columns[0].r#type = T::Date);
    assert_eq!(style(&g, 0, 0).num_fmt.as_deref(), Some("yyyy-mm-dd"));
}

/// Built-in format 14 is "the reader's short date" in Excel, shown by their own locale: it
/// stays the unambiguous Egret date, as before formats were kept.
#[test]
fn the_locale_short_date_stays_an_iso_date() {
    let (g, _, _) = import(&book(&format!(
        "<sheetData>{}</sheetData>",
        row(1, &[n("A1", 9, 45350.0)])
    )));
    assert_eq!(style(&g, 0, 0).num_fmt.as_deref(), Some("yyyy-mm-dd"));
}

#[test]
fn text_column_keeps_leading_zeros_with_a_number_format() {
    let (g, _, _) = import(&book(&format!(
        "<sheetData>{}{}</sheetData>",
        row(1, &[t("A1", 12, "00123"), n("B1", 12, 7.0)]),
        row(2, &[t("A2", 6, "007"), n("B2", 12, 8.0)]),
    )));
    assert_eq!(input(&g, 0, 0), "'00123");
    assert_eq!(style(&g, 0, 0).num_fmt.as_deref(), Some("000"));
    assert_eq!(input(&g, 1, 0), "'007");
    assert_eq!(input(&g, 0, 1), "7");
    assert_eq!(style(&g, 0, 1).num_fmt.as_deref(), Some("000"));
}

#[test]
fn header_row_choice_does_not_move_formats() {
    let file = full();
    let (with, _, _) = import_with(&file, |c| c.header = true);
    let (without, _, _) = import_with(&file, |c| c.header = false);
    for (r, c) in [(0, 0), (0, 1), (1, 0), (2, 2), (3, 0)] {
        assert_eq!(style(&with, r, c), style(&without, r, c), "({r}, {c})");
    }
    assert_eq!(with.merges, without.merges);
    assert_eq!(with.row_heights, without.row_heights);
    assert_eq!(with.frozen, without.frozen, "the file's own frozen panes");
}

/// A file without any format of its own keeps the look an import gave its header before.
#[test]
fn a_plain_file_still_gets_a_bold_frozen_header() {
    let (g, content, _) = import(&book(&format!(
        "<sheetData>{}{}</sheetData>",
        row(1, &[t("A1", 0, "Name")]),
        row(2, &[t("A2", 0, "x")])
    )));
    assert!(style(&g, 0, 0).b);
    assert_eq!(g.frozen.rows, 1);
    assert_eq!(content.cells.len(), 2);
}

#[test]
fn merge_keeps_only_its_top_left_value() {
    let file = book(&format!(
        r#"<sheetData>{}{}{}</sheetData><mergeCells><mergeCell ref="A1:B1"/><mergeCell ref="A2:A3"/></mergeCells>"#,
        row(1, &[t("A1", 1, "Title"), t("B1", 1, "under")]),
        row(2, &[n("A2", 2, 1.0), n("B2", 2, 2.0)]),
        row(3, &[n("A3", 2, 9.0), n("B3", 2, 3.0)]),
    ));
    for header in [true, false] {
        let (g, _, _) = import_with(&file, |c| c.header = header);
        assert_eq!(g.merges, [area(0, 0, 0, 1), area(1, 0, 2, 0)]);
        assert_eq!(input(&g, 0, 0), "Title");
        assert_eq!(
            input(&g, 0, 1),
            "",
            "header {header}: a hidden cell is empty"
        );
        assert_eq!(input(&g, 1, 0), "1");
        assert_eq!(input(&g, 2, 0), "");
        assert_eq!(input(&g, 2, 1), "3");
        assert!(style(&g, 0, 1).b, "the hidden cell keeps its own style");
    }
    // A name typed for the column under the title has no cell to show it.
    let (g, _, _) = import_with(&file, |c| {
        c.header = true;
        c.columns[1].name = "Renamed".into();
    });
    assert_eq!(input(&g, 0, 1), "");
}

/// A report: a title over the numbers, so every column holds text and numbers and is read as
/// text. Each cell keeps the kind it has in the file, and its number format with it.
fn report() -> Vec<u8> {
    book(&format!(
        r#"<sheetData>{}{}{}{}</sheetData>"#,
        row(1, &[t("A1", 1, "Report"), e("B1", 1)]),
        row(
            2,
            &[t("A2", 0, "Day"), t("B2", 0, "Amount"), t("C2", 0, "Share")]
        ),
        row(
            3,
            &[n("A3", 3, 45350.0), n("B3", 2, 1234.5), n("C3", 7, 0.25)]
        ),
        row(4, &[n("A4", 3, 45351.0), n("B4", 2, 7.0), n("C4", 7, 0.5)]),
    ))
}

#[test]
fn a_column_of_mixed_kinds_keeps_each_cells_kind() {
    let (g, _, _) = import(&report());
    for (c, want, fmt) in [
        (0, "45350", "dd/mm/yyyy"),
        (1, "1234.5", "#,##0.00"),
        (2, "0.25", "0.0%"),
    ] {
        assert_eq!(input(&g, 2, c), want);
        assert_eq!(style(&g, 2, c).num_fmt.as_deref(), Some(fmt));
    }
    assert_eq!(input(&g, 1, 1), "Amount");
}

#[test]
fn header_cells_hold_what_the_file_holds_unless_renamed() {
    let (g, _, _) = import(&report());
    assert_eq!(input(&g, 0, 0), "Report");
    assert_eq!(input(&g, 0, 1), "", "not the column letter");
    let file = book(&format!(
        "<sheetData>{}{}</sheetData>",
        row(1, &[t("A1", 1, "Day"), e("B1", 2)]),
        row(2, &[n("A2", 3, 45350.0), n("B2", 2, 1.0)])
    ));
    let (g, _, _) = import(&file);
    assert_eq!(style(&g, 0, 1).num_fmt.as_deref(), Some("#,##0.00"));
    let (g, _, _) = import_with(&report(), |c| c.columns[1].name = "Total".into());
    assert_eq!(input(&g, 0, 1), "Total");
}

/// A merge Egret cannot hold is left out with a notice, and no value under it is lost.
#[test]
fn a_dropped_merge_keeps_the_values_under_it() {
    let (g, _, w) = import(&book(&format!(
        r#"<sheetData>{}{}</sheetData><mergeCells><mergeCell ref="A1:XFD1048576"/></mergeCells>"#,
        row(1, &[n("A1", 2, 1.0), n("B1", 2, 2.0)]),
        row(2, &[n("A2", 2, 3.0)]),
    )));
    assert!(g.merges.is_empty());
    assert_eq!((input(&g, 0, 1), input(&g, 1, 0)), ("2", "3"));
    let m = warning(&w, W::MergesDropped).expect("merges notice");
    assert_eq!(m.count, Some(1));
    assert_eq!(
        m.message,
        "1 merged area was left out; its cells keep their values."
    );
}

#[test]
fn formats_follow_the_chosen_columns() {
    let file = book(&format!(
        r#"<cols><col min="3" max="3" width="20" customWidth="1"/></cols><sheetData>{}{}</sheetData>
<mergeCells><mergeCell ref="A2:C2"/></mergeCells>"#,
        row(1, &[n("A1", 2, 1.0), n("B1", 1, 2.0), n("C1", 8, 3.0)]),
        row(2, &[n("A2", 2, 4.0), e("B2", 1), e("C2", 8)]),
    ));
    // Column B left out: C becomes B, the merge shrinks with it.
    let (g, _, w) = import_with(&file, |c| {
        c.columns.remove(1);
    });
    assert_eq!(input(&g, 0, 1), "3");
    assert!(style(&g, 0, 1).i);
    assert_eq!(g.col_widths.get(&1), Some(&140));
    assert_eq!(g.merges, [area(1, 0, 1, 1)]);
    assert!(warning(&w, W::MergesDropped).is_none());
    // Reordered so the merged columns are no longer side by side: left out, and said so.
    let file = book(&format!(
        r#"<sheetData>{}{}</sheetData><mergeCells><mergeCell ref="A2:B2"/></mergeCells>"#,
        row(1, &[n("A1", 2, 1.0), n("B1", 1, 2.0), n("C1", 8, 3.0)]),
        row(2, &[n("A2", 2, 4.0), e("B2", 1), n("C2", 8, 5.0)]),
    ));
    let (g, _, w) = import_with(&file, |c| c.columns.swap(1, 2));
    assert!(g.merges.is_empty());
    assert_eq!(warning(&w, W::MergesDropped).unwrap().count, Some(1));
}

#[test]
fn changed_and_dropped_formats_are_counted() {
    let (_, _, w) = import(&book(&format!(
        "<sheetData>{}</sheetData>",
        row(1, &[n("A1", 10, 1.0), n("B1", 11, 2.0), n("C1", 11, 3.0)])
    )));
    let c = warning(&w, W::FormatsChanged).expect("changed");
    assert_eq!(c.count, Some(2));
    assert_eq!(
        c.message,
        "The formats of 2 cells were changed to the closest Egret format."
    );
    let d = warning(&w, W::FormatsDropped).expect("dropped");
    assert_eq!(d.count, Some(1));
    assert_eq!(d.message, "1 cell lost all or part of its format.");
}

// ── limits and bad files ────────────────────────────────────────────────────

#[test]
fn bad_styles_still_import_values() {
    let body = sheet(&format!(
        r#"<sheetData>{}</sheetData><mergeCells><mergeCell ref="A1:B1"/></mergeCells>"#,
        row(1, &[n("A1", 2, 1.0), n("B1", 2, 2.0)])
    ));
    let doctype = styles().replace("<styleSheet", "<!DOCTYPE x [<!ENTITY a \"b\">]><styleSheet");
    let file = book_with(&doctype, &body);
    let (_, s, f) = read(&file);
    assert!(f.is_none());
    let u = warning(&s.warnings, W::StylesUnreadable).expect("notice");
    assert_eq!(
        u.message,
        "The formats in this file could not be read; only the values are imported."
    );
    // Values only means the import of before: byte for byte, its merge notice included.
    let c = commit_of(&s, None);
    let (content, w) = convert_with_formats(&s, &c, f.as_ref()).unwrap();
    let t = tmp(&file);
    let (_, plain) = read_xlsx(&t.0, None, &lim()).unwrap();
    let (old, _) = convert(&plain, &commit_of(&plain, None)).unwrap();
    assert_eq!(canonical_bytes(&content), canonical_bytes(&old));
    assert!(warning(&w, W::MergedCells).is_some());
}

#[test]
fn ten_thousand_styled_empty_cells_do_not_count_as_filled() {
    let mut body = row(1, &[n("A1", 2, 1.0)]);
    for r in 2..=1001 {
        let cells: Vec<String> = (0..10u8)
            .map(|c| e(&format!("{}{r}", (b'A' + c) as char), 4))
            .collect();
        body.push_str(&row(r, &cells));
    }
    body.push_str(&row(1002, &[n("J1002", 2, 2.0)]));
    let (g, _, w) = import(&book(&format!("<sheetData>{body}</sheetData>")));
    assert_eq!(g.filled(), 2);
    assert_eq!(g.cells.len(), 10_002);
    assert!(warning(&w, W::FormatsDropped).is_none(), "{w:?}");
}

#[test]
fn styles_past_the_limit_give_a_notice_and_still_import_the_values() {
    let mut xfs = String::new();
    let mut fmts = String::new();
    let mut body = String::new();
    for i in 0..4_100u32 {
        fmts.push_str(&format!(
            r#"<numFmt numFmtId="{}" formatCode="0.0&quot;u{i}&quot;"/>"#,
            200 + i
        ));
        xfs.push_str(&format!(r#"<xf numFmtId="{}"/>"#, 200 + i));
        body.push_str(&row(
            i + 1,
            &[n(&format!("A{}", i + 1), i + 1, f64::from(i))],
        ));
    }
    let st = format!(
        r#"<?xml version="1.0"?><styleSheet xmlns="{NS}"><numFmts>{fmts}</numFmts><fonts><font/></fonts><fills><fill/></fills><borders><border/></borders><cellXfs><xf/>{xfs}</cellXfs></styleSheet>"#
    );
    let (g, _, w) = import(&book_with(
        &st,
        &sheet(&format!("<sheetData>{body}</sheetData>")),
    ));
    assert_eq!(g.filled(), 4_100, "every value arrives");
    assert_eq!(input(&g, 4_099, 0), "4099");
    assert_eq!(style(&g, 3_999, 0).num_fmt.as_deref(), Some("0.0\"u3999\""));
    assert!(style(&g, 4_099, 0).is_default());
    assert_eq!(warning(&w, W::FormatsDropped).unwrap().count, Some(100));
}

#[test]
fn csv_import_is_unchanged() {
    let f = tmp(b"Name,Amount\nx,1.5\ny,2\n");
    let s = read_csv(&f.0, &CsvOpts::default(), &lim()).unwrap();
    let c = commit_of(&s, None);
    let (a, wa) = convert(&s, &c).unwrap();
    let (b, wb) = convert_with_formats(&s, &c, None).unwrap();
    assert_eq!(canonical_bytes(&a), canonical_bytes(&b));
    assert_eq!(wa, wb);
    let g = Grid::from_content(&b).unwrap();
    assert!(style(&g, 0, 0).b && g.frozen.rows == 1);
}

// ── times ───────────────────────────────────────────────────────────────────

/// [`styles`] and 13 `h:mm` (built-in 20), 14 `[h]:mm`, 15 `dd/mm/yyyy hh:mm`, 16 `h:mm AM/PM`
/// (built-in 18), 17 `[$-409]hh:mm:ss`, 18 `mm:ss` (built-in 45), 19 `mm:ss.0` (built-in 47).
fn time_styles() -> String {
    styles()
        .replace(
            "</numFmts>",
            r#"<numFmt numFmtId="173" formatCode="[h]:mm"/><numFmt numFmtId="174" formatCode="dd/mm/yyyy hh:mm"/><numFmt numFmtId="175" formatCode="[$-409]hh:mm:ss"/></numFmts>"#,
        )
        .replace(
            "</cellXfs>",
            r#"<xf numFmtId="20"/><xf numFmtId="173"/><xf numFmtId="174"/><xf numFmtId="18"/><xf numFmtId="175"/><xf numFmtId="45"/><xf numFmtId="47"/></cellXfs>"#,
        )
}

fn times(rows: &[Vec<String>], date1904: bool) -> Vec<u8> {
    let rows: String = (1u32..).zip(rows).map(|(r, cells)| row(r, cells)).collect();
    book_in(
        &time_styles(),
        &sheet(&format!("<sheetData>{rows}</sheetData>")),
        date1904,
    )
}

/// What the sheet shows in a cell.
fn shown(g: &Grid, r: u32, c: u32) -> String {
    let m = SheetModel::build(vec![("t".into(), "T".into(), g.clone())]).unwrap();
    let cell = m.read("t", area(r, c, r, c)).unwrap().pop().unwrap();
    cell.f.unwrap_or_else(|| match cell.v {
        Cell::S { v } | Cell::N { v } => format!("unformatted {v}"),
        v => format!("{v:?}"),
    })
}

/// `(cell of row 1, input, format, shown)`.
type Time = (String, &'static str, &'static str, &'static str);
fn time_cells() -> Vec<Time> {
    vec![
        (n("A1", 13, 0.375), "0.375", "h:mm", "9:00"),
        (n("B1", 13, 0.0), "0", "h:mm", "0:00"),
        (n("C1", 14, 1.25), "1.25", "[h]:mm", "30:00"),
        (n("D1", 14, 0.0), "0", "[h]:mm", "0:00"),
        (n("E1", 14, 0.375), "0.375", "[h]:mm", "9:00"),
        (n("F1", 16, 0.75), "0.75", "h:mm AM/PM", "6:00 PM"),
        (n("G1", 17, 0.375), "0.375", "[$-409]hh:mm:ss", "09:00:00"),
        (n("H1", 18, 0.00390625), "0.00390625", "mm:ss", "05:38"),
        (n("I1", 19, 0.00390625), "0.00390625", "mm:ss.0", "05:37.5"),
    ]
}

/// A time of day is a part of a day in both date systems, midnight and more than 24 h included.
#[test]
fn times_stay_times_in_both_date_systems() {
    for date1904 in [false, true] {
        let cells = time_cells();
        let first: Vec<String> = cells.iter().map(|c| c.0.clone()).collect();
        let file = times(&[first], date1904);
        let (g, _, w) = import(&file);
        // Values only, too: the time format is part of what a time is, as `0%` is of a percent.
        let t = tmp(&file);
        let (_, plain) = read_xlsx(&t.0, None, &lim()).unwrap();
        let (content, _) = convert(&plain, &commit_of(&plain, None)).unwrap();
        let values = Grid::from_content(&content).unwrap();
        for (c, (_, want, fmt, text)) in (0u32..).zip(&cells) {
            for (g, how) in [(&g, "with formats"), (&values, "values only")] {
                let what = format!("1904 {date1904}, column {c}, {how}");
                assert_eq!(input(g, 0, c), *want, "{what}");
                assert_eq!(style(g, 0, c).num_fmt.as_deref(), Some(*fmt), "{what}");
                assert_eq!(shown(g, 0, c), *text, "{what}");
            }
        }
        assert_eq!(w, [], "1904 {date1904}");
    }
}

/// A sheet cannot hold a format of more than 100 characters: the time stays a time, in `h:mm:ss`.
#[test]
fn a_time_with_a_format_too_long_to_keep_is_still_shown_as_a_time() {
    let long = |len: usize| format!("h:mm\\ {}", "x".repeat(len - 6)).replace('x', "-");
    for (len, fits) in [(100, true), (101, false)] {
        let code = long(len);
        assert_eq!(code.chars().count(), len);
        let styles = time_styles().replace("[$-409]hh:mm:ss", &code);
        let body = format!("<sheetData>{}</sheetData>", row(1, &[n("A1", 17, 0.375)]));
        let file = book_with(&styles, &sheet(&body));
        let (with, _, _) = import(&file);
        let t = tmp(&file);
        let (_, plain) = read_xlsx(&t.0, None, &lim()).unwrap();
        let (content, _) = convert(&plain, &commit_of(&plain, None)).unwrap();
        let values = Grid::from_content(&content).unwrap();
        for (g, how) in [(&with, "with formats"), (&values, "values only")] {
            let want = if fits { code.as_str() } else { "h:mm:ss" };
            assert_eq!(input(g, 0, 0), "0.375", "{how}");
            assert_eq!(style(g, 0, 0).num_fmt.as_deref(), Some(want), "{how}");
            if !fits {
                assert_eq!(shown(g, 0, 0), "9:00:00", "{how}");
            }
        }
    }
}

/// The case that gave no notice at all: a title makes the column text for the preview.
#[test]
fn a_time_under_a_title_row_stays_a_time() {
    for date1904 in [false, true] {
        let file = times(
            &[
                vec![t("A1", 1, "Opening hours")],
                vec![n("A2", 13, 0.375), n("B2", 14, 1.25)],
                vec![n("A3", 13, 0.0), n("B3", 14, 0.5)],
            ],
            date1904,
        );
        for header in [true, false] {
            let (g, _, _) = import_with(&file, |c| c.header = header);
            for (r, c, want, text) in [
                (1, 0, "0.375", "9:00"),
                (2, 0, "0", "0:00"),
                (1, 1, "1.25", "30:00"),
                (2, 1, "0.5", "12:00"),
            ] {
                assert_eq!(input(&g, r, c), want, "1904 {date1904}, {r},{c}");
                assert_eq!(shown(&g, r, c), text, "1904 {date1904}, {r},{c}");
            }
        }
    }
}

/// A time among dates: the column is still dates and times, and only the dates move to Egret's
/// date system.
#[test]
fn a_time_in_a_column_of_dates_leaves_the_dates_alone() {
    for (date1904, day) in [(false, 45350.0), (true, 45350.0 - 1462.0)] {
        let file = times(
            &[
                vec![n("A1", 15, day + 0.5)],
                vec![n("A2", 13, 0.375)],
                vec![n("A3", 3, day)],
            ],
            date1904,
        );
        let (_, s, _) = read(&file);
        assert_eq!(detect(&s).columns[0].detected, T::Datetime);
        assert_eq!(detect(&s).columns[0].mismatches, 0);
        let as_type = |ty| preview_cell(&s.rows[1][0], ty, '.', DateOrder::Dmy);
        assert_eq!(
            as_type(T::Datetime),
            Cell::Ts {
                v: "09:00:00".into()
            }
        );
        assert_eq!(as_type(T::Number), Cell::N { v: "0.375".into() });
        let (g, _, w) = import(&file);
        assert_eq!(
            [input(&g, 0, 0), input(&g, 1, 0), input(&g, 2, 0)],
            ["45350.5", "0.375", "45350"],
            "1904 {date1904}"
        );
        assert_eq!(shown(&g, 1, 0), "9:00");
        assert_eq!(shown(&g, 2, 0), "28/02/2024");
        assert_eq!(w, []);
    }
}

/// Under a format with a date, 0.375 is 1 January 1904 at 09:00 in a 1904 file, a real date. A
/// 1900 file has no such day (Excel shows `00/01/1900 09:00`): the time is what is left.
#[test]
fn a_part_of_a_day_with_a_date_format() {
    let (g, _, _) = import(&times(&[vec![n("A1", 15, 0.375)]], true));
    assert_eq!(input(&g, 0, 0), "1462.375");
    assert_eq!(shown(&g, 0, 0), "01/01/1904 09:00");
    for title in [false, true] {
        let mut rows = vec![vec![n("A2", 15, 0.375)]];
        if title {
            rows.insert(0, vec![t("A1", 0, "Start")]);
            rows.push(vec![t("A3", 0, "end")]);
        } else {
            rows[0][0] = n("A1", 15, 0.375);
        }
        let (g, _, _) = import(&times(&rows, false));
        assert_eq!(input(&g, u32::from(title), 0), "0.375");
        assert_eq!(shown(&g, u32::from(title), 0), "9:00:00");
    }
}

#[test]
fn a_column_of_times_can_be_read_as_another_type() {
    let file = times(&[vec![n("A1", 13, 0.375)], vec![n("A2", 14, 1.25)]], false);
    let (_, s, _) = read(&file);
    assert_eq!(detect(&s).columns[0].detected, T::Number);
    let as_type = |ty| import_with(&file, |c| c.columns[0].r#type = ty);
    let (g, _, _) = as_type(T::Text);
    assert_eq!(
        [input(&g, 0, 0), input(&g, 1, 0)],
        ["'09:00:00", "'30:00:00"]
    );
    let (g, _, w) = as_type(T::Datetime);
    assert_eq!((input(&g, 0, 0), shown(&g, 0, 0)), ("0.375", "9:00".into()));
    assert!(warning(&w, W::ImportTypeMismatch).is_none());
    // A date it is not: kept as text, with the notice.
    let (g, _, w) = as_type(T::Date);
    assert_eq!(input(&g, 0, 0), "'09:00:00");
    assert_eq!(warning(&w, W::ImportTypeMismatch).unwrap().count, Some(2));
}

#[test]
fn frozen_columns_follow_the_chosen_columns() {
    let file = book(&format!(
        r#"<sheetViews><sheetView workbookViewId="0"><pane xSplit="3" ySplit="1" topLeftCell="D2" state="frozen"/></sheetView></sheetViews><sheetData>{}</sheetData>"#,
        row(1, &["A1", "B1", "C1", "D1", "E1"].map(|r| n(r, 2, 1.0))),
    ));
    let frozen = |keep: &[usize]| {
        let (g, _, _) = import_with(&file, |c| {
            c.columns = keep.iter().map(|&i| c.columns[i].clone()).collect();
        });
        (g.frozen.rows, g.frozen.columns)
    };
    assert_eq!(frozen(&[0, 1, 2, 3, 4]), (1, 3), "all of them");
    assert_eq!(frozen(&[0, 2, 3, 4]), (1, 2), "B, a frozen one, left out");
    assert_eq!(frozen(&[0, 1, 2, 4]), (1, 3), "D, not frozen, left out");
    assert_eq!(frozen(&[3, 4]), (1, 0), "no frozen one is left");
    // The pane is a run from the left: it ends at the first column that was not frozen.
    assert_eq!(frozen(&[0, 3, 1, 2]), (1, 1));
}

// ── over HTTP: upload, preview, commit ──────────────────────────────────────

async fn setup() -> Fixture {
    let mut svc = ImportService::new(Arc::new(MemStore::new()), "test-bucket");
    svc.temp_dir = std::env::temp_dir();
    fixture_with(move |st| st.sheets.imports = svc).await
}

async fn upload(f: &Fixture, wb: Uuid, bytes: &[u8]) -> (StatusCode, Value) {
    let b = "egretG7bBoundary";
    let mut body = format!(
        "--{b}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"f.xlsx\"\r\n\r\n"
    )
    .into_bytes();
    body.extend_from_slice(bytes);
    body.extend_from_slice(format!("\r\n--{b}--\r\n").as_bytes());
    let req = Request::builder()
        .method("POST")
        .uri(format!("/v1/ws/{}/sheets/{wb}/imports", f.slug))
        .header("Cookie", format!("egret_session={}", f.editor_tok))
        .header("content-type", format!("multipart/form-data; boundary={b}"))
        .header("content-length", body.len().to_string())
        .body(Body::from(body))
        .unwrap();
    let resp = f.app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 24)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

/// The commit body the current client sends, which does not know `keep_formats`.
fn accept(p: &Value) -> Value {
    let columns: Vec<Value> = p["columns"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| json!({ "index": c["index"], "type": c["detected"], "name": c["name"] }))
        .collect();
    json!({ "sheet": p["sheet"], "header": p["header"], "columns": columns,
            "date_order": p["date_order"], "decimal_sep": p["decimal_sep"], "tab_name": "New" })
}

async fn commit(f: &Fixture, wb: Uuid, p: &Value, body: Value) -> (StatusCode, Value) {
    let path = format!("/{wb}/imports/{}/commit", p["id"].as_str().unwrap());
    f.call("POST", &path, &f.editor_tok, Some(body)).await
}

async fn stored(f: &Fixture, r: &Value) -> Value {
    let hash = r["tab"]["content"]
        .as_str()
        .unwrap()
        .strip_prefix("sha256:")
        .unwrap();
    sqlx::query_scalar("SELECT content FROM sheets.tab_contents WHERE encode(hash, 'hex') = $1")
        .bind(hash)
        .fetch_one(&f.db.pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn preview_counts_equal_commit_counts() {
    let f = setup().await;
    let wb = f.workbook(&[("t1", "orders")]).await;
    let (s, p) = upload(&f, wb, &full()).await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    assert_eq!(
        p["formats"],
        json!({ "styled_cells": 9, "merges": 1, "rules": 2 }),
        "{p}"
    );
    assert_eq!(p["warnings"][0]["code"], "rules_dropped", "{p}");
    assert_eq!(p["warnings"][0]["count"], 2, "{p}");
    let (s, r) = commit(&f, wb, &p, accept(&p)).await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert_eq!(p["warnings"], r["warnings"]);
    assert_eq!(p["cells"], r["cells"]);
    let c = stored(&f, &r).await;
    assert_eq!(c["merges"], json!([[3, 0, 4, 1]]));
    assert_eq!(c["cond_formats"].as_array().map(Vec::len), Some(2), "{c}");
}

#[tokio::test]
async fn keep_formats_false_gives_todays_result() {
    let f = setup().await;
    let wb = f.workbook(&[("t1", "orders")]).await;
    let file = full();
    let (_, p) = upload(&f, wb, &file).await;
    let mut body = accept(&p);
    body["keep_formats"] = json!(false);
    let (s, r) = commit(&f, wb, &p, body).await;
    assert_eq!(s, StatusCode::OK, "{r}");
    let t = tmp(&file);
    let (_, plain) = read_xlsx(&t.0, None, &lim()).unwrap();
    let (old, _) = convert(&plain, &commit_of(&plain, None)).unwrap();
    assert_eq!(stored(&f, &r).await, serde_json::to_value(&old).unwrap());
    let codes: Vec<&str> = r["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w["code"].as_str().unwrap())
        .collect();
    assert_eq!(codes, ["merged_cells"]);
}

/// A hostile styles part ends in values only or in the documented refusal, never a 500.
#[tokio::test]
async fn hostile_styles_end_in_a_documented_answer() {
    let f = setup().await;
    let wb = f.workbook(&[("t1", "orders")]).await;
    let body = sheet(&format!(
        "<sheetData>{}</sheetData>",
        row(1, &[n("A1", 1, 1.0)])
    ));
    let st = styles();
    let open = format!("<x>{}", "<a>".repeat(200));
    let big = format!("{st}{}", " ".repeat(17 * 1024 * 1024));
    let many = st.replace(
        "<cellXfs count=\"13\">",
        &format!("<cellXfs>{}", "<xf/>".repeat(70_000)),
    );
    let refused = |v: &Value| v["code"] == "import_format";
    let values_only = |v: &Value| {
        v["warnings"]
            .as_array()
            .is_some_and(|w| w.iter().any(|w| w["code"] == "styles_unreadable"))
            && v["formats"].is_null()
    };
    for (what, styles) in [
        ("over 16 MiB", big),
        (
            "a doctype",
            st.replace(
                "<styleSheet",
                "<!DOCTYPE s SYSTEM \"file:///etc/passwd\"><styleSheet",
            ),
        ),
        ("an unknown entity", st.replace("Arial", "&evil;")),
        ("cut off", st[..st.len() / 2].to_string()),
        ("nested too deep", open),
        ("too many formats", many),
        ("empty", String::new()),
        (
            "a wild index",
            st.replace("fontId=\"1\"", "fontId=\"4294967295\""),
        ),
    ] {
        let (s, v) = upload(&f, wb, &book_with(&styles, &body)).await;
        match s {
            StatusCode::UNSUPPORTED_MEDIA_TYPE => assert!(refused(&v), "{what}: {v}"),
            StatusCode::CREATED => {
                assert!(
                    values_only(&v) || what == "a wild index" || what == "empty",
                    "{what}: {v}"
                );
                let (s, r) = commit(&f, wb, &v, accept(&v)).await;
                assert_eq!(s, StatusCode::OK, "{what}: {r}");
                assert_eq!(r["cells"], 1, "{what}");
            }
            s => panic!("{what}: {s} {v}"),
        }
        if what == "over 16 MiB" {
            assert_eq!(s, StatusCode::UNSUPPORTED_MEDIA_TYPE);
        }
    }
    // The server still works.
    let (s, _) = upload(&f, wb, &full()).await;
    assert_eq!(s, StatusCode::CREATED);
}

/// B8: every hostile worksheet of B5, and rules made to hurt, through upload, preview and commit.
/// The answer is a documented refusal or a tab that holds what is allowed; never a 500.
#[tokio::test]
async fn hostile_worksheets_end_in_a_documented_answer() {
    let f = setup().await;
    let wb = f.workbook(&[("t1", "orders")]).await;
    let data = format!("<sheetData>{}</sheetData>", row(1, &[n("A1", 1, 1.0)]));
    let cf = |sqref: &str, rules: &str| {
        format!(r#"{data}<conditionalFormatting sqref="{sqref}">{rules}</conditionalFormatting>"#)
    };
    let merges = |refs: &str| format!("{data}<mergeCells>{refs}</mergeCells>");
    let many = |n: u32, one: &dyn Fn(u32) -> String| (1..=n).map(one).collect::<String>();
    let number = |p: u32| {
        format!(
            r#"<cfRule type="cellIs" dxfId="0" priority="{p}" operator="greaterThan"><formula>{p}</formula></cfRule>"#
        )
    };
    let whole = sheet(&data);
    // (what, the worksheet, merges and rules that are kept; None: refused or values only)
    type Case<'a> = (&'a str, String, Option<(usize, usize)>);
    let cases: Vec<Case<'_>> = vec![
        (
            "a merge of the whole sheet",
            sheet(&merges(r#"<mergeCell ref="A1:XFD1048576"/>"#)),
            Some((0, 0)),
        ),
        (
            "10,001 merges",
            sheet(&merges(&many(10_001, &|i| {
                format!(r#"<mergeCell ref="C{i}:D{i}"/>"#)
            }))),
            Some((10_000, 0)),
        ),
        (
            "huge column spans",
            sheet(&format!(
                r#"<cols>{}</cols>{data}"#,
                r#"<col min="1" max="4294967295" width="10" customWidth="1"/>"#.repeat(5_000)
            )),
            Some((0, 0)),
        ),
        (
            "a doctype",
            whole.replace("<worksheet", "<!DOCTYPE w [<!ENTITY a \"b\">]><worksheet"),
            None,
        ),
        (
            "an unknown entity",
            sheet(&cf("A1", &expression(1, "A1&amp;&xxe;"))),
            None,
        ),
        (
            "nested too deep",
            sheet(&format!(
                "{data}{}{}",
                "<x>".repeat(5_000),
                "</x>".repeat(5_000)
            )),
            None,
        ),
        ("cut off", whole[..whole.len() - 20].to_string(), None),
        (
            "101 rules",
            sheet(&cf("A1", &many(101, &number))),
            Some((0, 100)),
        ),
        (
            "11 formulas",
            sheet(&cf("A1", &many(11, &|p| expression(p, "A1&gt;1")))),
            Some((0, 10)),
        ),
        (
            "21 ranges",
            sheet(&cf(&"A1 ".repeat(21), &number(1))),
            Some((0, 0)),
        ),
        (
            "ranges off the sheet",
            sheet(&cf("XFD1048576 A1:XFD1048576", &number(1))),
            Some((0, 1)),
        ),
        (
            "formulas that hurt",
            sheet(&cf(
                "A1:A1048576",
                &[
                    expression(1, "FACT(1E12)&gt;1"),
                    expression(2, "SUM(A1:XFD1048576)&gt;1"),
                    expression(3, &format!("{}1{}", "(".repeat(100), ")".repeat(100))),
                    expression(4, "__x!A1&gt;1"),
                    expression(5, "Data!INDIRECT(&quot;A1&quot;)"),
                    expression(6, &"1+".repeat(5_000)),
                    expression(7, "[1]Other!A1&gt;1"),
                ]
                .concat(),
            )),
            Some((0, 1)),
        ),
        (
            "numbers that are none",
            sheet(&cf(
                "A1",
                r#"<cfRule type="cellIs" dxfId="4294967295" priority="1" operator="equal"><formula>1</formula></cfRule>
<cfRule type="cellIs" dxfId="0" priority="-9" operator="equal"><formula>1E999</formula></cfRule>
<cfRule type="colorScale" priority="2"><colorScale><cfvo type="num" val="NaN"/><cfvo type="max"/><color rgb="zz"/><color rgb="FF000000"/></colorScale></cfRule>"#,
            )),
            Some((0, 0)),
        ),
    ];
    for (what, xml, kept) in cases {
        let (s, p) = upload(&f, wb, &book_with(&styles(), &xml)).await;
        if s == StatusCode::UNSUPPORTED_MEDIA_TYPE {
            assert_eq!(p["code"], "import_format", "{what}: {p}");
            assert!(kept.is_none(), "{what}: {p}");
            continue;
        }
        assert_eq!(s, StatusCode::CREATED, "{what}: {p}");
        let (s, r) = commit(&f, wb, &p, accept(&p)).await;
        assert_eq!(s, StatusCode::OK, "{what}: {r}");
        let c = stored(&f, &r).await;
        let len = |k: &str| c[k].as_array().map_or(0, Vec::len);
        match kept {
            Some(n) => assert_eq!((len("merges"), len("cond_formats")), n, "{what}: {p}"),
            None => assert!(p["formats"].is_null(), "{what}: {p}"),
        }
        let shown = &p["formats"]["rules"];
        assert_eq!(
            shown.as_u64().unwrap_or(0),
            len("cond_formats") as u64,
            "{what}"
        );
        assert_eq!(p["warnings"], r["warnings"], "{what}");
    }
    // The server still works.
    let (s, p) = upload(&f, wb, &full()).await;
    assert_eq!(s, StatusCode::CREATED, "{p}");
    let (s, r) = commit(&f, wb, &p, accept(&p)).await;
    assert_eq!(s, StatusCode::OK, "{r}");
}
