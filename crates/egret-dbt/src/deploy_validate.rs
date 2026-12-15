//! Input rules for environments and jobs. Like `validate`, everything that later reaches a
//! process argv, an environment, a SQL identifier or a principal name is checked here, once.

use egret_core::Error;
use egret_dbt_api::{DbtJobNotifications, DbtNotifyKind};
use std::collections::BTreeMap;

fn bad(msg: impl Into<String>) -> Error {
    Error::InvalidInput(msg.into())
}

pub const MAX_ENV_VARS: usize = 50;
pub const MAX_ENV_VALUE: usize = 1024;
pub const MAX_STEPS: usize = 20;
pub const MAX_NOTIFY_TARGETS: usize = 10;

/// Environment name: it becomes part of the run-as principal `svc_dbt_<ws>_<env>`.
pub fn environment_name(raw: &str) -> Result<String, Error> {
    let n = raw.trim();
    let ok = !n.is_empty()
        && n.len() <= 32
        && n.chars().next().is_some_and(|c| c.is_ascii_lowercase())
        && n.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    if ok {
        Ok(n.to_string())
    } else {
        Err(bad(
            "environment name must be lowercase letters, digits and _, start with a letter, up to 32 characters",
        ))
    }
}

/// A SQL-safe identifier (catalog or schema): spliced into grants and `profiles.yml`.
pub fn identifier(field: &str, raw: &str) -> Result<String, Error> {
    let c = raw.trim();
    let mut chars = c.chars();
    let ok = c.len() <= 63
        && chars
            .next()
            .is_some_and(|f| f.is_ascii_alphabetic() || f == '_')
        && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_');
    if ok {
        Ok(c.to_string())
    } else {
        Err(bad(format!(
            "{field} must be an identifier: letters, digits and underscores"
        )))
    }
}

/// Branch, tag or full/short SHA the jobs check out; reaches `git checkout`, so it cannot
/// start with `-` or climb with `..`.
pub fn git_ref(raw: &str) -> Result<String, Error> {
    let b = raw.trim();
    let ok = !b.is_empty()
        && b.len() <= 128
        && !b.starts_with(['-', '/', '.'])
        && !b.ends_with(['/', '.'])
        && !b.contains("..")
        && !b.contains("//")
        && !b.ends_with(".lock")
        && b.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/'));
    if ok {
        Ok(b.to_string())
    } else {
        Err(bad("git_ref is not a valid branch, tag or commit"))
    }
}

/// Whether an environment variable name looks like a secret: `*_TOKEN`, `*_SECRET`,
/// `*_PASSWORD` (any case), or is reserved for egret (`EGRET_` prefix, `DBT_ENV_SECRET_`
/// prefix which dbt itself treats as secret).
pub fn is_secret_like_env_name(name: &str) -> bool {
    let up = name.to_ascii_uppercase();
    up.ends_with("_TOKEN")
        || up.ends_with("_SECRET")
        || up.ends_with("_PASSWORD")
        || up == "TOKEN"
        || up == "SECRET"
        || up == "PASSWORD"
        || up.starts_with("EGRET_")
        || up.starts_with("DBT_ENV_SECRET_")
}

/// Names a job's environment may never set: they change how the runner, git, python or the TLS
/// stack behave, or point dbt at files of the runner. Anything else is allowed only inside the
/// allowlist shape below.
pub fn is_reserved_env_name(name: &str) -> bool {
    RESERVED_EXACT.contains(&name)
        || RESERVED_PREFIX.iter().any(|p| name.starts_with(p))
        || RESERVED_SUFFIX.iter().any(|p| name.ends_with(p))
}

/// The name rules, one list for the API and for the job pod (`dbt-image/egret_dbt_server/job.py`
/// reads the same data from `env_rules.json`; a test here compares the file with these).
pub const RESERVED_EXACT: [&str; 14] = [
    "PATH",
    "HOME",
    "SHELL",
    "ENV",
    "BASH_ENV",
    "IFS",
    "TMPDIR",
    "NODE_OPTIONS",
    "REQUESTS_CA_BUNDLE",
    "CURL_CA_BUNDLE",
    "DBT_PROFILES_DIR",
    "DBT_TARGET_PATH",
    "DBT_PROJECT_DIR",
    "DBT_LOG_PATH",
];
pub const RESERVED_PREFIX: [&str; 6] = ["LD_", "DYLD_", "PYTHON", "GIT_", "SSL_", "EGRET_"];
pub const RESERVED_SUFFIX: [&str; 2] = ["_PROXY", "_proxy"];
pub const MAX_ENV_NAME: usize = 64;
pub const SECRET_ENV_PREFIX: &str = "DBT_ENV_SECRET_";

