//! The dbt command allowlist. argv is built here and never taken from the caller: `select` and
//! `exclude` are one argv element that may not start with `-`, flag keys come from a fixed table,
//! and only the session server adds `--project-dir`, `--profiles-dir`, `--profile`, `--target`
//! and the log flags. The session server validates the same way
//! (`dbt-image/egret_dbt_server/argv.py`); both are tested against
//! `dbt-image/tests/argv_cases.json` so the two cannot drift.

use egret_dbt_api::DbtCommand;
use serde_json::{Map, Value};

const MAX_THREADS: i64 = 16;
const RESOURCE_TYPES: [&str; 8] = [
    "model", "test", "source", "seed", "snapshot", "analysis", "exposure", "metric",
];

pub fn command_name(c: DbtCommand) -> &'static str {
    match c {
        DbtCommand::Build => "build",
        DbtCommand::Run => "run",
        DbtCommand::Test => "test",
        DbtCommand::Seed => "seed",
        DbtCommand::Snapshot => "snapshot",
        DbtCommand::Compile => "compile",
        DbtCommand::Parse => "parse",
        DbtCommand::Deps => "deps",
        DbtCommand::Ls => "ls",
        DbtCommand::DocsGenerate => "docs_generate",
        DbtCommand::Clean => "clean",
        DbtCommand::Debug => "debug",
    }
}

fn words(c: DbtCommand) -> &'static [&'static str] {
    match c {
        DbtCommand::Ls => &["ls", "--output", "json"],
        DbtCommand::DocsGenerate => &["docs", "generate"],
        DbtCommand::Build => &["build"],
        DbtCommand::Run => &["run"],
        DbtCommand::Test => &["test"],
        DbtCommand::Seed => &["seed"],
        DbtCommand::Snapshot => &["snapshot"],
        DbtCommand::Compile => &["compile"],
        DbtCommand::Parse => &["parse"],
        DbtCommand::Deps => &["deps"],
        DbtCommand::Clean => &["clean"],
        DbtCommand::Debug => &["debug"],
    }
}

fn selectable(c: DbtCommand) -> bool {
    use DbtCommand::*;
    matches!(
        c,
        Build | Run | Test | Seed | Snapshot | Compile | Ls | DocsGenerate
    )
}

/// Applicable commands per flag key.
fn applies(key: &str, c: DbtCommand) -> bool {
    use DbtCommand::*;
    match key {
        "full_refresh" => matches!(c, Build | Run | Seed),
        "fail_fast" => matches!(c, Build | Run | Test | Seed | Snapshot),
        "store_failures" => matches!(c, Build | Test),
        "threads" => matches!(c, Build | Run | Test | Seed | Snapshot | Compile),
        "exclude" => selectable(c),
        "resource_type" => matches!(c, Ls),
        _ => false,
    }
}

/// Emission order, fixed so the same request always yields the same argv.
const ORDER: [&str; 6] = [
    "exclude",
    "resource_type",
    "full_refresh",
    "fail_fast",
    "store_failures",
    "threads",
];

