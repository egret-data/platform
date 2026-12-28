//! XLSX reading (spec §5.2, §5.3): values, and formats when asked (G7b), zip-bomb guard, streamed
//! cells.
//!
//! Order of work, so nothing large is built before it is known to fit:
//! 1. size cap and content sniff (a CFB `.xls` or encrypted file never reaches the zip reader);
//! 2. [`Layout::scan`] finds the workbook where `_rels/.rels` points, as calamine does, so the
//!    per-part caps apply to the parts calamine will read (`.xlsb`/`.ods` refused); then every
//!    zip entry is inflated into a counting sink under `max_uncompressed` (declared sizes are not
//!    trusted), and a worksheet or the shared strings with a run over [`MAX_RUN`] is refused;
//! 3. calamine streams the chosen sheet's cells (`worksheet_cells_reader`, never
//!    `worksheet_range`, which allocates the declared dimension) into a [`Builder`] that counts
//!    against the cell and grid limits.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufReader, Read, Seek};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;
use std::rc::Rc;

use calamine::{DataRef, Reader, SheetType, SheetVisible, Xlsx};
use chrono::{Duration, NaiveDate, NaiveDateTime};
use quick_xml::events::{BytesStart, Event};

use super::xlsx_formats::{
    builtin_num_fmt, read_format_parts, read_formats, Capped, RawFormats, MAX_EVENT_BYTES,
    MAX_NUM_FMT,
};
use super::{
    sniff, text_cell, Builder, Format, ImportError, ImportSheetInfo, ImportWarning,
    ImportWarningCode, Limits, RawCell, RawSheet,
};

/// Zip entries an xlsx may hold.
pub(super) const MAX_ZIP_ENTRIES: usize = 10_000;
/// Cells between deadline checks.
const CHECK_EVERY: u64 = 4096;
/// `styles.xml` in the workbook folder, unpacked: calamine loads it too, so it is held to this
/// even when not read.
const MAX_STYLES_PART: u64 = 16 * 1024 * 1024;
/// `_rels/.rels`, the workbook part, its rels and `theme/theme1.xml` in the workbook folder,
/// unpacked.
const MAX_SMALL_PART: u64 = 4 * 1024 * 1024;
/// `sharedStrings.xml` in the workbook folder, unpacked: calamine holds every shared string in
/// memory at once.
const MAX_SHARED_STRINGS_PART: u64 = 128 * 1024 * 1024;
/// The most one tag, comment or run of text of a worksheet or of the shared strings may span, and
/// the most text one cell may hold in all. An XML reader keeps each whole, so without a limit a
/// small file of spaces costs hundreds of megabytes. Real files stay far below: Excel's longest
/// text is 32,767 characters, 230 KB with every one written as a character reference.
const MAX_RUN: u64 = MAX_EVENT_BYTES;
/// The most text a worksheet's cells may hold in all. Each cell gets its own copy of a shared
/// string, so one string of 32 KB used by 200,000 cells would be 6.5 GB. As much as the shared
/// strings part may hold: a file that uses each string once never meets it first.
const MAX_SHEET_TEXT: u64 = MAX_SHARED_STRINGS_PART;
/// How a time without a date is shown when its own format needs one.
const TIME_FORMAT: &str = "h:mm:ss";
/// Bytes inflated per read in the guard pass.
pub(super) const INFLATE_BUF: usize = 64 * 1024;

fn fmt<E>(_: E) -> ImportError {
    ImportError::format()
}

/// Values only.
pub fn read_xlsx(
    path: &Path,
    sheet: Option<&str>,
    limits: &Limits,
) -> Result<(Vec<ImportSheetInfo>, RawSheet), ImportError> {
    read_checked(path, sheet, limits, false).map(|(infos, sheet, _)| (infos, sheet))
}

/// [`read_xlsx`] with the sheet's formats (G7b B6): the warnings are the notices of an import that
/// keeps them. `None`: the formats could not be read, and the sheet is exactly what [`read_xlsx`]
/// gives plus a `styles_unreadable` notice.
pub fn read_xlsx_with_formats(
    path: &Path,
    sheet: Option<&str>,
    limits: &Limits,
) -> Result<(Vec<ImportSheetInfo>, RawSheet, Option<RawFormats>), ImportError> {
    read_checked(path, sheet, limits, true)
}

fn read_checked(
    path: &Path,
    sheet: Option<&str>,
    limits: &Limits,
    keep_formats: bool,
) -> Result<(Vec<ImportSheetInfo>, RawSheet, Option<RawFormats>), ImportError> {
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
    match catch_unwind(AssertUnwindSafe(|| {
        read_inner(path, sheet, limits, &parts, keep_formats)
    })) {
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
    /// The workbook folder (see [`Layout`]).
    dir: String,
    workbook: Vec<u8>,
    rels: Vec<u8>,
    styles: Vec<u8>,
}

/// The package relationships part, as a [`part_key`].
const PACKAGE_RELS: &[u8] = b"_rels/.rels";

/// Where calamine (0.40, `Xlsx::read_package_relationships`) reads a workbook's parts from: the
/// target of the `officeDocument` relationship in `_rels/.rels`, split at its last `/` into a
/// folder (one leading `/` stripped, nothing else resolved: `./` and `../` stay) and the workbook
/// file name; every other part is that folder joined with a fixed name. The keys are
/// [`part_key`]s.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Layout {
    /// The folder as calamine joins it (`xl/` for every common producer), not a key.
    dir: String,
    workbook: Vec<u8>,
    workbook_rels: Vec<u8>,
    styles: Vec<u8>,
    shared_strings: Vec<u8>,
    theme: Vec<u8>,
    /// The entry index of `_rels/.rels`; read (and counted) by [`Layout::scan`].
    package_rels: usize,
}

