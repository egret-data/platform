//! G7b B5: XLSX formats read safely (plan "XLSX: what is kept" and "Limits for hostile files").

use std::io::{BufRead, Cursor, Read, Write};
use std::time::{Duration, Instant};

use egret_sheets::import::xlsx_formats::{
    read_format_parts, read_formats, FormatParts, NumOp, PointKind, RawBorder, RawFormats,
    RawStyle, RawWhen, RuleKind, TextOp, MAX_MERGES, MAX_STYLED_EMPTY, MAX_STYLES,
};
use egret_sheets::import::{ImportError, Limits};

fn fixture(name: &str) -> Vec<u8> {
    let path = format!("{}/tests/fixtures/xlsx/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn limits() -> Limits {
    Limits::new(100, 200_000)
}

fn read_with(styles: &[u8], theme: Option<&[u8]>, sheet: &[u8], used: (u32, u32)) -> RawFormats {
    let parts = FormatParts { styles, theme };
    read_formats(&parts, sheet, used, &limits()).expect("no deadline")
}

/// The fixture workbook; its values fill A1:J8.
fn base() -> RawFormats {
    read_with(
        &fixture("styles.xml"),
        Some(&fixture("theme1.xml")),
        &fixture("sheet1.xml"),
        (8, 10),
    )
}

fn at(f: &RawFormats, r: u32, c: u32) -> Option<&RawStyle> {
    let i = f
        .cells
        .binary_search_by_key(&(r, c), |&(r, c, _)| (r, c))
        .ok()?;
    Some(&f.styles[f.cells[i].2 as usize])
}

/// `#rrggbb` within one step per channel of `want`.
fn near(got: Option<&str>, want: &str) -> bool {
    let Some(got) = got else { return false };
    let ch = |s: &str, i: usize| i32::from_str_radix(&s[1 + 2 * i..3 + 2 * i], 16).unwrap();
    (0..3).all(|i| (ch(got, i) - ch(want, i)).abs() <= 1)
}

const NS: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";

fn ws(body: &str) -> Vec<u8> {
    format!(r#"<?xml version="1.0"?><worksheet xmlns="{NS}">{body}</worksheet>"#).into_bytes()
}

/// Default and bold.
fn mini_styles(xfs: &str) -> Vec<u8> {
    format!(
        r#"<?xml version="1.0"?><styleSheet xmlns="{NS}">
<fonts count="2"><font><sz val="11"/><name val="Calibri"/></font><font><b/><sz val="11"/><name val="Calibri"/></font></fonts>
<fills count="2"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill></fills>
<borders count="1"><border/></borders>
<cellXfs count="2"><xf fontId="0"/><xf fontId="1"/>{xfs}</cellXfs>
</styleSheet>"#
    )
    .into_bytes()
}

fn mini(sheet: &[u8], used: (u32, u32)) -> RawFormats {
    read_with(&mini_styles(""), None, sheet, used)
}

fn bold() -> RawStyle {
    RawStyle {
        b: true,
        ..RawStyle::default()
    }
}

// --- What is kept ---------------------------------------------------------------------------

#[test]
fn bold_italic_underline_and_strikethrough_are_kept() {
    let f = base();
    let a1 = at(&f, 0, 0).unwrap();
    assert!(a1.b && a1.i && !a1.u && !a1.strike);
    let b1 = at(&f, 0, 1).unwrap();
    assert!(b1.u, "double underline becomes single");
    assert!(b1.strike && !b1.b);
}

#[test]
fn an_offered_font_is_kept_and_another_becomes_the_default() {
    let f = base();
    let b1 = at(&f, 0, 1).unwrap();
    assert_eq!(b1.font.as_deref(), Some("Arial"));
    assert_eq!(b1.size, Some(14));
    let c1 = at(&f, 0, 2).unwrap();
    assert_eq!(c1.font, None, "Comic Sans MS is not offered");
    assert_eq!(c1.size, Some(72), "held to 6–72");
    // The file's own default font (Calibri 11) is Egret's default: not written on every cell.
    assert_eq!(at(&f, 0, 0).unwrap().font, None);
    assert_eq!(at(&f, 0, 0).unwrap().size, None);
}

#[test]
fn theme_colours_with_a_tint_become_fixed_rgb() {
    let f = base();
    // Excel's "Blue, Accent 1, Lighter 40%" and "Darker 25%".
    let d1 = at(&f, 0, 3).unwrap();
    assert!(near(d1.color.as_deref(), "#8ea9db"), "{:?}", d1.color);
    let e1 = at(&f, 0, 4).unwrap();
    assert!(near(e1.color.as_deref(), "#2f5597"), "{:?}", e1.color);
}

#[test]
fn theme_indexes_swap_the_first_two_pairs() {
    let f = base();
    // theme 3 is dk2 (written third in the theme part), theme 2 is lt2.
    assert_eq!(at(&f, 0, 7).unwrap().color.as_deref(), Some("#112233"));
    assert_eq!(at(&f, 2, 2).unwrap().fill.as_deref(), Some("#eeece1"));
}

#[test]
fn without_a_theme_the_office_colours_are_used() {
    let f = read_with(
        &fixture("styles.xml"),
        None,
        &fixture("sheet1.xml"),
        (8, 10),
    );
    assert_eq!(at(&f, 0, 7).unwrap().color.as_deref(), Some("#44546a"));
}

#[test]
fn indexed_colours_and_automatic_64_65() {
    let f = base();
    assert_eq!(at(&f, 0, 5).unwrap().color.as_deref(), Some("#ff0000"));
    assert_eq!(at(&f, 0, 6), None, "indexed 64 is automatic: a plain cell");
    assert_eq!(at(&f, 3, 1), None, "s=\"0\" is the plain cell");
}

#[test]
fn a_custom_indexed_palette_replaces_the_legacy_one() {
    let styles = format!(
        r#"<styleSheet xmlns="{NS}"><fonts><font><sz val="11"/></font><font><color indexed="1"/></font><font><color indexed="65"/></font><font><color indexed="9"/></font></fonts>
<cellXfs><xf/><xf fontId="1"/><xf fontId="2"/><xf fontId="3"/></cellXfs>
<colors><indexedColors><rgbColor rgb="FF010203"/><rgbColor rgb="FF0A0B0C"/></indexedColors></colors></styleSheet>"#
    );
    let sheet = ws(
        r#"<sheetData><row r="1"><c r="A1" s="1"><v>1</v></c><c r="B1" s="2"><v>1</v></c><c r="C1" s="3"><v>1</v></c></row></sheetData>"#,
    );
    let f = read_with(styles.as_bytes(), None, &sheet, (1, 3));
    assert_eq!(at(&f, 0, 0).unwrap().color.as_deref(), Some("#0a0b0c"));
    assert_eq!(at(&f, 0, 1), None);
    assert_eq!(at(&f, 0, 2), None, "index 9 is past the custom palette");
    assert_eq!(f.losses.changed, 1);
}

#[test]
fn a_bad_colour_is_the_default_and_counts_as_changed() {
    let f = base();
    assert_eq!(at(&f, 0, 8), None);
}

#[test]
fn pattern_fills_keep_their_foreground_and_gradients_are_dropped() {
    let f = base();
    assert_eq!(at(&f, 0, 9).unwrap().fill.as_deref(), Some("#ffff00"));
    assert_eq!(at(&f, 1, 0).unwrap().fill.as_deref(), Some("#00b050"));
    assert_eq!(at(&f, 1, 1), None, "gradient: dropped");
}

#[test]
fn borders_keep_six_styles_and_use_the_nearest_for_others() {
    let f = base();
    let b = &at(&f, 1, 2).unwrap().borders;
    let thin = Some(RawBorder {
        style: "thin".into(),
        color: None,
    });
    assert_eq!(b.left, thin);
    assert_eq!(b.top, thin);
    assert_eq!(
        b.bottom,
        Some(RawBorder {
            style: "double".into(),
            color: Some("#ff0000".into())
        })
    );
    let b = &at(&f, 1, 3).unwrap().borders;
    let style = |s: &Option<RawBorder>| s.as_ref().map(|b| b.style.clone());
    assert_eq!(style(&b.left).as_deref(), Some("thin"), "hair");
    assert_eq!(style(&b.right).as_deref(), Some("dashed"), "mediumDashed");
    assert_eq!(style(&b.top).as_deref(), Some("dotted"), "dashDotDot");
    assert_eq!(style(&b.bottom).as_deref(), Some("thick"));
    assert_eq!(b.bottom.as_ref().unwrap().color.as_deref(), Some("#4472c4"));
}

#[test]
fn alignment_and_wrap_are_kept_justify_and_rotation_are_not() {
    let f = base();
    let e2 = at(&f, 1, 4).unwrap();
    assert_eq!(e2.h.as_deref(), Some("center"));
    assert_eq!(e2.v.as_deref(), Some("middle"));
    assert!(e2.wrap);
    let f2 = at(&f, 1, 5).unwrap();
    assert_eq!(f2.h, None, "justify becomes the default");
    assert_eq!(f2.v.as_deref(), Some("top"));
    let g2 = at(&f, 1, 6).unwrap();
    assert_eq!(
        g2.h.as_deref(),
        Some("right"),
        "rotation is dropped, alignment kept"
    );
}

#[test]
fn number_formats_built_in_custom_and_too_long() {
    let f = base();
    assert_eq!(
        at(&f, 1, 7).unwrap().num_fmt.as_deref(),
        Some("yyyy-mm-dd"),
        "built-in id 14 is the reader's own short date"
    );
    assert_eq!(at(&f, 1, 8).unwrap().num_fmt.as_deref(), Some("0.000"));
    assert_eq!(at(&f, 1, 9), None, "101 characters: dropped");
    assert_eq!(at(&f, 2, 0).unwrap().num_fmt.as_deref(), Some("0%"));
    assert_eq!(at(&f, 2, 3), None, "built-in 7 has no fixed code");
}

#[test]
fn styles_inherit_from_the_row_then_the_column() {
    let f = base();
    assert_eq!(
        at(&f, 3, 0),
        at(&f, 0, 0),
        "row 4 has the bold italic style"
    );
    let c5 = at(&f, 4, 2).unwrap();
    assert_eq!(c5.h.as_deref(), Some("left"), "column C is aligned left");
    assert!(!c5.b && !c5.i);
}

#[test]
fn rich_text_keeps_the_cell_style() {
    let f = base();
    let e5 = at(&f, 4, 4).unwrap();
    assert!(e5.b && e5.i);
}

#[test]
fn widths_heights_hidden_and_frozen_are_kept() {
    let f = base();
    assert_eq!(f.col_widths.get(&0), Some(&145));
    assert_eq!(
        f.col_widths.len(),
        2,
        "only custom widths: A and the hidden D"
    );
    assert!(f.hidden_cols.contains(&3));
    assert_eq!(f.row_heights.get(&3), Some(&40), "30 pt");
    assert!(f.hidden_rows.contains(&4));
    assert_eq!(f.frozen, (2, 1), "the first view only");
}

#[test]
fn merges_are_kept_and_one_cell_areas_are_not() {
    let f = base();
    assert_eq!(f.merges, vec![(9, 0, 10, 1), (9, 2, 11, 2)]);
    assert_eq!(f.losses.merges, 0);
}

#[test]
fn styled_empty_cells_inside_the_used_area_are_kept_outside_dropped() {
    let f = base();
    assert!(at(&f, 5, 2).is_some(), "C6 has no value but a style");
    assert_eq!(
        at(&f, 5, 3).unwrap().fill.as_deref(),
        Some("#ffff00"),
        "D6 by position"
    );
    assert_eq!(at(&f, 19, 0), None, "A20 is outside the used area");
}

#[test]
fn losses_are_counted_per_cell() {
    let f = base();
    // changed: B1 C1 I1 A2 D2 F2 B3 D3; dropped: B2 G2 J2 A20.
    assert_eq!(f.losses.changed, 8, "{:?}", f.losses);
    assert_eq!(f.losses.dropped, 4, "{:?}", f.losses);
    assert!(!f.losses.unreadable);
}

#[test]
fn rules_come_in_priority_order() {
    let f = base();
    let kinds: Vec<_> = f.rules.iter().map(|r| &r.when).collect();
    assert!(matches!(
        kinds[0],
        RawWhen::Number {
            op: NumOp::Between,
            ..
        }
    ));
    assert!(matches!(kinds[1], RawWhen::Number { op: NumOp::Gt, .. }));
    assert_eq!(f.rules.len(), 9, "{:#?}", f.rules);
}

#[test]
fn a_rule_with_two_ranges() {
    let f = base();
    let r = &f.rules[1];
    assert_eq!(r.ranges, vec![(0, 0, 9, 0), (0, 2, 9, 2)]);
    assert_eq!(
        r.when,
        RawWhen::Number {
            op: NumOp::Gt,
            a: "10".into(),
            b: None
        }
    );
    let s = r.style.as_ref().unwrap();
    assert_eq!(s.b, Some(true));
    assert_eq!(s.color.as_deref(), Some("#9c0006"));
    assert_eq!(
        s.fill.as_deref(),
        Some("#ffc7ce"),
        "a rule's solid colour is bgColor"
    );
    assert_eq!(
        f.rules[0].when,
        RawWhen::Number {
            op: NumOp::Between,
            a: "5".into(),
            b: Some("1.5".into())
        }
    );
    assert_eq!(
        f.rules[0].style.as_ref().unwrap().fill.as_deref(),
        Some("#ed7d31")
    );
}

#[test]
fn cell_is_against_a_cell_becomes_a_custom_formula() {
    let f = base();
    assert_eq!(
        f.rules[2].when,
        RawWhen::Formula {
            formula: "D2>($Z$1)".into()
        }
    );
}

#[test]
fn xlfn_names_are_removed_from_rule_formulas() {
    let f = base();
    assert_eq!(
        f.rules[3].when,
        RawWhen::Formula {
            formula: "AND(E1>5,ISFORMULA(E1))".into()
        }
    );
    assert!(f.rules[3].stop);
}

#[test]
fn text_empty_and_not_empty_rules() {
    let f = base();
    assert_eq!(
        f.rules[4].when,
        RawWhen::Text {
            op: TextOp::Contains,
            value: "ab&c".into()
        }
    );
    assert_eq!(f.rules[5].when, RawWhen::Empty);
    assert_eq!(f.rules[6].when, RawWhen::NotEmpty);
}

#[test]
fn two_and_three_colour_scales() {
    let f = base();
    let RawWhen::Scale { min, mid, max } = &f.rules[7].when else {
        panic!("{:?}", f.rules[7]);
    };
    assert_eq!((min.kind, min.color.as_str()), (PointKind::Min, "#f8696b"));
    let mid = mid.as_ref().unwrap();
    assert_eq!(mid.kind, PointKind::Percentile);
    assert_eq!(mid.value.as_deref(), Some("50"));
    assert_eq!((max.kind, max.color.as_str()), (PointKind::Max, "#70ad47"));
    assert_eq!(f.rules[7].style, None);
    let RawWhen::Scale { min, mid, .. } = &f.rules[8].when else {
        panic!("{:?}", f.rules[8]);
    };
    assert_eq!(
        (min.kind, min.value.as_deref()),
        (PointKind::Number, Some("0"))
    );
    assert!(mid.is_none());
}

#[test]
fn other_rule_kinds_are_dropped_and_counted() {
    let f = base();
    let want = [
        (RuleKind::DataBar, 1),
        (RuleKind::IconSet, 1),
        (RuleKind::TopBottom, 1),
        (RuleKind::Duplicates, 1),
        (RuleKind::Dates, 1),
        (RuleKind::Average, 1),
        // containsErrors, a rule with an empty format, a rule outside the sheet.
        (RuleKind::Other, 3),
    ];
    assert_eq!(
        f.losses.rules,
        want.into_iter().collect(),
        "a data bar in extLst repeats one of the main list"
    );
}

#[test]
fn more_than_100_rules_or_10_custom_formulas_are_dropped() {
    let mut body = String::from(r#"<sheetData/>"#);
    for i in 0..105 {
        body.push_str(&format!(r#"<conditionalFormatting sqref="A1"><cfRule type="cellIs" dxfId="0" priority="{i}" operator="equal"><formula>{i}</formula></cfRule></conditionalFormatting>"#));
    }
    for i in 0..12 {
        body.push_str(&format!(r#"<conditionalFormatting sqref="B1"><cfRule type="expression" dxfId="0" priority="{}"><formula>B1={i}</formula></cfRule></conditionalFormatting>"#, 200 + i));
    }
    let styles = format!(
        r#"<styleSheet xmlns="{NS}"><cellXfs><xf/></cellXfs><dxfs><dxf><font><b/></font></dxf></dxfs></styleSheet>"#
    );
    let f = read_with(styles.as_bytes(), None, &ws(&body), (1, 2));
    assert_eq!(f.rules.len(), 100);
    assert_eq!(f.losses.rules.get(&RuleKind::OverLimit), Some(&17));

    let mut body = String::from(r#"<sheetData/>"#);
    for i in 0..12 {
        body.push_str(&format!(r#"<conditionalFormatting sqref="B1"><cfRule type="expression" dxfId="0" priority="{i}"><formula>B1={i}</formula></cfRule></conditionalFormatting>"#));
    }
    let f = read_with(styles.as_bytes(), None, &ws(&body), (1, 2));
    assert_eq!(f.rules.len(), 10);
    assert_eq!(f.losses.rules.get(&RuleKind::OverLimit), Some(&2));
}

#[test]
fn more_than_4000_distinct_styles_drop_the_later_ones() {
    let mut fmts = String::new();
    let mut xfs = String::new();
    let mut cells = String::new();
    for i in 0..=MAX_STYLES {
        fmts.push_str(&format!(
            r#"<numFmt numFmtId="{}" formatCode="0.0&quot;{i}&quot;"/>"#,
            164 + i
        ));
        xfs.push_str(&format!(r#"<xf numFmtId="{}"/>"#, 164 + i));
        cells.push_str(&format!(r#"<c r="A{}" s="{}"><v>1</v></c>"#, i + 1, i + 1));
    }
    let styles = format!(
        r#"<styleSheet xmlns="{NS}"><numFmts>{fmts}</numFmts><cellXfs><xf/>{xfs}</cellXfs></styleSheet>"#
    );
    let sheet = ws(&format!("<sheetData><row>{cells}</row></sheetData>"));
    let f = read_with(styles.as_bytes(), None, &sheet, (100_000, 1));
    assert_eq!(f.styles.len(), MAX_STYLES);
    assert_eq!(f.cells.len(), MAX_STYLES);
    assert_eq!(f.losses.dropped, 1);
}

#[test]
fn more_than_50000_styled_empty_cells_are_dropped() {
    let mut rows = String::new();
    let n = MAX_STYLED_EMPTY as usize + 1;
    for i in 0..n {
        rows.push_str(&format!(r#"<row r="{}"><c s="1"/></row>"#, i + 1));
    }
    rows.push_str(r#"<row r="60000"><c s="1"><v>1</v></c></row>"#);
    let f = mini(&ws(&format!("<sheetData>{rows}</sheetData>")), (100_000, 1));
    assert_eq!(f.cells.len(), n, "50,000 empties and the filled cell");
    assert_eq!(f.losses.dropped, 1);
    assert!(f.cells.contains(&(59_999, 0, 0)));
}

#[test]
fn count_attributes_are_not_trusted() {
    let styles = format!(
        r#"<styleSheet xmlns="{NS}"><fonts count="1"><font/><font><b/></font></fonts><cellXfs count="1"><xf/><xf/><xf fontId="1"/></cellXfs></styleSheet>"#
    );
    let sheet = ws(r#"<sheetData><row r="1"><c r="A1" s="2"><v>1</v></c></row></sheetData>"#);
    let f = read_with(styles.as_bytes(), None, &sheet, (1, 1));
    assert_eq!(at(&f, 0, 0), Some(&bold()));
    let styles = format!(
        r#"<styleSheet xmlns="{NS}"><fonts count="4294967295"><font/><font><b/></font></fonts><cellXfs count="99999999"><xf/><xf fontId="1"/></cellXfs></styleSheet>"#
    );
    let sheet = ws(r#"<sheetData><row r="1"><c r="A1" s="1"><v>1</v></c></row></sheetData>"#);
    let f = read_with(styles.as_bytes(), None, &sheet, (1, 1));
    assert!(!f.losses.unreadable);
    assert_eq!(at(&f, 0, 0), Some(&bold()));
}

#[test]
fn format_parts_are_read_from_the_file_under_their_limits() {
    let dir = std::env::temp_dir().join(format!("g7b-fmt-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let write = |name: &str, theme: &[u8]| {
        let path = dir.join(name);
        let mut z = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        let opt = zip::write::SimpleFileOptions::default();
        put_layout(&mut z, "xl/workbook.xml");
        z.start_file("xl/styles.xml", opt).unwrap();
        z.write_all(&fixture("styles.xml")).unwrap();
        z.start_file("xl/theme/theme1.xml", opt).unwrap();
        z.write_all(theme).unwrap();
        z.finish().unwrap();
        path
    };
    let ok = write("ok.xlsx", &fixture("theme1.xml"));
    let parts = read_format_parts(&ok, &limits()).unwrap();
    assert_eq!(parts.styles, fixture("styles.xml"));
    let f = read_formats(
        &parts.parts(),
        &fixture("sheet1.xml")[..],
        (8, 10),
        &limits(),
    )
    .unwrap();
    assert_eq!(f, base());
    let big = write("big.xlsx", &vec![b' '; 4 * 1024 * 1024 + 1]);
    assert!(matches!(
        read_format_parts(&big, &limits()),
        Err(ImportError::Format(_))
    ));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A part under another spelling is the same part to calamine (`part_key`: case, `\` for `/`), so
/// the formats reader finds it too, and holds it to the same limit.
#[test]
fn format_parts_are_found_the_way_calamine_finds_them() {
    let dir = std::env::temp_dir().join(format!("g7b-fmtkey-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let write = |name: &str, styles_name: &str, styles: &[u8]| {
        let path = dir.join(name);
        let mut z = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        put_layout(&mut z, "xl/workbook.xml");
        z.start_file(styles_name, zip::write::SimpleFileOptions::default())
            .unwrap();
        z.write_all(styles).unwrap();
        z.finish().unwrap();
        path
    };
    for spelling in ["XL/STYLES.XML", "xl\\styles.xml"] {
        let found = write("found.xlsx", spelling, &fixture("styles.xml"));
        let parts = read_format_parts(&found, &limits()).unwrap();
        assert_eq!(parts.styles, fixture("styles.xml"), "{spelling}");
        let big = write("big.xlsx", spelling, &vec![b' '; 16 * 1024 * 1024 + 1]);
        assert!(
            matches!(
                read_format_parts(&big, &limits()),
                Err(ImportError::Format(_))
            ),
            "{spelling}"
        );
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// `_rels/.rels` naming the workbook at `workbook`, and that workbook part.
fn put_layout<W: Write + std::io::Seek>(z: &mut zip::ZipWriter<W>, workbook: &str) {
    let opt = zip::write::SimpleFileOptions::default();
    z.start_file("_rels/.rels", opt).unwrap();
    z.write_all(format!(r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="/{workbook}"/></Relationships>"#).as_bytes()).unwrap();
    z.start_file(workbook, opt).unwrap();
    z.write_all(b"<workbook/>").unwrap();
}

/// An xlsx with the layout above (workbook at `workbook`) and `parts`, each `(name, body, pad)`:
/// the body followed by `pad` spaces.
fn format_zip(tag: &str, workbook: &str, parts: &[(&str, &[u8], usize)]) -> std::path::PathBuf {
    let mut z = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let opt = zip::write::SimpleFileOptions::default();
    put_layout(&mut z, workbook);
    for (name, body, pad) in parts {
        z.start_file(*name, opt).unwrap();
        z.write_all(body).unwrap();
        let chunk = vec![b' '; 1 << 20];
        let mut left = *pad;
        while left > 0 {
            let n = left.min(chunk.len());
            z.write_all(&chunk[..n]).unwrap();
            left -= n;
        }
    }
    let p = std::env::temp_dir().join(format!("g7b-fz-{}-{tag}.xlsx", std::process::id()));
    std::fs::write(&p, z.finish().unwrap().into_inner()).unwrap();
    p
}

fn read_parts_of(
    p: std::path::PathBuf,
) -> Result<egret_sheets::import::xlsx_formats::OwnedFormatParts, ImportError> {
    let r = read_format_parts(&p, &limits());
    let _ = std::fs::remove_file(&p);
    r
}

/// QA probe (S4): calamine's part lookup keeps the LAST entry with a key; the formats reader
/// took the first.
#[test]
fn two_case_variants_calamine_keeps_the_last_so_the_big_one_must_be_refused() {
    let zip2 = |first: (&str, usize), second: (&str, usize)| {
        let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let o = zip::write::SimpleFileOptions::default();
        for (n, pad) in [first, second] {
            w.start_file(n, o).unwrap();
            w.write_all(b"<styleSheet>").unwrap();
            let chunk = vec![b' '; 1 << 20];
            let mut left = pad;
            while left > 0 {
                let k = left.min(chunk.len());
                w.write_all(&chunk[..k]).unwrap();
                left -= k;
            }
            w.write_all(b"</styleSheet>").unwrap();
        }
        let p = std::env::temp_dir().join(format!(
            "qa-fmt-{}-{}.xlsx",
            std::process::id(),
            first.0.len() + second.0.len()
        ));
        std::fs::write(&p, w.finish().unwrap().into_inner()).unwrap();
        p
    };
    let p = zip2(("xl/styles.xml", 10), ("XL/Styles.xml", 17 << 20));
    let r = read_format_parts(&p, &Limits::new(100, 200_000));
    let _ = std::fs::remove_file(&p);
    assert!(
        r.is_err(),
        "the part calamine would read (the last, 17 MiB) was not capped; got styles len {:?}",
        r.map(|o| o.parts().styles.len())
    );
}

/// The same, in an otherwise valid file, so only the duplicate can be the reason; small parts
/// too, and any part, not only the two read here.
#[test]
fn two_entries_calamine_sees_as_one_part_are_refused() {
    for (a, b) in [
        ("xl/styles.xml", "XL/Styles.xml"),
        ("xl/theme/theme1.xml", "xl\\theme\\theme1.xml"),
        ("xl/media/a.png", "XL/MEDIA/A.PNG"),
    ] {
        let r = read_parts_of(format_zip(
            "dup",
            "xl/workbook.xml",
            &[(a, b"<x/>", 0), (b, b"<y/>", 0)],
        ));
        assert!(matches!(r, Err(ImportError::Format(_))), "{a} {b}");
    }
    let ok = read_parts_of(format_zip(
        "nodup",
        "xl/workbook.xml",
        &[
            ("xl/styles.xml", b"<x/>", 0),
            ("xl/media/a.png", b"<y/>", 0),
        ],
    ));
    assert_eq!(ok.unwrap().styles, b"<x/>");
}

/// Both parts are counted against one budget, `max_uncompressed`, not one each.
#[test]
fn format_parts_share_one_budget() {
    let lim = Limits::new(1, 200_000);
    assert_eq!(lim.max_uncompressed, 10 << 20);
    let read = |styles: usize, theme: usize| {
        let p = format_zip(
            "budget",
            "xl/workbook.xml",
            &[
                ("xl/styles.xml", b" ", styles),
                ("xl/theme/theme1.xml", b" ", theme),
            ],
        );
        let r = read_format_parts(&p, &lim);
        let _ = std::fs::remove_file(&p);
        r
    };
    assert!(read(6 << 20, 3 << 20).is_ok());
    assert!(matches!(
        read(8 << 20, 3 << 20),
        Err(ImportError::Format(_))
    ));
}

/// Set the encrypted flag of the entry `name` in its local header and the central directory.
fn mark_encrypted(zip: &mut [u8], name: &str) {
    let n = name.as_bytes();
    let mut marked = 0;
    for i in 0..zip.len().saturating_sub(46 + n.len()) {
        let (flags, name_at) = match &zip[i..i + 4] {
            b"PK\x03\x04" => (i + 6, i + 30),
            b"PK\x01\x02" => (i + 8, i + 46),
            _ => continue,
        };
        if &zip[name_at..name_at + n.len()] == n {
            zip[flags] |= 1;
            marked += 1;
        }
    }
    assert_eq!(marked, 2, "{name}");
}

/// An encrypted entry is refused before any part is read, even one this reader never opens:
/// the file is one `read_xlsx` refuses (Y3).
#[test]
fn an_encrypted_entry_anywhere_is_refused() {
    for name in ["xl/media/a.png", "xl/styles.xml"] {
        let p = format_zip(
            "enc",
            "xl/workbook.xml",
            &[("xl/styles.xml", b"<x/>", 0), ("xl/media/a.png", b"png", 0)],
        );
        let mut b = std::fs::read(&p).unwrap();
        mark_encrypted(&mut b, name);
        std::fs::write(&p, b).unwrap();
        let r = read_parts_of(p);
        assert!(matches!(r, Err(ImportError::Format(_))), "{name}: {r:?}");
    }
}

/// At most 10 000 entries (Y4): the cap is on the count, whatever the entries hold.
#[test]
fn more_than_ten_thousand_entries_are_refused() {
    let names: Vec<String> = (0..10_000 - 2)
        .map(|i| format!("xl/media/{i}.bin"))
        .collect();
    let mut parts: Vec<(&str, &[u8], usize)> =
        names.iter().map(|n| (n.as_str(), &b""[..], 0)).collect();
    // The layout adds 2 entries: 10 000 in all.
    assert!(read_parts_of(format_zip("n10000", "xl/workbook.xml", &parts)).is_ok());
    parts.push(("xl/media/one-more.bin", b"", 0));
    let r = read_parts_of(format_zip("n10001", "xl/workbook.xml", &parts));
    assert!(matches!(r, Err(ImportError::Format(_))), "{r:?}");
}

/// The parts are read from the folder `_rels/.rels` names, as calamine reads them, under the
/// same limits.
#[test]
fn format_parts_follow_a_moved_workbook_folder() {
    let ok = read_parts_of(format_zip(
        "moved",
        "zz/book.xml",
        &[
            ("xl/styles.xml", b"<decoy/>", 0),
            ("ZZ/Styles.xml", b"<ss/>", 0),
            ("zz/theme/theme1.xml", b"<th/>", 0),
        ],
    ))
    .unwrap();
    assert_eq!(
        (ok.styles.as_slice(), ok.theme.as_deref()),
        (&b"<ss/>"[..], Some(&b"<th/>"[..]))
    );
    for (name, pad) in [
        ("zz/styles.xml", 16 << 20),
        ("zz/theme/theme1.xml", 4 << 20),
    ] {
        let r = read_parts_of(format_zip("moved-big", "zz/book.xml", &[(name, b" ", pad)]));
        assert!(matches!(r, Err(ImportError::Format(_))), "{name}");
    }
    // Without a package relationship there is no workbook to read formats for.
    let mut z = zip::ZipWriter::new(Cursor::new(Vec::new()));
    z.start_file("xl/styles.xml", zip::write::SimpleFileOptions::default())
        .unwrap();
    z.write_all(b"<ss/>").unwrap();
    let p = std::env::temp_dir().join(format!("g7b-fz-{}-norels.xlsx", std::process::id()));
    std::fs::write(&p, z.finish().unwrap().into_inner()).unwrap();
    assert!(matches!(read_parts_of(p), Err(ImportError::Format(_))));
}

// --- Hostile files --------------------------------------------------------------------------

fn merges(refs: &[String]) -> Vec<u8> {
    let body: String = refs
        .iter()
        .map(|r| format!(r#"<mergeCell ref="{r}"/>"#))
        .collect();
    ws(&format!("<sheetData/><mergeCells>{body}</mergeCells>"))
}

#[test]
fn sheet_sized_merge_is_dropped() {
    let f = mini(&merges(&["A1:XFD1048576".into(), "B2:C3".into()]), (1, 1));
    assert_eq!(f.merges, vec![(1, 1, 2, 2)]);
    assert_eq!(f.losses.merges, 1);
}

#[test]
fn ten_thousand_and_one_merges() {
    let refs: Vec<String> = (1..=MAX_MERGES + 1).map(|i| format!("A{i}:B{i}")).collect();
    let f = mini(&merges(&refs), (1, 1));
    assert_eq!(f.merges.len(), MAX_MERGES);
    assert_eq!(f.losses.merges, 1);
}

#[test]
fn merged_cells_past_200000_in_total_are_dropped() {
    let refs = ["A1:B100000".to_string(), "C1:C2".into(), "D1:D1".into()];
    let f = mini(&merges(&refs), (1, 1));
    assert_eq!(f.merges, vec![(0, 0, 99_999, 1)]);
    assert_eq!(f.losses.merges, 1);
}

#[test]
fn overlapping_merges_keep_the_first() {
    let refs = [
        "B2:C3".to_string(),
        "C3:D4".into(),
        "A1:B2".into(),
        "D1:E1".into(),
        "x".into(),
    ];
    let f = mini(&merges(&refs), (1, 1));
    assert_eq!(f.merges, vec![(1, 1, 2, 2), (0, 3, 0, 4)]);
    assert_eq!(
        f.losses.merges, 3,
        "two overlaps and one unreadable reference"
    );
}

#[test]
fn whole_column_styles_do_not_become_cells() {
    let sheet = ws(
        r#"<cols><col min="1" max="16384" style="1"/></cols><sheetData><row r="2" s="1" customFormat="1"/><row r="3"><c r="B3"><v>1</v></c></row></sheetData>"#,
    );
    let f = mini(&sheet, (100_000, 702));
    assert_eq!(f.cells, vec![(2, 1, 0)], "only the cell the file has");
    assert_eq!(f.styles, vec![bold()]);
}

#[test]
fn huge_cols_span() {
    let sheet = ws(&format!(
        r#"<cols>{}</cols><sheetData/>"#,
        r#"<col min="1" max="4294967295" width="10" customWidth="1" hidden="1" style="1"/>"#
            .repeat(20_000)
    ));
    let t = Instant::now();
    let f = mini(&sheet, (1, 1));
    assert_eq!(f.col_widths.len(), 702, "clipped to the sheet");
    assert_eq!(f.hidden_cols.len(), 702);
    assert!(f.cells.is_empty());
    assert!(t.elapsed() < Duration::from_secs(10), "{:?}", t.elapsed());
}

#[test]
fn one_million_cell_formats_give_values_only() {
    let sheet = ws(r#"<sheetData><row r="1"><c r="A1" s="1"><v>1</v></c></row></sheetData>"#);
    let f = read_with(
        &mini_styles(&"<xf/>".repeat(1_000_000)),
        None,
        &sheet,
        (1, 1),
    );
    assert!(f.losses.unreadable);
    assert_eq!(
        f,
        RawFormats {
            losses: f.losses.clone(),
            ..RawFormats::default()
        }
    );
    // Exactly Excel's limit still reads.
    let f = read_with(
        &mini_styles(&"<xf/>".repeat(65_490 - 2)),
        None,
        &sheet,
        (1, 1),
    );
    assert!(!f.losses.unreadable);
    assert_eq!(at(&f, 0, 0), Some(&bold()));
    let fonts = format!(
        r#"<styleSheet xmlns="{NS}"><fonts>{}</fonts></styleSheet>"#,
        "<font/>".repeat(65_491)
    );
    assert!(
        read_with(fonts.as_bytes(), None, &sheet, (1, 1))
            .losses
            .unreadable
    );
}

#[test]
fn style_index_out_of_range() {
    let styles = format!(
        r#"<styleSheet xmlns="{NS}"><fonts><font/></fonts><cellXfs><xf/><xf fontId="77" fillId="88" borderId="99" numFmtId="4000000000"/></cellXfs></styleSheet>"#
    );
    let sheet = ws(
        r#"<cols><col min="1" max="1" style="4294967295"/></cols><sheetData><row r="1"><c r="A1" s="999"><v>1</v></c><c r="B1" s="x"><v>1</v></c><c r="C1" s="1"><v>1</v></c><c r="D1" s="-1"/></row><row r="2"><c r="A2"><v>1</v></c></row></sheetData>"#,
    );
    let f = read_with(styles.as_bytes(), None, &sheet, (2, 4));
    assert!(f.cells.is_empty(), "{:?}", f.cells);
    assert!(!f.losses.unreadable);
    // A1, B1, D1 and A2 (column style past the list) are dropped; C1 changed.
    assert_eq!(f.losses.dropped, 4, "{:?}", f.losses);
    assert_eq!(f.losses.changed, 1, "{:?}", f.losses);
}

#[test]
fn doctype_is_refused() {
    let sheet = ws(r#"<sheetData><row r="1"><c r="A1" s="1"><v>1</v></c></row></sheetData>"#);
    let styles = String::from_utf8(mini_styles("")).unwrap().replacen(
        "<styleSheet",
        r#"<!DOCTYPE styleSheet [<!ENTITY a "aaaaaaaaaa">]><styleSheet"#,
        1,
    );
    assert!(
        read_with(styles.as_bytes(), None, &sheet, (1, 1))
            .losses
            .unreadable
    );
    let sheet = String::from_utf8(sheet).unwrap().replacen(
        "<worksheet",
        "<!DOCTYPE worksheet><worksheet",
        1,
    );
    assert!(mini(sheet.as_bytes(), (1, 1)).losses.unreadable);
    let theme = String::from_utf8(fixture("theme1.xml")).unwrap().replacen(
        "<a:theme",
        "<!DOCTYPE a:theme><a:theme",
        1,
    );
    let f = read_with(
        &fixture("styles.xml"),
        Some(theme.as_bytes()),
        &fixture("sheet1.xml"),
        (8, 10),
    );
    assert!(f.losses.unreadable);
}

#[test]
fn unknown_entity_is_refused() {
    let sheet = ws(r#"<sheetData/>"#);
    let styles = mini_styles(
        r#"</cellXfs><numFmts><numFmt numFmtId="164" formatCode="&a;"/></numFmts><cellXfs>"#,
    );
    assert!(read_with(&styles, None, &sheet, (1, 1)).losses.unreadable);
    let sheet = ws(
        r#"<sheetData/><conditionalFormatting sqref="A1"><cfRule type="expression" dxfId="0" priority="1"><formula>A1&xxe;</formula></cfRule></conditionalFormatting>"#,
    );
    assert!(mini(&sheet, (1, 1)).losses.unreadable);
    let sheet =
        ws(r#"<sheetData><row r="1"><c r="A1" s="1" t="x&b;"><v>1</v></c></row></sheetData>"#);
    assert!(
        mini(&sheet, (1, 1)).losses.unreadable,
        "in an attribute not otherwise read"
    );
    // The five built-in ones and character references are fine.
    let sheet = ws(
        r#"<sheetData/><conditionalFormatting sqref="A1"><cfRule type="containsText" dxfId="0" priority="1" operator="containsText" text="&lt;&gt;&amp;&apos;&quot;&#65;&#x42;"/></conditionalFormatting>"#,
    );
    let styles = format!(
        r#"<styleSheet xmlns="{NS}"><dxfs><dxf><font><b/></font></dxf></dxfs></styleSheet>"#
    );
    let f = read_with(styles.as_bytes(), None, &sheet, (1, 1));
    assert!(!f.losses.unreadable);
    assert_eq!(
        f.rules[0].when,
        RawWhen::Text {
            op: TextOp::Contains,
            value: "<>&'\"AB".into()
        }
    );
}

#[test]
fn row_and_column_numbers_that_overflow() {
    let sheet = ws(
        r#"<sheetViews><sheetView><pane xSplit="1e300" ySplit="-5" state="frozen"/></sheetView></sheetViews>
<cols><col min="4294967295" max="4294967295" width="10" customWidth="1"/><col min="0" max="3" width="10" customWidth="1"/></cols>
<sheetData>
<row r="99999999999"><c r="A99999999999" s="1"><v>1</v></c><c s="1"><v>1</v></c></row>
<row r="4294967296" ht="1e309" customHeight="1"><c r="A1" s="1"><v>1</v></c></row>
<row r="0"><c r="B1" s="1"><v>1</v></c></row>
<row r="100001" ht="20" customHeight="1" hidden="1"><c r="A100001" s="1"><v>1</v></c></row>
<row r="2"><c r="ZZZZ2" s="1"><v>1</v></c><c r="XFD2" s="1"><v>1</v></c><c r="A0" s="1"><v>1</v></c><c r="AAA2" s="1"><v>1</v></c><c r="C2" s="1"><v>1</v></c></row>
</sheetData>
<mergeCells><mergeCell ref="A1:A99999999999"/><mergeCell ref="A1:ZZZZ1"/><mergeCell ref="A4294967296:B2"/></mergeCells>
<conditionalFormatting sqref="A1:A99999999999 A1:XFD1048576"><cfRule type="containsBlanks" dxfId="0" priority="99999999999999999999"/></conditionalFormatting>"#,
    );
    let styles = String::from_utf8(mini_styles("")).unwrap().replace(
        "</styleSheet>",
        r#"<dxfs><dxf><font><b/></font></dxf></dxfs></styleSheet>"#,
    );
    let f = read_with(styles.as_bytes(), None, &sheet, (100_000, 702));
    assert!(!f.losses.unreadable);
    // A cell under a row number that cannot be read keeps its own reference (A1, B1); of the
    // rest only C2 is in the sheet.
    assert_eq!(
        f.cells,
        vec![(0, 0, 0), (0, 1, 0), (1, 2, 0)],
        "{:?}",
        f.cells
    );
    assert_eq!(f.frozen, (0, 702));
    assert!(f.col_widths.is_empty());
    assert!(f.row_heights.is_empty() && f.hidden_rows.is_empty());
    assert!(f.merges.is_empty());
    assert_eq!(f.losses.merges, 3);
    assert_eq!(f.rules.len(), 1);
    assert_eq!(f.rules[0].ranges, vec![(0, 0, 99_999, 701)]);
}

#[test]
fn deeply_nested_xml() {
    let deep = |n: usize| format!("{}{}", "<x>".repeat(n), "</x>".repeat(n));
    let sheet = ws(&format!("<sheetData>{}</sheetData>", deep(100_000)));
    assert!(mini(&sheet, (1, 1)).losses.unreadable);
    let styles = String::from_utf8(mini_styles(""))
        .unwrap()
        .replace("</styleSheet>", &format!("{}</styleSheet>", deep(100_000)));
    let sheet = ws("<sheetData/>");
    assert!(
        read_with(styles.as_bytes(), None, &sheet, (1, 1))
            .losses
            .unreadable
    );
    // Ordinary nesting reads.
    let sheet = ws(&format!("<sheetData/>{}", deep(50)));
    assert!(!mini(&sheet, (1, 1)).losses.unreadable);
}

#[test]
fn truncated_xml() {
    let sheet = fixture("sheet1.xml");
    let styles = fixture("styles.xml");
    let theme = fixture("theme1.xml");
    let half = &sheet[..sheet.len() / 2];
    assert!(
        read_with(&styles, Some(&theme), half, (8, 10))
            .losses
            .unreadable
    );
    assert!(
        read_with(&styles[..styles.len() / 2], Some(&theme), &sheet, (8, 10))
            .losses
            .unreadable
    );
    assert!(
        read_with(&styles, Some(&theme[..theme.len() / 2]), &sheet, (8, 10))
            .losses
            .unreadable
    );
    // Every cut: no panic, and nothing from a cut document is kept.
    for cut in (0..sheet.len()).step_by(7) {
        let f = read_with(&styles, Some(&theme), &sheet[..cut], (8, 10));
        let empty = f.cells.is_empty() && f.merges.is_empty() && f.rules.is_empty();
        assert!(f.losses.unreadable || empty, "cut at {cut}");
    }
}

#[test]
fn one_event_over_the_cap_is_unreadable() {
    let sheet = ws(&format!(
        r#"<sheetData><row r="1" x="{}"/></sheetData>"#,
        "a".repeat(5 * 1024 * 1024)
    ));
    assert!(mini(&sheet, (1, 1)).losses.unreadable);
    let sheet = ws(&format!(
        r#"<sheetData/><conditionalFormatting sqref="A1"><cfRule type="expression" priority="1"><formula>{}</formula></cfRule></conditionalFormatting>"#,
        "1".repeat(5 * 1024 * 1024)
    ));
    assert!(mini(&sheet, (1, 1)).losses.unreadable);
}

/// Serves `head`, sleeps once, then serves `tail`.
struct SlowAfter {
    data: Cursor<Vec<u8>>,
    at: u64,
    pause: Duration,
    slept: bool,
}

impl Read for SlowAfter {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.fill_buf()?.len().min(buf.len());
        buf[..n].copy_from_slice(&self.data.get_ref()[self.data.position() as usize..][..n]);
        self.consume(n);
        Ok(n)
    }
}

impl BufRead for SlowAfter {
    fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
        if !self.slept && self.data.position() >= self.at {
            std::thread::sleep(self.pause);
            self.slept = true;
        }
        let pos = self.data.position() as usize;
        let end = if self.slept {
            self.data.get_ref().len()
        } else {
            (self.at as usize).max(pos + 1)
        };
        let end = end.min(self.data.get_ref().len());
        Ok(&self.data.get_ref()[pos..end.min(pos + 512)])
    }

    fn consume(&mut self, n: usize) {
        self.data.set_position(self.data.position() + n as u64);
    }
}

#[test]
fn deadline_is_checked_while_reading_formats() {
    let mut limits = limits();
    limits.deadline = Some(Instant::now());
    let parts = FormatParts {
        styles: &mini_styles(""),
        theme: None,
    };
    assert_eq!(
        read_formats(&parts, &ws("<sheetData/>")[..], (1, 1), &limits),
        Err(ImportError::Timeout)
    );
    // The deadline passes in the middle of the sheet: the reader notices it there.
    let rows: String = (1..=20_000)
        .map(|i| format!(r#"<row r="{i}"><c r="A{i}"><v>1</v></c></row>"#))
        .collect();
    let sheet = ws(&format!("<sheetData>{rows}</sheetData>"));
    let reader = SlowAfter {
        data: Cursor::new(sheet),
        at: 200,
        pause: Duration::from_millis(300),
        slept: false,
    };
    limits.deadline = Some(Instant::now() + Duration::from_millis(150));
    assert_eq!(
        read_formats(&parts, reader, (100_000, 1), &limits),
        Err(ImportError::Timeout)
    );
}

/// Plan B5 step 4: seeded byte changes of the fixtures; no panic, none over 2 s. Run with
/// `FUZZ_CASES=50000` under a 1 GiB memory cap (see the B5 report); 2,000 by default.
#[test]
#[ignore = "long: run explicitly"]
fn fuzz_byte_changes() {
    use rand::{rngs::StdRng, Rng, SeedableRng};
    let cases: usize = std::env::var("FUZZ_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(2_000);
    let files = [
        fixture("styles.xml"),
        fixture("theme1.xml"),
        fixture("sheet1.xml"),
    ];
    let mut rng = StdRng::seed_from_u64(0x67b5);
    let mut slowest = Duration::ZERO;
    let mut unreadable = 0;
    for case in 0..cases {
        let mut f = files.clone();
        let which = rng.gen_range(0..3);
        let file = &mut f[which];
        for _ in 0..rng.gen_range(1..=8) {
            let i = rng.gen_range(0..file.len());
            match rng.gen_range(0..4) {
                0 => file[i] = rng.gen(),
                1 => file[i] = b"<>\"'&;:/=0123456789-"[rng.gen_range(0..20)],
                2 => {
                    file.remove(i);
                }
                _ => {
                    let j = rng.gen_range(0..file.len());
                    let chunk: Vec<u8> = file[i.min(j)..i.max(j).min(i.min(j) + 64)].to_vec();
                    let at = rng.gen_range(0..file.len());
                    file.splice(at..at, chunk);
                }
            }
        }
        let t = Instant::now();
        let parts = FormatParts {
            styles: &f[0],
            theme: Some(&f[1]),
        };
        let out = read_formats(&parts, &f[2][..], (8, 10), &limits()).expect("no deadline");
        let took = t.elapsed();
        unreadable += usize::from(out.losses.unreadable);
        slowest = slowest.max(took);
        assert!(took < Duration::from_secs(2), "case {case} took {took:?}");
    }
    eprintln!("fuzz: {cases} cases, {unreadable} unreadable, slowest {slowest:?}");
}
