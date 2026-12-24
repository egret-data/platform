//! XLSX reading (spec §5.2, §5.3): values only, zip-bomb guard, streamed cells.
//!
//! Order of work, so nothing large is built before it is known to fit:
//! 1. size cap and content sniff (a CFB `.xls` or encrypted file never reaches the zip reader);
//! 2. every zip entry is inflated into a counting sink under `max_uncompressed` (declared sizes
//!    are not trusted); the workbook part must be `xl/workbook.xml` (`.xlsb`/`.ods` refused);
//! 3. calamine streams the chosen sheet's cells (`worksheet_cells_reader`, never
//!    `worksheet_range`, which allocates the declared dimension) into a [`Builder`] that counts
//!    against the cell and grid limits.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufReader, Read};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;

use calamine::{DataRef, Reader, SheetType, SheetVisible, Xlsx};
use chrono::{Duration, NaiveDate, NaiveDateTime};
use quick_xml::events::{BytesStart, Event};

use super::{
    sniff, text_cell, Builder, Format, ImportError, ImportSheetInfo, ImportWarning,
    ImportWarningCode, Limits, RawCell, RawSheet,
};

/// Zip entries an xlsx may hold.
pub(super) const MAX_ZIP_ENTRIES: usize = 10_000;
/// Cells between deadline checks.
const CHECK_EVERY: u64 = 4096;
/// `xl/styles.xml`, unpacked: calamine loads it too, so it is held to this even when not read.
const MAX_STYLES_PART: u64 = 16 * 1024 * 1024;
/// `xl/workbook.xml`, its rels and `xl/theme/theme1.xml`, unpacked.
const MAX_SMALL_PART: u64 = 4 * 1024 * 1024;
/// `xl/sharedStrings.xml`, unpacked: calamine holds every shared string in memory at once.
const MAX_SHARED_STRINGS_PART: u64 = 128 * 1024 * 1024;
/// Bytes inflated per read in the guard pass.
pub(super) const INFLATE_BUF: usize = 64 * 1024;

fn fmt<E>(_: E) -> ImportError {
    ImportError::format()
}

pub fn read_xlsx(
    path: &Path,
    sheet: Option<&str>,
    limits: &Limits,
) -> Result<(Vec<ImportSheetInfo>, RawSheet), ImportError> {
    let len = std::fs::metadata(path).map_err(fmt)?.len();
    if len > limits.max_bytes {
        return Err(ImportError::TooLarge {
            bytes: len,
            limit: limits.max_bytes,
        });
    }
    let mut head = [0u8; 8];
    let n = read_head(path, &mut head)?;
    if sniff(&head[..n]).map_err(fmt)? != Format::Xlsx {
        return Err(ImportError::format());
    }
    let parts = guard_zip(path, limits)?;
    limits.check_deadline()?;
    match catch_unwind(AssertUnwindSafe(|| read_inner(path, sheet, limits, &parts))) {
        Ok(r) => r,
        Err(_) => Err(ImportError::format()),
    }
}

fn read_head(path: &Path, head: &mut [u8]) -> Result<usize, ImportError> {
    let mut f = File::open(path).map_err(fmt)?;
    let mut n = 0;
    while n < head.len() {
        match f.read(&mut head[n..]).map_err(fmt)? {
            0 => break,
            k => n += k,
        }
    }
    Ok(n)
}

/// Small parts kept from the guard pass.
#[derive(Default)]
struct Parts {
    workbook: Vec<u8>,
    rels: Vec<u8>,
    styles: Vec<u8>,
}

/// The key calamine finds a part by: the entry's raw name bytes, ASCII-lowercased, with `\` read
/// as `/` (calamine `utils::normalize_zip_path`, which indexes the archive with it). It strips
/// nothing else: `./xl/styles.xml` and `/xl/styles.xml` are other parts to calamine, so they are
/// other parts here. Every place that compares or looks up a part name goes through this.
pub(super) fn part_key(raw: &[u8]) -> Vec<u8> {
    raw.iter()
        .map(|&b| {
            if b == b'\\' {
                b'/'
            } else {
                b.to_ascii_lowercase()
            }
        })
        .collect()
}

/// The most a part may unpack to; `None`: only counted against the file's budget. `key` is a
/// [`part_key`].
pub(super) fn part_limit(key: &[u8]) -> Option<u64> {
    match key {
        b"xl/styles.xml" => Some(MAX_STYLES_PART),
        b"xl/sharedstrings.xml" => Some(MAX_SHARED_STRINGS_PART),
        b"xl/workbook.xml" | b"xl/_rels/workbook.xml.rels" | b"xl/theme/theme1.xml" => {
            Some(MAX_SMALL_PART)
        }
        _ => None,
    }
}