impl Layout {
    fn new(dir: &str, name: &str, package_rels: usize) -> Self {
        let key = |rest: &str| part_key(format!("{dir}{rest}").as_bytes());
        Self {
            dir: dir.to_string(),
            workbook: key(name),
            workbook_rels: key(&format!("_rels/{name}.rels")),
            styles: key("styles.xml"),
            shared_strings: key("sharedStrings.xml"),
            theme: key("theme/theme1.xml"),
            package_rels,
        }
    }

    pub(super) fn styles(&self) -> &[u8] {
        &self.styles
    }

    pub(super) fn theme(&self) -> &[u8] {
        &self.theme
    }

    /// The most a part may unpack to; `None`: only counted against the file's budget. `key` is
    /// a [`part_key`]. `_rels/.rels` is not here: [`Layout::scan`] reads it, under
    /// [`MAX_SMALL_PART`], before there is a layout.
    pub(super) fn limit(&self, key: &[u8]) -> Option<u64> {
        if key == self.styles {
            Some(MAX_STYLES_PART)
        } else if key == self.shared_strings {
            Some(MAX_SHARED_STRINGS_PART)
        } else if key == self.workbook || key == self.workbook_rels || key == self.theme {
            Some(MAX_SMALL_PART)
        } else {
            None
        }
    }

    /// The checks every reader of an uploaded xlsx makes before it opens any part but
    /// `_rels/.rels`: at most [`MAX_ZIP_ENTRIES`] entries, no two that calamine sees as one part
    /// (it keeps the last, which would let the first escape the second's cap), none encrypted;
    /// then `_rels/.rels`, held to [`MAX_SMALL_PART`] and counted against `budget`, names exactly
    /// one workbook, an `.xml` part that is in the file. Two workbook relationships (calamine
    /// takes the last) are refused rather than guessed at.
    pub(super) fn scan<R: Read + Seek>(
        zip: &mut zip::ZipArchive<R>,
        limits: &Limits,
        budget: &mut u64,
        buf: &mut [u8],
    ) -> Result<Layout, ImportError> {
        if zip.is_empty() || zip.len() > MAX_ZIP_ENTRIES || zip.has_duplicate_names() {
            return Err(ImportError::format());
        }
        let mut keys = HashSet::with_capacity(zip.len());
        if !zip.file_names_raw().all(|n| keys.insert(part_key(n))) {
            return Err(ImportError::format());
        }
        for i in 0..zip.len() {
            if zip.by_index_data(i).map_err(fmt)?.encrypted() {
                return Err(ImportError::format());
            }
        }
        let index = zip
            .file_names_raw()
            .position(|n| part_key(n) == PACKAGE_RELS)
            .ok_or_else(ImportError::format)?;
        let mut entry = zip.by_index(index).map_err(fmt)?;
        let (total, rels) = inflate(&mut entry, buf, *budget, Some(MAX_SMALL_PART), true, limits)?;
        *budget -= total;
        let target = office_document_target(&rels).ok_or_else(ImportError::format)?;
        let (dir, name) = match target.rfind('/') {
            Some(i) => target.split_at(i + 1),
            None => ("", target.as_str()),
        };
        let dir = dir.strip_prefix('/').unwrap_or(dir);
        let name = if name.is_empty() {
            "workbook.xml"
        } else {
            name
        };
        let layout = Layout::new(dir, name, index);
        let others = [
            &layout.workbook_rels,
            &layout.styles,
            &layout.shared_strings,
            &layout.theme,
        ];
        if !layout.workbook.ends_with(b".xml")
            || others.contains(&&layout.workbook)
            || !keys.contains(&layout.workbook)
        {
            return Err(ImportError::format());
        }
        Ok(layout)
    }
}

