//! Statements that are never sent on a StarRocks connection whose login is shared.
//!
//! StarRocks decides who may stop a query, change a password or change a server setting by the
//! **login** of the connection, also after `EXECUTE AS`. When egret signs in with the connection's
//! own login, that is one login for everyone, so the engine cannot tell people apart and these
//! statements are for the engine's administrator, with their own client. A person who signs in as
//! themselves (JWT) is left to the engine's grants.
//!
//! The text is read by StarRocks' own lexical rules (`StarRocksLex.g4`): what is a comment, a
//! string, a quoted name, a word and a separator. A text that ends inside one of them has no
//! certain reading and is refused too. The rules here were compared with StarRocks 4.2.0's own
//! parser over generated statements; when the engine's grammar changes, compare again.

/// Why a text is not sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Refusal {
    /// The statement of this name.
    Statement(&'static str),
    /// A comment, string or quoted name that does not end.
    Unreadable,
}

/// Whether `sql`, one submission of one or more statements, must not run on a shared login.
pub(super) fn refused(sql: &str) -> Option<Refusal> {
    let Some(tokens) = tokens(sql) else {
        return Some(Refusal::Unreadable);
    };
    tokens
        .split(|t| *t == Token::Symbol(';'))
        .find_map(refused_statement)
        .map(Refusal::Statement)
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    /// A keyword, a name or a number, in upper case; a quoted name without its quotes.
    Word(String),
    Text,
    Symbol(char),
}

/// StarRocks reads keywords through `Character.toUpperCase`, under which two letters outside
/// ASCII become ASCII ones (`ı`, `ſ`).
fn upper(c: char) -> char {
    match c {
        'ı' => 'I',
        'ſ' => 'S',
        c => c.to_ascii_uppercase(),
    }
}

/// The engine's letters end at U+FFFF; it skips a character above that.
fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '$' | '\u{80}'..='\u{ffff}')
}

/// How much white space `sql` starts with. U+3000 is white space in a run of it, and a letter
/// in a word: the longer reading wins, as in the engine.
fn white_space(sql: &str) -> usize {
    let run = |inside: fn(char) -> bool| sql.find(|c| !inside(c)).unwrap_or(sql.len());
    let space = run(|c| matches!(c, ' ' | '\r' | '\n' | '\t' | '\u{3000}'));
    if space >= run(is_word) {
        space
    } else {
        0
    }
}

/// The tokens the engine's parser sees; comments and white space are none. `None` when a
/// comment, string or quoted name does not end.
fn tokens(sql: &str) -> Option<Vec<Token>> {
    let mut out = Vec::new();
    let mut rest = sql;
    while let Some(c) = rest.chars().next() {
        let space = white_space(rest);
        if space > 0 {
            rest = &rest[space..];
        } else if let Some(comment) = rest.strip_prefix("/*") {
            rest = &comment[comment.find("*/")? + 2..];
        } else if rest.starts_with("--") {
            rest = &rest[rest.find(['\r', '\n']).unwrap_or(rest.len())..];
        } else if matches!(c, '\'' | '"' | '`') {
            let (inner, after) = quoted(rest, c)?;
            out.push(match c {
                '`' => Token::Word(inner.chars().map(upper).collect()),
                _ => Token::Text,
            });
            rest = after;
        } else if is_word(c) {
            let end = rest.find(|c| !is_word(c)).unwrap_or(rest.len());
            out.push(Token::Word(rest[..end].chars().map(upper).collect()));
            rest = &rest[end..];
        } else {
            out.push(Token::Symbol(c));
            rest = &rest[c.len_utf8()..];
        }
    }
    Some(out)
}

/// The inside of the quoted text `sql` starts with, and what follows it. A doubled quote stands
/// for one; a backslash takes the next character with it, except in a quoted name.
fn quoted(sql: &str, quote: char) -> Option<(&str, &str)> {
    let mut chars = sql.char_indices().skip(1).peekable();
    while let Some((at, c)) = chars.next() {
        if c == '\\' && quote != '`' {
            chars.next()?;
        } else if c == quote {
            if chars.peek().is_some_and(|(_, next)| *next == quote) {
                chars.next();
            } else {
                return Some((&sql[1..at], &sql[at + 1..]));
            }
        }
    }
    None
}