/// Inflate one entry, counting the bytes really read (the declared size is not trusted): refused
/// once they pass `budget` or the part's `limit`, before any of them are kept. Returns the bytes
/// read and, when `keep`, the part itself.
pub(super) fn inflate(
    entry: &mut impl Read,
    buf: &mut [u8],
    budget: u64,
    limit: Option<u64>,
    keep: bool,
    limits: &Limits,
) -> Result<(u64, Vec<u8>), ImportError> {
    let cap = limit.map_or(budget, |l| l.min(budget));
    let mut kept = Vec::new();
    let mut total: u64 = 0;
    let mut chunks: u64 = 0;
    loop {
        let n = entry.read(buf).map_err(fmt)?;
        if n == 0 {
            return Ok((total, kept));
        }
        total += n as u64;
        if total > cap {
            return Err(ImportError::format());
        }
        if keep {
            kept.extend_from_slice(&buf[..n]);
        }
        chunks += 1;
        if chunks.is_multiple_of(64) {
            limits.check_deadline()?;
        }
    }
}

/// Inflate every entry under the byte budget; keep the small parts this module reads itself.
fn guard_zip(path: &Path, limits: &Limits) -> Result<Parts, ImportError> {
    let file = File::open(path).map_err(fmt)?;
    let mut zip = zip::ZipArchive::new(BufReader::new(file)).map_err(fmt)?;
    // Two entries that calamine sees as one part (it keeps the last) would let the first escape
    // the cap of the second. Refuse them, whatever their case or slashes.
    if zip.is_empty() || zip.len() > MAX_ZIP_ENTRIES || zip.has_duplicate_names() {
        return Err(ImportError::format());
    }
    let mut keys = HashSet::with_capacity(zip.len());
    if !zip.file_names_raw().all(|n| keys.insert(part_key(n))) {
        return Err(ImportError::format());
    }
    let mut budget = limits.max_uncompressed;
    let mut parts = Parts::default();
    let mut has_workbook = false;
    let mut buf = vec![0u8; INFLATE_BUF];
    for i in 0..zip.len() {
        limits.check_deadline()?;
        let mut entry = zip.by_index(i).map_err(fmt)?;
        if entry.encrypted() {
            return Err(ImportError::format());
        }
        if entry.is_dir() {
            continue;
        }
        let key = part_key(entry.name_raw());
        let slot = match key.as_slice() {
            b"xl/workbook.xml" => {
                has_workbook = true;
                Some(&mut parts.workbook)
            }
            b"xl/_rels/workbook.xml.rels" => Some(&mut parts.rels),
            b"xl/styles.xml" => Some(&mut parts.styles),
            _ => None,
        };
        let (total, kept) = inflate(
            &mut entry,
            &mut buf,
            budget,
            part_limit(&key),
            slot.is_some(),
            limits,
        )?;
        budget -= total;
        if let Some(s) = slot {
            *s = kept;
        }
    }
    if !has_workbook {
        return Err(ImportError::format());
    }
    Ok(parts)
}

