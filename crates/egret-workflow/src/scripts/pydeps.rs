//! The pip install step for a `python.*` task's `dependencies` (package #17d).
//!
//! Pure functions: validate a rendered requirement spec, quote it as one shell
//! word, and build the single `pip install …` line that
//! [`worker::handlers::script`](crate::worker::handlers::script) puts at the
//! front of `beforeCommands`.
//!
//! **Why quoting stands in for "separate argv items".** The container is run as
//! `sh -c <before ++ commands joined by "\n">` (`TaskCommands::argv`), so there
//! is no argv to hand a spec through. Each spec is therefore (1) validated and
//! (2) emitted as its own POSIX single-quoted word after `--`: pip cannot read
//! it as an option and the shell cannot read it as syntax.

use crate::worker::commands::WORKING_DIR;

/// The most requirement specs one task may install.
pub const MAX_SPECS: usize = 64;
/// The longest single spec, in bytes.
pub const MAX_SPEC_LEN: usize = 512;

/// `<WORKING_DIR>/.pydeps`: where `--target` installs, and what `PYTHONPATH`
/// names. A literal path (an env value is not shell-expanded).
pub fn pydeps_dir() -> String {
    format!("{WORKING_DIR}/.pydeps")
}

/// Judge one rendered requirement spec. `Err` is a sentence without the
/// property name; the caller prefixes `dependencies[i]`.
///
/// Refused: empty, over [`MAX_SPEC_LEN`], a control character (newline, NUL…),
/// a leading `-` (an option: `-r`, `-e`, `--index-url=…`), a URL or a direct
/// reference (`://`, `@`), and a filesystem path (`.`, `/`, `~` first). A direct
/// reference or path would bypass the operator's `workflow.python_index_url`,
/// which is the one egress control #17d offers.
pub fn check_spec(spec: &str) -> Result<(), String> {
    if spec.trim().is_empty() {
        return Err("is empty".to_string());
    }
    if spec.len() > MAX_SPEC_LEN {
        return Err(format!("is longer than {MAX_SPEC_LEN} bytes"));
    }
    if spec.chars().any(char::is_control) {
        return Err("contains a control character".to_string());
    }
    if spec.starts_with('-') {
        return Err(format!(
            "{spec:?} looks like a pip option; `dependencies` takes requirement specifiers only"
        ));
    }
    if spec.contains("://") || spec.contains('@') {
        return Err(format!(
            "{spec:?} is a URL or direct reference; egret installs from `workflow.python_index_url` only"
        ));
    }
    if spec.starts_with(['.', '/', '~']) {
        return Err(format!(
            "{spec:?} is a filesystem path; egret installs from `workflow.python_index_url` only"
        ));
    }
    Ok(())
}

