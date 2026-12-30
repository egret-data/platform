//! Closing keywords in the description of a pull request (spec section 7.1).
//!
//! `EG-9` is an Egret issue; `#9` is a GitHub number and is never read. Code spans, fenced
//! code blocks, `<pre>`, `<code>` and HTML comments are ignored. Text in them that is never
//! closed runs to the end of the description, so an invisible keyword does nothing.

use std::collections::HashMap;

const KEYWORDS: [&str; 9] = [
    "close", "closes", "closed", "fix", "fixes", "fixed", "resolve", "resolves", "resolved",
];
const MAX_ISSUES: usize = 10;

/// The first ten different issue numbers named by a closing keyword, in the order they appear.
pub fn closes_in_text(body: &str) -> Vec<i32> {
    let mut buf = body.as_bytes().to_vec();
    blank_fences(&mut buf);
    let visible = blank_code_and_comments(buf);
    scan_keywords(&visible)
}

/// Replaces every byte in `start..end` with a space, keeping newlines.
fn blank(buf: &mut [u8], start: usize, end: usize) {
    for b in &mut buf[start..end] {
        if *b != b'\n' {
            *b = b' ';
        }
    }
}

fn run_len(buf: &[u8], start: usize) -> usize {
    let mut end = start;
    while end < buf.len() && buf[end] == buf[start] {
        end += 1;
    }
    end - start
}

fn fence_run(rest: &[u8]) -> (Option<u8>, usize) {
    match rest.first() {
        Some(&c @ (b'`' | b'~')) => {
            let mut n = 1;
            while n < rest.len() && rest[n] == c {
                n += 1;
            }
            (Some(c), n)
        }
        _ => (None, 0),
    }
}

/// Blanks fenced code blocks line by line. A closing fence has the same character as the
/// opener and is at least as long; an unclosed fence runs to the end.
fn blank_fences(buf: &mut [u8]) {
    let len = buf.len();
    let mut fence: Option<(u8, usize)> = None;
    let mut pos = 0;
    while pos < len {
        let line_end = buf[pos..]
            .iter()
            .position(|&b| b == b'\n')
            .map_or(len, |i| pos + i);
        let raw = &buf[pos..line_end];
        let mut start = 0;
        while start < raw.len() && start < 3 && raw[start] == b' ' {
            start += 1;
        }
        let four_spaces = start < raw.len() && raw[start] == b' ';
        let mut fence_line = fence.is_some();
        if !four_spaces {
            let rest = &raw[start..];
            let (ch, run) = fence_run(rest);
            match fence {
                Some((open_ch, open_len)) => {
                    if ch == Some(open_ch)
                        && run >= open_len
                        && rest[run..]
                            .iter()
                            .all(|&b| b == b' ' || b == b'\t' || b == b'\r')
                    {
                        fence = None;
                        fence_line = true;
                    }
                }
                None => {
                    if let Some(c) = ch.filter(|_| run >= 3) {
                        fence = Some((c, run));
                        fence_line = true;
                    }
                }
            }
        }
        if fence_line {
            blank(buf, pos, line_end);
        }
        pos = if line_end < len { line_end + 1 } else { len };
    }
}

struct BacktickRuns {
    by_len: HashMap<usize, (Vec<usize>, usize)>,
}

impl BacktickRuns {
    fn index(buf: &[u8]) -> Self {
        let mut by_len: HashMap<usize, (Vec<usize>, usize)> = HashMap::new();
        let mut i = 0;
        while i < buf.len() {
            if buf[i] == b'`' {
                let start = i;
                while i < buf.len() && buf[i] == b'`' {
                    i += 1;
                }
                by_len.entry(i - start).or_default().0.push(start);
            } else {
                i += 1;
            }
        }
        Self { by_len }
    }

    /// The next run of exactly `len` backticks after `at`, amortised linear over the text.
    fn closer(&mut self, len: usize, at: usize) -> Option<usize> {
        let (starts, next) = self.by_len.get_mut(&len)?;
        while *next < starts.len() && starts[*next] <= at {
            *next += 1;
        }
        starts.get(*next).copied()
    }
}