fn read_inner(
    path: &Path,
    sheet: Option<&str>,
    limits: &Limits,
    parts: &Parts,
) -> Result<(Vec<ImportSheetInfo>, RawSheet), ImportError> {
    let file = File::open(path).map_err(fmt)?;
    let mut wb: Xlsx<BufReader<File>> = Xlsx::new(BufReader::new(file)).map_err(fmt)?;
    let is_1904 = wb.has_1904_epoch();
    let metas: Vec<calamine::Sheet> = wb
        .sheets_metadata()
        .iter()
        .filter(|s| s.typ == SheetType::WorkSheet)
        .cloned()
        .collect();
    let chosen = match sheet {
        Some(name) => metas.iter().find(|m| m.name == name),
        None => metas.iter().find(|m| m.visible == SheetVisible::Visible),
    }
    .cloned()
    .ok_or_else(ImportError::format)?;
    let hidden = chosen.visible != SheetVisible::Visible;

    // Percent formats are not exposed by calamine: read them from the styles and the sheet XML.
    let percent_xfs = percent_styles(&parts.styles);
    let percent_cells = if percent_xfs.is_empty() {
        HashMap::new()
    } else {
        match sheet_path(&parts.workbook, &parts.rels, &chosen.name) {
            Some(p) => percent_cells(path, &p, &percent_xfs, limits)?,
            None => HashMap::new(),
        }
    };

    let mut warnings = Vec::new();
    // Formulas → cached values (O6): one pass to tell the user.
    {
        let mut reader = wb.worksheet_cells_reader(&chosen.name).map_err(fmt)?;
        let mut seen: u64 = 0;
        while let Some(cell) = reader.next_formula().map_err(fmt)? {
            seen += 1;
            if seen.is_multiple_of(CHECK_EVERY) {
                limits.check_deadline()?;
            }
            if !cell.get_value().is_empty() {
                warnings.push(ImportWarning {
                    code: ImportWarningCode::FormulasAsValues,
                    message: "Formulas were imported as their last calculated values.".into(),
                    column: None,
                    count: None,
                });
                break;
            }
        }
    }

    let mut b = Builder::new(limits);
    let mut fake_leap: u64 = 0;
    {
        let mut reader = wb.worksheet_cells_reader(&chosen.name).map_err(fmt)?;
        let mut seen: u64 = 0;
        while let Some(cell) = reader.next_cell().map_err(fmt)? {
            seen += 1;
            if seen.is_multiple_of(CHECK_EVERY) {
                limits.check_deadline()?;
            }
            let (row, col) = cell.get_position();
            let mut cut = 0;
            let raw = match cell.get_value() {
                DataRef::Int(i) => {
                    RawCell::Number(*i as f64, percent_cells.get(&(row, col)).cloned())
                }
                DataRef::Float(f) if f.is_finite() => {
                    RawCell::Number(*f, percent_cells.get(&(row, col)).cloned())
                }
                DataRef::Float(_) => RawCell::Error("#NUM!".into()),
                DataRef::String(s) => text_cell(s, &mut cut),
                DataRef::SharedString(s) => text_cell(s, &mut cut),
                DataRef::Bool(v) => RawCell::Bool(*v),
                DataRef::DateTime(dt) if dt.is_datetime() => {
                    serial_to_cell(dt.as_f64(), is_1904, &mut fake_leap)
                }
                DataRef::DateTime(dt) => RawCell::Number(dt.as_f64(), None),
                DataRef::DateTimeIso(s) => iso_cell(s, &mut cut),
                DataRef::DurationIso(s) => text_cell(s, &mut cut),
                DataRef::Error(e) => RawCell::Error(e.to_string()),
                DataRef::Empty => RawCell::Empty,
            };
            b.note_truncated(col, cut);
            b.put(row, col, raw);
        }
    }

    // Merged cells: the top-left value only.
    if let Ok(regions) = wb.merge_cells_by_sheet_name(&chosen.name) {
        if !regions.is_empty() {
            let rows = u32::try_from(b.stored_rows()).unwrap_or(u32::MAX);
            let mut work: u64 = 0;
            for d in &regions {
                let (r0, c0) = d.start;
                let (r1, c1) = d.end;
                for r in r0..=r1.min(rows.saturating_sub(1)) {
                    for c in
                        c0..=c1.min(u32::try_from(b.width).unwrap_or(u32::MAX).saturating_sub(1))
                    {
                        work += 1;
                        if work.is_multiple_of(CHECK_EVERY) {
                            limits.check_deadline()?;
                        }
                        if (r, c) != (r0, c0) && b.stored(r, c) {
                            b.clear(r, c);
                        }
                    }
                }
            }
            warnings.push(ImportWarning {
                code: ImportWarningCode::MergedCells,
                message: "Merged cells were split; each keeps its value in the top-left cell."
                    .into(),
                column: None,
                count: Some(regions.len() as u64),
            });
        }
    }
    if fake_leap > 0 {
        warnings.push(ImportWarning {
            code: ImportWarningCode::FakeLeapDay,
            message: "1900-02-29 does not exist; those cells show #VALUE!.".into(),
            column: None,
            count: Some(fake_leap),
        });
    }
    let (total_rows, width) = (b.total_rows, b.width);
    limits.check_deadline()?;
    let raw = b.finish(chosen.name.clone(), hidden, Format::Xlsx, warnings)?;

    let mut infos = Vec::with_capacity(metas.len());
    for m in &metas {
        let (rows, cols) = if m.name == chosen.name {
            (total_rows, width)
        } else {
            wb.worksheet_cells_reader(&m.name)
                .ok()
                .map(|r| {
                    let d = r.dimensions();
                    (
                        u64::from(d.end.0.saturating_sub(d.start.0)) + 1,
                        u64::from(d.end.1.saturating_sub(d.start.1)) + 1,
                    )
                })
                .unwrap_or((0, 0))
        };
        infos.push(ImportSheetInfo {
            name: m.name.clone(),
            rows,
            cols,
            hidden: m.visible != SheetVisible::Visible,
        });
    }
    Ok((infos, raw))
}

