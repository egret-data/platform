//! dbt node selection over a parsed manifest, for the selector preview and (later) the backfill
//! plan. Pure: a [`Manifest`] and two strings in, the matching models out. It never compiles or
//! runs dbt, so it answers "how many models would this select" and nothing else.
//!
//! Supported (v1): a name or glob (`stg_*`), `tag:`, `path:` (a file, a directory or a glob),
//! graph operators `+x`, `x+`, `N+x`, `x+N` (`N` at most [`MAX_DEPTH`]) and `@x`, a space for union
//! and a comma for intersection. `exclude` takes the same syntax and is subtracted. Any other
//! method (`source:`, `config.*:`, `state:`, `result:`, `resource_type:`, ...) is refused, because
//! counting it as zero models would be a wrong answer that looks right.

use std::collections::{BTreeSet, VecDeque};
use std::fmt;

use crate::plan::Manifest;

/// Deepest `N` of `N+x` / `x+N`.
pub const MAX_DEPTH: usize = 20;
/// Most space-separated terms in one of `select` / `exclude`.
pub const MAX_TERMS: usize = 50;
/// Most parts (what a space or a comma separates) in one of `select` / `exclude`.
pub const MAX_PARTS: usize = 100;
/// Longest `select` / `exclude`, the same bound the run argv takes.
pub const MAX_LEN: usize = 500;

/// A model, seed or snapshot a selector matched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeRef {
    pub unique_id: String,
    pub name: String,
    /// The file it is defined in, relative to the project root.
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelectorError {
    /// Not a selector: bad characters, too long, an empty part, a bad depth.
    Invalid(String),
    /// A selector dbt takes but the preview does not count.
    Unsupported(String),
    /// A graph operator (`+`, `@`) on a manifest that holds no dependencies. Not the caller's
    /// fault: the manifest is unusable for this, as if it were missing.
    NoGraph,
}

impl fmt::Display for SelectorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(m) => write!(f, "invalid selector: {m}"),
            Self::Unsupported(m) => write!(f, "not supported in the preview: {m}"),
            Self::NoGraph => f.write_str("the manifest has no child_map or parent_map"),
        }
    }
}

impl std::error::Error for SelectorError {}

fn invalid<T>(m: impl Into<String>) -> Result<T, SelectorError> {
    Err(SelectorError::Invalid(m.into()))
}

/// The models `select` picks and `exclude` does not, by `unique_id`. An empty `select` is every
/// model (as in dbt); an empty `exclude` removes nothing.
pub fn select(
    manifest: &Manifest,
    select: &str,
    exclude: &str,
) -> Result<Vec<NodeRef>, SelectorError> {
    // Both are parsed before either is evaluated: a bad `exclude` is refused even when `select`
    // matches nothing.
    let sel = parse(select, "select")?;
    let exc = parse(exclude, "exclude")?;
    if !manifest.has_graph() && sel.iter().chain(&exc).flatten().any(Part::walks) {
        return Err(SelectorError::NoGraph);
    }
    let all: BTreeSet<&str> = manifest.built_nodes().map(|(id, _)| id).collect();
    let mut picked: BTreeSet<&str> = if sel.is_empty() {
        all.clone()
    } else {
        eval(manifest, &all, &sel)
    };
    if !exc.is_empty() {
        for id in eval(manifest, &all, &exc) {
            picked.remove(id);
        }
    }
    Ok(manifest
        .built_nodes()
        .filter(|(id, _)| picked.contains(id))
        .map(|(id, name)| NodeRef {
            unique_id: id.to_string(),
            name: name.to_string(),
            path: manifest.path_of(id).to_string(),
        })
        .collect())
}

#[derive(Debug, PartialEq)]
enum Method {
    Name,
    Tag,
    Path,
}

#[derive(Debug, PartialEq)]
struct Part {
    /// `@x`: x, everything below it, and everything those need.
    at: bool,
    /// `Some(None)` is `+x` with no limit, `Some(Some(n))` is `n+x`.
    up: Option<Option<usize>>,
    down: Option<Option<usize>>,
    method: Method,
    value: String,
}

/// Terms (union) of parts (intersection).
type Terms = Vec<Vec<Part>>;