/// The one `officeDocument` target of a `_rels/.rels`, read the way calamine reads it: the
/// `Relationship` elements after the first `Relationships` start, matched by local name; the
/// `Type` and `Target` attributes by exact name, the target unescaped from its raw value (no
/// whitespace normalisation). `None` for none, two, one without a target, or XML that does not
/// read (where calamine is laxer, refusing is the safe side).
fn office_document_target(rels: &[u8]) -> Option<String> {
    let mut reader = quick_xml::Reader::from_reader(rels);
    let mut buf = Vec::new();
    loop {
        match reader.read_event_into(&mut buf).ok()? {
            Event::Start(e) if e.local_name().as_ref() == "Relationships" => break,
            Event::Eof => return None,
            _ => {}
        }
        buf.clear();
    }
    let mut found: Option<String> = None;
    loop {
        buf.clear();
        match reader.read_event_into(&mut buf).ok()? {
            Event::Start(e) | Event::Empty(e) if e.local_name().as_ref() == "Relationship" => {
                let (mut typ, mut target) = (None, None);
                for a in e.attributes() {
                    let a = a.ok()?;
                    let value = quick_xml::escape::unescape(&a.value).ok()?.into_owned();
                    match a.key.as_ref() {
                        "Type" => typ = Some(value),
                        "Target" => target = Some(value),
                        _ => {}
                    }
                }
                if typ.is_some_and(|t| t.ends_with("/relationships/officeDocument")) {
                    if found.is_some() {
                        return None;
                    }
                    found = Some(target?);
                }
            }
            Event::End(e) if e.local_name().as_ref() == "Relationships" => break,
            Event::Eof => return None,
            _ => {}
        }
    }
    found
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

/// [`Layout::limit`] for the common layout, the workbook at `xl/workbook.xml`.
#[cfg(test)]
pub(super) fn part_limit(key: &[u8]) -> Option<u64> {
    Layout::new("xl/", "workbook.xml", usize::MAX).limit(key)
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

/// Counts what it passes on in `total`, and fails once that is over `cap`.
struct Counted<'a, R> {
    inner: R,
    total: &'a mut u64,
    cap: u64,
}

impl<R: Read> Read for Counted<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        *self.total += n as u64;
        if *self.total > self.cap {
            return Err(std::io::Error::other("part too large"));
        }
        Ok(n)
    }
}

/// [`inflate`] for a part calamine reads as XML while it holds each event whole: also refused at
/// the first event, or the first cell's text, over [`MAX_RUN`]. The same parser as calamine's
/// decides where an event ends.
fn inflate_xml(
    entry: &mut impl Read,
    buf: &mut [u8],
    budget: u64,
    limit: Option<u64>,
    limits: &Limits,
) -> Result<u64, ImportError> {
    let mut total = 0;
    let used = Rc::new(Cell::new(0));
    let part = Counted {
        inner: entry,
        total: &mut total,
        cap: limit.map_or(budget, |l| l.min(budget)),
    };
    let mut reader = quick_xml::Reader::from_reader(Capped {
        inner: BufReader::with_capacity(INFLATE_BUF, part),
        used: used.clone(),
    });
    // As calamine sets it, so it does not stop earlier than calamine does.
    let config = reader.config_mut();
    config.check_end_names = false;
    config.check_comments = false;
    let mut event = Vec::new();
    // The text of the open `<c>` or `<si>`, which may come in many pieces.
    let mut text: Option<u64> = None;
    let mut seen: u64 = 0;
    loop {
        event.clear();
        used.set(0);
        seen += 1;
        if seen.is_multiple_of(CHECK_EVERY) {
            limits.check_deadline()?;
        }
        let read = reader.read_event_into(&mut event);
        if used.get() > MAX_RUN {
            return Err(ImportError::format());
        }
        let is_cell = |name: &str| matches!(name, "c" | "si");
        match read {
            Ok(Event::Start(e)) if is_cell(e.local_name().as_ref()) => text = Some(0),
            Ok(Event::End(e)) if is_cell(e.local_name().as_ref()) => text = None,
            Ok(Event::Text(_) | Event::CData(_) | Event::GeneralRef(_)) => {
                if let Some(n) = &mut text {
                    *n += used.get();
                    if *n > MAX_RUN {
                        return Err(ImportError::format());
                    }
                }
            }
            // Not XML from here on, so no reader gets further; what is left still counts.
            Ok(Event::Eof) | Err(_) => break,
            Ok(_) => {}
        }
    }
    let mut rest = reader.into_inner().inner;
    inflate(&mut rest, buf, u64::MAX, None, false, limits)?;
    drop(rest);
    Ok(total)
}

/// The [`part_key`]s of the parts the workbook's `<sheet>` elements name (see [`sheet_path`]).
fn sheet_keys(workbook: &[u8], rels: &[u8], dir: &str) -> HashSet<Vec<u8>> {
    let each = |xml: &[u8], name: &str, f: &mut dyn FnMut(&BytesStart<'_>)| {
        let mut reader = quick_xml::Reader::from_reader(xml);
        let mut buf = Vec::new();
        loop {
            match reader.read_event_into(&mut buf) {
                Ok(Event::Start(e)) | Ok(Event::Empty(e)) if e.local_name().as_ref() == name => {
                    f(&e)
                }
                Ok(Event::Eof) | Err(_) => break,
                _ => {}
            }
            buf.clear();
        }
    };
    let mut ids = HashSet::new();
    each(workbook, "sheet", &mut |e| ids.extend(attr(e, "id")));
    let mut out = HashSet::new();
    each(rels, "Relationship", &mut |e| {
        if attr(e, "Id").is_some_and(|id| ids.contains(&id)) {
            if let Some(target) = attr(e, "Target") {
                out.insert(part_key(target_path(&target, dir).as_bytes()));
            }
        }
    });
    out
}

/// A relationship's target as a zip path: an absolute one without its `/`, a relative one joined
/// to the workbook folder, as calamine joins it.
fn target_path(target: &str, dir: &str) -> String {
    match target.strip_prefix('/') {
        Some(abs) => abs.to_string(),
        None => format!("{dir}{target}"),
    }
}

