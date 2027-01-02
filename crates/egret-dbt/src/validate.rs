//! Input rules for project fields. Everything that later reaches `git`, a path join or a SQL
//! identifier is checked HERE, once, so a handler cannot forget: a repo URL that starts with
//! `-` or uses `ext::` would turn `git ls-remote` into command execution, a subdirectory with
//! `..` would leave the clone, and a catalog name is spliced into grants.

use egret_core::Error;

/// dbt-core minors the code knows how to run (D2); which ones this server offers is runtime
/// (`DbtState::supported_dbt_versions`, from the configured pod images).
pub const KNOWN_DBT_VERSIONS: &[&str] = &["1.10", "1.11", "1.12"];
pub const DEFAULT_DBT_VERSION: &str = "1.10";
pub const DEFAULT_BRANCH: &str = "main";

fn bad(msg: &str) -> Error {
    Error::InvalidInput(msg.to_string())
}

pub fn name(raw: &str) -> Result<String, Error> {
    let n = raw.trim();
    if n.is_empty() || n.chars().count() > 64 {
        return Err(bad("name must be 1-64 characters"));
    }
    if n.chars().any(char::is_control) {
        return Err(bad("name must not contain control characters"));
    }
    Ok(n.to_string())
}

/// `https://host/path.git`, `ssh://git@host/path.git` or scp-like `git@host:path.git`.
/// Credentials never go in the URL (they live in a workspace secret), and no scheme that git
/// treats as a transport helper (`ext::`, `file:`, `fd::`) is accepted.
/// `host`, `host:port` or `[v6]`/`[v6]:port`. Only DNS-label characters: the host later reaches
/// an ssh command line, so shell metacharacters must never get through.
fn host_port_ok(hp: &str) -> bool {
    let (host, port) = if let Some(rest) = hp.strip_prefix('[') {
        match rest.split_once(']') {
            Some((v6, tail)) => {
                let v6_ok = !v6.is_empty()
                    && v6
                        .chars()
                        .all(|c| c.is_ascii_hexdigit() || c == ':' || c == '.');
                match (v6_ok, tail) {
                    (true, "") => return true,
                    (true, t) if t.starts_with(':') => ("v6", &t[1..]),
                    _ => return false,
                }
            }
            None => return false,
        }
    } else {
        match hp.split_once(':') {
            Some((h, p)) => (h, p),
            None => (hp, ""),
        }
    };
    let host_ok = host == "v6" || name_ok(host);
    let port_ok = !hp.contains(':') && port.is_empty()
        || (!port.is_empty() && port.len() <= 5 && port.chars().all(|c| c.is_ascii_digit()));
    host_ok && port_ok
}

fn name_ok(h: &str) -> bool {
    !h.is_empty()
        && h.len() <= 253
        && !h.starts_with(['-', '.'])
        && h.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'))
}

fn user_ok(u: &str) -> bool {
    !u.is_empty()
        && u.len() <= 64
        && !u.starts_with('-')
        && u.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

pub fn repo_url(raw: &str) -> Result<String, Error> {
    let u = raw.trim();
    if u.is_empty() || u.len() > 512 {
        return Err(bad("repo_url must be 1-512 characters"));
    }
    if u.starts_with('-') || u.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(bad("repo_url is not a valid git remote"));
    }
    if let Some(rest) = u
        .strip_prefix("https://")
        .or_else(|| u.strip_prefix("ssh://"))
    {
        let authority = rest.split('/').next().unwrap_or("");
        let is_ssh = u.starts_with("ssh://");
        let userinfo_ok = match authority.split_once('@') {
            None => true,
            // ssh needs a user name (`git`), but never a password.
            Some((user, _)) => is_ssh && !user.is_empty() && !user.contains(':'),
        };
        let host = authority.rsplit('@').next().unwrap_or("");
        if !userinfo_ok
            || host.is_empty()
            || !rest.contains('/')
            || authority.split_once('@').is_some_and(|(u, _)| !user_ok(u))
        {
            return Err(bad(
                "repo_url must not embed credentials; attach a workspace secret instead",
            ));
        }
        if !host_port_ok(host) {
            return Err(bad("repo_url has an invalid host"));
        }
        return Ok(u.to_string());
    }
    // scp-like: user@host:path (no scheme, no `::`).
    if let Some((left, path)) = u.split_once(':') {
        if let Some((user, host)) = left.split_once('@') {
            let valid = user_ok(user)
                && name_ok(host)
                && !path.is_empty()
                && !user.contains(['/', ':'])
                && !host.contains(['/', ':'])
                && !path.starts_with(':');
            if valid {
                return Ok(u.to_string());
            }
        }
    }
    Err(bad(
        "repo_url must be an https:// or ssh:// URL, or user@host:path",
    ))
}

pub fn branch(raw: &str) -> Result<String, Error> {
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
        Err(bad("default_branch is not a valid branch name"))
    }
}

/// Relative path inside the repo; `""` (or `.`) is the root. Returned without a trailing slash.
pub fn subdirectory(raw: &str) -> Result<String, Error> {
    let s = raw.trim().trim_matches('/');
    if s.is_empty() || s == "." {
        return Ok(String::new());
    }
    let ok = s.len() <= 256
        && !s.starts_with('-')
        && s.split('/').all(|seg| {
            !seg.is_empty()
                && seg != "."
                && seg != ".."
                && seg
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | ' '))
        });
    if ok {
        Ok(s.to_string())
    } else {
        Err(bad(
            "subdirectory must be a relative path inside the repository",
        ))
    }
}