/// The allowlist: `DBT_ENV_*`, or an upper-case name (`[A-Z][A-Z0-9_]*`) that is not reserved and
/// not secret-like. Lower-case names are refused: `http_proxy` and friends are read by tools in
/// that spelling.
pub fn env_name_allowed(k: &str) -> bool {
    let mut chars = k.chars();
    let shape = k.len() <= MAX_ENV_NAME
        && chars.next().is_some_and(|c| c.is_ascii_uppercase())
        && chars.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
    shape && !is_reserved_env_name(k) && !k.starts_with(SECRET_ENV_PREFIX)
}

/// A value the runner can pass on without it becoming more than one variable or a cut string.
pub fn env_value_allowed(v: &str) -> bool {
    v.len() <= MAX_ENV_VALUE && !v.contains(['\0', '\n', '\r'])
}

pub const MAX_SECRET_ENV: usize = 20;

/// The shape of a `secret_env` variable name (also re-checked where the file is written).
pub fn secret_env_name_ok(k: &str) -> bool {
    let mut c = k.chars();
    k.len() <= 64
        && c.next().is_some_and(|c| c.is_ascii_uppercase())
        && c.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        && !k.starts_with(SECRET_ENV_PREFIX)
        && !k.starts_with("EGRET_")
}

/// `secret_env` of an environment: variable name to the name of a workspace secret. Only the
/// shapes are checked here; that the secret exists is checked where the workspace is known.
pub fn secret_env(raw: &BTreeMap<String, String>) -> Result<BTreeMap<String, String>, Error> {
    if raw.len() > MAX_SECRET_ENV {
        return Err(bad(format!("at most {MAX_SECRET_ENV} secret variables")));
    }
    for (k, v) in raw {
        if !secret_env_name_ok(k) {
            return Err(bad(format!(
                "secret variable {k}: names are upper-case letters, digits and _, starting with a letter, at most 64, without the DBT_ENV_SECRET_ or EGRET_ prefix"
            )));
        }
        if v.is_empty() || v.len() > 128 || v.chars().any(char::is_control) {
            return Err(bad(format!(
                "secret variable {k}: name the workspace secret (1 to 128 characters)"
            )));
        }
    }
    Ok(raw.clone())
}

pub fn env_vars(raw: &BTreeMap<String, String>) -> Result<BTreeMap<String, String>, Error> {
    if raw.len() > MAX_ENV_VARS {
        return Err(bad(format!("at most {MAX_ENV_VARS} environment variables")));
    }
    for (k, v) in raw {
        if is_secret_like_env_name(k) {
            // The value is never echoed.
            return Err(bad(format!(
                "environment variable {k} looks like a secret (*_TOKEN, *_SECRET, *_PASSWORD, EGRET_*): secrets are not environment variables"
            )));
        }
        if !env_name_allowed(k) {
            return Err(bad(format!(
                "environment variable {k} is not allowed: names are upper-case letters, digits and _ (DBT_ENV_* or A-Z0-9_), and not PATH, HOME, LD_*, DYLD_*, PYTHON*, GIT_*, SSL_*, *_PROXY, REQUESTS_CA_BUNDLE, DBT_PROFILES_DIR, DBT_TARGET_PATH, DBT_PROJECT_DIR or EGRET_*"
            )));
        }
        if !env_value_allowed(v) {
            return Err(bad(format!(
                "environment variable {k}: value too long or contains a newline or NUL"
            )));
        }
    }
    Ok(raw.clone())
}

const STEP_COMMANDS: [&str; 7] = [
    "build",
    "run",
    "test",
    "seed",
    "snapshot",
    "compile",
    "source freshness",
];

pub(crate) fn selector_ok(v: &str) -> bool {
    !v.is_empty()
        && v.len() <= 500
        && !v.starts_with('-')
        && v.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | ':' | '+' | '@' | '*' | '/' | ',')
        })
}