fn parse(s: &str, what: &str) -> Result<Terms, SelectorError> {
    if s.trim().is_empty() {
        return Ok(Vec::new());
    }
    crate::argv::check_select(s.trim(), what).map_err(|_| {
        SelectorError::Invalid(format!(
            "{what}: letters, digits and _ . : + @ * / , - and spaces only, none starting with `-`"
        ))
    })?;
    if s.len() > MAX_LEN {
        return invalid(format!("{what} is longer than {MAX_LEN} characters"));
    }
    let terms: Vec<&str> = s.split_whitespace().collect();
    if terms.len() > MAX_TERMS {
        return invalid(format!("{what} has more than {MAX_TERMS} terms"));
    }
    // A comma makes another part inside a term, so the terms alone do not bound the work.
    if terms.iter().map(|t| t.split(',').count()).sum::<usize>() > MAX_PARTS {
        return invalid(format!("{what} has more than {MAX_PARTS} parts"));
    }
    terms
        .into_iter()
        .map(|t| t.split(',').map(parse_part).collect())
        .collect()
}

fn depth(digits: &str) -> Result<usize, SelectorError> {
    match digits.parse::<usize>() {
        Ok(n) if n <= MAX_DEPTH => Ok(n),
        _ => invalid(format!("a depth is at most {MAX_DEPTH}")),
    }
}

fn parse_part(raw: &str) -> Result<Part, SelectorError> {
    let (at, mut s) = match raw.strip_prefix('@') {
        Some(r) => (true, r),
        None => (false, raw),
    };
    let mut up = None;
    let mut down = None;
    // `+x` or `N+x`.
    let lead = s.bytes().take_while(u8::is_ascii_digit).count();
    if s[lead..].starts_with('+') {
        up = Some(if lead == 0 {
            None
        } else {
            Some(depth(&s[..lead])?)
        });
        s = &s[lead + 1..];
    }
    // `x+` or `x+N`.
    let tail = s.bytes().rev().take_while(u8::is_ascii_digit).count();
    let head = &s[..s.len() - tail];
    if let Some(stripped) = head.strip_suffix('+') {
        down = Some(if tail == 0 {
            None
        } else {
            Some(depth(&s[s.len() - tail..])?)
        });
        s = stripped;
    }
    if at && (up.is_some() || down.is_some()) {
        return invalid("`@` cannot be combined with `+`");
    }
    if s.is_empty() || s.contains('+') || s.contains('@') {
        return invalid(format!("`{raw}` is not a selector"));
    }
    let (method, value) = match s.split_once(':') {
        Some((m, v)) => {
            let method = match m {
                "tag" => Method::Tag,
                "path" => Method::Path,
                "name" => Method::Name,
                other => {
                    return Err(SelectorError::Unsupported(format!(
                        "the method `{other}:` is not counted"
                    )));
                }
            };
            (method, v)
        }
        // dbt reads a bare value with a slash as a path.
        None if s.contains('/') => (Method::Path, s),
        None => (Method::Name, s),
    };
    if value.is_empty() {
        return invalid(format!("`{raw}` has nothing after the method"));
    }
    // A dot in a name is a `package.model`, an fqn (`models.staging`) or a file name: dbt reads
    // those as other selectors. Matching them as a name would answer 0 for a real selector.
    if method == Method::Name && value.contains('.') {
        return Err(SelectorError::Unsupported(format!(
            "`{raw}` has a `.`: package names, fqns and file names are not matched; use a model \
             name, or `path:` for a file or directory"
        )));
    }
    Ok(Part {
        at,
        up,
        down,
        method,
        value: value.to_string(),
    })
}

impl Part {
    fn walks(&self) -> bool {
        self.at || self.up.is_some() || self.down.is_some()
    }
}

fn eval<'a>(m: &'a Manifest, all: &BTreeSet<&'a str>, terms: &Terms) -> BTreeSet<&'a str> {
    let mut out: BTreeSet<&'a str> = BTreeSet::new();
    for term in terms {
        let mut acc: Option<BTreeSet<&'a str>> = None;
        for part in term {
            let set = eval_part(m, all, part);
            acc = Some(match acc {
                None => set,
                Some(a) => a.intersection(&set).copied().collect(),
            });
        }
        out.extend(acc.unwrap_or_default());
    }
    out
}

