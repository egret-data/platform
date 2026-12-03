//! #19 Task 3: set a flow's `disabled:` key in its YAML source.
//!
//! A flow is enabled or disabled by the top-level `disabled:` key of its own
//! source (there is no separate writer for the `state` column). Kestra's
//! bulk enable / disable rewrites that key; this does the same, as a LINE edit
//! so every other byte of the source (comments, key order, quoting) survives.

use crate::spec::parse;

/// `source` with its top-level `disabled:` set to `disabled`.
///
/// - disable: an existing top-level `disabled:` line is replaced by
///   `disabled: true`; with none, that line is appended.
/// - enable: an existing top-level `disabled:` line is removed (absent means
///   enabled); with none the source is returned unchanged.
///
/// The result is re-parsed and must say what was asked; a source this line
/// edit cannot express (a flow-style `{...}` document, a multi-line value) is
/// an `Err` naming why, never a silently wrong write.
pub fn set_disabled(source: &str, disabled: bool) -> Result<String, String> {
    let is_key = |l: &str| {
        l.strip_prefix("disabled")
            .is_some_and(|r| r.trim_start().starts_with(':'))
    };
    let mut out = Vec::new();
    let mut seen = false;
    for line in source.split_inclusive('\n') {
        if is_key(line) {
            seen = true;
            if disabled {
                out.push("disabled: true\n".to_string());
            }
        } else {
            out.push(line.to_string());
        }
    }
    let mut out = out.concat();
    if disabled && !seen {
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str("disabled: true\n");
    }
    match parse(&out) {
        Ok(f) if f.disabled == disabled => Ok(out),
        Ok(_) => Err("the `disabled:` key cannot be rewritten in this source".into()),
        Err(e) => Err(format!(
            "the rewritten source does not parse: {}",
            e.message
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = "id: f\nnamespace: ns\n# keep me\ntasks:\n  - id: t\n    type: core.log\n";

    #[test]
    fn disable_appends_and_keeps_the_rest() {
        let out = set_disabled(BASE, true).unwrap();
        assert_eq!(out, format!("{BASE}disabled: true\n"));
    }

    #[test]
    fn disable_flips_an_existing_false() {
        let src = BASE.replace("tasks:", "disabled: false\ntasks:");
        let out = set_disabled(&src, true).unwrap();
        assert_eq!(out, BASE.replace("tasks:", "disabled: true\ntasks:"));
    }

    #[test]
    fn enable_removes_the_key() {
        let src = format!("{BASE}disabled: true\n");
        assert_eq!(set_disabled(&src, false).unwrap(), BASE);
    }

    #[test]
    fn enable_without_the_key_is_unchanged() {
        assert_eq!(set_disabled(BASE, false).unwrap(), BASE);
    }

    #[test]
    fn a_missing_final_newline_is_handled() {
        let src = BASE.trim_end();
        let out = set_disabled(src, true).unwrap();
        assert_eq!(out, format!("{BASE}disabled: true\n"));
    }

    #[test]
    fn a_nested_disabled_key_is_left_alone() {
        let src = BASE.replace(
            "    type: core.log\n",
            "    type: core.log\n    disabled: true\n",
        );
        let out = set_disabled(&src, true).unwrap();
        assert!(out.contains("    disabled: true\n"));
        assert!(out.ends_with("disabled: true\n"));
        assert!(set_disabled(&src, false)
            .unwrap()
            .contains("    disabled: true\n"));
    }
}
