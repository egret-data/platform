//! CSV/TSV reading (spec §5.2): encoding by BOM, else UTF-8, else Windows-1258 then
//! Windows-1252; delimiter sniffed from `,` `;` TAB `|` over the first 64 KB; RFC 4180 quotes
//! with embedded newlines; CR, LF and CRLF line ends; ragged rows padded.

use std::borrow::Cow;
use std::path::Path;

use encoding_rs::{Encoding, UTF_16BE, UTF_16LE, UTF_8, WINDOWS_1252, WINDOWS_1258};

use super::{read_capped, sniff, text_cell, Builder, Format, ImportError, Limits, RawSheet};

/// Overrides chosen in the preview; `None` = detect.
#[derive(Debug, Clone, Default)]
pub struct CsvOpts {
    pub encoding: Option<&'static Encoding>,
    pub delimiter: Option<u8>,
}

/// Delimiters the sniffer considers, in tie-break order (highest first).
const DELIMITERS: [u8; 4] = [b'\t', b';', b'|', b','];
/// Bytes of text the delimiter sniffer reads.
const SNIFF_BYTES: usize = 64 * 1024;
/// Lines the delimiter sniffer reads.
const SNIFF_LINES: usize = 200;

pub fn read_csv(path: &Path, opts: &CsvOpts, limits: &Limits) -> Result<RawSheet, ImportError> {
    let bytes = read_capped(path, limits)?;
    limits.check_deadline()?;
    if sniff(&bytes[..bytes.len().min(8192)])? != Format::Csv {
        return Err(ImportError::format());
    }
    let (text, encoding) = decode(&bytes, opts.encoding);
    let delimiter = match opts.delimiter {
        Some(d) if DELIMITERS.contains(&d) => d,
        Some(_) => return Err(ImportError::format()),
        None => sniff_delimiter(&text),
    };
    let format = if delimiter == b'\t' {
        Format::Tsv
    } else {
        Format::Csv
    };
    let mut reader = ::csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .delimiter(delimiter)
        .terminator(::csv::Terminator::CRLF)
        .from_reader(text.as_bytes());
    let mut b = Builder::new(limits);
    let mut record = ::csv::StringRecord::new();
    let mut row: u64 = 0;
    loop {
        match reader.read_record(&mut record) {
            Ok(true) => {}
            Ok(false) => break,
            Err(_) => return Err(ImportError::format()),
        }
        if row % 1024 == 0 {
            limits.check_deadline()?;
        }
        let r = u32::try_from(row).unwrap_or(u32::MAX);
        for (c, field) in record.iter().enumerate() {
            let col = u32::try_from(c).unwrap_or(u32::MAX);
            let mut cut = 0;
            let cell = text_cell(field, &mut cut);
            b.note_truncated(col, cut);
            b.put(r, col, cell);
        }
        row += 1;
    }
    limits.check_deadline()?;
    let mut sheet = b.finish(String::new(), false, format, Vec::new())?;
    sheet.encoding = Some(encoding.to_string());
    sheet.delimiter = Some(char::from(delimiter));
    Ok(sheet)
}

/// Decode the file to text and name the encoding used.
fn decode<'a>(bytes: &'a [u8], forced: Option<&'static Encoding>) -> (Cow<'a, str>, &'static str) {
    if let Some(enc) = forced {
        let (text, _) = enc.decode_with_bom_removal(bytes);
        return (text, enc.name());
    }
    if let Some(rest) = bytes.strip_prefix(b"\xEF\xBB\xBF") {
        return (UTF_8.decode_without_bom_handling(rest).0, UTF_8.name());
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return (
            UTF_16LE.decode_without_bom_handling(rest).0,
            UTF_16LE.name(),
        );
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        return (
            UTF_16BE.decode_without_bom_handling(rest).0,
            UTF_16BE.name(),
        );
    }
    if let Ok(s) = std::str::from_utf8(bytes) {
        return (Cow::Borrowed(s), UTF_8.name());
    }
    let (text, had_errors) = WINDOWS_1258.decode_without_bom_handling(bytes);
    if !had_errors {
        return (text, WINDOWS_1258.name());
    }
    (
        WINDOWS_1252.decode_without_bom_handling(bytes).0,
        WINDOWS_1252.name(),
    )
}

/// Pick the delimiter whose per-line count (outside quotes) is the same on the most lines;
/// then the higher count; then the order of [`DELIMITERS`]. No candidate → `,`.
fn sniff_delimiter(text: &str) -> u8 {
    let mut end = text.len().min(SNIFF_BYTES);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let sample = &text.as_bytes()[..end];
    let mut lines: Vec<[usize; 4]> = Vec::new();
    let mut cur = [0usize; 4];
    let mut quoted = false;
    let mut any = false;
    for &ch in sample {
        match ch {
            b'"' => {
                quoted = !quoted;
                any = true;
            }
            b'\n' | b'\r' if !quoted => {
                if any {
                    lines.push(cur);
                    if lines.len() >= SNIFF_LINES {
                        break;
                    }
                }
                cur = [0; 4];
                any = false;
            }
            _ if !quoted => {
                if let Some(i) = DELIMITERS.iter().position(|d| *d == ch) {
                    cur[i] += 1;
                }
                any = true;
            }
            _ => {}
        }
    }
    if any && lines.len() < SNIFF_LINES {
        lines.push(cur);
    }
    let mut best: Option<((usize, usize, usize), u8)> = None;
    for (i, d) in DELIMITERS.iter().enumerate() {
        let mut freq: std::collections::BTreeMap<usize, usize> = Default::default();
        for l in &lines {
            *freq.entry(l[i]).or_default() += 1;
        }
        // The most common count; ties → the larger count.
        let Some((&modal, &consistent)) =
            freq.iter().max_by_key(|(count, lines)| (**lines, **count))
        else {
            continue;
        };
        if modal == 0 {
            continue;
        }
        let score = (consistent, modal, DELIMITERS.len() - i);
        if best.is_none_or(|(s, _)| score > s) {
            best = Some((score, *d));
        }
    }
    best.map(|(_, d)| d).unwrap_or(b',')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delimiter_sniffing() {
        assert_eq!(sniff_delimiter("a,b,c\n1,2,3\n"), b',');
        assert_eq!(sniff_delimiter("a;b\n1,5;2\n"), b';');
        assert_eq!(sniff_delimiter("a\tb\n1\t2\n"), b'\t');
        assert_eq!(sniff_delimiter("\"x;y\",b\n\"1;2\",3\n"), b',');
        assert_eq!(sniff_delimiter("single\ncolumn\n"), b',');
        assert_eq!(sniff_delimiter(""), b',');
    }
}