/// The name of one statement that must not run on a shared login.
fn refused_statement(statement: &[Token]) -> Option<&'static str> {
    let words = words(statement);
    let is = |at: usize, word: &str| words.get(at).is_some_and(|w| *w == word);
    match *words.first()? {
        "KILL" => Some("KILL"),
        "ADMIN" => Some("ADMIN"),
        "EXECUTE" if is(1, "AS") => Some("EXECUTE AS"),
        "ALTER" if is(1, "USER") => Some("ALTER USER"),
        "SHOW" if is(1, "PROCESSLIST") || (is(1, "FULL") && is(2, "PROCESSLIST")) => {
            Some("SHOW PROCESSLIST")
        }
        "SET" => statement
            .split(|t| *t == Token::Symbol(','))
            .find_map(refused_setting),
        _ => None,
    }
}

/// One item of a `SET` list, the first one with its `SET`. Only what is set decides, not the
/// value: the words before the first `=`. The engine skips characters it does not know, so only
/// words count, and nothing between them.
fn refused_setting(item: &[Token]) -> Option<&'static str> {
    let name = item.split(|t| *t == Token::Symbol('=')).next()?;
    let words = words(name);
    let words = words.strip_prefix(&["SET"]).unwrap_or(&words);
    match *words {
        ["PASSWORD", ..] => Some("SET PASSWORD"),
        ["PROPERTY", ..] => Some("SET PROPERTY"),
        ["DEFAULT", "ROLE", ..] => Some("SET DEFAULT ROLE"),
        _ if words.contains(&"GLOBAL") => Some("SET GLOBAL"),
        _ => None,
    }
}