fn eval_part<'a>(m: &'a Manifest, all: &BTreeSet<&'a str>, p: &Part) -> BTreeSet<&'a str> {
    let base: BTreeSet<&'a str> = m
        .built_nodes()
        .filter(|(id, name)| match p.method {
            Method::Name => glob(&p.value, name),
            Method::Tag => m.tags_of(id).iter().any(|t| glob(&p.value, t)),
            Method::Path => path_matches(&p.value, m.path_of(id)),
        })
        .map(|(id, _)| id)
        .collect();
    let mut out = base.clone();
    if p.at {
        let below = walk(&base, None, |id| m.children_of(id));
        let seeds: BTreeSet<&str> = base.iter().chain(below.iter()).copied().collect();
        out.extend(below);
        out.extend(walk(&seeds, None, |id| m.parents_of(id)));
    }
    if let Some(d) = p.up {
        out.extend(walk(&base, d, |id| m.parents_of(id)));
    }
    if let Some(d) = p.down {
        out.extend(walk(&base, d, |id| m.children_of(id)));
    }
    // The walk goes through tests and sources; only models, seeds and snapshots are counted.
    out.retain(|id| all.contains(id));
    out
}

/// Everything reachable from `from` in at most `limit` steps (all of it when `None`), `from`
/// itself left out unless a cycle leads back to it.
fn walk<'a>(
    from: &BTreeSet<&'a str>,
    limit: Option<usize>,
    next: impl Fn(&'a str) -> &'a [String],
) -> BTreeSet<&'a str> {
    let mut seen: BTreeSet<&'a str> = BTreeSet::new();
    let mut queue: VecDeque<(&'a str, usize)> = from.iter().map(|id| (*id, 0)).collect();
    while let Some((id, d)) = queue.pop_front() {
        if limit.is_some_and(|l| d >= l) {
            continue;
        }
        for n in next(id) {
            if seen.insert(n.as_str()) {
                queue.push_back((n.as_str(), d + 1));
            }
        }
    }
    seen
}