/// The folder of DAG files: a path as [`subdirectory`] takes it, but not the root.
pub fn dags_folder(raw: &str) -> Result<String, Error> {
    match subdirectory(raw) {
        Ok(s) if !s.is_empty() => Ok(s),
        _ => Err(bad(
            "dags_folder must be a relative path inside the project",
        )),
    }
}

/// A SQL-safe identifier: it is spliced into the personal-schema grant.
pub fn dev_catalog(raw: &str) -> Result<String, Error> {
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
        Err(bad(
            "dev_catalog must be an identifier: letters, digits and underscores",
        ))
    }
}

pub fn dbt_version(raw: &str, supported: &[&'static str]) -> Result<String, Error> {
    if supported.contains(&raw) {
        Ok(raw.to_string())
    } else {
        Err(bad(&format!(
            "dbt_version must be one of: {}",
            supported.join(", ")
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repo_url_accepts_the_three_remote_shapes() {
        for ok in [
            "https://github.com/acme/shop.git",
            "ssh://git@github.com/acme/shop.git",
            "git@github.com:acme/shop.git",
            "https://git.example.com:8443/a/b.git",
            "ssh://git@[2001:db8::1]:2222/a/b.git",
            "https://[::1]/a/b.git",
        ] {
            assert_eq!(repo_url(ok).unwrap(), ok);
        }
    }

    #[test]
    fn repo_url_refuses_transport_helpers_options_and_embedded_credentials() {
        for bad_url in [
            "",
            "-oProxyCommand=evil",
            "--upload-pack=evil",
            "ext::sh -c evil",
            "file:///etc/passwd",
            "/srv/repo",
            "http://github.com/a/b.git",
            "https://user:pat@github.com/a/b.git",
            "https://pat@github.com/a/b.git",
            "ssh://git:pw@github.com/a/b.git",
            "https://github.com",
            "git@host",
            "https://github.com/a b.git",
            "https://a;touch${IFS}x/r.git",
            "ssh://git@a$(id)/r.git",
            "ssh://git@a`id`/r.git",
            "ssh://git@a;b/r.git",
            "ssh://git@-oProxyCommand=x/r.git",
            "ssh://g;x@host/r.git",
            "git@a;b:r.git",
            "git@a$(id):r.git",
            "git@host'x:r.git",
            "https://host:port/r.git",
            "https://[::1/r.git",
        ] {
            assert!(repo_url(bad_url).is_err(), "{bad_url:?} must be refused");
        }
    }

    #[test]
    fn subdirectory_cannot_leave_the_clone() {
        assert_eq!(subdirectory("").unwrap(), "");
        assert_eq!(subdirectory("/").unwrap(), "");
        assert_eq!(subdirectory("analytics/shop/").unwrap(), "analytics/shop");
        for bad_dir in [
            "..", "a/../b", "../x", "a//b", "-rf", "a/./b", "a\\b", "a\nb",
        ] {
            assert!(subdirectory(bad_dir).is_err(), "{bad_dir:?}");
        }
    }

    #[test]
    fn branch_follows_git_ref_rules() {
        assert_eq!(branch("main").unwrap(), "main");
        assert_eq!(branch("release/1.2").unwrap(), "release/1.2");
        for b in [
            "", "-x", "a..b", "a//b", "/a", "a/", ".a", "a.", "x.lock", "a b", "a;b",
        ] {
            assert!(branch(b).is_err(), "{b:?}");
        }
    }

    #[test]
    fn dev_catalog_is_a_plain_identifier() {
        assert_eq!(dev_catalog("dbt_dev").unwrap(), "dbt_dev");
        for c in ["", "1abc", "a-b", "a b", "a\"b", "a;drop", "x.y"] {
            assert!(dev_catalog(c).is_err(), "{c:?}");
        }
    }

    #[test]
    fn name_and_version() {
        assert_eq!(name("  Shop  ").unwrap(), "Shop");
        assert!(name("").is_err());
        assert!(name(&"x".repeat(65)).is_err());
        assert_eq!(dbt_version("1.10", KNOWN_DBT_VERSIONS).unwrap(), "1.10");
        assert_eq!(dbt_version("1.11", KNOWN_DBT_VERSIONS).unwrap(), "1.11");
        assert_eq!(dbt_version("1.12", &["1.10", "1.12"]).unwrap(), "1.12");
        for bad in ["1.9", "1.13", "1.10.2", " 1.10", "1.10 ", "", "1.11"] {
            assert!(dbt_version(bad, &["1.10"]).is_err(), "{bad:?}");
        }
        let e = dbt_version("1.11", &["1.10"]).unwrap_err().to_string();
        assert!(
            e.contains("dbt_version must be one of: 1.10"),
            "the error lists the runtime set: {e}"
        );
        let e = dbt_version("1.11", &["1.10", "1.12"])
            .unwrap_err()
            .to_string();
        assert!(e.contains("1.10, 1.12"), "{e}");
    }
}