fn words(tokens: &[Token]) -> Vec<&str> {
    tokens
        .iter()
        .filter_map(|t| match t {
            Token::Word(w) => Some(w.as_str()),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{refused, Refusal};

    #[test]
    fn statements_for_the_administrator_are_named() {
        for (sql, name) in [
            ("KILL 5", "KILL"),
            ("kill query '0192-ab'", "KILL"),
            ("KILL ANALYZE 5", "KILL"),
            ("KILL /*;*/ QUERY 5", "KILL"),
            ("KILL -- ;\n 5", "KILL"),
            ("K\u{131}LL 5", "KILL"),
            ("\u{3000} \u{3000} KILL 5", "KILL"),
            (" \u{3000} KILL 5", "KILL"),
            ("SELECT 1; KILL 5", "KILL"),
            ("SELECT 'a\\';'; KILL 5", "KILL"),
            ("SELECT 'a'';'; KILL 5", "KILL"),
            ("SELECT `a\\`; KILL 5", "KILL"),
            ("/* /* */ KILL 5 -- */", "KILL"),
            ("/*/ */ KILL 5", "KILL"),
            ("-- a\rKILL 5", "KILL"),
            ("# KILL 5", "KILL"),
            (
                "SELECT * FROM (SELECT 1) t; kill 5; SELECT * FROM (SELECT 1",
                "KILL",
            ),
            ("ADMIN SET FRONTEND CONFIG ('a'='b')", "ADMIN"),
            ("ADMIN /*;*/ SHOW FRONTEND CONFIG", "ADMIN"),
            ("ADM\u{131}N SHOW FRONTEND CONFIG", "ADMIN"),
            ("EXECUTE AS ann WITH NO REVERT; SELECT 1", "EXECUTE AS"),
            ("EXECUTE /*;*/ AS root", "EXECUTE AS"),
            ("execute/**/as `ann`", "EXECUTE AS"),
            ("ALTER USER svc IDENTIFIED BY 'x'", "ALTER USER"),
            ("ALTER /*;*/ USER svc IDENTIFIED BY 'x'", "ALTER USER"),
            ("SHOW FULL PROCESSLIST", "SHOW PROCESSLIST"),
            ("SHOW /*;*/ PROCESSLIST", "SHOW PROCESSLIST"),
            ("\u{17f}HOW PROCESSLIST", "SHOW PROCESSLIST"),
            ("SET GLOBAL a = 1", "SET GLOBAL"),
            ("SET @@global.a = 1", "SET GLOBAL"),
            ("SET @a = 1, GLOBAL b = 1", "SET GLOBAL"),
            ("SET @@/**/global.a = 1", "SET GLOBAL"),
            ("SET @ @global.a = 1", "SET GLOBAL"),
            ("SET @#@global.a = 1", "SET GLOBAL"),
            ("SET @b = 1, @\\@global.a = 1", "SET GLOBAL"),
            ("SET @a = ';', GLOBAL b = 1", "SET GLOBAL"),
            ("SET @a = '--', GLOBAL b = 1", "SET GLOBAL"),
            ("SET @a = '/*', GLOBAL b = 1, @c = '*/'", "SET GLOBAL"),
            ("SET PASSWORD = PASSWORD('x')", "SET PASSWORD"),
            ("SET PASSWORD FOR a = 'x'", "SET PASSWORD"),
            ("SET @a = 1, PASSWORD = PASSWORD('x')", "SET PASSWORD"),
            ("SET a = 300, /*;*/ PASSWORD = 'x'", "SET PASSWORD"),
            ("SET @a = (SELECT 1, 2), PASSWORD = 'x'", "SET PASSWORD"),
            ("SET PROPERTY FOR 'a' 'b' = 'c'", "SET PROPERTY"),
            ("SET DEFAULT ROLE NONE TO svc", "SET DEFAULT ROLE"),
            ("\u{1f600}KILL 5", "KILL"),
            ("KILL\u{1f600} 5", "KILL"),
            ("SELECT 1;\u{1f600}KILL 5", "KILL"),
            ("\u{10ffff}ADMIN SHOW FRONTEND CONFIG", "ADMIN"),
            ("\u{10000}SHOW PROCESSLIST", "SHOW PROCESSLIST"),
            ("SET \u{1f600}GLOBAL a = 1", "SET GLOBAL"),
            ("SET @\u{1f600}@global.a = 1", "SET GLOBAL"),
            ("\\SET PASSWORD FOR 'x' = 'y'", "SET PASSWORD"),
            ("\u{1}SET PASSWORD = 'x'", "SET PASSWORD"),
            ("\u{1f600}SET PASSWORD = 'x'", "SET PASSWORD"),
            ("SET \\ PASSWORD = 'x'", "SET PASSWORD"),
            ("\\SET PROPERTY FOR 'x' 'a' = 'b'", "SET PROPERTY"),
            ("\u{1}SET PROPERTY FOR 'x' 'a' = 'b'", "SET PROPERTY"),
            ("\u{1f600}SET PROPERTY FOR 'x' 'a' = 'b'", "SET PROPERTY"),
            ("\\SET DEFAULT ROLE ALL TO x", "SET DEFAULT ROLE"),
            ("\u{1}SET DEFAULT ROLE ALL TO x", "SET DEFAULT ROLE"),
            ("\u{1f600}SET DEFAULT \\ ROLE ALL TO x", "SET DEFAULT ROLE"),
            // Also a person's own variable of such a name: an exception for it needs the exact
            // place of every character the engine skips.
            ("SET @password = 1", "SET PASSWORD"),
            ("SET @a = 1, @global = 2", "SET GLOBAL"),
        ] {
            assert_eq!(refused(sql), Some(Refusal::Statement(name)), "{sql}");
        }
    }

    #[test]
    fn a_text_without_a_certain_reading_is_refused() {
        for sql in [
            "SELECT 'a",
            "SELECT \"a",
            "SELECT `a",
            "SELECT 1 /* a",
            "SELECT 'a\\'",
            "/*/",
        ] {
            assert_eq!(refused(sql), Some(Refusal::Unreadable), "{sql}");
        }
    }

    #[test]
    fn ordinary_statements_pass() {
        for sql in [
            "",
            ";",
            "SELECT kill, admin FROM t",
            "SELECT\n  kill\n, 5 FROM t",
            "SELECT 'KILL 5; KILL 5'",
            "SELECT 1 -- ; KILL 5",
            "SELECT 1 /* it's; KILL 5 */ FROM t",
            "INSERT INTO t VALUES ('; KILL 5')",
            "UPDATE users -- reset\nSET password = 'x'",
            "UPDATE t /* c */ SET scope = 'global', password = 1",
            "SET query_timeout = 300, @a = 'PASSWORD'",
            "SET @a = 'GLOBAL'",
            "SET query_timeout = @@GLOBAL.query_timeout",
            "SET SESSION query_timeout = 300",
            "SET ROLE ALL",
            "EXECUTE p USING @a",
            "ALTER TABLE users ADD COLUMN a INT",
            "SHOW FULL TABLES",
            "SELECT '\u{e9}' AS \"x;\"\"KILL 5\"",
            "SELECT '\u{1f600}; KILL 5'",
            "SELECT \u{ffff}KILL FROM t",
        ] {
            assert_eq!(refused(sql), None, "{sql}");
        }
    }
}