/// One step: `<command> [--select X] [--exclude Y] [--full-refresh] [--fail-fast]
/// [--store-failures] [--threads N]`. The same allowlist spirit as `argv`: no free-form flags,
/// so a job cannot reach `--profiles-dir`, `--target-path`, `--vars` or a macro `run-operation`.
/// (A `dbt.run_operation` pipeline step is not written by hand: the planner builds its command
/// with `run_operation::command`, and the pod re-checks it in `job.py`.)
/// Returned normalised (single spaces).
pub fn step(raw: &str) -> Result<String, Error> {
    let toks: Vec<&str> = raw.split_whitespace().collect();
    let (cmd, rest) = match toks.as_slice() {
        ["source", "freshness", rest @ ..] => ("source freshness", rest),
        [c, rest @ ..] if STEP_COMMANDS.contains(c) && *c != "source freshness" => (*c, rest),
        _ => {
            return Err(bad(format!(
                "a step must start with one of: {}",
                STEP_COMMANDS.join(", ")
            )))
        }
    };
    let selectable = matches!(
        cmd,
        "build" | "run" | "test" | "seed" | "snapshot" | "compile"
    );
    let mut out = vec![cmd.to_string()];
    let mut i = 0;
    while i < rest.len() {
        let t = rest[i];
        match t {
            "--select" | "-s" | "--exclude" => {
                if !selectable && cmd != "source freshness" {
                    return Err(bad(format!("{cmd} does not take {t}")));
                }
                let v = rest.get(i + 1).copied().unwrap_or("");
                if !selector_ok(v) {
                    return Err(bad(format!(
                        "invalid value for {t}: letters, digits and _ . : + @ * / , only"
                    )));
                }
                out.push(if t == "-s" {
                    "--select".into()
                } else {
                    t.into()
                });
                out.push(v.into());
                i += 2;
            }
            "--full-refresh" | "--fail-fast" | "--store-failures" => {
                if !selectable {
                    return Err(bad(format!("{cmd} does not take {t}")));
                }
                out.push(t.into());
                i += 1;
            }
            "--threads" => {
                let n: i64 = rest
                    .get(i + 1)
                    .and_then(|v| v.parse().ok())
                    .filter(|n| (1..=16).contains(n))
                    .ok_or_else(|| bad("--threads must be an integer from 1 to 16"))?;
                out.push("--threads".into());
                out.push(n.to_string());
                i += 2;
            }
            _ => {
                return Err(bad(format!(
                    "flag or argument {t:?} is not allowed in a job step"
                )))
            }
        }
    }
    Ok(out.join(" "))
}

/// Most bytes of the `--vars` argument of one step (before and after escaping).
pub const MAX_VARS_ARG: usize = 16 * 1024;

fn var_name_ok(k: &str) -> bool {
    let mut c = k.chars();
    c.next()
        .is_some_and(|f| f.is_ascii_alphabetic() || f == '_')
        && k.len() <= 64
        && c.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// The value of `--vars` for these variables: one compact JSON object that no whitespace splits.
/// Only the pipeline run builds this (a job step still cannot carry `--vars`). The values are
/// strings, integers and booleans, nothing nested; every whitespace or control character of a
/// string is written as `\uXXXX`, so the argument stays ONE token for every reader that splits a
/// step on whitespace (this module, the process executor and `job.py`), and dbt, which reads
/// `--vars` as YAML, decodes the escapes back. It goes to dbt as an argv element, never to a shell.
pub fn vars_arg(vars: &serde_json::Map<String, serde_json::Value>) -> Result<String, Error> {
    use serde_json::Value;
    for (k, v) in vars {
        if !var_name_ok(k) {
            return Err(bad(format!("variable name {k:?} is not allowed")));
        }
        let scalar = match v {
            Value::String(_) | Value::Bool(_) => true,
            Value::Number(n) => n.is_i64(),
            _ => false,
        };
        if !scalar {
            return Err(bad(format!(
                "variable {k:?} must be a string, an integer or a boolean"
            )));
        }
    }
    let json = serde_json::to_string(vars).map_err(|e| bad(e.to_string()))?;
    let mut out = String::with_capacity(json.len());
    for c in json.chars() {
        if c.is_whitespace() || c.is_control() {
            out.push_str(&format!("\\u{:04x}", c as u32));
        } else {
            out.push(c);
        }
    }
    if out.len() > MAX_VARS_ARG {
        return Err(bad("variables are over 16 KB"));
    }
    Ok(out)
}

/// [`step`] for a pipeline run: the same command with `--vars <vars_arg>` after the flags, on the
/// commands that take it (not `source freshness`).
pub fn step_with_vars(
    raw: &str,
    vars: &serde_json::Map<String, serde_json::Value>,
) -> Result<String, Error> {
    let base = step(raw)?;
    if vars.is_empty() || base.starts_with("source freshness") {
        return Ok(base);
    }
    Ok(format!("{base} --vars {}", vars_arg(vars)?))
}

pub fn steps(raw: &[String]) -> Result<Vec<String>, Error> {
    if raw.is_empty() || raw.len() > MAX_STEPS {
        return Err(bad(format!("a job has 1 to {MAX_STEPS} steps")));
    }
    raw.iter().map(|s| step(s)).collect()
}

pub fn job_timeout(secs: i32) -> Result<i32, Error> {
    if (60..=86400).contains(&secs) {
        Ok(secs)
    } else {
        Err(bad("timeout_s must be between 60 and 86400"))
    }
}

fn email_ok(e: &str) -> bool {
    let Some((l, d)) = e.split_once('@') else {
        return false;
    };
    !l.is_empty()
        && e.len() <= 254
        && d.contains('.')
        && !d.starts_with(['.', '-'])
        && !d.ends_with(['.', '-'])
        && e.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '@' | '.' | '_' | '-' | '+'))
}

