//! The review and merge policy: `egret.yml` read from the base commit, the built-in defaults,
//! and the workspace floor. Pure: text in, a typed policy and its errors out, so the same code
//! serves the reload, the gate and the tests. A file with an error never produces a looser
//! policy: the caller keeps the last valid one (see `review_api::load_policy`).

use egret_dbt_api::*;
use serde::Deserialize;
use uuid::Uuid;

/// The checks `egret.yml` may require (and the custom checks it declares).
pub const BUILTIN_CHECKS: [&str; 6] = [
    "parse",
    "lint",
    "impact",
    "slim-build",
    "tests",
    "data-diff",
];

/// A custom check name: lowercase, digits, `_` and `-`, at most 40 characters.
pub fn valid_custom_name(n: &str) -> bool {
    let b = n.as_bytes();
    !b.is_empty()
        && b.len() <= 40
        && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit())
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'_' || *c == b'-')
}
const MAX_APPROVALS: i32 = 10;
const MAX_CUSTOM_CHECKS: usize = 10;
const MAX_CUSTOM_RUN: usize = 1000;
const MAX_CUSTOM_TIMEOUT_S: i64 = 900;
const MAX_PATTERNS: usize = 200;
const MAX_PATTERN_LEN: usize = 200;

/// `egret.yml` is read only up to this size.
pub const MAX_POLICY_BYTES: usize = 64 * 1024;

pub fn default_policy() -> DbtProjectPolicyDoc {
    DbtProjectPolicyDoc {
        version: 1,
        review: DbtReviewPolicy {
            required_approvals: 1,
            dismiss_stale: true,
            allow_self_approval: false,
            model_extending: DbtModelExtendingPolicy {
                required_approvals: 2,
                require: vec![],
            },
        },
        merge: DbtMergePolicy {
            methods: vec![DbtMergeMethod::Squash],
            require_mergeable: true,
        },
        checks: DbtChecksPolicy {
            required: ["parse", "lint", "slim-build", "tests"]
                .map(String::from)
                .into(),
            custom: vec![],
            data_diff: DbtDataDiffPolicy::default(),
        },
        owners: vec![],
        project_owners: vec![],
        protected_paths: vec![],
        design_gate: DbtDesignGatePolicy {
            enabled: false,
            path: "docs/designs/**".into(),
            status: "approved".into(),
            require: "changed".into(),
        },
        run_operations: vec![],
    }
}

pub fn default_floor() -> DbtPolicyFloor {
    DbtPolicyFloor {
        min_approvals: 1,
        forbid_self_approval: true,
        required_checks: vec![],
        allow_override: false,
        require_design_gate: None,
    }
}