fn find_byte(buf: &[u8], from: usize, byte: u8) -> Option<usize> {
    buf.get(from..)?
        .iter()
        .position(|&b| b == byte)
        .map(|i| from + i)
}

fn find_sub(buf: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    let last = buf.len().checked_sub(needle.len())?;
    let mut p = from;
    while p <= last {
        if &buf[p..p + needle.len()] == needle {
            return Some(p);
        }
        p += 1;
    }
    None
}

fn starts_ci(buf: &[u8], from: usize, name: &[u8]) -> bool {
    match from
        .checked_add(name.len())
        .and_then(|end| buf.get(from..end))
    {
        Some(s) => s.eq_ignore_ascii_case(name),
        None => false,
    }
}

/// An opening `<pre>` or `<code>` tag (any case, with attributes), and whether it opens a
/// block. `None` as the name is a self-closing tag. Without a `>` the rest is blanked.
fn opening_tag(buf: &[u8], i: usize) -> Option<(Option<&'static str>, usize)> {
    if buf.get(i) != Some(&b'<') {
        return None;
    }
    let (name, name_len) = if starts_ci(buf, i + 1, b"pre") {
        ("pre", 3)
    } else if starts_ci(buf, i + 1, b"code") {
        ("code", 4)
    } else {
        return None;
    };
    let after = i + 1 + name_len;
    let next = *buf.get(after)?;
    if !(next == b'>' || next == b'/' || next.is_ascii_whitespace()) {
        return None;
    }
    let Some(gt) = find_byte(buf, after, b'>') else {
        return Some((Some(name), buf.len()));
    };
    let self_closing = gt > after && buf[gt - 1] == b'/';
    if self_closing {
        Some((None, gt + 1))
    } else {
        Some((Some(name), gt + 1))
    }
}

/// The end of the matching closing tag (just after `>`), case-insensitive.
fn closing_tag_end(buf: &[u8], from: usize, name: &str) -> Option<usize> {
    let name = name.as_bytes();
    let mut p = from;
    while p + 2 + name.len() <= buf.len() {
        if buf[p] == b'<' && buf[p + 1] == b'/' && starts_ci(buf, p + 2, name) {
            let after = p + 2 + name.len();
            let next = *buf.get(after)?;
            if next == b'>' || next.is_ascii_whitespace() {
                if let Some(gt) = find_byte(buf, after, b'>') {
                    return Some(gt + 1);
                }
            }
        }
        p += 1;
    }
    None
}

/// Blanks code spans, HTML comments, `<pre>` and `<code>` blocks in one left-to-right pass.
fn blank_code_and_comments(mut buf: Vec<u8>) -> String {
    let len = buf.len();
    let mut runs = BacktickRuns::index(&buf);
    let mut i = 0;
    let mut open_tag: Option<&'static str> = None;
    while i < len {
        if let Some(name) = open_tag {
            let end = closing_tag_end(&buf, i, name).unwrap_or(len);
            blank(&mut buf, i, end);
            i = end;
            open_tag = None;
            continue;
        }
        if buf[i] == b'`' {
            let n = run_len(&buf, i);
            if let Some(closer) = runs.closer(n, i) {
                let end = closer + n;
                blank(&mut buf, i, end);
                i = end;
            } else {
                i += n;
            }
            continue;
        }
        if buf[i..].starts_with(b"<!--") {
            if let Some(close) = find_sub(&buf, i + 4, b"-->") {
                let end = close + 3;
                blank(&mut buf, i, end);
                i = end;
            } else {
                blank(&mut buf, i, len);
                i = len;
            }
            continue;
        }
        if let Some((name, end)) = opening_tag(&buf, i) {
            blank(&mut buf, i, end);
            open_tag = if end < len { name } else { None };
            i = end;
            continue;
        }
        i += 1;
    }
    String::from_utf8(buf).expect("masking keeps valid UTF-8")
}

