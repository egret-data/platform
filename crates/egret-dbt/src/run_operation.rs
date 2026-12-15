//! `dbt.run_operation`: the one set of rules for a macro name and its arguments.
//!
//! Used by the pipeline checker, the planner, the policy parser (`run_operations:` in
//! `egret.yml`) and `deploy_validate`; the pod (`job.py`) repeats the shape checks. The messages
//! name the field and the rule, never the value.

use serde_json::{Map, Value};

pub const MAX_ARGS: usize = 32;
pub const MAX_LIST: usize = 100;
pub const MAX_STRING: usize = 1024;
pub const MAX_ARGS_BYTES: usize = 16 * 1024;
pub const MAX_ALLOWLIST: usize = 100;

/// A plain project macro name: no package prefix, no case, no punctuation but `_`.
pub fn macro_ok(m: &str) -> bool {
    let mut c = m.chars();
    m.len() <= 64
        && c.next().is_some_and(|f| f.is_ascii_lowercase() || f == '_')
        && c.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

fn name_ok(k: &str) -> bool {
    let mut c = k.chars();
    k.len() <= 64
        && c.next()
            .is_some_and(|f| f.is_ascii_alphabetic() || f == '_')
        && c.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

const BAD_VALUE: &str = "an args value must be a string, an integer, a boolean or a list of those";

fn check_string(s: &str) -> Result<(), String> {
    if s.chars().count() > MAX_STRING {
        return Err(format!("an args string is at most {MAX_STRING} characters"));
    }
    if s.contains(['{', '}']) {
        return Err("an args value cannot hold { or }".into());
    }
    if s.chars().any(char::is_control) {
        return Err("an args value cannot hold a control character".into());
    }
    Ok(())
}

fn check_scalar(v: &Value) -> Result<(), String> {
    match v {
        Value::String(s) => check_string(s),
        Value::Bool(_) => Ok(()),
        Value::Number(n) if n.is_i64() => Ok(()),
        _ => Err(BAD_VALUE.into()),
    }
}

/// Checks `args` (already rendered). `Err((path suffix, message))`: the suffix is `""` for the
/// object itself or `.<key>` for one value.
pub fn check_args(args: &Value) -> Result<(), (String, String)> {
    let Some(m) = args.as_object() else {
        return Err((String::new(), "args must be an object".into()));
    };
    if m.len() > MAX_ARGS {
        return Err((String::new(), format!("args has at most {MAX_ARGS} keys")));
    }
    for (k, v) in m {
        if !name_ok(k) {
            return Err((
                String::new(),
                "an args name must be letters, digits and _".into(),
            ));
        }
        let r = match v {
            Value::Array(a) if a.len() > MAX_LIST => {
                Err(format!("an args list has at most {MAX_LIST} items"))
            }
            Value::Array(a) => a.iter().try_for_each(check_scalar),
            _ => check_scalar(v),
        };
        r.map_err(|e| (format!(".{k}"), e))?;
    }
    if encode_args(m).is_err() {
        return Err((String::new(), "args are over 16 KiB".into()));
    }
    Ok(())
}

/// The value of `--args`: compact JSON, keys sorted, every whitespace or control character
/// written `\uXXXX`, so it stays one token wherever a step is split on whitespace. It goes to dbt
/// as one argv element, never to a shell.
pub fn encode_args(args: &Map<String, Value>) -> Result<String, String> {
    let sorted: std::collections::BTreeMap<_, _> = args.iter().collect();
    let json = serde_json::to_string(&sorted).map_err(|e| e.to_string())?;
    let mut out = String::with_capacity(json.len());
    for c in json.chars() {
        if c.is_whitespace() || c.is_control() {
            out.push_str(&format!("\\u{:04x}", c as u32));
        } else {
            out.push(c);
        }
    }
    if out.len() > MAX_ARGS_BYTES {
        return Err("args are over 16 KiB".into());
    }
    Ok(out)
}

/// The macro of a planned `run-operation <macro> ...` command, `None` for any other command.
pub fn macro_of(command: &str) -> Option<&str> {
    let mut w = command.split_whitespace();
    (w.next()? == "run-operation").then(|| w.next()).flatten()
}

/// `run-operation <macro> [--args <json>]`. The caller has checked the macro and the args.
pub fn command(name: &str, args: &Map<String, Value>) -> Result<String, String> {
    if !macro_ok(name) {
        return Err("macro must be a plain macro name".into());
    }
    if args.is_empty() {
        return Ok(format!("run-operation {name}"));
    }
    Ok(format!(
        "run-operation {name} --args {}",
        encode_args(args)?
    ))
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_macro_of_a_command_is_its_second_word_and_only_for_run_operation() {
        use super::macro_of;
        assert_eq!(macro_of("run-operation purge"), Some("purge"));
        assert_eq!(
            macro_of("run-operation purge --args {\"a\":1}"),
            Some("purge")
        );
        assert_eq!(macro_of("run-operation"), None);
        assert_eq!(macro_of(""), None);
        assert_eq!(macro_of("build --select purge"), None);
        assert_eq!(macro_of("run purge"), None);
        assert_eq!(macro_of("run-operations purge"), None);
    }

    use super::*;
    use serde_json::json;

    #[test]
    fn a_macro_is_a_plain_lowercase_name() {
        let long_ok = "a".repeat(64);
        for ok in [
            "a",
            "_x",
            "iceberg_maintenance",
            "rebuild_branch_2",
            long_ok.as_str(),
        ] {
            assert!(macro_ok(ok), "{ok}");
        }
        let too_long = "a".repeat(65);
        for bad in [
            "",
            "A",
            "1a",
            "a.b",
            "pkg.m",
            "a-b",
            "a b",
            "é",
            "a\n",
            "a\0",
            "{{x}}",
            "-x",
            "a;b",
            "a/b",
            too_long.as_str(),
            "Ａ",
            "a\u{200b}",
            "aB",
            "a_B",
            "mACRO",
        ] {
            assert!(!macro_ok(bad), "{bad:?}");
        }
    }

    fn msg(v: Value) -> (String, String) {
        check_args(&v).unwrap_err()
    }

    #[test]
    fn typed_args_are_accepted() {
        let a = json!({"retention_days": 7, "tables": ["a", "b"], "dry_run": false,
            "n": [1, 2], "flags": [true], "empty": [], "min": i64::MIN, "max": i64::MAX,
            "s": "x y"});
        assert!(check_args(&a).is_ok());
        assert!(check_args(&json!({})).is_ok());
    }

    #[test]
    fn untyped_or_nested_args_are_refused() {
        for v in [
            json!({"a": 1.5}),
            json!({"a": null}),
            json!({"a": {"b": 1}}),
            json!({"a": [[1]]}),
            json!({"a": [{"b": 1}]}),
            json!({"a": [null]}),
            json!({"a": u64::MAX}),
            json!({"a": [1.0]}),
        ] {
            let (p, m) = msg(v);
            assert_eq!(p, ".a");
            assert!(m.contains("string, an integer, a boolean or a list"), "{m}");
        }
        assert_eq!(msg(json!([1])).1, "args must be an object");
        assert_eq!(msg(json!("x")).1, "args must be an object");
    }

    #[test]
    fn names_counts_and_sizes_are_bounded() {
        for k in ["1a", "a-b", "a b", "", "é", "a.b", "a:b"] {
            let mut m = Map::new();
            m.insert(k.into(), json!(1));
            assert_eq!(
                check_args(&Value::Object(m)).unwrap_err().1,
                "an args name must be letters, digits and _",
                "{k:?}"
            );
        }
        let many: Map<String, Value> = (0..33).map(|i| (format!("k{i}"), json!(1))).collect();
        assert_eq!(msg(Value::Object(many)).1, "args has at most 32 keys");
        let ok: Map<String, Value> = (0..32).map(|i| (format!("k{i}"), json!(1))).collect();
        assert!(check_args(&Value::Object(ok)).is_ok());
        assert!(check_args(&json!({"a": vec![1; 100]})).is_ok());
        assert!(msg(json!({"a": vec![1; 101]})).1.contains("at most 100"));
        assert!(check_args(&json!({"a": "x".repeat(1024)})).is_ok());
        assert!(msg(json!({"a": "x".repeat(1025)}))
            .1
            .contains("at most 1024"));
    }

    #[test]
    fn braces_and_control_characters_are_refused_in_a_string_or_a_list_item() {
        for s in [
            "{{ x }}", "{% if %}", "{#", "a}", "{", "a\nb", "a\tb", "a\0", "a\r", "\u{7f}",
        ] {
            for v in [json!({"a": s}), json!({"a": [s]})] {
                let (p, m) = msg(v);
                assert_eq!(p, ".a", "{s:?}");
                assert!(m.contains("cannot hold"), "{s:?} {m}");
            }
        }
    }

    #[test]
    fn the_whole_encoding_is_bounded() {
        // 16 strings of 1024 characters are over 16 KiB once written.
        let big: Map<String, Value> = (0..17)
            .map(|i| (format!("k{i}"), json!("x".repeat(1024))))
            .collect();
        assert_eq!(msg(Value::Object(big)).1, "args are over 16 KiB");
    }

    #[test]
    fn the_encoding_is_one_token_and_sorted() {
        let a = json!({"b": "x y\t\n\u{2028}z", "a": [1, "p q"]});
        let e = encode_args(a.as_object().unwrap()).unwrap();
        assert_eq!(e.split_whitespace().count(), 1);
        assert!(!e.chars().any(|c| c.is_whitespace() || c.is_control()));
        assert!(e.starts_with("{\"a\""), "{e}");
        let back: Value = serde_json::from_str(&e).unwrap();
        assert_eq!(back, a);
    }

    #[test]
    fn a_string_that_looks_like_yaml_stays_a_string_for_dbt() {
        // dbt reads `--args` as YAML.
        for s in [
            "yes", "null", "1e3", "~", "0x1f", ": x", "# x", "&a", "*a", "!tag", "---", "- a",
            "a: b", "[1]", "true", "07",
        ] {
            let e = encode_args(json!({"k": s}).as_object().unwrap()).unwrap();
            let y: Value = serde_norway::from_str(&e).unwrap();
            assert_eq!(y, json!({"k": s}), "{s:?}");
        }
    }

    #[test]
    fn the_command_has_the_macro_and_one_args_token() {
        let c = command("m", json!({"d": "a b", "n": 1}).as_object().unwrap()).unwrap();
        assert_eq!(c, "run-operation m --args {\"d\":\"a\\u0020b\",\"n\":1}");
        assert_eq!(command("m", &Map::new()).unwrap(), "run-operation m");
        assert!(command("a.b", &Map::new()).is_err());
        assert!(command("-x", &Map::new()).is_err());
    }
}
