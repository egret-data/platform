//! What planning reads out of Markdown: closing keywords in the description of a pull request
//! (spec section 7.1) and `@[<user id>]` mentions in issues and comments (slice A10 T6). A
//! mention is read like a closing word, and one more thing hides it: a quoted block.
//!
//! `EG-9` is an Egret issue; `#9` is a GitHub number and is never read. Only the text the
//! page shows is read: pulldown-cmark (CommonMark, with tables, strikethrough and footnotes,
//! the extensions the issue page uses) removes code blocks, code spans, HTML tags, HTML
//! comments, footnote definitions, link reference definitions and image alt text. Text after
//! a comment on the same line (a one-line `<!-- note --> Closes EG-9`) is visible and read.
//! Keywords count only on one visible line of one block.

use std::collections::HashSet;

use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use uuid::Uuid;

const KEYWORDS: [&str; 9] = [
    "close", "closes", "closed", "fix", "fixes", "fixed", "resolve", "resolves", "resolved",
];
const MAX_ISSUES: usize = 10;
/// Stands in for visible content that is not a character (a code span, an image): it keeps
/// a keyword before it from reaching a key after it.
const HIDDEN: char = '\u{FFFC}';
/// The bytes of one `@[<user id>]`.
const MARK_LEN: usize = 39;

/// The first ten different issue numbers named by a closing keyword, in the order they appear.
pub fn closes_in_text(body: &str) -> Vec<i32> {
    scan_keywords(&visible_text(body))
}

/// The text of a description as the page shows it, one line per visible line.
pub(crate) fn visible_text(body: &str) -> String {
    let mut visible = String::with_capacity(body.len());
    scan_visible(body, Reading::ClosingWords, &mut visible);
    visible
}

/// The text in which a "Reverts #N" counts, one line per visible line: quoted blocks, struck
/// text and link labels are left out.
pub(crate) fn revert_lines(body: &str) -> String {
    let mut visible = String::with_capacity(body.len());
    scan_visible(body, Reading::Reverts, &mut visible);
    visible
}