/// An Excel serial date as a cell. 1900 system: serial 60 is the 1900-02-29 that never existed
/// (`#VALUE!`, counted in `fake_leap`); serials below 60 are one day later than the epoch
/// arithmetic gives. 1904 system: days since 1904-01-01 (negative back to 1900-01-01).
pub fn serial_to_cell(v: f64, is_1904: bool, fake_leap: &mut u64) -> RawCell {
    let min = if is_1904 { -1462.0 } else { 0.0 };
    if !v.is_finite() || v < min || v >= 2_958_466.0 {
        return RawCell::Number(v, None);
    }
    let days = v.floor();
    let day = days as i64;
    let base = if is_1904 {
        NaiveDate::from_ymd_opt(1904, 1, 1)
    } else if day == 60 {
        *fake_leap += 1;
        return RawCell::Error("#VALUE!".into());
    } else if day < 60 {
        NaiveDate::from_ymd_opt(1899, 12, 31)
    } else {
        NaiveDate::from_ymd_opt(1899, 12, 30)
    };
    let Some(base) = base.and_then(|d| d.and_hms_opt(0, 0, 0)) else {
        return RawCell::Number(v, None);
    };
    let ms = ((v - days) * 86_400_000.0).round() as i64;
    match base
        .checked_add_signed(Duration::days(day))
        .and_then(|d| d.checked_add_signed(Duration::milliseconds(ms)))
    {
        Some(dt) => RawCell::Date(dt, ms != 0),
        None => RawCell::Number(v, None),
    }
}

/// An ISO date/time string (strict-OOXML files): a date cell, else text.
fn iso_cell(s: &str, cut: &mut u64) -> RawCell {
    if let Ok(d) = NaiveDate::parse_from_str(s, "%Y-%m-%d") {
        if let Some(dt) = d.and_hms_opt(0, 0, 0) {
            return RawCell::Date(dt, false);
        }
    }
    for f in [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%dT%H:%M",
    ] {
        if let Ok(dt) = NaiveDateTime::parse_from_str(s, f) {
            return RawCell::Date(dt, true);
        }
    }
    text_cell(s, cut)
}

/// An attribute's unescaped value (raw if it does not unescape).
fn attr(e: &BytesStart<'_>, name: &str) -> Option<String> {
    e.attributes()
        .flatten()
        .find(|a| a.key.local_name().as_ref() == name)
        .map(
            |a| match a.normalized_value(quick_xml::XmlVersion::Implicit1_0) {
                Ok(v) => v.into_owned(),
                Err(_) => a.value.into_owned(),
            },
        )
}

/// Whether a number format code shows a percent: a `%` outside quotes and escapes.
pub fn is_percent_format(code: &str) -> bool {
    let mut quoted = false;
    let mut escaped = false;
    for ch in code.chars() {
        match ch {
            _ if escaped => escaped = false,
            '\\' | '_' => escaped = true,
            '"' => quoted = !quoted,
            ';' if !quoted => return false, // the first (positive) section decides
            '%' if !quoted => return true,
            _ => {}
        }
    }
    false
}

/// `cellXfs` index → number format code, for the styles that show a percent.
fn percent_styles(styles: &[u8]) -> HashMap<u32, String> {
    let mut custom: HashMap<u32, String> = HashMap::new();
    let mut out = HashMap::new();
    let mut reader = quick_xml::Reader::from_reader(styles);
    let mut buf = Vec::new();
    let mut in_xfs = false;
    let mut index: u32 = 0;
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => match e.local_name().as_ref() {
                "numFmt" => {
                    let id = attr(&e, "numFmtId").and_then(|v| v.parse().ok());
                    if let (Some(id), Some(code)) = (id, attr(&e, "formatCode")) {
                        custom.insert(id, code);
                    }
                }
                "cellXfs" => {
                    in_xfs = true;
                    index = 0;
                }
                "xf" if in_xfs => {
                    let id: u32 = attr(&e, "numFmtId")
                        .and_then(|v| v.parse().ok())
                        .unwrap_or(0);
                    let code = match id {
                        9 => Some("0%".to_string()),
                        10 => Some("0.00%".to_string()),
                        _ => custom.get(&id).filter(|c| is_percent_format(c)).cloned(),
                    };
                    if let Some(code) = code {
                        out.insert(index, code);
                    }
                    index = index.saturating_add(1);
                }
                _ => {}
            },
            Ok(Event::End(e)) if e.local_name().as_ref() == "cellXfs" => in_xfs = false,
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    out
}