/// Inflate every entry under the byte budget, after [`Layout::scan`]; keep the small parts this
/// module reads itself.
fn guard_zip(path: &Path, limits: &Limits) -> Result<Parts, ImportError> {
    let file = File::open(path).map_err(fmt)?;
    let mut zip = zip::ZipArchive::new(BufReader::new(file)).map_err(fmt)?;
    let mut budget = limits.max_uncompressed;
    let mut buf = vec![0u8; INFLATE_BUF];
    let layout = Layout::scan(&mut zip, limits, &mut budget, &mut buf)?;
    let mut parts = Parts {
        dir: layout.dir.clone(),
        ..Parts::default()
    };
    // The workbook and its relationships first: they name the worksheets.
    let mut order: Vec<usize> = (0..zip.len()).collect();
    let names: Vec<Vec<u8>> = zip.file_names_raw().map(part_key).collect();
    order.sort_by_key(|&i| names[i] != layout.workbook && names[i] != layout.workbook_rels);
    let mut sheets: Option<HashSet<Vec<u8>>> = None;
    for i in order {
        limits.check_deadline()?;
        if i == layout.package_rels {
            continue;
        }
        let mut entry = zip.by_index(i).map_err(fmt)?;
        if entry.is_dir() {
            continue;
        }
        let key = part_key(entry.name_raw());
        if key != layout.workbook && key != layout.workbook_rels {
            let sheets =
                sheets.get_or_insert_with(|| sheet_keys(&parts.workbook, &parts.rels, &parts.dir));
            if key == layout.shared_strings || sheets.contains(&key) {
                budget -= inflate_xml(&mut entry, &mut buf, budget, layout.limit(&key), limits)?;
                continue;
            }
        }
        let slot = if key == layout.workbook {
            Some(&mut parts.workbook)
        } else if key == layout.workbook_rels {
            Some(&mut parts.rels)
        } else if key == layout.styles {
            Some(&mut parts.styles)
        } else {
            None
        };
        let (total, kept) = inflate(
            &mut entry,
            &mut buf,
            budget,
            layout.limit(&key),
            slot.is_some(),
            limits,
        )?;
        budget -= total;
        if let Some(s) = slot {
            *s = kept;
        }
    }
    Ok(parts)
}

fn read_inner(
    path: &Path,
    sheet: Option<&str>,
    limits: &Limits,
    parts: &Parts,
    keep_formats: bool,
) -> Result<(Vec<ImportSheetInfo>, RawSheet, Option<RawFormats>), ImportError> {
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

    // Calamine does not expose the formats that decide what a number is: read the percent and
    // time ones from the styles and the sheet XML.
    let coded_xfs = coded_styles(&parts.styles);
    let part = sheet_path(&parts.workbook, &parts.rels, &parts.dir, &chosen.name);
    let codes = match &part {
        Some(p) if !coded_xfs.is_empty() => coded_cells(path, p, &coded_xfs, limits)?,
        _ => HashMap::new(),
    };
    let percent = |at| codes.get(&at).filter(|c| is_percent_format(c)).cloned();
    let time = |at| codes.get(&at).filter(|c| is_time_format(c));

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
        let mut text: u64 = 0;
        while let Some(cell) = reader.next_cell().map_err(fmt)? {
            seen += 1;
            if seen.is_multiple_of(CHECK_EVERY) {
                limits.check_deadline()?;
            }
            let (row, col) = cell.get_position();
            let mut cut = 0;
            let raw = match cell.get_value() {
                DataRef::Int(i) => RawCell::Number(*i as f64, percent((row, col))),
                DataRef::Float(f) if f.is_finite() => RawCell::Number(*f, percent((row, col))),
                DataRef::Float(_) => RawCell::Error("#NUM!".into()),
                DataRef::String(s) => text_cell(s, &mut cut),
                DataRef::SharedString(s) => text_cell(s, &mut cut),
                DataRef::Bool(v) => RawCell::Bool(*v),
                DataRef::DateTime(dt) if dt.is_datetime() => {
                    let v = dt.as_f64();
                    match time_of_day(v, is_1904, time((row, col))) {
                        Some(cell) => cell,
                        None => serial_to_cell(v, is_1904, &mut fake_leap),
                    }
                }
                // A duration (`[h]:mm`): the same number of days in both date systems.
                DataRef::DateTime(dt) => match time((row, col)) {
                    Some(code) => RawCell::Time(dt.as_f64(), code.clone()),
                    None => RawCell::Number(dt.as_f64(), None),
                },
                DataRef::DateTimeIso(s) => iso_cell(s, &mut cut),
                DataRef::DurationIso(s) => text_cell(s, &mut cut),
                DataRef::Error(e) => RawCell::Error(e.to_string()),
                DataRef::Empty => RawCell::Empty,
            };
            if let RawCell::Text(s) = &raw {
                text += s.len() as u64;
                if text > MAX_SHEET_TEXT {
                    return Err(ImportError::format());
                }
            }
            b.note_truncated(col, cut);
            b.put(row, col, raw);
        }
    }

    let formats = if keep_formats {
        let used = (clip(b.total_rows), clip(b.width));
        let read = match &part {
            Some(p) => sheet_formats(path, p, used, limits)?,
            None => None,
        };
        match &read {
            Some(f) => {
                warnings.extend(super::formats::notices(f, &chosen.name));
                // Only the merges kept hide cells; under a dropped one every value stays.
                for &(r0, c0, r1, c1) in &f.merges {
                    for (r, c) in (r0..=r1).flat_map(|r| (c0..=c1).map(move |c| (r, c))) {
                        if (r, c) != (r0, c0) {
                            b.clear(r, c);
                        }
                    }
                }
            }
            None => warnings.push(super::formats::unreadable_notice()),
        }
        read
    } else {
        None
    };
    // Values only: merged cells are split, each keeping the top-left value.
    let split = if formats.is_none() {
        wb.merge_cells_by_sheet_name(&chosen.name).ok()
    } else {
        None
    };
    if let Some(regions) = split {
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
    Ok((infos, raw, formats))
}