pub fn notifications(raw: &DbtJobNotifications) -> Result<DbtJobNotifications, Error> {
    for list in [&raw.on_success, &raw.on_failure] {
        if list.len() > MAX_NOTIFY_TARGETS {
            return Err(bad(format!(
                "at most {MAX_NOTIFY_TARGETS} notification targets per event"
            )));
        }
        for t in list {
            match t.kind {
                DbtNotifyKind::Email if !email_ok(t.target.trim()) => {
                    return Err(bad("notification email is not a valid address"));
                }
                DbtNotifyKind::Webhook => {
                    // Delivery goes through the egress policy at send time; here only the shape.
                    let u = t.target.trim();
                    if !u.starts_with("https://")
                        || u.len() > 2000
                        || u.contains(char::is_whitespace)
                    {
                        return Err(bad("notification webhook must be an https:// URL"));
                    }
                }
                _ => {}
            }
        }
    }
    Ok(raw.clone())
}

/// Characters of a workspace slug or environment name in a principal name.
fn principal_part(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect()
}

/// `svc_dbt_<workspace>_<environment>`: the engine principal egret creates per environment.
pub fn principal_for(workspace_slug: &str, env_name: &str) -> String {
    format!(
        "svc_dbt_{}_{}",
        principal_part(workspace_slug),
        principal_part(env_name)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obj(v: serde_json::Value) -> serde_json::Map<String, serde_json::Value> {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn vars_stay_one_token_whatever_the_text_holds() {
        let nasty = "a b\tc\nd;rm -rf /;`x`$(y) 'q' \"dq\" \\ \u{a0}\u{2028}é";
        let arg = vars_arg(&obj(
            serde_json::json!({"region": nasty, "n": 3, "on": true}),
        ))
        .unwrap();
        assert_eq!(arg.split_whitespace().count(), 1, "{arg}");
        // Reading it back as JSON gives the same text.
        let back: serde_json::Value = serde_json::from_str(&arg).unwrap();
        assert_eq!(back["region"], nasty);
        let cmd = step_with_vars(
            "build --select tag:x",
            &obj(serde_json::json!({"region": nasty})),
        )
        .unwrap();
        assert_eq!(cmd.split_whitespace().count(), 5, "{cmd}");
        // A job step still cannot carry the flag.
        assert!(step(&cmd).is_err());
        assert!(step("build --vars {}").is_err());
    }

    #[test]
    fn vars_are_flat_scalars_with_plain_names() {
        for bad in [
            serde_json::json!({"a": null}),
            serde_json::json!({"a": [1]}),
            serde_json::json!({"a": {"b": 1}}),
            serde_json::json!({"a": 1.5}),
            serde_json::json!({"a-b": 1}),
            serde_json::json!({"1a": 1}),
            serde_json::json!({"": 1}),
            serde_json::json!({"a b": 1}),
        ] {
            assert!(vars_arg(&obj(bad.clone())).is_err(), "{bad}");
        }
        assert!(vars_arg(&obj(serde_json::json!({"x".repeat(MAX_VARS_ARG): 1}))).is_err());
        let big = serde_json::json!({"a": "\u{a0}".repeat(MAX_VARS_ARG / 4)});
        assert!(
            vars_arg(&obj(big)).is_err(),
            "escaping counts toward the limit"
        );
    }

    #[test]
    fn source_freshness_and_no_vars_leave_the_command_alone() {
        let v = obj(serde_json::json!({"a": 1}));
        assert_eq!(
            step_with_vars("source freshness", &v).unwrap(),
            "source freshness"
        );
        assert_eq!(
            step_with_vars("test", &obj(serde_json::json!({}))).unwrap(),
            "test"
        );
    }

    /// F6: the job pod filters env names with the same rules as this module (the pod is "the last
    /// line"): both read one list, and this is the check that the file is that list.
    #[test]
    fn the_pod_env_rules_file_is_the_rules_of_this_module() {
        let rules: serde_json::Value = serde_json::from_str(include_str!(
            "../../../dbt-image/egret_dbt_server/env_rules.json"
        ))
        .unwrap();
        let strs = |k: &str| -> Vec<String> {
            rules[k]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap().to_string())
                .collect()
        };
        assert_eq!(strs("exact"), RESERVED_EXACT);
        assert_eq!(strs("prefix"), RESERVED_PREFIX);
        assert_eq!(strs("suffix"), RESERVED_SUFFIX);
        assert_eq!(rules["secret_prefix"], SECRET_ENV_PREFIX);
        assert_eq!(rules["max_name"], MAX_ENV_NAME);
        assert_eq!(rules["max_value"], MAX_ENV_VALUE);
    }

    #[test]
    fn env_names_are_an_allowlist_with_a_reserved_denylist() {
        for ok in ["DBT_ENV_REGION", "DBT_FOO", "MY_FLAG", "A1", "DBT_ENV_X"] {
            assert!(env_name_allowed(ok), "{ok}");
        }
        for bad in [
            "PATH",
            "HOME",
            "LD_PRELOAD",
            "LD_LIBRARY_PATH",
            "DYLD_INSERT_LIBRARIES",
            "PYTHONPATH",
            "PYTHONSTARTUP",
            "GIT_SSH_COMMAND",
            "GIT_CONFIG_COUNT",
            "HTTPS_PROXY",
            "NO_PROXY",
            "http_proxy",
            "SSL_CERT_FILE",
            "REQUESTS_CA_BUNDLE",
            "DBT_PROFILES_DIR",
            "DBT_TARGET_PATH",
            "DBT_PROJECT_DIR",
            "EGRET_X",
            "BASH_ENV",
            "NODE_OPTIONS",
            "lower",
            "1X",
            "_X",
            "A-B",
            "",
            "A B",
            "DBT_ENV_SECRET_X",
        ] {
            assert!(!env_name_allowed(bad), "{bad}");
        }
        assert!(!env_name_allowed(&"A".repeat(65)));
    }

    #[test]
    fn env_values_carry_no_newline_cr_or_nul() {
        assert!(env_value_allowed("a b=c;d"));
        for bad in ["a\nPATH=/x", "a\rb", "a\0b"] {
            assert!(!env_value_allowed(bad), "{bad:?}");
        }
    }

    #[test]
    fn secret_like_names_are_refused_in_every_case() {
        for n in [
            "API_TOKEN",
            "api_token",
            "Db_Secret",
            "MY_PASSWORD",
            "TOKEN",
            "EGRET_DBT_TOKEN",
            "DBT_ENV_SECRET_X",
        ] {
            assert!(is_secret_like_env_name(n), "{n}");
        }
        for n in ["TARGET_ENV", "REGION", "TOKENIZER", "SECRETARY"] {
            assert!(!is_secret_like_env_name(n), "{n}");
        }
    }

    #[test]
    fn steps_are_allowlisted() {
        assert_eq!(
            step("  build   -s tag:daily --threads 4").unwrap(),
            "build --select tag:daily --threads 4"
        );
        assert_eq!(step("source freshness").unwrap(), "source freshness");
        for bad in [
            "run-operation drop_all",
            "build --profiles-dir /tmp",
            "build --vars {a:1}",
            "build --select -x",
            "build --select a;b",
            "build --threads 99",
            "seed --target prod",
            "docs generate",
            "",
            "source freshness --full-refresh",
        ] {
            assert!(step(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn principal_name_is_derived_from_workspace_and_environment() {
        assert_eq!(principal_for("Acme-Co", "prod"), "svc_dbt_acme_co_prod");
    }
}