/// The zip path of a sheet, through `workbook.xml` and its relationships.
fn sheet_path(workbook: &[u8], rels: &[u8], name: &str) -> Option<String> {
    let mut rid = None;
    let mut reader = quick_xml::Reader::from_reader(workbook);
    let mut buf = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) if e.local_name().as_ref() == "sheet" => {
                if attr(&e, "name").as_deref() == Some(name) {
                    rid = attr(&e, "id");
                    break;
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    let rid = rid?;
    let mut reader = quick_xml::Reader::from_reader(rels);
    loop {
        buf.clear();
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) | Ok(Event::Empty(e))
                if e.local_name().as_ref() == "Relationship"
                    && attr(&e, "Id").as_deref() == Some(rid.as_str()) =>
            {
                let target = attr(&e, "Target")?;
                return Some(match target.strip_prefix('/') {
                    Some(abs) => abs.to_string(),
                    None => format!("xl/{target}"),
                });
            }
            Ok(Event::Eof) | Err(_) => return None,
            _ => {}
        }
    }
}

/// `A1`-style reference → zero-based (row, col).
fn parse_ref(r: &[u8]) -> Option<(u32, u32)> {
    let split = r.iter().position(|b| b.is_ascii_digit())?;
    let (letters, digits) = r.split_at(split);
    if letters.is_empty() || letters.len() > 3 {
        return None;
    }
    let mut col: u32 = 0;
    for l in letters {
        if !l.is_ascii_alphabetic() {
            return None;
        }
        col = col * 26 + u32::from(l.to_ascii_uppercase() - b'A' + 1);
    }
    let row: u32 = std::str::from_utf8(digits).ok()?.parse().ok()?;
    Some((row.checked_sub(1)?, col - 1))
}