fn clip(n: u64) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// The formats of the sheet part `sheet`; `None` when they cannot be read safely.
fn sheet_formats(
    path: &Path,
    sheet: &str,
    used: (u32, u32),
    limits: &Limits,
) -> Result<Option<RawFormats>, ImportError> {
    let parts = read_format_parts(path, limits)?;
    let file = File::open(path).map_err(fmt)?;
    let mut zip = zip::ZipArchive::new(BufReader::new(file)).map_err(fmt)?;
    let want = part_key(sheet.as_bytes());
    let Some(index) = zip.file_names_raw().position(|n| part_key(n) == want) else {
        return Ok(None);
    };
    let entry = zip.by_index(index).map_err(fmt)?;
    let read = read_formats(&parts.parts(), BufReader::new(entry), used, limits)?;
    Ok((!read.losses.unreadable).then_some(read))
}

/// A serial below one day that is no date: a time of day. Under a time format it is one in both
/// date systems, midnight (0) included. Under a format with a date, 0.375 is a day that exists
/// only in the 1904 system; `None`: read it as a date.
fn time_of_day(v: f64, is_1904: bool, time_format: Option<&String>) -> Option<RawCell> {
    match time_format {
        Some(code) if (0.0..1.0).contains(&v) => Some(RawCell::Time(v, code.clone())),
        None if !is_1904 && v > 0.0 && v < 1.0 => Some(RawCell::Time(v, TIME_FORMAT.into())),
        _ => None,
    }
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

/// Whether a number format code shows a time or a duration and no part of a date: `h`, `s` or an
/// elapsed `[h]`, `[m]`, `[s]`, and no day, month name, year or era, in its first section.
pub fn is_time_format(code: &str) -> bool {
    let mut time = false;
    let mut rest = code;
    while let Some(ch) = rest.chars().next() {
        let after = &rest[ch.len_utf8()..];
        rest = match ch {
            ';' => break,
            '"' => after.split_once('"').map_or("", |(_, r)| r),
            '\\' | '_' | '*' => {
                let mut it = after.chars();
                it.next();
                it.as_str()
            }
            '[' => {
                let (inside, r) = after.split_once(']').unwrap_or((after, ""));
                let same = |l: char| inside.chars().all(|c| c.eq_ignore_ascii_case(&l));
                time |= !inside.is_empty() && ['h', 'm', 's'].into_iter().any(same);
                r
            }
            'h' | 'H' | 's' | 'S' => {
                time = true;
                after
            }
            // One or two are minutes beside hours or seconds; a month alone has neither.
            'm' | 'M' => {
                let r = rest.trim_start_matches(['m', 'M']);
                if rest.len() - r.len() > 2 {
                    return false;
                }
                r
            }
            'a' | 'A' => {
                let mark = ["am/pm", "a/p"].into_iter().find(|m| {
                    rest.get(..m.len())
                        .is_some_and(|s| s.eq_ignore_ascii_case(m))
                });
                match mark {
                    Some(m) => &rest[m.len()..],
                    None => return false, // `aaa`: a day of the week
                }
            }
            'd' | 'D' | 'y' | 'Y' | 'b' | 'B' | 'e' | 'E' | 'g' | 'G' => return false,
            _ => after,
        };
    }
    time
}

/// `cellXfs` index → number format code, for the styles that show a percent or only a time.
fn coded_styles(styles: &[u8]) -> HashMap<u32, String> {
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
                    let code = match custom.get(&id) {
                        Some(c) => Some(c.as_str()),
                        None => builtin_num_fmt(id),
                    };
                    if let Some(c) = code.filter(|c| is_percent_format(c)) {
                        out.insert(index, c.to_string());
                    } else if let Some(c) = code.filter(|c| is_time_format(c)) {
                        // One the tab could not keep is a time all the same.
                        let fits = c.chars().count() <= MAX_NUM_FMT;
                        out.insert(index, if fits { c } else { TIME_FORMAT }.to_string());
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

/// The zip path of a sheet, through the workbook part and its relationships ([`target_path`]).
fn sheet_path(workbook: &[u8], rels: &[u8], dir: &str, name: &str) -> Option<String> {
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
                return Some(target_path(&target, dir));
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

/// Positions of the sheet's cells whose style is in `xfs`, with the format code. Bounded by
/// [`Limits::max_slots`] entries; past that, cells simply get no format.
fn coded_cells(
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
        w.start_file("_rels/.rels", o).unwrap();
        w.write_all(rels_to("xl/workbook.xml").as_bytes()).unwrap();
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

    /// `_rels/.rels` with one officeDocument relationship to `target` (written as given).
    fn rels_to(target: &str) -> String {
        format!(
            r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="{target}"/></Relationships>"#
        )
    }

    /// A zip of `(name, head, inflated size)` entries, written exactly as given: `head`, then
    /// spaces up to the size (the size is at least the head).
    fn zip_raw(tag: &str, entries: &[(&str, &[u8], usize)]) -> std::path::PathBuf {
        use std::io::{Cursor, Write};
        let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let o = zip::write::SimpleFileOptions::default();
        for (name, head, size) in entries {
            w.start_file(*name, o).unwrap();
            w.write_all(head).unwrap();
            // A tag in every MiB: a run without one has a limit of its own.
            let mut chunk = vec![b' '; 1 << 20];
            chunk[..4].copy_from_slice(b"<x/>");
            let mut left = size.saturating_sub(head.len());
            while left > 0 {
                let n = left.min(chunk.len());
                w.write_all(&chunk[..n]).unwrap();
                left -= n;
            }
        }
        let b = w.finish().unwrap().into_inner();
        let p = std::env::temp_dir().join(format!(
            "egret-parts-{}-{}",
            std::process::id(),
            tag.replace(['/', '\\', '.'], "_")
        ));
        std::fs::write(&p, b).unwrap();
        p
    }

    /// A zip of `(name, inflated size)` parts, each filled with spaces; `xl/workbook.xml` is added
    /// when no entry is named like it, and `_rels/.rels` pointing at it when none is given. Names
    /// are written as given, case and slashes included.
    fn zip_of(tag: &str, parts: &[(&str, usize)]) -> std::path::PathBuf {
        let rels = rels_to("xl/workbook.xml");
        let named = |want: &str| {
            parts
                .iter()
                .any(|(n, _)| n.replace('\\', "/").eq_ignore_ascii_case(want))
        };
        let mut entries: Vec<(&str, &[u8], usize)> = Vec::new();
        if !named("_rels/.rels") {
            entries.push(("_rels/.rels", rels.as_bytes(), rels.len()));
        }
        entries.extend(parts.iter().map(|(n, size)| (*n, &b""[..], *size)));
        if !named("xl/workbook.xml") {
            entries.push(("xl/workbook.xml", b"<x/>", 4));
        }
        zip_raw(tag, &entries)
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
        let r = coded_cells(&p, "xl/worksheets/sheet1.xml", &xfs, &lim);
        let _ = std::fs::remove_file(&p);
        assert_eq!(r.unwrap().get(&(0, 0)).map(String::as_str), Some("0%"));
    }

    const BIG_STYLES: usize = MAX_STYLES_PART as usize + 1;
    const OFFICE_DOC: &str =
        "http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument";

    /// `_rels/.rels` pointing at `target`, the workbook entry `wb`, then `extra` parts of spaces.
    fn moved_zip(
        tag: &str,
        target: &str,
        wb: (&str, usize),
        extra: &[(&str, usize)],
    ) -> std::path::PathBuf {
        let rels = rels_to(target);
        let mut e: Vec<(&str, &[u8], usize)> = vec![
            ("_rels/.rels", rels.as_bytes(), rels.len()),
            (wb.0, b"<x/>", wb.1),
        ];
        e.extend(extra.iter().map(|(n, size)| (*n, &b""[..], *size)));
        zip_raw(tag, &e)
    }

    fn moved(
        tag: &str,
        target: &str,
        wb: &str,
        extra: &[(&str, usize)],
    ) -> Result<Parts, ImportError> {
        let p = moved_zip(tag, target, (wb, 4), extra);
        let r = guard_zip(&p, &Limits::new(100, 200_000));
        let _ = std::fs::remove_file(&p);
        r
    }

    #[test]
    fn the_caps_follow_the_workbook_folder_named_in_the_package_rels() {
        // (officeDocument target, workbook entry, the styles entry calamine then reads)
        for (target, wb, styles) in [
            ("/zz/workbook.xml", "zz/workbook.xml", "zz/styles.xml"),
            ("zz/workbook.xml", "zz/workbook.xml", "zz/styles.xml"),
            ("/ZZ/Workbook.XML", "zz/workbook.xml", "Zz/Styles.xml"),
            // calamine resolves neither `./` nor `../`: it looks the joined path up as it is.
            ("./zz/workbook.xml", "./zz/workbook.xml", "./zz/styles.xml"),
            (
                "../zz/workbook.xml",
                "../zz/workbook.xml",
                "../zz/styles.xml",
            ),
            // It strips one leading `/`.
            ("//zz/workbook.xml", "/zz/workbook.xml", "/zz/styles.xml"),
            ("workbook.xml", "workbook.xml", "styles.xml"),
            // It splits on `/` only, so a `\` target leaves the folder empty.
            ("zz\\workbook.xml", "zz/workbook.xml", "styles.xml"),
            // Entities are unescaped, and the workbook may have any name.
            ("/z&#x7A;/book.xml", "zz/book.xml", "zz/styles.xml"),
        ] {
            let r = moved("mv", target, wb, &[(styles, BIG_STYLES)]);
            assert_eq!(r.err(), Some(ImportError::format()), "{target} {styles}");
            // At the cap it passes: the refusal is the size, not the folder.
            let r = moved("mv-ok", target, wb, &[(styles, MAX_STYLES_PART as usize)]);
            assert!(r.is_ok(), "{target} {styles}");
        }
    }

    #[test]
    fn every_capped_part_is_capped_in_a_moved_folder() {
        for (name, cap) in [
            ("zz/sharedStrings.xml", MAX_SHARED_STRINGS_PART),
            ("zz/_rels/book.xml.rels", MAX_SMALL_PART),
            ("zz/theme/theme1.xml", MAX_SMALL_PART),
        ] {
            let r = moved(
                "mv-part",
                "/zz/book.xml",
                "zz/book.xml",
                &[(name, cap as usize + 1)],
            );
            assert_eq!(r.err(), Some(ImportError::format()), "{name}");
            let r = moved(
                "mv-part-ok",
                "/zz/book.xml",
                "zz/book.xml",
                &[(name, cap as usize)],
            );
            assert!(r.is_ok(), "{name}");
        }
        let lim = Limits::new(100, 200_000);
        let p = moved_zip(
            "mv-wb",
            "/zz/book.xml",
            ("zz/book.xml", MAX_SMALL_PART as usize + 1),
            &[],
        );
        let r = guard_zip(&p, &lim);
        let _ = std::fs::remove_file(&p);
        assert_eq!(r.err(), Some(ImportError::format()));
        // With the workbook moved, calamine never reads `xl/styles.xml`: only the budget holds it.
        assert!(moved(
            "mv-xl",
            "/zz/book.xml",
            "zz/book.xml",
            &[("xl/styles.xml", BIG_STYLES)]
        )
        .is_ok());
    }

    #[test]
    fn the_kept_parts_come_from_the_moved_folder() {
        let rels = rels_to("/zz/book.xml");
        let p = zip_raw(
            "mv-keep",
            &[
                ("_rels/.rels", rels.as_bytes(), rels.len()),
                ("xl/workbook.xml", b"<decoy/>", 8),
                ("xl/styles.xml", b"<decoy/>", 8),
                ("xl/_rels/workbook.xml.rels", b"<decoy/>", 8),
                ("ZZ/Book.xml", b"<wb/>", 5),
                ("zz/_rels/book.xml.rels", b"<rels/>", 7),
                ("zz/styles.xml", b"<ss/>", 5),
            ],
        );
        let parts = guard_zip(&p, &Limits::new(100, 200_000)).unwrap();
        let _ = std::fs::remove_file(&p);
        assert_eq!(parts.workbook, b"<wb/>");
        assert_eq!(parts.rels, b"<rels/>");
        assert_eq!(parts.styles, b"<ss/>");
        assert_eq!(parts.dir, "zz/");
    }

    #[test]
    fn a_sheet_target_is_joined_to_the_workbook_folder_as_calamine_joins_it() {
        let wb = br#"<workbook><sheets><sheet name="S" r:id="rId1"/><sheet name="T" r:id="rId2"/></sheets></workbook>"#;
        let rels = br#"<Relationships><Relationship Id="rId1" Target="worksheets/s.xml"/><Relationship Id="rId2" Target="/other/t.xml"/></Relationships>"#;
        assert_eq!(
            sheet_path(wb, rels, "zz/", "S").as_deref(),
            Some("zz/worksheets/s.xml")
        );
        assert_eq!(
            sheet_path(wb, rels, "xl/", "S").as_deref(),
            Some("xl/worksheets/s.xml")
        );
        assert_eq!(
            sheet_path(wb, rels, "zz/", "T").as_deref(),
            Some("other/t.xml")
        );
    }

    fn with_package_rels(tag: &str, rels: &str, wb: &str) -> Result<Parts, ImportError> {
        let p = zip_raw(
            tag,
            &[
                ("_rels/.rels", rels.as_bytes(), rels.len()),
                (wb, b"<x/>", 4),
            ],
        );
        let r = guard_zip(&p, &Limits::new(100, 200_000));
        let _ = std::fs::remove_file(&p);
        r
    }

    #[test]
    fn the_package_rels_must_name_exactly_one_workbook_that_exists() {
        let rel = |typ: &str, target: &str| {
            format!(r#"<Relationship Id="r" Type="{typ}" Target="{target}"/>"#)
        };
        let wrap = |body: &str| {
            format!(r#"<?xml version="1.0"?><Relationships xmlns="p">{body}</Relationships>"#)
        };
        let one = rel(OFFICE_DOC, "xl/workbook.xml");
        assert!(with_package_rels("pr-ok", &wrap(&one), "xl/workbook.xml").is_ok());
        // Strict OOXML names the type in another namespace; calamine matches the ending.
        let strict = rel(
            "http://purl.oclc.org/ooxml/officeDocument/relationships/officeDocument",
            "xl/workbook.xml",
        );
        assert!(with_package_rels("pr-strict", &wrap(&strict), "xl/workbook.xml").is_ok());
        let core = rel(
            "http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties",
            "docProps/core.xml",
        );
        // calamine takes the last of two; which one is read must not be a guess. Both workbooks
        // are in the file, so only the second relationship can be the reason.
        let other = rel(OFFICE_DOC, "zz/workbook.xml");
        let both = |tag: &str, rels: &str| {
            let p = zip_raw(
                tag,
                &[
                    ("_rels/.rels", rels.as_bytes(), rels.len()),
                    ("xl/workbook.xml", b"<x/>", 4),
                    ("zz/workbook.xml", b"<x/>", 4),
                ],
            );
            let r = guard_zip(&p, &Limits::new(100, 200_000));
            let _ = std::fs::remove_file(&p);
            r
        };
        assert!(both("pr-two-a", &wrap(&one)).is_ok());
        assert!(both("pr-two-b", &wrap(&other)).is_ok());
        assert_eq!(
            both("pr-two", &wrap(&format!("{one}{other}"))).err(),
            Some(ImportError::format()),
            "two"
        );
        for (why, rels, wb) in [
            ("none", wrap(&core), "xl/workbook.xml"),
            (
                "no target",
                wrap(&format!(r#"<Relationship Id="r" Type="{OFFICE_DOC}"/>"#)),
                "xl/workbook.xml",
            ),
            (
                "twice the type",
                wrap(&format!(
                    r#"<Relationship Id="r" Type="{OFFICE_DOC}" Type="x" Target="xl/workbook.xml"/>"#
                )),
                "xl/workbook.xml",
            ),
            (
                "missing workbook",
                wrap(&rel(OFFICE_DOC, "xl/missing.xml")),
                "xl/workbook.xml",
            ),
            (
                "binary workbook",
                wrap(&rel(OFFICE_DOC, "xl/workbook.bin")),
                "xl/workbook.bin",
            ),
            (
                "workbook is styles",
                wrap(&rel(OFFICE_DOC, "xl/styles.xml")),
                "xl/styles.xml",
            ),
            ("not relationships", "<x/>".to_string(), "xl/workbook.xml"),
            (
                "empty root",
                r#"<Relationships xmlns="p"/>"#.to_string(),
                "xl/workbook.xml",
            ),
            (
                "unclosed",
                format!(r#"<Relationships xmlns="p">{one}"#),
                "xl/workbook.xml",
            ),
        ] {
            let r = with_package_rels("pr-bad", &rels, wb);
            assert_eq!(r.err(), Some(ImportError::format()), "{why}");
        }
    }

    #[test]
    fn a_missing_duplicated_or_oversized_package_rels_is_refused() {
        let lim = Limits::new(100, 200_000);
        let rels = rels_to("xl/workbook.xml");
        let run = |tag: &str, e: &[(&str, &[u8], usize)]| {
            let p = zip_raw(tag, e);
            let r = guard_zip(&p, &lim);
            let _ = std::fs::remove_file(&p);
            r
        };
        let wb: (&str, &[u8], usize) = ("xl/workbook.xml", b"<x/>", 4);
        assert_eq!(run("pr-missing", &[wb]).err(), Some(ImportError::format()));
        let r = run(
            "pr-dup",
            &[
                ("_rels/.rels", rels.as_bytes(), rels.len()),
                ("_RELS\\.rels", rels.as_bytes(), rels.len()),
                wb,
            ],
        );
        assert_eq!(r.err(), Some(ImportError::format()));
        // Found in any case, like every other part.
        assert!(run(
            "pr-case",
            &[("_Rels/.RELS", rels.as_bytes(), rels.len()), wb]
        )
        .is_ok());
        // Held to the small-part cap before it is parsed (valid XML, then spaces).
        let big = run(
            "pr-big",
            &[
                ("_rels/.rels", rels.as_bytes(), MAX_SMALL_PART as usize + 1),
                wb,
            ],
        );
        assert_eq!(big.err(), Some(ImportError::format()));
        assert!(run(
            "pr-cap",
            &[
                ("_rels/.rels", rels.as_bytes(), MAX_SMALL_PART as usize),
                wb
            ]
        )
        .is_ok());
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
    fn time_formats() {
        for yes in [
            "h:mm",
            "hh:mm:ss",
            "[h]:mm",
            "[hh]:mm:ss",
            "[m]:ss",
            "mm:ss",
            "mmss.0",
            "h:mm AM/PM",
            "h:mm a/p",
            "[$-409]h:mm:ss AM/PM",
            "h\\d mm",
            "h\"day\"",
            "[Red]h:mm;dd",
            "HH:MM",
            "s",
            "h_dmm",
        ] {
            assert!(is_time_format(yes), "{yes}");
        }
        for no in [
            "",
            "General",
            "0.00",
            "yyyy-mm-dd",
            "dd/mm/yyyy hh:mm",
            "mm",
            "mmm h:mm",
            "h:mm ddd",
            "aaa h:mm",
            "@",
            "\"h\"0",
            "[Red]0",
            "[]",
            "0.0E+0",
            "0;h:mm",
            "\\h0",
            "e h:mm",
            "0\"s",
        ] {
            assert!(!is_time_format(no), "{no}");
        }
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