/// The people named by the text, each once, in order of appearance. The page draws a mention
/// only for these, so a person is told exactly when the mention is shown.
pub fn mentions_in_text(body: &str) -> Vec<Uuid> {
    let mut visible = String::with_capacity(body.len());
    // A lone carriage return ends a line in CommonMark and on the page; the parser misses some.
    let lines = body.replace("\r\n", "\n").replace('\r', "\n");
    scan_visible(&lines, Reading::Mentions, &mut visible);
    let stuck = never_named(body);
    let mut people = egret_core::mentions::marked(&visible);
    people.retain(|id| !stuck.contains(id));
    people
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Reading {
    ClosingWords,
    /// As closing words, without quoted blocks, struck text, link labels and HTML elements.
    Reverts,
    /// Quoted blocks and HTML blocks are hidden too, and a mark must not span formatting.
    Mentions,
}

fn push_sep(out: &mut String) {
    if !out.ends_with('\n') {
        out.push('\n');
    }
}

fn visible(
    code_block: usize,
    html_block: usize,
    image: usize,
    raw_code: usize,
    hidden_block: usize,
) -> bool {
    code_block == 0 && html_block == 0 && image == 0 && raw_code == 0 && hidden_block == 0
}

/// Appends the visible text of `body` to `out`, with a newline at every block boundary and
/// every soft or hard line break. Ignored inline content leaves [`HIDDEN`] behind.
fn scan_visible(body: &str, reading: Reading, out: &mut String) {
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_FOOTNOTES;
    let mut code_block = 0usize;
    let mut html_block = 0usize;
    let mut html_raw = String::new();
    let mut image = 0usize;
    let mut raw_code = 0usize;
    let mut hidden_block = 0usize;
    for (event, _range) in Parser::new_ext(body, options).into_offset_iter() {
        match event {
            Event::Start(tag) => match tag {
                Tag::CodeBlock(_) => code_block += 1,
                Tag::HtmlBlock => {
                    html_block += 1;
                    html_raw.clear();
                }
                Tag::FootnoteDefinition(_) => {
                    hidden_block += 1;
                    push_sep(out);
                }
                Tag::Image { .. } => {
                    if visible(code_block, html_block, image, raw_code, hidden_block) {
                        out.push(HIDDEN);
                    }
                    image += 1;
                }
                Tag::Strikethrough | Tag::Link { .. } if reading == Reading::Reverts => {
                    if visible(code_block, html_block, image, raw_code, hidden_block) {
                        out.push(HIDDEN);
                    }
                    hidden_block += 1;
                }
                Tag::BlockQuote(_) => {
                    if reading != Reading::ClosingWords {
                        hidden_block += 1;
                    }
                    push_sep(out);
                }
                Tag::Emphasis | Tag::Strong | Tag::Strikethrough | Tag::Link { .. }
                    if reading == Reading::Mentions =>
                {
                    out.push(HIDDEN)
                }
                Tag::Paragraph
                | Tag::Heading { .. }
                | Tag::List(_)
                | Tag::Item
                | Tag::DefinitionList
                | Tag::DefinitionListTitle
                | Tag::DefinitionListDefinition
                | Tag::Table(_)
                | Tag::TableHead
                | Tag::TableRow
                | Tag::TableCell
                | Tag::MetadataBlock(_) => push_sep(out),
                _ => {}
            },
            Event::End(end) => match end {
                TagEnd::CodeBlock => {
                    code_block = code_block.saturating_sub(1);
                    push_sep(out);
                }
                TagEnd::HtmlBlock => {
                    html_block = html_block.saturating_sub(1);
                    if reading != Reading::Mentions && hidden_block == 0 {
                        scan_html_block(&html_raw, out);
                    }
                    html_raw.clear();
                    push_sep(out);
                }
                TagEnd::FootnoteDefinition => {
                    hidden_block = hidden_block.saturating_sub(1);
                    push_sep(out);
                }
                TagEnd::Image => image = image.saturating_sub(1),
                TagEnd::Strikethrough | TagEnd::Link if reading == Reading::Reverts => {
                    hidden_block = hidden_block.saturating_sub(1);
                }
                TagEnd::BlockQuote(_) => {
                    if reading != Reading::ClosingWords {
                        hidden_block = hidden_block.saturating_sub(1);
                    }
                    raw_code = 0;
                    push_sep(out);
                }
                TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough | TagEnd::Link
                    if reading == Reading::Mentions =>
                {
                    out.push(HIDDEN)
                }
                TagEnd::Paragraph
                | TagEnd::Heading(_)
                | TagEnd::List(_)
                | TagEnd::Item
                | TagEnd::DefinitionList
                | TagEnd::DefinitionListTitle
                | TagEnd::DefinitionListDefinition
                | TagEnd::Table
                | TagEnd::TableHead
                | TagEnd::TableRow
                | TagEnd::TableCell
                | TagEnd::MetadataBlock(_) => {
                    raw_code = 0;
                    push_sep(out);
                }
                _ => {}
            },
            Event::InlineHtml(html) => {
                if code_block == 0 && html_block == 0 && image == 0 && hidden_block == 0 {
                    // `<del>Reverts` is not the start of a line.
                    if reading == Reading::Reverts
                        && html_tag(&html).is_some_and(|(_, _, name)| name != "br")
                    {
                        out.push(HIDDEN);
                    }
                    handle_inline_html(&html, out, &mut raw_code);
                }
            }
            Event::Text(text) => {
                if visible(code_block, html_block, image, raw_code, hidden_block) {
                    out.push_str(&text);
                }
            }
            Event::Code(_) => {
                if visible(code_block, html_block, image, raw_code, hidden_block) {
                    out.push(HIDDEN);
                }
            }
            Event::SoftBreak | Event::HardBreak => {
                if visible(code_block, html_block, image, raw_code, hidden_block) {
                    push_sep(out);
                }
            }
            Event::Rule => push_sep(out),
            Event::TaskListMarker(_)
            | Event::FootnoteReference(_)
            | Event::InlineMath(_)
            | Event::DisplayMath(_) => {
                if visible(code_block, html_block, image, raw_code, hidden_block) {
                    out.push(HIDDEN);
                }
            }
            // An HTML block's content is scanned when the block ends (see `scan_html_block`).
            Event::Html(html) => {
                if html_block > 0 {
                    html_raw.push_str(&html);
                }
            }
        }
    }
}

/// The people whose every mark in the source is stuck to a web address
/// (`http://e.test/@[id]`): there it is part of the address, so it names nobody. A mark is stuck
/// when the unbroken word before it (back to white space) holds `http://`, `https://` or `www.`.
/// One pass over the text. The page has the same rule (`neverNamed` in `PlanMarkdown.tsx`), so both agree.
fn never_named(source: &str) -> HashSet<Uuid> {
    let mut stuck = HashSet::new();
    let mut free = HashSet::new();
    let bytes = source.as_bytes();
    let mut in_address = false;
    let mut next = 0;
    for (at, c) in source.char_indices() {
        if at < next {
            continue;
        }
        if let Some(mark) = source.get(at..at + MARK_LEN) {
            if mark.starts_with("@[") {
                if let Some(id) = egret_core::mentions::marked(mark).pop() {
                    if in_address {
                        stuck.insert(id);
                    } else {
                        free.insert(id);
                    }
                    next = at + MARK_LEN;
                    continue;
                }
            }
        }
        if c.is_whitespace() {
            in_address = false;
        } else {
            let read = &bytes[..at + c.len_utf8()];
            in_address |= ["http://", "https://", "www."].iter().any(|start| {
                read.len() >= start.len()
                    && read[read.len() - start.len()..].eq_ignore_ascii_case(start.as_bytes())
            });
        }
    }
    &stuck - &free
}

/// An HTML block that is an HTML comment: its own content is hidden, but visible text after a
/// closing `-->` on the same line (or before another comment) is shown by the page, so it is
/// appended. Any other HTML block stays hidden, and an unclosed comment hides the rest.
fn scan_html_block(raw: &str, out: &mut String) {
    if !raw.trim_start().starts_with("<!--") {
        return;
    }
    let mut rest = raw;
    while let Some(start) = rest.find("<!--") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 4..];
        match after.find("-->") {
            Some(end) => rest = &after[end + 3..],
            None => return,
        }
    }
    out.push_str(rest);
}