/// `*` matches any run of characters (slashes included); everything else matches itself.
fn glob(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while ti < t.len() {
        if pi < p.len() && p[pi] == '*' {
            star = Some((pi, ti));
            pi += 1;
        } else if pi < p.len() && p[pi] == t[ti] {
            pi += 1;
            ti += 1;
        } else if let Some((sp, st)) = star {
            pi = sp + 1;
            ti = st + 1;
            star = Some((sp, st + 1));
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|c| *c == '*')
}

/// The pattern names the file, a directory above it, or a glob of either.
fn path_matches(pattern: &str, file: &str) -> bool {
    if file.is_empty() {
        return false;
    }
    let pattern = pattern.trim_end_matches('/');
    let mut end = 0;
    for seg in file.split('/') {
        end += seg.len();
        if glob(pattern, &file[..end]) {
            return true;
        }
        end += 1;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn node(name: &str, kind: &str, tags: &[&str], path: &str) -> Value {
        json!({"name": name, "resource_type": kind, "tags": tags, "original_file_path": path,
               "checksum": {"checksum": "x"}, "config": {"materialized": "table"}})
    }

    /// A JSON object built in code: a key that is computed cannot go through `json!`.
    fn obj(items: Vec<(String, Value)>) -> Value {
        Value::Object(items.into_iter().collect())
    }

    fn edges(list: &[(&str, &[&str])]) -> Value {
        obj(list
            .iter()
            .map(|(k, v)| (k.to_string(), json!(v)))
            .collect())
    }

    fn manifest_of(v: Value) -> Manifest {
        crate::plan::parse_manifest(v.to_string().as_bytes()).unwrap()
    }

    const A: &str = "model.p.a";
    const B: &str = "model.p.b";
    const C: &str = "model.p.c";
    const D: &str = "model.p.d";
    const E: &str = "model.p.e";

    fn graph_nodes() -> Value {
        obj(vec![
            (
                A.into(),
                node("a", "model", &["daily"], "models/staging/a.sql"),
            ),
            (
                B.into(),
                node("b", "model", &["daily", "finance"], "models/staging/b.sql"),
            ),
            (C.into(), node("c", "model", &[], "models/marts/c.sql")),
            (
                D.into(),
                node("d", "model", &["finance"], "models/marts/d.sql"),
            ),
            (
                E.into(),
                node("e", "model", &["finance"], "models/other/e.sql"),
            ),
            ("seed.p.s".into(), node("s", "seed", &[], "seeds/s.csv")),
            (
                "test.p.t1".into(),
                node("t1", "test", &["daily"], "models/staging/a.yml"),
            ),
        ])
    }

    fn graph_children() -> Value {
        edges(&[
            ("source.p.raw", &[A]),
            (A, &[B, D]),
            (B, &[C, "test.p.t1"]),
            (C, &[]),
            (D, &[]),
            (E, &[]),
        ])
    }

    fn graph_parents() -> Value {
        edges(&[
            (A, &["source.p.raw"]),
            (B, &[A]),
            (C, &[B]),
            (D, &[A]),
            (E, &[]),
            ("test.p.t1", &[B]),
        ])
    }

    // raw -> a -> b -> c, a -> d, b -> test t1, e alone.
    fn graph(with_parent_map: bool) -> Manifest {
        let mut v = json!({"nodes": graph_nodes(), "child_map": graph_children()});
        if with_parent_map {
            v["parent_map"] = graph_parents();
        }
        manifest_of(v)
    }

    fn names(m: &Manifest, sel: &str, exc: &str) -> Vec<String> {
        select(m, sel, exc)
            .unwrap()
            .into_iter()
            .map(|n| n.name)
            .collect()
    }

    fn refused(sel: &str, exc: &str) -> SelectorError {
        select(&graph(true), sel, exc).unwrap_err()
    }

    #[test]
    fn empty_select_is_every_model_seed_and_snapshot_but_no_test() {
        let m = graph(true);
        assert_eq!(names(&m, "", ""), ["a", "b", "c", "d", "e", "s"]);
        assert_eq!(names(&m, "  ", "  "), ["a", "b", "c", "d", "e", "s"]);
    }

    #[test]
    fn a_name_a_glob_and_an_explicit_name_method() {
        let m = graph(true);
        assert_eq!(names(&m, "b", ""), ["b"]);
        assert_eq!(names(&m, "name:b", ""), ["b"]);
        assert_eq!(names(&m, "*", ""), ["a", "b", "c", "d", "e", "s"]);
        assert_eq!(names(&m, "t*", ""), Vec::<String>::new());
        assert_eq!(names(&m, "no_such_model", ""), Vec::<String>::new());
    }

    #[test]
    fn tags_match_models_and_never_a_test_that_carries_the_tag() {
        let m = graph(true);
        assert_eq!(names(&m, "tag:daily", ""), ["a", "b"]);
        assert_eq!(names(&m, "tag:finance", ""), ["b", "d", "e"]);
        assert_eq!(names(&m, "tag:fin*", ""), ["b", "d", "e"]);
        assert_eq!(names(&m, "tag:none", ""), Vec::<String>::new());
    }

    #[test]
    fn a_path_is_a_file_a_directory_or_a_glob() {
        let m = graph(true);
        assert_eq!(names(&m, "path:models/staging", ""), ["a", "b"]);
        assert_eq!(names(&m, "path:models/staging/", ""), ["a", "b"]);
        assert_eq!(names(&m, "path:models/marts/c.sql", ""), ["c"]);
        assert_eq!(names(&m, "path:models/*/d.sql", ""), ["d"]);
        assert_eq!(names(&m, "path:models/stag", ""), Vec::<String>::new());
        // A bare value with a slash is a path, as in dbt.
        assert_eq!(names(&m, "models/marts", ""), ["c", "d"]);
        assert_eq!(names(&m, "path:seeds", ""), ["s"]);
    }

    #[test]
    fn parents_and_children_with_and_without_a_depth() {
        let m = graph(true);
        assert_eq!(names(&m, "+c", ""), ["a", "b", "c"]);
        assert_eq!(names(&m, "1+c", ""), ["b", "c"]);
        assert_eq!(names(&m, "a+", ""), ["a", "b", "c", "d"]);
        assert_eq!(names(&m, "a+1", ""), ["a", "b", "d"]);
        assert_eq!(names(&m, "+b+", ""), ["a", "b", "c"]);
        assert_eq!(names(&m, "1+b+1", ""), ["a", "b", "c"]);
        assert_eq!(names(&m, "0+b", ""), ["b"]);
        assert_eq!(names(&m, "+e", ""), ["e"]);
    }

    #[test]
    fn at_takes_the_children_and_what_the_children_need() {
        let m = graph(true);
        // b: itself, c below it, and a (which b and c need). d is a's child, not b's.
        assert_eq!(names(&m, "@b", ""), ["a", "b", "c"]);
        // a: b, c, d below; their parents are a already.
        assert_eq!(names(&m, "@a", ""), ["a", "b", "c", "d"]);
        assert_eq!(names(&m, "@e", ""), ["e"]);
    }

    #[test]
    fn parents_come_from_the_children_when_the_manifest_has_no_parent_map() {
        let m = graph(false);
        assert_eq!(names(&m, "+c", ""), ["a", "b", "c"]);
        assert_eq!(names(&m, "@b", ""), ["a", "b", "c"]);
    }

    #[test]
    fn a_space_is_a_union_and_a_comma_an_intersection() {
        let m = graph(true);
        assert_eq!(names(&m, "c e", ""), ["c", "e"]);
        assert_eq!(names(&m, "tag:daily,tag:finance", ""), ["b"]);
        assert_eq!(names(&m, "tag:finance,path:models/marts", ""), ["d"]);
        assert_eq!(names(&m, "tag:daily,tag:finance e", ""), ["b", "e"]);
        assert_eq!(names(&m, "+c,tag:daily", ""), ["a", "b"]);
        assert_eq!(names(&m, "tag:daily,tag:none", ""), Vec::<String>::new());
    }

    #[test]
    fn exclude_subtracts_with_the_same_syntax() {
        let m = graph(true);
        assert_eq!(names(&m, "", "tag:finance"), ["a", "c", "s"]);
        assert_eq!(names(&m, "a+", "d"), ["a", "b", "c"]);
        assert_eq!(names(&m, "a+", "b+"), ["a", "d"]);
        assert_eq!(names(&m, "tag:daily", "tag:daily"), Vec::<String>::new());
        assert_eq!(names(&m, "c", "e"), ["c"]);
    }

    #[test]
    fn the_result_carries_unique_id_name_and_path_by_unique_id() {
        let r = select(&graph(true), "tag:finance", "").unwrap();
        assert_eq!(
            r[0],
            NodeRef {
                unique_id: "model.p.b".into(),
                name: "b".into(),
                path: "models/staging/b.sql".into()
            }
        );
        let ids: Vec<_> = r.iter().map(|n| n.unique_id.as_str()).collect();
        assert_eq!(ids, ["model.p.b", "model.p.d", "model.p.e"]);
    }

    #[test]
    fn syntax_errors_are_refused_not_counted_as_zero() {
        for bad in [
            "+", "tag:", "a,,b", "a,", ",a", "++a", "a++", "@", "@+a", "@a+", "$a",
        ] {
            assert!(
                matches!(refused(bad, ""), SelectorError::Invalid(_)),
                "select {bad:?}"
            );
        }
        // The same goes for exclude, even when select would match nothing.
        assert!(matches!(
            select(&graph(true), "no_such", "tag:"),
            Err(SelectorError::Invalid(_))
        ));
    }

    #[test]
    fn methods_the_preview_does_not_count_are_refused_by_name() {
        for m in [
            "source:raw.t",
            "resource_type:model",
            "config.materialized:table",
            "state:modified",
            "result:error",
            "fqn:p.a",
            "package:p",
            "exposure:x",
        ] {
            match refused(m, "") {
                e @ SelectorError::Unsupported(_) => {
                    assert!(
                        e.to_string().starts_with("not supported in the preview: "),
                        "{e}"
                    )
                }
                e => panic!("{m}: {e:?}"),
            }
            assert!(
                matches!(refused("", m), SelectorError::Unsupported(_)),
                "exclude {m}"
            );
        }
    }

    #[test]
    fn display_tells_a_bad_selector_from_one_the_preview_does_not_count() {
        let bad = refused("tag:", "").to_string();
        assert!(bad.starts_with("invalid selector: "), "{bad}");
        let no = refused("state:modified", "").to_string();
        assert!(no.starts_with("not supported in the preview: "), "{no}");
        assert!(no.contains("`state:`"), "{no}");
    }

    #[test]
    fn commas_count_as_parts_too() {
        let m = graph(true);
        let hundred = vec!["a"; MAX_PARTS].join(",");
        assert!(select(&m, &hundred, "").is_ok());
        let too_many = vec!["a"; MAX_PARTS + 1].join(",");
        assert!(matches!(refused(&too_many, ""), SelectorError::Invalid(_)));
        // Terms and commas add up: 40 terms of 3 parts.
        let mixed = vec!["a,a,a"; 40].join(" ");
        assert!(matches!(refused(&mixed, ""), SelectorError::Invalid(_)));
        assert!(matches!(refused("", &too_many), SelectorError::Invalid(_)));
    }

    #[test]
    fn limits_depth_terms_and_length() {
        let m = graph(true);
        assert!(select(&m, "20+c", "").is_ok());
        assert!(select(&m, "a+20", "").is_ok());
        assert!(matches!(refused("21+c", ""), SelectorError::Invalid(_)));
        assert!(matches!(refused("a+21", ""), SelectorError::Invalid(_)));
        assert!(matches!(
            refused("99999999999999999999+c", ""),
            SelectorError::Invalid(_)
        ));
        let fifty = vec!["a"; MAX_TERMS].join(" ");
        assert!(select(&m, &fifty, "").is_ok());
        let fifty_one = vec!["a"; MAX_TERMS + 1].join(" ");
        assert!(matches!(refused(&fifty_one, ""), SelectorError::Invalid(_)));
        let long = "a".repeat(MAX_LEN + 1);
        assert!(matches!(refused(&long, ""), SelectorError::Invalid(_)));
        assert!(matches!(refused("", &long), SelectorError::Invalid(_)));
        // Characters the run argv refuses are refused here too (no flags, no shell).
        assert!(matches!(refused("-a", ""), SelectorError::Invalid(_)));
        assert!(matches!(refused("a;b", ""), SelectorError::Invalid(_)));
    }

    #[test]
    fn a_manifest_without_tags_or_paths_still_selects_by_name() {
        let v = json!({"nodes": {"model.p.x": {"name": "x", "resource_type": "model"}}});
        let m = crate::plan::parse_manifest(v.to_string().as_bytes()).unwrap();
        assert_eq!(names(&m, "x", ""), ["x"]);
        assert_eq!(names(&m, "tag:any", ""), Vec::<String>::new());
        assert_eq!(names(&m, "path:models", ""), Vec::<String>::new());
        assert_eq!(select(&m, "", "").unwrap()[0].path, "");
    }

    #[test]
    fn a_dotted_bare_value_is_a_package_an_fqn_or_a_file_so_it_is_refused() {
        for v in [
            "pkg.stg_orders",
            "stg_orders.sql",
            "models.staging",
            "name:a.b",
            "+a.b",
            "a.b+",
        ] {
            assert!(
                matches!(refused(v, ""), SelectorError::Unsupported(_)),
                "select {v:?}"
            );
            assert!(
                matches!(refused("", v), SelectorError::Unsupported(_)),
                "exclude {v:?}"
            );
        }
        // A path with dots is still a path, and a tag may hold one.
        let m = graph(true);
        assert_eq!(names(&m, "path:models/staging/a.sql", ""), ["a"]);
        assert_eq!(names(&m, "models/marts/c.sql", ""), ["c"]);
        assert_eq!(names(&m, "tag:v1.0", ""), Vec::<String>::new());
    }

    #[test]
    fn children_come_from_the_parent_map_when_the_manifest_has_no_child_map() {
        let v = json!({"nodes": graph_nodes(), "parent_map": graph_parents()});
        let m = manifest_of(v);
        assert_eq!(names(&m, "a+", ""), ["a", "b", "c", "d"]);
        assert_eq!(names(&m, "a+1", ""), ["a", "b", "d"]);
        assert_eq!(names(&m, "+c", ""), ["a", "b", "c"]);
        assert_eq!(names(&m, "@b", ""), ["a", "b", "c"]);
    }

    #[test]
    fn without_a_child_map_or_a_parent_map_a_graph_operator_is_an_error_not_a_wrong_answer() {
        let m = manifest_of(json!({"nodes": graph_nodes()}));
        for sel in ["a+", "+a", "@a", "1+a", "tag:daily,a+"] {
            assert_eq!(
                select(&m, sel, "").unwrap_err(),
                SelectorError::NoGraph,
                "{sel}"
            );
        }
        assert_eq!(select(&m, "", "a+").unwrap_err(), SelectorError::NoGraph);
        // Selecting without walking never needed the graph.
        assert_eq!(names(&m, "a", ""), ["a"]);
        assert_eq!(names(&m, "tag:finance", "e"), ["b", "d"]);
        assert_eq!(names(&m, "", ""), ["a", "b", "c", "d", "e", "s"]);
    }

    #[test]
    fn a_depth_of_zero_is_the_node_alone() {
        let m = graph(true);
        assert_eq!(names(&m, "0+b", ""), ["b"]);
        assert_eq!(names(&m, "b+0", ""), ["b"]);
        assert_eq!(names(&m, "0+b+0", ""), ["b"]);
        assert_eq!(names(&m, "1+b+0", ""), ["a", "b"]);
        assert_eq!(names(&m, "0+b+1", ""), ["b", "c"]);
    }

    // A real dbt manifest is a DAG (dbt refuses a cycle). This pins only our defensive behaviour
    // on a hand-made or corrupt manifest: the walk ends, it does not loop.
    #[test]
    fn a_cycle_in_the_graph_ends_the_walk() {
        let nodes = obj(vec![
            (A.into(), node("a", "model", &[], "models/a.sql")),
            (B.into(), node("b", "model", &[], "models/b.sql")),
            (C.into(), node("c", "model", &[], "models/c.sql")),
        ]);
        let m = manifest_of(json!({"nodes": nodes,
            "child_map": edges(&[(A, &[B]), (B, &[C]), (C, &[A])])}));
        assert_eq!(names(&m, "+a", ""), ["a", "b", "c"]);
        assert_eq!(names(&m, "a+", ""), ["a", "b", "c"]);
        assert_eq!(names(&m, "+b+", ""), ["a", "b", "c"]);
        assert_eq!(names(&m, "@a", ""), ["a", "b", "c"]);
        assert_eq!(names(&m, "1+a", ""), ["a", "c"]);
    }

    #[test]
    fn a_tag_selects_seeds_and_snapshots_but_not_tests_or_sources() {
        let nodes = obj(vec![
            (
                "model.p.m".into(),
                node("m", "model", &["t"], "models/m.sql"),
            ),
            ("seed.p.s".into(), node("s", "seed", &["t"], "seeds/s.csv")),
            (
                "snapshot.p.sn".into(),
                node("sn", "snapshot", &["t"], "snapshots/sn.sql"),
            ),
            (
                "test.p.tt".into(),
                node("tt", "test", &["t"], "models/m.yml"),
            ),
            (
                "analysis.p.an".into(),
                node("an", "analysis", &["t"], "analyses/an.sql"),
            ),
        ]);
        let m = manifest_of(json!({"nodes": nodes, "child_map": {}}));
        assert_eq!(names(&m, "tag:t", ""), ["m", "s", "sn"]);
        assert_eq!(names(&m, "", "tag:t"), Vec::<String>::new());
        assert_eq!(names(&m, "path:seeds", ""), ["s"]);
        assert_eq!(names(&m, "sn", ""), ["sn"]);
        assert_eq!(names(&m, "tt", ""), Vec::<String>::new());
    }

    #[test]
    fn exclude_takes_graph_operators_including_at() {
        let m = graph(true);
        // @b = a, b, c.
        assert_eq!(names(&m, "", "@b"), ["d", "e", "s"]);
        assert_eq!(names(&m, "tag:daily", "@b"), Vec::<String>::new());
        assert_eq!(names(&m, "a+", "@c"), ["d"]);
        assert_eq!(names(&m, "tag:finance", "@d"), ["b", "e"]);
        assert_eq!(names(&m, "@a", "+c"), ["d"]);
    }

    #[test]
    fn glob_matches_stars_only() {
        assert!(glob("*", ""));
        assert!(glob("a*c", "abbc"));
        assert!(glob("a*c", "ac"));
        assert!(!glob("a*c", "acb"));
        assert!(glob("*b*", "abc"));
        assert!(!glob("a", "ab"));
        assert!(glob("a.b", "a.b"));
        assert!(!glob("a.b", "axb"));
    }
}