// ── egret.yml ───────────────────────────────────────────────────────────────

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawDoc {
    version: Option<i32>,
    review: Option<RawReview>,
    merge: Option<RawMerge>,
    checks: Option<RawChecks>,
    owners: Option<Vec<RawOwner>>,
    project_owners: Option<Vec<String>>,
    protected_paths: Option<Vec<String>>,
    design_gate: Option<RawDesign>,
    run_operations: Option<Vec<String>>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawReview {
    required_approvals: Option<i32>,
    dismiss_stale: Option<bool>,
    allow_self_approval: Option<bool>,
    model_extending: Option<RawModelExtending>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawModelExtending {
    required_approvals: Option<i32>,
    require: Option<Vec<String>>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawMerge {
    methods: Option<Vec<String>>,
    require_mergeable: Option<bool>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawChecks {
    required: Option<Vec<String>>,
    custom: Option<Vec<RawCustomCheck>>,
    data_diff: Option<RawDataDiff>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawDataDiff {
    enabled: Option<bool>,
    max_models: Option<i64>,
    max_rows: Option<i64>,
    timeout_s: Option<i64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCustomCheck {
    name: String,
    run: Option<String>,
    timeout_s: Option<i64>,
    needs_engine: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawOwner {
    paths: Vec<String>,
    owners: Vec<String>,
    approvals: Option<i32>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawDesign {
    enabled: Option<bool>,
    path: Option<String>,
    status: Option<String>,
    require: Option<String>,
}

fn err(msg: impl Into<String>) -> DbtPolicyError {
    DbtPolicyError {
        line: None,
        column: None,
        message: msg.into(),
    }
}

/// An owner spec: `user:<uuid>`, `role:<name>` or `group:<name>`.
pub fn valid_owner(spec: &str) -> bool {
    match spec.split_once(':') {
        Some(("user", id)) => Uuid::parse_str(id).is_ok(),
        Some(("role" | "group", name)) => {
            !name.is_empty()
                && name.len() <= 100
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "_-. ".contains(c))
        }
        _ => false,
    }
}

fn check_patterns(what: &str, ps: &[String], out: &mut Vec<DbtPolicyError>) {
    if ps.len() > MAX_PATTERNS {
        out.push(err(format!("{what}: at most {MAX_PATTERNS} patterns")));
    }
    for p in ps {
        if p.is_empty() || p.len() > MAX_PATTERN_LEN || p.starts_with('/') || p.contains("..") {
            out.push(err(format!("{what}: `{p}` is not a valid path pattern")));
        }
    }
}

fn approvals(what: &str, v: i32, min: i32, out: &mut Vec<DbtPolicyError>) -> i32 {
    if !(min..=MAX_APPROVALS).contains(&v) {
        out.push(err(format!(
            "{what} must be between {min} and {MAX_APPROVALS}"
        )));
    }
    v.clamp(min, MAX_APPROVALS)
}

/// Parses and validates `egret.yml`. `Err` carries every problem found (with line and column for
/// a syntax error); the file is accepted only when there is none.
pub fn parse_policy(text: &str) -> Result<DbtProjectPolicyDoc, Vec<DbtPolicyError>> {
    if text.len() > MAX_POLICY_BYTES {
        return Err(vec![err(format!(
            "egret.yml is larger than {} KiB",
            MAX_POLICY_BYTES / 1024
        ))]);
    }
    let raw: RawDoc = match serde_norway::from_str(text) {
        Ok(r) => r,
        Err(e) => {
            let loc = e.location();
            return Err(vec![DbtPolicyError {
                line: loc.as_ref().and_then(|l| i32::try_from(l.line()).ok()),
                column: loc.as_ref().and_then(|l| i32::try_from(l.column()).ok()),
                message: e.to_string().chars().take(300).collect(),
            }]);
        }
    };
    let mut errs = Vec::new();
    let mut d = default_policy();
    match raw.version {
        None | Some(1) => {}
        Some(v) => errs.push(err(format!("version {v} is not supported (use 1)"))),
    }
    if let Some(r) = raw.review {
        if let Some(n) = r.required_approvals {
            d.review.required_approvals = approvals("review.required_approvals", n, 0, &mut errs);
        }
        if r.dismiss_stale == Some(false) {
            errs.push(err("review.dismiss_stale: false is not supported yet"));
        }
        if r.allow_self_approval == Some(true) {
            errs.push(err("review.allow_self_approval: true is not supported yet"));
        }
        if let Some(m) = r.model_extending {
            if let Some(n) = m.required_approvals {
                d.review.model_extending.required_approvals =
                    approvals("review.model_extending.required_approvals", n, 0, &mut errs);
            }
            if let Some(req) = m.require {
                for x in &req {
                    if x != "project_owner" {
                        errs.push(err(format!(
                            "review.model_extending.require: `{x}` is not known (use project_owner)"
                        )));
                    }
                }
                d.review.model_extending.require = req;
            }
        }
    }
    if let Some(m) = raw.merge {
        if let Some(ms) = m.methods {
            let mut v = Vec::new();
            for x in &ms {
                match x.as_str() {
                    "squash" => v.push(DbtMergeMethod::Squash),
                    "merge" => v.push(DbtMergeMethod::Merge),
                    "rebase" => v.push(DbtMergeMethod::Rebase),
                    o => errs.push(err(format!("merge.methods: `{o}` is not a merge method"))),
                }
            }
            if ms.is_empty() {
                errs.push(err("merge.methods must not be empty"));
            } else if !v.is_empty() {
                d.merge.methods = v;
            }
        }
        if let Some(b) = m.require_mergeable {
            d.merge.require_mergeable = b;
        }
    }
    if let Some(c) = raw.checks {
        let mut custom: Vec<DbtCustomCheck> = vec![];
        if let Some(list) = c.custom {
            if list.len() > MAX_CUSTOM_CHECKS {
                errs.push(err(format!(
                    "checks.custom has more than {MAX_CUSTOM_CHECKS} checks"
                )));
            }
            for (i, k) in list.into_iter().enumerate() {
                let at = format!("checks.custom[{i}]");
                if !valid_custom_name(&k.name) {
                    errs.push(err(format!(
                        "{at}.name: `{}` must match ^[a-z0-9][a-z0-9_-]{{0,39}}$",
                        k.name
                    )));
                } else if BUILTIN_CHECKS.contains(&k.name.as_str()) {
                    errs.push(err(format!(
                        "{at}.name: `{}` is a built-in check name",
                        k.name
                    )));
                } else if custom.iter().any(|x| x.name == k.name) {
                    errs.push(err(format!("{at}.name: `{}` is listed twice", k.name)));
                }
                let run = k.run.unwrap_or_default();
                if run.trim().is_empty() || run.len() > MAX_CUSTOM_RUN || run.contains('\0') {
                    errs.push(err(format!(
                        "{at}.run is required (1 to {MAX_CUSTOM_RUN} characters)"
                    )));
                }
                match k.timeout_s {
                    Some(t) if (1..=MAX_CUSTOM_TIMEOUT_S).contains(&t) => {
                        custom.push(DbtCustomCheck {
                            name: k.name,
                            run,
                            timeout_s: t as i32,
                            needs_engine: k.needs_engine.unwrap_or(false),
                        })
                    }
                    _ => errs.push(err(format!(
                        "{at}.timeout_s is required, between 1 and {MAX_CUSTOM_TIMEOUT_S}"
                    ))),
                }
            }
        }
        if let Some(req) = c.required {
            for x in &req {
                if !BUILTIN_CHECKS.contains(&x.as_str()) && !custom.iter().any(|k| &k.name == x) {
                    errs.push(err(format!("checks.required: `{x}` is not a check")));
                }
            }
            d.checks.required = req;
        }
        d.checks.custom = custom;
        if let Some(x) = c.data_diff {
            let dd = &mut d.checks.data_diff;
            if let Some(b) = x.enabled {
                dd.enabled = b;
            }
            if let Some(n) = x.max_models {
                if (1..=200).contains(&n) {
                    dd.max_models = n as i32;
                } else {
                    errs.push(err("checks.data_diff.max_models must be between 1 and 200"));
                }
            }
            if let Some(n) = x.max_rows {
                if (1..=10_000_000_000).contains(&n) {
                    dd.max_rows = n;
                } else {
                    errs.push(err(
                        "checks.data_diff.max_rows must be between 1 and 10000000000",
                    ));
                }
            }
            if let Some(n) = x.timeout_s {
                if (1..=3600).contains(&n) {
                    dd.timeout_s = n as i32;
                } else {
                    errs.push(err("checks.data_diff.timeout_s must be between 1 and 3600"));
                }
            }
        }
    }
    if let Some(os) = raw.owners {
        for (i, o) in os.into_iter().enumerate() {
            check_patterns(&format!("owners[{i}].paths"), &o.paths, &mut errs);
            if o.paths.is_empty() {
                errs.push(err(format!("owners[{i}].paths must not be empty")));
            }
            if o.owners.is_empty() {
                errs.push(err(format!("owners[{i}].owners must not be empty")));
            }
            for x in &o.owners {
                if !valid_owner(x) {
                    errs.push(err(format!(
                        "owners[{i}].owners: `{x}` is not user:<uuid>, role:<name> or group:<name>"
                    )));
                }
            }
            let n = approvals(
                &format!("owners[{i}].approvals"),
                o.approvals.unwrap_or(1),
                1,
                &mut errs,
            );
            d.owners.push(DbtOwnerRule {
                paths: o.paths,
                owners: o.owners,
                approvals: n,
            });
        }
    }
    if let Some(po) = raw.project_owners {
        for x in &po {
            if !valid_owner(x) {
                errs.push(err(format!(
                    "project_owners: `{x}` is not user:<uuid>, role:<name> or group:<name>"
                )));
            }
        }
        d.project_owners = po;
    }
    if let Some(pp) = raw.protected_paths {
        check_patterns("protected_paths", &pp, &mut errs);
        d.protected_paths = pp;
    }
    if let Some(g) = raw.design_gate {
        if let Some(b) = g.enabled {
            d.design_gate.enabled = b;
        }
        if let Some(p) = g.path {
            check_patterns("design_gate.path", std::slice::from_ref(&p), &mut errs);
            d.design_gate.path = p;
        }
        if let Some(s) = g.status {
            d.design_gate.status = s;
        }
        if let Some(r) = g.require.as_deref().filter(|r| *r == "approved") {
            d.design_gate.require = r.to_string();
        }
        match g.require.as_deref() {
            None | Some("changed") | Some("approved") => {}
            Some("exists") => errs.push(err("design_gate.require: exists is not supported yet")),
            Some(o) => errs.push(err(format!(
                "design_gate.require: `{o}` is not known (use changed or approved)"
            ))),
        }
    }
    if let Some(ops) = raw.run_operations {
        if ops.len() > crate::run_operation::MAX_ALLOWLIST {
            errs.push(err(format!(
                "run_operations: at most {} macros",
                crate::run_operation::MAX_ALLOWLIST
            )));
        }
        for (i, m) in ops.iter().enumerate() {
            if !crate::run_operation::macro_ok(m) {
                errs.push(err(format!(
                    "run_operations[{i}] is not a plain macro name (lowercase letters, digits and _)"
                )));
            } else if ops[..i].contains(m) {
                errs.push(err(format!("run_operations: `{m}` is listed twice")));
            }
        }
        d.run_operations = ops;
    }
    if errs.is_empty() {
        Ok(d)
    } else {
        Err(errs)
    }
}

/// The policy in force: what the project asked for, raised to the floor where it asked for less.
/// Returns the keys that were raised.
pub fn apply_floor(
    p: &DbtProjectPolicyDoc,
    f: &DbtPolicyFloor,
) -> (DbtProjectPolicyDoc, Vec<String>) {
    let mut e = p.clone();
    let mut raised = Vec::new();
    if e.review.required_approvals < f.min_approvals {
        e.review.required_approvals = f.min_approvals;
        raised.push("review.required_approvals".to_string());
    }
    if e.review.model_extending.required_approvals < e.review.required_approvals {
        e.review.model_extending.required_approvals = e.review.required_approvals;
        raised.push("review.model_extending.required_approvals".to_string());
    }
    for c in &f.required_checks {
        if !e.checks.required.contains(c) {
            e.checks.required.push(c.clone());
            if !raised.contains(&"checks.required".to_string()) {
                raised.push("checks.required".to_string());
            }
        }
    }
    if f.require_design_gate == Some(true) && !e.design_gate.enabled {
        e.design_gate.enabled = true;
        raised.push("design_gate.enabled".to_string());
    }
    if f.forbid_self_approval {
        e.review.allow_self_approval = false;
    }
    (e, raised)
}

/// Checks a floor before it is stored. The hard minimums are not configurable: at least one
/// approval and no self-approval.
pub fn validate_floor(f: &DbtPolicyFloor) -> Result<(), String> {
    if f.min_approvals < 1 {
        return Err("min_approvals cannot be lower than 1".into());
    }
    if f.min_approvals > MAX_APPROVALS {
        return Err(format!("min_approvals is at most {MAX_APPROVALS}"));
    }
    if !f.forbid_self_approval {
        return Err("forbid_self_approval cannot be turned off".into());
    }
    for c in &f.required_checks {
        if !BUILTIN_CHECKS.contains(&c.as_str()) {
            return Err(format!("required_checks: `{c}` is not a check"));
        }
    }
    Ok(())
}

// ── Path patterns ───────────────────────────────────────────────────────────

/// Glob match: `**` any run of characters, `*` any run without `/`, `?` one character but `/`.
/// A `#fragment` after the pattern (`models/**/_*.yml#contract`) is ignored.
pub fn glob_match(pattern: &str, path: &str) -> bool {
    let pat: Vec<char> = pattern.split('#').next().unwrap_or("").chars().collect();
    let txt: Vec<char> = path.chars().collect();
    fn go(p: &[char], t: &[char]) -> bool {
        match p.first() {
            None => t.is_empty(),
            Some('*') if p.get(1) == Some(&'*') => {
                // `**/` also matches nothing between the slashes.
                let rest = &p[2..];
                let rest = if rest.first() == Some(&'/') && !t.is_empty() {
                    if go(&rest[1..], t) {
                        return true;
                    }
                    rest
                } else {
                    rest
                };
                (0..=t.len()).any(|i| go(rest, &t[i..]))
            }
            Some('*') => {
                let mut i = 0;
                loop {
                    if go(&p[1..], &t[i..]) {
                        return true;
                    }
                    if i >= t.len() || t[i] == '/' {
                        return false;
                    }
                    i += 1;
                }
            }
            Some('?') => !t.is_empty() && t[0] != '/' && go(&p[1..], &t[1..]),
            Some(c) => t.first() == Some(c) && go(&p[1..], &t[1..]),
        }
    }
    go(&pat, &txt)
}

pub fn any_match(patterns: &[String], path: &str) -> bool {
    patterns.iter().any(|p| glob_match(p, path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globs() {
        for (p, t, want) in [
            ("models/**", "models/a/b.sql", true),
            ("models/**/x.sql", "models/x.sql", true),
            ("models/**/x.sql", "models/a/b/x.sql", true),
            ("models/*.sql", "models/a/b.sql", false),
            ("models/*.sql", "models/b.sql", true),
            ("egret.yml", "egret.yml", true),
            ("egret.yml", "sub/egret.yml", false),
            ("models/**/_*.yml#contract", "models/a/_m.yml", true),
            ("a?c", "abc", true),
            ("a?c", "a/c", false),
            ("**", "anything/at/all", true),
        ] {
            assert_eq!(glob_match(p, t), want, "{p} vs {t}");
        }
    }

    #[test]
    fn data_diff_is_off_by_default_and_its_limits_are_checked() {
        let d = parse_policy("version: 1\n").unwrap();
        assert!(!d.checks.data_diff.enabled);
        assert_eq!(
            (d.checks.data_diff.max_models, d.checks.data_diff.timeout_s),
            (20, 600)
        );
        let on = parse_policy(
            "version: 1\nchecks:\n  data_diff:\n    enabled: true\n    max_models: 5\n  required: [data-diff]\n",
        )
        .unwrap();
        assert!(on.checks.data_diff.enabled);
        assert_eq!(on.checks.data_diff.max_models, 5);
        assert!(on.checks.required.contains(&"data-diff".to_string()));
        for bad in [
            "max_models: 0",
            "max_models: 201",
            "max_rows: 0",
            "timeout_s: 3601",
        ] {
            let text = format!("version: 1\nchecks:\n  data_diff:\n    {bad}\n");
            assert!(parse_policy(&text).is_err(), "{bad}");
        }
    }

    #[test]
    fn empty_file_is_the_default() {
        assert_eq!(parse_policy("").unwrap().review.required_approvals, 1);
        let d = parse_policy("version: 1\n").unwrap();
        assert_eq!(d.merge.methods, vec![DbtMergeMethod::Squash]);
    }

    #[test]
    fn a_full_file_is_read() {
        let y = r#"
version: 1
review:
  required_approvals: 2
  model_extending: { required_approvals: 3, require: [project_owner] }
merge: { methods: [squash, rebase], require_mergeable: false }
checks: { required: [parse, tests] }
owners:
  - paths: ["models/marts/finance/**"]
    owners: ["group:finance-data", "user:7b2f3a51-9c3e-4a0a-8f55-0a6a1c1d2e3f"]
    approvals: 2
project_owners: ["group:data-platform"]
protected_paths: ["egret.yml", "pipelines/**"]
design_gate: { enabled: true, path: "docs/d/**", status: approved }
"#;
        let d = parse_policy(y).unwrap();
        assert_eq!(d.review.required_approvals, 2);
        assert_eq!(d.review.model_extending.required_approvals, 3);
        assert_eq!(d.merge.methods.len(), 2);
        assert!(!d.merge.require_mergeable);
        assert_eq!(d.checks.required, vec!["parse", "tests"]);
        assert_eq!(d.owners[0].approvals, 2);
        assert!(d.design_gate.enabled);
    }

    #[test]
    fn mistakes_are_errors_never_a_looser_default() {
        for (y, needle) in [
            ("review: [", ""),
            ("unknown_key: 1", "unknown field"),
            ("review: { required_approvals: -1 }", "between"),
            ("review: { required_approvals: 99 }", "between"),
            ("merge: { methods: [] }", "empty"),
            ("merge: { methods: [yolo] }", "yolo"),
            ("checks: { required: [lint2] }", "lint2"),
            ("checks: { custom: [{name: x}] }", "run"),
            ("checks: { custom: [{name: x, run: ok}] }", "timeout_s"),
            ("checks: { custom: [{name: x, run: ok, timeout_s: 901}] }", "timeout_s"),
            ("checks: { custom: [{name: x, run: ok, timeout_s: 0}] }", "timeout_s"),
            ("checks: { custom: [{name: Bad, run: ok, timeout_s: 5}] }", "name"),
            ("checks: { custom: [{name: tests, run: ok, timeout_s: 5}] }", "built-in"),
            (
                "checks: { custom: [{name: a, run: ok, timeout_s: 5}, {name: a, run: ok, timeout_s: 5}] }",
                "twice",
            ),
            ("checks: { custom: [{name: a, run: '', timeout_s: 5}] }", "run"),
            ("checks: { required: [ghost], custom: [{name: a, run: ok, timeout_s: 5}] }", "ghost"),
            (
                "review: { allow_self_approval: true }",
                "allow_self_approval",
            ),
            ("review: { dismiss_stale: false }", "dismiss_stale"),
            ("owners: [{ paths: ['a'], owners: ['bob'] }]", "bob"),
            (
                "owners: [{ paths: ['/etc/**'], owners: ['group:a'] }]",
                "path pattern",
            ),
            ("design_gate: { require: exists }", "exists"),
            ("design_gate: { require: nope }", "use changed or approved"),
            ("version: 2", "version 2"),
        ] {
            let e = parse_policy(y).expect_err(y);
            assert!(e.iter().any(|x| x.message.contains(needle)), "{y}: {e:?}");
        }
        let e = parse_policy("review: [").unwrap_err();
        assert!(e[0].line.is_some(), "a syntax error has a line: {e:?}");
    }

    #[test]
    fn design_gate_require_accepts_changed_and_approved() {
        for (y, want) in [
            ("design_gate: { enabled: true }", "changed"),
            ("design_gate: { require: changed }", "changed"),
            ("design_gate: { require: approved }", "approved"),
        ] {
            let d = parse_policy(y).expect(y);
            assert_eq!(d.design_gate.require, want, "{y}");
        }
    }

    #[test]
    fn custom_checks_parse_and_may_be_required() {
        let y = r#"
checks:
  required: [parse, pii-lint]
  custom:
    - { name: pii-lint, run: "python scripts/check_pii.py", timeout_s: 300 }
    - { name: row_count, run: "sh scripts/rc.sh", timeout_s: 900 }
"#;
        let d = parse_policy(y).unwrap();
        assert_eq!(d.checks.required, vec!["parse", "pii-lint"]);
        assert_eq!(d.checks.custom.len(), 2);
        assert_eq!(d.checks.custom[0].name, "pii-lint");
        assert_eq!(d.checks.custom[0].timeout_s, 300);
        assert!(default_policy().checks.custom.is_empty());
        // Older stored documents have no `custom`.
        let old: DbtChecksPolicy =
            serde_json::from_value(serde_json::json!({"required": ["parse"]})).unwrap();
        assert!(old.custom.is_empty());
    }

    #[test]
    fn the_floor_wins_over_the_project() {
        let mut p = default_policy();
        p.review.required_approvals = 1;
        p.checks.required = vec!["parse".into()];
        let f = DbtPolicyFloor {
            min_approvals: 2,
            forbid_self_approval: true,
            required_checks: vec!["tests".into(), "parse".into()],
            allow_override: false,
            require_design_gate: Some(true),
        };
        let (e, raised) = apply_floor(&p, &f);
        assert_eq!(e.review.required_approvals, 2);
        assert_eq!(e.checks.required, vec!["parse", "tests"]);
        assert!(e.design_gate.enabled);
        assert!(raised.contains(&"review.required_approvals".to_string()));
        assert!(raised.contains(&"checks.required".to_string()));
        // A project stricter than the floor is left alone.
        p.review.required_approvals = 3;
        let (e, _) = apply_floor(&p, &f);
        assert_eq!(e.review.required_approvals, 3);
    }

    #[test]
    fn run_operations_is_read_as_a_list_of_plain_macro_names() {
        let d = parse_policy("run_operations: [iceberg_maintenance, purge_old]").unwrap();
        assert_eq!(d.run_operations, vec!["iceberg_maintenance", "purge_old"]);
        assert!(parse_policy("run_operations: []")
            .unwrap()
            .run_operations
            .is_empty());
        // absent means none: a file that does not name the key allows no macro
        assert!(parse_policy("version: 1")
            .unwrap()
            .run_operations
            .is_empty());
        assert!(default_policy().run_operations.is_empty());
        let max = crate::run_operation::MAX_ALLOWLIST;
        let full: Vec<String> = (0..max).map(|i| format!("m{i}")).collect();
        let y = format!("run_operations: [{}]", full.join(","));
        assert_eq!(parse_policy(&y).unwrap().run_operations.len(), max);
    }

    #[test]
    fn run_operations_mistakes_are_errors_and_never_name_a_value_wrongly() {
        let over: Vec<String> = (0..=crate::run_operation::MAX_ALLOWLIST)
            .map(|i| format!("m{i}"))
            .collect();
        let over = format!("run_operations: [{}]", over.join(","));
        for (y, needle) in [
            ("run_operations: [a.b]", "run_operations[0]"),
            ("run_operations: [pkg.purge]", "plain macro name"),
            ("run_operations: [Purge]", "plain macro name"),
            ("run_operations: ['']", "plain macro name"),
            ("run_operations: ['a b']", "plain macro name"),
            ("run_operations: ['a;b']", "plain macro name"),
            ("run_operations: [ok, '1x']", "run_operations[1]"),
            ("run_operations: [a, a]", "listed twice"),
            ("run_operations: purge", "invalid type"),
            ("run_operations: { a: 1 }", "invalid type"),
            ("run_operations: [1]", "run_operations[0]"),
            ("run_operations: [{ a: b }]", "invalid type"),
            (over.as_str(), "at most 100 macros"),
        ] {
            let e = parse_policy(y).expect_err(y);
            assert!(e.iter().any(|x| x.message.contains(needle)), "{y}: {e:?}");
        }
        // a bare YAML word is text here: `null` names the macro called null, nothing else
        assert_eq!(
            parse_policy("run_operations: [null]")
                .unwrap()
                .run_operations,
            vec!["null"]
        );
        // a rejected file stays rejected as a whole: no partial allowlist leaks out
        assert!(parse_policy("run_operations: [ok, a.b]").is_err());
    }

    #[test]
    fn the_floor_keeps_the_allowlist_of_the_project() {
        let d = parse_policy("run_operations: [purge]").unwrap();
        let (e, _) = apply_floor(&d, &default_floor());
        assert_eq!(e.run_operations, vec!["purge"]);
    }

    #[test]
    fn a_floor_has_hard_minimums() {
        let mut f = default_floor();
        assert!(validate_floor(&f).is_ok());
        f.min_approvals = 0;
        assert!(validate_floor(&f).is_err());
        f = default_floor();
        f.forbid_self_approval = false;
        assert!(validate_floor(&f).is_err());
        f = default_floor();
        f.required_checks = vec!["nope".into()];
        assert!(validate_floor(&f).is_err());
    }
}