/// The tag inside an inline HTML node: `(closing, self_closing, lowercase name)`.
fn html_tag(raw: &str) -> Option<(bool, bool, String)> {
    let text = raw.trim();
    let inner = text.strip_prefix('<')?.strip_suffix('>')?;
    let (closing, rest) = match inner.strip_prefix('/') {
        Some(r) => (true, r),
        None => (false, inner),
    };
    let name_end = rest
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
        .unwrap_or(rest.len());
    if name_end == 0 {
        return None;
    }
    let name = &rest[..name_end];
    if !name.starts_with(|c: char| c.is_ascii_alphabetic()) {
        return None;
    }
    let after = &rest[name_end..];
    if !after.is_empty() && !after.starts_with(|c: char| c.is_whitespace() || c == '/') {
        return None;
    }
    let self_closing = !closing && after.trim_end().ends_with('/');
    Some((closing, self_closing, name.to_ascii_lowercase()))
}

/// `<code>` and `<pre>` hide their content; `<br>` is a line break; other tags are invisible.
fn handle_inline_html(raw: &str, out: &mut String, raw_code: &mut usize) {
    let Some((closing, self_closing, name)) = html_tag(raw) else {
        return;
    };
    if name == "code" || name == "pre" {
        if closing {
            *raw_code = raw_code.saturating_sub(1);
        } else if !self_closing {
            if *raw_code == 0 {
                out.push(HIDDEN);
            }
            *raw_code += 1;
        }
    } else if name == "br" && !closing && *raw_code == 0 {
        push_sep(out);
    }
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

/// Whitespace that stays on one line: spaces, tabs and Unicode spaces, never a line break.
fn is_inline_space(c: char) -> bool {
    c.is_whitespace()
        && !matches!(
            c,
            '\n' | '\r' | '\u{000B}' | '\u{000C}' | '\u{0085}' | '\u{2028}' | '\u{2029}'
        )
}

/// The optional colon and same-line whitespace after a keyword, then `EG-<number>`.
fn key_after(text: &str, from: usize) -> Option<(i32, usize)> {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut p = from;
    let mut whitespace = false;
    while p < len {
        let (c, w) = char_at(text, p);
        if is_inline_space(c) {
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
            if is_inline_space(c) {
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
    use super::{closes_in_text, mentions_in_text};
    use std::time::Duration;
    use uuid::Uuid;

    /// The same cases the page's tests read, so shown and told cannot drift apart.
    #[test]
    fn mentions_are_read_as_the_page_shows_them() {
        #[derive(serde::Deserialize)]
        struct Case {
            name: String,
            body: String,
            mentions: Vec<Uuid>,
        }
        let cases: Vec<Case> =
            serde_json::from_str(include_str!("../../tests/fixtures/plan_mentions.json")).unwrap();
        assert!(cases.len() > 10);
        for case in cases {
            assert_eq!(
                mentions_in_text(&case.body),
                case.mentions,
                "{}: {:?}",
                case.name,
                case.body
            );
        }
    }

    /// About `len` bytes of each text that once made a mark cost a scan of what came before it.
    fn mark_heavy(len: usize) -> [(&'static str, String); 4] {
        let mark = "@[11111111-1111-4111-8111-111111111111]";
        let repeated = |unit: &str, len: usize| {
            let unit = format!("{unit}{mark}");
            unit.repeat(len / unit.len())
        };
        [
            (
                "addresses, then marks",
                "http://a.".repeat(len / 18) + "](x" + &mark.repeat(len / 2 / mark.len()),
            ),
            ("open tags", repeated("<a", len)),
            ("link targets", repeated("](http://a", len)),
            ("CDATA openings", repeated("<![CDATA[", len)),
        ]
    }

    /// The best of a few runs, so that a busy machine does not decide.
    fn work(body: &str) -> Duration {
        (0..5)
            .map(|_| {
                let start = egret_test_db::cpu::Timer::start();
                std::hint::black_box(mentions_in_text(std::hint::black_box(body)));
                start.elapsed()
            })
            .min()
            .unwrap_or_default()
    }

    /// Four times the text costs about four times the work, not sixteen or sixty-four.
    #[test]
    fn reading_mentions_grows_with_the_text() {
        for ((name, small), (_, large)) in mark_heavy(15_000).into_iter().zip(mark_heavy(60_000)) {
            // Below the floor a run is too short to compare.
            let (few, many) = (work(&small).max(Duration::from_millis(5)), work(&large));
            eprintln!("{name}: {few:?} -> {many:?}");
            assert!(many < few * 10, "{name}: {few:?} -> {many:?}");
        }
    }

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
        let started = egret_test_db::cpu::Timer::start();
        let got = closes_in_text(&fence);
        let took = started.elapsed();
        assert_eq!(got, vec![9]);
        assert!(took < Duration::from_millis(100), "took {took:?}");

        let mut inline = String::from("Closes EG-9 ");
        inline.push_str(&"`".repeat(60_000));
        inline.push_str("\nCloses EG-10");
        let started = egret_test_db::cpu::Timer::start();
        let got = closes_in_text(&inline);
        let took = started.elapsed();
        assert_eq!(got, vec![9, 10]);
        assert!(took < Duration::from_millis(100), "took {took:?}");
    }

    #[test]
    fn markdown_the_page_shows_as_code_or_hidden_closes_nothing() {
        // QA F-1: indented code, pairing across paragraphs, a backtick fence info with a
        // backtick, fences inside quotes and lists.
        for body in [
            "Example:\n\n    Closes EG-9",
            "Example:\n\n\tCloses EG-9",
            "It`s broken.\n\nWrite `Closes EG-9` to close it.",
            "It\\`s broken.\n\nWrite `Closes EG-9` to close it.",
            "```npm i``` installs.\n\n```\nCloses EG-9\n```",
            "> ```\n> Closes EG-9",
            "> ~~~\n> Closes EG-9\n> ~~~",
            "1. step\n\n    ~~~\n    Closes EG-9\n    ~~~",
        ] {
            closes(body, &[]);
        }
    }

    #[test]
    fn keyword_and_key_are_on_the_same_block_and_line() {
        // QA F-2: a blank line or the next line breaks the pair.
        for body in [
            "## What was fixed\n\nEG-9 stays open",
            "This does not fix\n\nEG-9",
            "This does not fix\nEG-9",
            "Closes\nEG-9",
            "Closes:\nEG-9",
            "> Closes\n>\n> EG-9",
            "- Closes\n- EG-9",
        ] {
            closes(body, &[]);
        }
    }

    #[test]
    fn invisible_markdown_other_than_html_comments_closes_nothing() {
        // QA F-3: link reference definitions and HTML tag attributes.
        for body in [
            "[//]: # (Closes EG-9)",
            "[ref]: https://example.test \"Closes EG-9\"",
            "<img alt=\"fixes EG-9\">",
            "![Closes EG-9](https://example.test/a.png)",
            "<div>\nCloses EG-9\n</div>",
        ] {
            closes(body, &[]);
        }
    }

    #[test]
    fn emphasis_links_tables_and_strikethrough_are_visible_text() {
        for body in [
            "**Closes** EG-9",
            "Closes **EG-9**",
            "Clo*ses* EG-9",
            "Closes [EG-9](https://example.test/x)",
            "Closes [EG-9][ref]\n\n[ref]: https://example.test/x",
            "| Closes EG-9 | b |\n| --- | --- |\n| x | y |",
            "~~Closes EG-9~~",
            "> Closes EG-9",
        ] {
            closes(body, &[9]);
        }
        // A link's destination is not visible text; two table cells are two blocks.
        for body in [
            "Closes [text](https://example.test/EG-9)",
            "| Closes | EG-9 |\n| --- | --- |\n| x | y |",
        ] {
            closes(body, &[]);
        }
        closes(
            "Closes [text](https://example.test/EG-9) Closes EG-10",
            &[10],
        );
        closes("Closes [EG-9](https://example.test/EG-9)", &[9]);
    }

    #[test]
    fn hostile_nesting_does_not_overflow() {
        for body in [">".repeat(60_000), "- ".repeat(60_000)] {
            let started = egret_test_db::cpu::Timer::start();
            let got = closes_in_text(&body);
            let took = started.elapsed();
            eprintln!("hostile {} bytes in {took:?}", body.len());
            assert!(got.is_empty(), "got {got:?}");
            assert!(took < Duration::from_millis(200), "took {took:?}");
        }
    }

    #[test]
    fn large_text_is_linear() {
        let unit = "Closes EG-9 `Closes EG-10` <!-- Closes EG-11 --> <pre>Closes EG-12</pre>\n";
        let sixty_k = unit.repeat(65_536 / unit.len() + 1);
        let one_mb = unit.repeat(1_048_576 / unit.len() + 1);
        assert!(sixty_k.len() >= 65_536 && one_mb.len() >= 1_048_576);

        let started = egret_test_db::cpu::Timer::start();
        assert_eq!(closes_in_text(&sixty_k), vec![9]);
        let small = started.elapsed();
        let started = egret_test_db::cpu::Timer::start();
        assert_eq!(closes_in_text(&one_mb), vec![9]);
        let large = started.elapsed();
        eprintln!("closes_in_text: 64 KB in {small:?}, 1 MB in {large:?}");
        assert!(small < Duration::from_millis(20), "64 KB took {small:?}");
        assert!(large < Duration::from_millis(200), "1 MB took {large:?}");

        let mut runs = String::new();
        let mut n = 1;
        while runs.len() < 65_536 {
            runs.push_str(&"`".repeat(n));
            runs.push_str("Closes EG-9 ");
            n += 1;
        }
        let started = egret_test_db::cpu::Timer::start();
        assert_eq!(closes_in_text(&runs), vec![9]);
        let took = started.elapsed();
        assert!(took < Duration::from_millis(100), "runs took {took:?}");
    }

    #[test]
    fn footnote_definitions_are_not_scanned() {
        for body in [
            "[^n]: Closes EG-9",
            "Text[^n]\n\n[^n]: Closes EG-9",
            "[^n]: Closes EG-9\n[^m]: Closes EG-10",
        ] {
            closes(body, &[]);
        }
        closes("Text[^n] Closes EG-10\n\n[^n]: Closes EG-9", &[10]);
        closes("[^n]: Closes EG-9\n\nCloses EG-10", &[10]);
        closes("Footnote[^n] and Closes EG-11.\n\n[^n]: Closes EG-9", &[11]);
    }

    #[test]
    fn an_unclosed_inline_code_tag_ends_with_its_block() {
        for body in [
            "Adds support for the <code> tag.\n\nCloses EG-9",
            "Adds support for the <pre> tag.\n\nCloses EG-9",
            "## Adds support for the <code> tag\n\nCloses EG-9",
            "1. Adds support for the <code> tag\n\nCloses EG-9",
        ] {
            closes(body, &[9]);
        }
        closes(
            "| Adds <code> | x |\n| --- | --- |\n| y | z |\n\nCloses EG-9",
            &[9],
        );
        closes(
            "| a <code> | Closes EG-10 |\n| --- | --- |\n| x | y |",
            &[10],
        );
    }

    #[test]
    fn text_after_a_one_line_html_comment_is_visible() {
        closes("<!-- note --> Closes EG-9", &[9]);
        closes("<!-- a --> Closes EG-9 <!-- b -->", &[9]);
        for body in [
            "<!-- Closes EG-9 -->",
            "<!--\nCloses EG-9\n-->",
            "<!-- Closes EG-9",
            "<div>\nCloses EG-9\n</div>",
        ] {
            closes(body, &[]);
        }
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