/// `s` as one POSIX shell word: wrapped in single quotes, each embedded `'`
/// written `'\''`. Nothing inside single quotes is interpreted by `sh`.
pub fn posix_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// The `pip install` line for `specs` against `index_url`, or `""` for an empty
/// list. `Err` names the offending `dependencies[i]`.
///
/// `"$WORKING_DIR/.pydeps"` is left to the shell on purpose (egret exports
/// `WORKING_DIR` on both runners); the index URL and every spec are quoted.
pub fn install_step(index_url: &str, specs: &[String]) -> Result<String, String> {
    if specs.is_empty() {
        return Ok(String::new());
    }
    if specs.len() > MAX_SPECS {
        return Err(format!(
            "dependencies has {} entries; at most {MAX_SPECS} are allowed",
            specs.len()
        ));
    }
    let mut words = Vec::with_capacity(specs.len());
    for (i, s) in specs.iter().enumerate() {
        check_spec(s).map_err(|why| format!("dependencies[{i}] {why}"))?;
        words.push(posix_quote(s));
    }
    Ok(format!(
        "pip install --index-url {} --target \"$WORKING_DIR/.pydeps\" -- {}",
        posix_quote(index_url),
        words.join(" ")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plain_requirement_is_accepted() {
        for s in [
            "requests",
            "pandas==2.0.0",
            "requests>=2.28,<3",
            "numpy[extra]~=1.26",
            "tomli; python_version < '3.11'", // environment marker (spaces, quote, `;`)
        ] {
            assert_eq!(check_spec(s), Ok(()), "{s}");
        }
    }

    #[test]
    fn an_option_a_path_a_url_or_a_control_character_is_refused() {
        for (s, why) in [
            ("", "empty"),
            ("   ", "empty"),
            ("-r requirements.txt", "option"),
            ("--index-url=http://evil/simple", "option"),
            ("-e .", "option"),
            ("pkg @ https://evil/x.whl", "direct reference"),
            ("https://evil/x.whl", "url"),
            ("git+https://github.com/a/b", "url"),
            ("./local", "path"),
            ("/abs/path", "path"),
            ("~/x", "path"),
            ("a\nb", "control"),
            ("a\0b", "control"),
        ] {
            let err = check_spec(s).expect_err(s);
            assert!(err.to_lowercase().contains(why), "{s:?}: {err}");
        }
        assert!(check_spec(&"a".repeat(MAX_SPEC_LEN + 1)).is_err());
    }

    #[test]
    fn posix_quote_round_trips_through_a_real_shell() {
        // The instrument: ask /bin/sh to echo the quoted word back; it must
        // be byte-identical, whatever the metacharacters.
        for s in [
            "plain",
            "with space",
            "it's",
            "a; touch /tmp/pwned",
            "$(id)",
            "`id`",
            "a\"b",
            "a\\b",
            "x && y | z > w",
            "star*glob?[x]",
        ] {
            let out = std::process::Command::new("/bin/sh")
                .arg("-c")
                .arg(format!("printf %s {}", posix_quote(s)))
                .output()
                .expect("sh runs");
            assert!(out.status.success());
            assert_eq!(String::from_utf8(out.stdout).unwrap(), s, "{s:?}");
        }
    }

    #[test]
    fn the_install_step_has_the_documented_shape() {
        let step = install_step(
            "https://pypi.org/simple",
            &["requests".to_string(), "pandas==2.0.0".to_string()],
        )
        .expect("valid");
        assert_eq!(
            step,
            "pip install --index-url 'https://pypi.org/simple' \
             --target \"$WORKING_DIR/.pydeps\" -- 'requests' 'pandas==2.0.0'"
        );
    }

    #[test]
    fn every_spec_is_its_own_quoted_word_after_the_end_of_options_marker() {
        let step = install_step("https://i/simple", &["a b".to_string(), "it's".to_string()])
            .expect("valid");
        assert!(step.ends_with(" -- 'a b' 'it'\\''s'"), "{step}");
        // a hostile-but-syntactically-plain spec stays inside its quotes
        let step = install_step("https://i/simple", &["x; rm -rf /".to_string()]).expect("valid");
        assert!(step.ends_with(" -- 'x; rm -rf /'"), "{step}");
    }

    #[test]
    fn an_invalid_spec_or_too_many_specs_fail_with_the_property_named() {
        let err = install_step("https://i/simple", &["--no-deps".to_string()]).expect_err("opt");
        assert!(err.contains("dependencies[0]"), "{err}");
        let many: Vec<String> = (0..=MAX_SPECS).map(|i| format!("p{i}")).collect();
        assert!(install_step("https://i/simple", &many).is_err());
    }

    #[test]
    fn an_empty_list_has_no_step() {
        assert_eq!(install_step("https://i/simple", &[]), Ok(String::new()));
    }

    #[test]
    fn pydeps_dir_is_under_the_working_directory() {
        assert_eq!(
            pydeps_dir(),
            format!("{}/.pydeps", crate::worker::commands::WORKING_DIR)
        );
    }
}