/// A dbt model, seed or snapshot name as a selector token: letters, digits, `_`, `-` and `.`,
/// at most 100 characters, not starting with `-` or `.`.
pub(crate) fn is_model_name(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= 100
        && !n.starts_with(['-', '.'])
        && n.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

pub(crate) fn check_select(v: &str, what: &str) -> Result<(), String> {
    let ok_chars = !v.is_empty()
        && v.len() <= 500
        && v.chars().all(|c| {
            c.is_ascii_alphanumeric()
                || matches!(c, '_' | '.' | ':' | '+' | '@' | '*' | '/' | ',' | '-' | ' ')
        });
    if !ok_chars {
        return Err(format!(
            "invalid {what}: only letters, digits and _ . : + @ * / , - and spaces"
        ));
    }
    if v.split(' ').any(|t| t.starts_with('-')) {
        return Err(format!("invalid {what}: a selector cannot start with '-'"));
    }
    Ok(())
}

/// The display argv (no server-owned options), or the reason the request is refused.
pub fn build(
    command: DbtCommand,
    select: Option<&str>,
    flags: Option<&Map<String, Value>>,
) -> Result<Vec<String>, String> {
    let mut argv: Vec<String> = words(command).iter().map(|s| s.to_string()).collect();
    if let Some(sel) = select {
        if !selectable(command) {
            return Err(format!(
                "{} does not take a selection",
                command_name(command)
            ));
        }
        check_select(sel, "select")?;
        argv.push("--select".into());
        argv.push(sel.into());
    }
    let empty = Map::new();
    let flags = flags.unwrap_or(&empty);
    for key in flags.keys() {
        if key == "defer" {
            return Err(
                "flag defer is not a command option: defer the session with POST \
                 /session/defer"
                    .into(),
            );
        }
        if !ORDER.contains(&key.as_str()) {
            return Err(format!("unknown flag {key}"));
        }
        if !applies(key, command) {
            return Err(format!(
                "flag {key} does not apply to {}",
                command_name(command)
            ));
        }
    }
    for key in ORDER {
        let Some(v) = flags.get(key) else { continue };
        match key {
            "full_refresh" | "fail_fast" | "store_failures" => {
                let on = v
                    .as_bool()
                    .ok_or_else(|| format!("flag {key} must be true or false"))?;
                if on {
                    argv.push(format!("--{}", key.replace('_', "-")));
                }
            }
            "threads" => {
                let n = v
                    .as_i64()
                    .filter(|n| (1..=MAX_THREADS).contains(n))
                    .ok_or_else(|| {
                        format!("flag threads must be an integer from 1 to {MAX_THREADS}")
                    })?;
                argv.push("--threads".into());
                argv.push(n.to_string());
            }
            "exclude" => {
                let s = v.as_str().ok_or("invalid exclude")?;
                check_select(s, "exclude")?;
                argv.push("--exclude".into());
                argv.push(s.into());
            }
            "resource_type" => {
                let s = v
                    .as_str()
                    .filter(|s| RESOURCE_TYPES.contains(s))
                    .ok_or_else(|| {
                        format!(
                            "flag resource_type is not one of {}",
                            RESOURCE_TYPES.join(", ")
                        )
                    })?;
                argv.push("--resource-type".into());
                argv.push(s.into());
            }
            _ => {}
        }
    }
    Ok(argv)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    #[derive(Deserialize)]
    struct Case {
        command: Value,
        select: Option<Value>,
        flags: Option<Value>,
        argv: Option<Vec<String>>,
        #[serde(default)]
        error: bool,
    }

    /// The same fixture the session server's tests run: the two allowlists must agree.
    #[test]
    fn matches_the_shared_cases() {
        let raw = include_str!("../../../dbt-image/tests/argv_cases.json");
        let cases: Vec<Case> = serde_json::from_str(raw).unwrap();
        assert!(cases.len() > 20);
        for c in cases {
            let cmd: Result<DbtCommand, _> = serde_json::from_value(c.command.clone());
            if c.select.as_ref().is_some_and(|v| !v.is_string()) {
                // A typed request cannot carry a non-string selector: refused at parse.
                assert!(c.error);
                continue;
            }
            let select = c.select.as_ref().and_then(Value::as_str);
            let flags = c.flags.as_ref().and_then(Value::as_object);
            let got = match cmd {
                Ok(cmd) => build(cmd, select, flags),
                Err(_) => Err("unknown command".into()),
            };
            if c.error {
                assert!(
                    got.is_err(),
                    "{:?} {:?} should be refused",
                    c.command,
                    c.select
                );
            } else {
                assert_eq!(got.unwrap(), c.argv.unwrap(), "{:?}", c.command);
            }
        }
    }

    /// `--defer` and `--state` are egret's, added after this check: a caller never writes them,
    /// whatever the value and whichever command (the session is deferred with /session/defer).
    #[test]
    fn a_caller_cannot_write_defer_or_state() {
        for cmd in [DbtCommand::Build, DbtCommand::Run, DbtCommand::Test] {
            for key in ["defer", "state", "no-defer", "defer-state"] {
                for v in [
                    Value::Bool(true),
                    Value::Bool(false),
                    Value::String("x".into()),
                ] {
                    let mut f = Map::new();
                    f.insert(key.into(), v);
                    let e = build(cmd, None, Some(&f)).unwrap_err();
                    assert!(!e.is_empty(), "{key}");
                }
            }
        }
        let mut f = Map::new();
        f.insert("defer".into(), Value::Bool(true));
        let e = build(DbtCommand::Run, None, Some(&f)).unwrap_err();
        assert!(e.contains("session/defer"), "{e}");
        // a selector cannot smuggle the flags in either
        assert!(build(DbtCommand::Run, Some("--defer"), None).is_err());
        assert!(build(DbtCommand::Run, Some("--state"), None).is_err());
    }

    #[test]
    fn flags_that_are_not_objects_cannot_exist_in_the_typed_request() {
        // `flags` is an object or absent by type; a threads bool is still refused.
        let mut f = Map::new();
        f.insert("threads".into(), Value::Bool(true));
        assert!(build(DbtCommand::Run, None, Some(&f)).is_err());
    }
}