/// Positions of the sheet's cells whose style shows a percent, with the format code. Bounded by
/// [`Limits::max_slots`] entries; past that, cells simply get no percent format.
fn percent_cells(
    path: &Path,
    sheet: &str,
    xfs: &HashMap<u32, String>,
    limits: &Limits,
) -> Result<HashMap<(u32, u32), String>, ImportError> {
    let file = File::open(path).map_err(fmt)?;
    let mut zip = zip::ZipArchive::new(BufReader::new(file)).map_err(fmt)?;
    // Found the way calamine finds it, so the part read here is the one it reads.
    let want = part_key(sheet.as_bytes());
    let Some(index) = zip.file_names_raw().position(|n| part_key(n) == want) else {
        return Ok(HashMap::new());
    };
    let Ok(entry) = zip.by_index(index) else {
        return Ok(HashMap::new());
    };
    let mut reader = quick_xml::Reader::from_reader(BufReader::new(entry));
    let mut buf = Vec::new();
    let mut out = HashMap::new();
    let (mut row, mut col): (u32, u32) = (0, 0);
    let mut seen: u64 = 0;
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => match e.local_name().as_ref() {
                "row" => {
                    if let Some(r) = attr(&e, "r").and_then(|v| v.parse::<u32>().ok()) {
                        row = r.saturating_sub(1);
                    }
                    col = 0;
                }
                "c" => {
                    seen += 1;
                    if seen.is_multiple_of(CHECK_EVERY) {
                        limits.check_deadline()?;
                    }
                    let pos = attr(&e, "r")
                        .and_then(|r| parse_ref(r.as_bytes()))
                        .unwrap_or((row, col));
                    col = pos.1.saturating_add(1);
                    let xf = attr(&e, "s").and_then(|v| v.parse::<u32>().ok());
                    if let Some(code) = xf.and_then(|x| xfs.get(&x)) {
                        if (out.len() as u64) < limits.max_slots() {
                            out.insert(pos, code.clone());
                        }
                    }
                }
                _ => {}
            },
            Ok(Event::End(e)) if e.local_name().as_ref() == "row" => {
                row = row.saturating_add(1);
                col = 0;
            }
            Ok(Event::Eof) => break,
            Err(_) => return Err(ImportError::format()),
            _ => {}
        }
        buf.clear();
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Serves `len` spaces and counts what it served.
    struct Spaces {
        left: u64,
        served: u64,
    }
    impl Read for Spaces {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = (buf.len() as u64).min(self.left) as usize;
            buf[..n].fill(b' ');
            self.left -= n as u64;
            self.served += n as u64;
            Ok(n)
        }
    }

    fn spaces(len: u64) -> Spaces {
        Spaces {
            left: len,
            served: 0,
        }
    }

    const BIG_BUDGET: u64 = 1000 * 1024 * 1024;

    #[test]
    fn oversized_styles_part_stops_inflating_at_the_limit_plus_one_buffer() {
        let lim = Limits::new(100, 200_000);
        let mut buf = vec![0u8; INFLATE_BUF];
        let mut e = spaces(64 * 1024 * 1024);
        let limit = part_limit(b"xl/styles.xml");
        assert_eq!(limit, Some(MAX_STYLES_PART));
        let r = inflate(&mut e, &mut buf, BIG_BUDGET, limit, true, &lim);
        assert_eq!(r.err(), Some(ImportError::format()));
        assert!(
            e.served <= MAX_STYLES_PART + INFLATE_BUF as u64,
            "inflated {} bytes",
            e.served
        );
    }

    #[test]
    fn a_part_at_its_limit_is_kept_whole_and_one_byte_more_is_refused() {
        let lim = Limits::new(100, 200_000);
        let mut buf = vec![0u8; INFLATE_BUF];
        for (name, max) in [
            (&b"xl/styles.xml"[..], MAX_STYLES_PART),
            (&b"xl/workbook.xml"[..], MAX_SMALL_PART),
            (&b"xl/_rels/workbook.xml.rels"[..], MAX_SMALL_PART),
            (&b"xl/theme/theme1.xml"[..], MAX_SMALL_PART),
            (&b"xl/sharedstrings.xml"[..], MAX_SHARED_STRINGS_PART),
        ] {
            let (total, kept) = inflate(
                &mut spaces(max),
                &mut buf,
                BIG_BUDGET,
                part_limit(name),
                true,
                &lim,
            )
            .unwrap();
            assert_eq!((total, kept.len() as u64), (max, max), "{name:?}");
            let r = inflate(
                &mut spaces(max + 1),
                &mut buf,
                BIG_BUDGET,
                part_limit(name),
                true,
                &lim,
            );
            assert_eq!(r.err(), Some(ImportError::format()), "{name:?}");
        }
    }

    #[test]
    fn other_parts_are_counted_not_kept_and_the_budget_still_holds() {
        let lim = Limits::new(100, 200_000);
        let mut buf = vec![0u8; INFLATE_BUF];
        assert_eq!(part_limit(b"xl/media/image1.png"), None);
        assert_eq!(part_limit(b"xl/worksheets/sheet1.xml"), None);
        let (total, kept) = inflate(
            &mut spaces(32 << 20),
            &mut buf,
            BIG_BUDGET,
            None,
            false,
            &lim,
        )
        .unwrap();
        assert_eq!((total, kept.len()), (32 << 20, 0));
        let r = inflate(&mut spaces(1001), &mut buf, 1000, None, false, &lim);
        assert_eq!(r.err(), Some(ImportError::format()));
        // The smaller of the part limit and what is left of the budget applies.
        let r = inflate(
            &mut spaces(1001),
            &mut buf,
            1000,
            Some(MAX_STYLES_PART),
            true,
            &lim,
        );
        assert_eq!(r.err(), Some(ImportError::format()));
    }

    /// Three tiny kept parts plus a look-alike of `kept` renamed in place to it.
    fn zip_with_duplicate(kept: &str) -> std::path::PathBuf {
        use std::io::{Cursor, Write};
        let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let o = zip::write::SimpleFileOptions::default();
        let look_alike = format!("{}Z", &kept[..kept.len() - 1]);
        for name in [
            "xl/workbook.xml",
            "xl/_rels/workbook.xml.rels",
            "xl/styles.xml",
        ] {
            w.start_file(name, o).unwrap();
            w.write_all(b"<x/>").unwrap();
        }
        w.start_file(look_alike.as_str(), o).unwrap();
        w.write_all(b"<y/>").unwrap();
        let mut b = w.finish().unwrap().into_inner();
        let (from, to) = (look_alike.as_bytes(), kept.as_bytes());
        for i in 0..=b.len() - from.len() {
            if &b[i..i + from.len()] == from {
                b[i..i + to.len()].copy_from_slice(to);
            }
        }
        let p = std::env::temp_dir().join(format!(
            "egret-b0-dup-{}-{}",
            std::process::id(),
            kept.replace('/', "_")
        ));
        std::fs::write(&p, b).unwrap();
        p
    }

    #[test]
    fn a_second_entry_with_a_kept_name_is_refused_by_the_guard() {
        let lim = Limits::new(100, 200_000);
        for kept in [
            "xl/styles.xml",
            "xl/workbook.xml",
            "xl/_rels/workbook.xml.rels",
        ] {
            let p = zip_with_duplicate(kept);
            let r = guard_zip(&p, &lim);
            let _ = std::fs::remove_file(&p);
            assert_eq!(r.err(), Some(ImportError::format()), "{kept}");
        }
    }

    /// A zip of `(name, inflated size)` parts, each filled with spaces; `xl/workbook.xml` is added
    /// when no entry is named like it. Names are written as given, case and slashes included.
    fn zip_of(tag: &str, parts: &[(&str, usize)]) -> std::path::PathBuf {
        use std::io::{Cursor, Write};
        let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let o = zip::write::SimpleFileOptions::default();
        let mut has_workbook = false;
        for (name, size) in parts {
            has_workbook |= name
                .replace('\\', "/")
                .eq_ignore_ascii_case("xl/workbook.xml");
            w.start_file(*name, o).unwrap();
            let chunk = vec![b' '; 1 << 20];
            let mut left = *size;
            while left > 0 {
                let n = left.min(chunk.len());
                w.write_all(&chunk[..n]).unwrap();
                left -= n;
            }
        }
        if !has_workbook {
            w.start_file("xl/workbook.xml", o).unwrap();
            w.write_all(b"<x/>").unwrap();
        }
        let b = w.finish().unwrap().into_inner();
        let p = std::env::temp_dir().join(format!(
            "egret-parts-{}-{}",
            std::process::id(),
            tag.replace(['/', '\\'], "_")
        ));
        std::fs::write(&p, b).unwrap();
        p
    }

    fn guard(tag: &str, parts: &[(&str, usize)], lim: &Limits) -> Result<Parts, ImportError> {
        let p = zip_of(tag, parts);
        let r = guard_zip(&p, lim);
        let _ = std::fs::remove_file(&p);
        r
    }

    #[test]
    fn part_key_matches_what_calamine_looks_up() {
        assert_eq!(part_key(b"XL\\Styles.XML"), b"xl/styles.xml");
        assert_eq!(
            part_key(b"xl/_rels/workbook.xml.rels"),
            b"xl/_rels/workbook.xml.rels"
        );
        // Only ASCII is folded, and nothing is stripped: calamine does neither.
        assert_eq!(
            part_key("xl/\u{c9}.xml".as_bytes()),
            "xl/\u{c9}.xml".as_bytes()
        );
        assert_ne!(part_key(b"./xl/styles.xml"), part_key(b"xl/styles.xml"));
        assert_ne!(part_key(b"/xl/styles.xml"), part_key(b"xl/styles.xml"));
    }

    #[test]
    fn styles_over_its_cap_is_refused_in_every_spelling() {
        let lim = Limits::new(100, 200_000);
        let over = MAX_STYLES_PART as usize + 1;
        for name in [
            "xl/styles.xml",
            "XL/STYLES.XML",
            "Xl/Styles.xml",
            "xl\\styles.xml",
            "XL\\Styles.XML",
        ] {
            let r = guard("styles", &[(name, over)], &lim);
            assert_eq!(r.err(), Some(ImportError::format()), "{name}");
        }
    }

    #[test]
    fn shared_strings_over_its_cap_is_refused_in_another_case() {
        let lim = Limits::new(200, 200_000);
        let over = MAX_SHARED_STRINGS_PART as usize + 1;
        for name in [
            "xl/sharedStrings.xml",
            "xl/sharedstrings.xml",
            "XL\\SHAREDSTRINGS.XML",
        ] {
            let r = guard("sst", &[(name, over)], &lim);
            assert_eq!(r.err(), Some(ImportError::format()), "{name}");
        }
        // At the cap it passes: the refusal is the size, not the name.
        let r = guard(
            "sst-ok",
            &[("XL/sharedStrings.XML", MAX_SHARED_STRINGS_PART as usize)],
            &lim,
        );
        assert!(r.is_ok());
    }

    #[test]
    fn an_oversized_small_part_in_another_case_is_refused() {
        let lim = Limits::new(100, 200_000);
        let over = MAX_SMALL_PART as usize + 1;
        for name in [
            "XL/WORKBOOK.XML",
            "xl\\_rels\\workbook.xml.rels",
            "XL/Theme/Theme1.xml",
        ] {
            let r = guard("small", &[(name, over)], &lim);
            assert_eq!(r.err(), Some(ImportError::format()), "{name}");
        }
    }

    #[test]
    fn a_workbook_part_in_another_case_still_counts_as_the_workbook() {
        let lim = Limits::new(100, 200_000);
        let r = guard("wb", &[("XL\\Workbook.xml", 10)], &lim).unwrap();
        assert_eq!(r.workbook.len(), 10);
    }

    #[test]
    fn two_entries_that_differ_only_in_case_or_slashes_are_refused() {
        let lim = Limits::new(100, 200_000);
        for pair in [
            ["xl/styles.xml", "XL/Styles.xml"],
            ["xl/styles.xml", "xl\\styles.xml"],
            ["xl/media/a.png", "XL/MEDIA/A.PNG"],
        ] {
            let r = guard("dup", &[(pair[0], 4), (pair[1], 4)], &lim);
            assert_eq!(r.err(), Some(ImportError::format()), "{pair:?}");
        }
        // Different parts are fine.
        assert!(guard(
            "nodup",
            &[("xl/styles.xml", 4), ("xl/media/a.png", 4)],
            &lim
        )
        .is_ok());
    }

    #[test]
    fn the_budget_is_spent_across_parts_not_per_part() {
        let mut lim = Limits::new(100, 200_000);
        lim.max_uncompressed = 3 << 20;
        let part = 1_200_000;
        let r = guard(
            "budget",
            &[("xl/a.bin", part), ("xl/b.bin", part), ("xl/c.bin", part)],
            &lim,
        );
        assert_eq!(r.err(), Some(ImportError::format()));
        let r = guard("budget-ok", &[("xl/a.bin", part), ("xl/b.bin", part)], &lim);
        assert!(r.is_ok());
    }

    #[test]
    fn the_sheet_part_is_found_the_way_calamine_finds_it() {
        let lim = Limits::new(100, 200_000);
        let sheet = br#"<worksheet><sheetData><row r="1"><c r="A1" s="1"><v>0.5</v></c></row></sheetData></worksheet>"#;
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let o = zip::write::SimpleFileOptions::default();
        w.start_file("XL\\Worksheets\\Sheet1.XML", o).unwrap();
        std::io::Write::write_all(&mut w, sheet).unwrap();
        let b = w.finish().unwrap().into_inner();
        let p = std::env::temp_dir().join(format!("egret-parts-sheet-{}", std::process::id()));
        std::fs::write(&p, b).unwrap();
        let xfs = HashMap::from([(1u32, "0%".to_string())]);
        let r = percent_cells(&p, "xl/worksheets/sheet1.xml", &xfs, &lim);
        let _ = std::fs::remove_file(&p);
        assert_eq!(r.unwrap().get(&(0, 0)).map(String::as_str), Some("0%"));
    }

    #[test]
    fn percent_formats() {
        assert!(is_percent_format("0%"));
        assert!(is_percent_format("0.0%"));
        assert!(!is_percent_format("\"%\"0"));
        assert!(!is_percent_format("0\\%"));
        assert!(!is_percent_format("#,##0"));
    }

    #[test]
    fn refs() {
        assert_eq!(parse_ref(b"A1"), Some((0, 0)));
        assert_eq!(parse_ref(b"AB12"), Some((11, 27)));
        assert_eq!(parse_ref(b"A0"), None);
        assert_eq!(parse_ref(b"1"), None);
        assert_eq!(parse_ref(b"ABCD1"), None);
    }

    #[test]
    fn serials() {
        let mut f = 0;
        let d = |y, m, dd| {
            RawCell::Date(
                NaiveDate::from_ymd_opt(y, m, dd)
                    .unwrap()
                    .and_hms_opt(0, 0, 0)
                    .unwrap(),
                false,
            )
        };
        assert_eq!(serial_to_cell(1.0, false, &mut f), d(1900, 1, 1));
        assert_eq!(serial_to_cell(59.0, false, &mut f), d(1900, 2, 28));
        assert_eq!(serial_to_cell(61.0, false, &mut f), d(1900, 3, 1));
        assert_eq!(serial_to_cell(45350.0, false, &mut f), d(2024, 2, 28));
        assert_eq!(serial_to_cell(0.0, true, &mut f), d(1904, 1, 1));
        assert_eq!(f, 0);
        assert_eq!(
            serial_to_cell(60.0, false, &mut f),
            RawCell::Error("#VALUE!".into())
        );
        assert_eq!(f, 1);
        assert!(matches!(
            serial_to_cell(-1.0, false, &mut f),
            RawCell::Number(..)
        ));
        assert!(matches!(
            serial_to_cell(f64::NAN, false, &mut f),
            RawCell::Number(..)
        ));
    }
}