fn char_at(text: &str, i: usize) -> (char, usize) {
    let b = text.as_bytes()[i];
    if b < 0x80 {
        (b as char, 1)
    } else {
        let c = text[i..].chars().next().expect("char boundary");
        (c, c.len_utf8())
    }
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn is_key_continuation(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '-'
}

/// The optional colon and whitespace after a keyword, then `EG-<number>`.
fn key_after(text: &str, from: usize) -> Option<(i32, usize)> {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut p = from;
    let mut whitespace = false;
    while p < len {
        let (c, w) = char_at(text, p);
        if c.is_whitespace() {
            p += w;
            whitespace = true;
        } else {
            break;
        }
    }
    if p < len && bytes[p] == b':' {
        p += 1;
        while p < len {
            let (c, w) = char_at(text, p);
            if c.is_whitespace() {
                p += w;
            } else {
                break;
            }
        }
    } else if !whitespace {
        return None;
    }
    if p + 3 > len {
        return None;
    }
    if !bytes[p].eq_ignore_ascii_case(&b'e')
        || !bytes[p + 1].eq_ignore_ascii_case(&b'g')
        || bytes[p + 2] != b'-'
    {
        return None;
    }
    p += 3;
    let &first = bytes.get(p)?;
    if !first.is_ascii_digit() || first == b'0' {
        return None;
    }
    let mut value: u64 = 0;
    let mut overflow = false;
    while p < len && bytes[p].is_ascii_digit() {
        let digit = u64::from(bytes[p] - b'0');
        if !overflow {
            match value.checked_mul(10).and_then(|v| v.checked_add(digit)) {
                Some(v) if v <= i32::MAX as u64 => value = v,
                _ => overflow = true,
            }
        }
        p += 1;
    }
    if overflow {
        return None;
    }
    if p < len {
        let (c, _) = char_at(text, p);
        if is_key_continuation(c) {
            return None;
        }
    }
    Some((value as i32, p))
}

fn closing_at(text: &str, start: usize) -> Option<(i32, usize)> {
    let bytes = text.as_bytes();
    for keyword in KEYWORDS {
        let end = start + keyword.len();
        if end > bytes.len() || !bytes[start..end].eq_ignore_ascii_case(keyword.as_bytes()) {
            continue;
        }
        let after_is_word = match bytes.get(end) {
            Some(&b) if b < 0x80 => is_word_char(b as char),
            Some(_) => is_word_char(char_at(text, end).0),
            None => false,
        };
        if after_is_word {
            continue;
        }
        return key_after(text, end);
    }
    None
}

fn scan_keywords(text: &str) -> Vec<i32> {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut out = Vec::new();
    let mut i = 0;
    let mut prev_word = false;
    while i < len {
        if bytes[i] < 0x80 {
            let c = bytes[i] as char;
            if !is_word_char(c) {
                prev_word = false;
                i += 1;
                continue;
            }
            if prev_word {
                i += 1;
                continue;
            }
            if c.is_ascii_alphabetic() {
                if let Some((number, end)) = closing_at(text, i) {
                    if !out.contains(&number) && out.len() < MAX_ISSUES {
                        out.push(number);
                        if out.len() == MAX_ISSUES {
                            break;
                        }
                    }
                    i = end;
                    prev_word = true;
                    continue;
                }
            }
            prev_word = true;
            i += 1;
        } else {
            let (c, w) = char_at(text, i);
            prev_word = is_word_char(c);
            i += w;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::closes_in_text;
    use std::time::{Duration, Instant};

    fn closes(body: &str, want: &[i32]) {
        assert_eq!(closes_in_text(body), want, "input: {body:?}");
    }

    #[test]
    fn every_keyword_closes_an_issue() {
        for kw in [
            "close", "closes", "closed", "fix", "fixes", "fixed", "resolve", "resolves", "resolved",
        ] {
            closes(&format!("{kw} EG-9"), &[9]);
            closes(&format!("{} EG-9", kw.to_ascii_uppercase()), &[9]);
        }
        for body in [
            "CLOSES EG-9",
            "Closes: EG-9",
            "closes eg-9",
            "- Closes EG-9.",
            "(Closes EG-9)",
        ] {
            closes(body, &[9]);
        }
    }

    #[test]
    fn hash_and_other_prefixes_are_never_an_issue() {
        for body in [
            "Closes #9",
            "#9",
            "Closes GH-9",
            "Closes EG9",
            "Closes EG #9",
            "Closes acme/shop#9",
        ] {
            closes(body, &[]);
        }
    }

    #[test]
    fn a_keyword_and_a_key_are_needed() {
        for body in [
            "EG-9",
            "Part of EG-9",
            "Encloses EG-9",
            "Closes EG-9a",
            "Closes EG-9-x",
            "Closes XEG-9",
            "Closes the EG-9",
        ] {
            closes(body, &[]);
        }
    }

    #[test]
    fn bad_numbers_do_nothing() {
        for body in [
            "Closes EG-0",
            "Closes EG--1",
            "Closes EG-09",
            "Closes EG-99999999999",
            "Closes EG-2147483648",
        ] {
            closes(body, &[]);
        }
        let huge = format!("Closes EG-{}", "9".repeat(10_000));
        closes(&huge, &[]);
    }

    #[test]
    fn several_issues_in_one_text() {
        closes("Closes EG-9, EG-10", &[9]);
        closes("Closes EG-9, closes EG-10", &[9, 10]);
        closes("Closes EG-9 Closes EG-9", &[9]);
        closes("Closes EG-9\nCloses EG-10", &[9, 10]);
        closes("Closes EG-9 EG-10 EG-11", &[9]);
        closes("Closes EG-9 and EG-10", &[9]);
    }

    #[test]
    fn code_comments_and_tags_are_ignored() {
        for body in [
            "`Closes EG-9`",
            "``Closes EG-9``",
            "`` `Closes EG-9` ``",
            "```\nCloses EG-9\n```",
            "~~~\nCloses EG-9\n~~~",
            "```\nCloses EG-9",
            "~~~\nCloses EG-9",
            "<!-- Closes EG-9 -->",
            "<!--\nCloses EG-9\n-->",
            "<!-- Closes EG-9",
            "<pre>Closes EG-9</pre>",
            "<code>Closes EG-9</code>",
            "<pre>Closes EG-9",
            "<code>Closes EG-9",
            "<PRE>Closes EG-9</PRE>",
            "<CoDe>Closes EG-9</cOdE>",
            "<code class=\"x\">Closes EG-9</code>",
        ] {
            closes(body, &[]);
        }
    }

    #[test]
    fn keywords_around_a_block_are_found() {
        for body in [
            "Closes EG-9 `Closes EG-10` Closes EG-11",
            "Closes EG-9 <!-- Closes EG-10 --> Closes EG-11",
            "Closes EG-9\n```\nCloses EG-10\n```\nCloses EG-11",
            "Closes EG-9\n~~~\nCloses EG-10\n~~~\nCloses EG-11",
            "Closes EG-9 <pre>Closes EG-10</pre> Closes EG-11",
            "Closes EG-9 <code>Closes EG-10</code> Closes EG-11",
        ] {
            closes(body, &[9, 11]);
        }
    }

    #[test]
    fn a_longer_fence_holds_a_shorter_one() {
        closes("````\n```\nCloses EG-9\n```\n````\nCloses EG-10", &[10]);
        closes("```\n~~~\nCloses EG-9\n~~~\n```\nCloses EG-10", &[10]);
    }

    #[test]
    fn windows_line_ends_tabs_and_unicode() {
        closes(
            "Closes EG-9\r\n```\r\nCloses EG-10\r\n```\r\nCloses EG-11",
            &[9, 11],
        );
        closes("Closes\tEG-9\r\nCloses\u{3000}EG-10", &[9, 10]);
        closes("Closes EG-9\u{200F}, closes EG-10", &[9, 10]);
        closes("\u{200F}Closes EG-9", &[9]);
        closes("全角 Closes EG-9，closes EG-10。", &[9, 10]);
        closes("Closes　EG-9", &[9]);
    }

    #[test]
    fn twelve_issues_give_the_first_ten_in_order() {
        let body = (1..=12)
            .map(|n| format!("Closes EG-{n}"))
            .collect::<Vec<_>>()
            .join(" ");
        closes(&body, &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10]);
        closes(
            "Closes EG-1 Closes EG-1 Closes EG-2 Closes EG-3 Closes EG-4 Closes EG-5 Closes EG-6 \
             Closes EG-7 Closes EG-8 Closes EG-9 Closes EG-10 Closes EG-11 Closes EG-12",
            &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10],
        );
        closes(
            "Closes EG-5 Closes EG-2 Closes EG-13 Closes EG-4",
            &[5, 2, 13, 4],
        );
    }

    #[test]
    fn sixty_thousand_backticks_are_under_100ms() {
        let mut fence = String::from("Closes EG-9\n");
        fence.push_str(&"`".repeat(60_000));
        fence.push_str("\nCloses EG-10");
        let started = Instant::now();
        let got = closes_in_text(&fence);
        let took = started.elapsed();
        assert_eq!(got, vec![9]);
        assert!(took < Duration::from_millis(100), "took {took:?}");

        let mut inline = String::from("Closes EG-9 ");
        inline.push_str(&"`".repeat(60_000));
        inline.push_str("\nCloses EG-10");
        let started = Instant::now();
        let got = closes_in_text(&inline);
        let took = started.elapsed();
        assert_eq!(got, vec![9, 10]);
        assert!(took < Duration::from_millis(100), "took {took:?}");
    }

    #[test]
    fn large_text_is_linear() {
        let unit = "Closes EG-9 `Closes EG-10` <!-- Closes EG-11 --> <pre>Closes EG-12</pre>\n";
        let sixty_k = unit.repeat(65_536 / unit.len() + 1);
        let one_mb = unit.repeat(1_048_576 / unit.len() + 1);
        assert!(sixty_k.len() >= 65_536 && one_mb.len() >= 1_048_576);

        let started = Instant::now();
        assert_eq!(closes_in_text(&sixty_k), vec![9]);
        let small = started.elapsed();
        let started = Instant::now();
        assert_eq!(closes_in_text(&one_mb), vec![9]);
        let large = started.elapsed();
        eprintln!("closes_in_text: 64 KB in {small:?}, 1 MB in {large:?}");
        assert!(small < Duration::from_millis(100), "64 KB took {small:?}");
        assert!(large < Duration::from_millis(1000), "1 MB took {large:?}");

        let mut runs = String::new();
        let mut n = 1;
        while runs.len() < 65_536 {
            runs.push_str(&"`".repeat(n));
            runs.push_str("Closes EG-9 ");
            n += 1;
        }
        let started = Instant::now();
        assert_eq!(closes_in_text(&runs), vec![9]);
        let took = started.elapsed();
        assert!(took < Duration::from_millis(100), "runs took {took:?}");
    }

    #[test]
    fn random_strings_never_panic() {
        let alphabet: Vec<char> =
            "`~<>!-Closes fix eg EG 0123456789\u{0}\t\r\n\u{3000}é\u{200F}\u{2066}"
                .chars()
                .collect();
        let mut state: u64 = 0x2545_F491_4F6C_DD1D;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        for _ in 0..5_000 {
            let len = next() % 160;
            let mut s = String::new();
            for _ in 0..len {
                s.push(alphabet[(next() as usize) % alphabet.len()]);
            }
            let got = closes_in_text(&s);
            assert!(got.len() <= 10, "too many for {s:?}: {got:?}");
            for (i, n) in got.iter().enumerate() {
                assert!(*n > 0, "number 0 in {s:?}: {got:?}");
                assert!(!got[..i].contains(n), "double in {s:?}: {got:?}");
            }
        }
    }
}
