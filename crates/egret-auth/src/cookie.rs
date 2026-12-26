//! Session + CSRF cookie construction and the CSRF token generator.
//!
//! # Names depend on `session.secure`
//!
//! When cookies are `Secure` they are named `__Host-egret_session` / `__Host-egret_csrf`.
//! The `__Host-` prefix makes a browser refuse the cookie unless it is `Secure`, has
//! `Path=/` and carries **no `Domain`**, so a page on a sibling host (the apps origin
//! runs arbitrary author JavaScript, spec §6.1) cannot set a cookie of that name for
//! egret by scoping it to the parent domain ("cookie tossing"). Over plain http, where
//! `Secure` cookies do not exist, the plain names stay.
//!
//! The reader is as strict as the writer: in a secure deployment ONLY the `__Host-`
//! names count, so a tossed plain `egret_csrf` can neither satisfy the double-submit
//! check nor can a tossed `egret_session` log the victim in as someone else.

use std::sync::atomic::{AtomicBool, Ordering};

use axum_extra::extract::cookie::{Cookie, CookieJar, SameSite};

pub const SESSION_COOKIE: &str = "egret_session";
pub const CSRF_COOKIE: &str = "egret_csrf";
pub const HOST_SESSION_COOKIE: &str = "__Host-egret_session";
pub const HOST_CSRF_COOKIE: &str = "__Host-egret_csrf";
pub const CSRF_HEADER: &str = "x-egret-csrf";

/// Whether this process issues and reads the `__Host-` names. Set once at boot from
/// `session.secure`; the extractors and the CSRF layer consult it so they need no
/// state plumbed through every router. Everything that DECIDES takes `secure`
/// explicitly ([`session_cookie_name`], [`read_session`], …), which is what the unit
/// tests exercise.
static SECURE_COOKIES: AtomicBool = AtomicBool::new(false);

pub fn set_secure_cookies(secure: bool) {
    SECURE_COOKIES.store(secure, Ordering::Relaxed);
}

pub fn secure_cookies() -> bool {
    SECURE_COOKIES.load(Ordering::Relaxed)
}

pub fn session_cookie_name(secure: bool) -> &'static str {
    if secure {
        HOST_SESSION_COOKIE
    } else {
        SESSION_COOKIE
    }
}

pub fn csrf_cookie_name(secure: bool) -> &'static str {
    if secure {
        HOST_CSRF_COOKIE
    } else {
        CSRF_COOKIE
    }
}

/// The session cookie as this deployment names it, and no other spelling.
pub fn read_session(jar: &CookieJar, secure: bool) -> Option<&Cookie<'static>> {
    jar.get(session_cookie_name(secure))
}

/// The session token of a request, read exactly as the `Auth` extractor reads it: `None`
/// without the cookie, or when a duplicate egret cookie makes it ambiguous.
pub fn session_token(headers: &axum::http::HeaderMap) -> Option<String> {
    if !secure_cookies() && has_duplicate_egret_cookie(headers) {
        return None;
    }
    let jar = CookieJar::from_headers(headers);
    read_session(&jar, secure_cookies()).map(|c| c.value().to_string())
}

/// The CSRF cookie as this deployment names it, and no other spelling.
pub fn read_csrf(jar: &CookieJar, secure: bool) -> Option<&Cookie<'static>> {
    jar.get(csrf_cookie_name(secure))
}

/// How many times each egret cookie name appears in the `Cookie` header(s), counted the
/// way [`CookieJar::from_headers`] reads them: each `;`-separated pair is parsed with
/// `Cookie::parse_encoded`, which percent-DECODES the name (`egret%5Fsession` is
/// `egret_session`), and a pair that does not parse is skipped. Comparing raw strings
/// instead would let `egret_session=real; egret%5Fsession=evil` through while the jar
/// picks `evil` (the later one wins).
fn egret_cookie_counts(headers: &axum::http::HeaderMap) -> (usize, usize) {
    let (mut sessions, mut csrfs) = (0, 0);
    for raw in headers.get_all(axum::http::header::COOKIE) {
        let Ok(raw) = raw.to_str() else { continue };
        for pair in raw.split(';') {
            let Ok(c) = Cookie::parse_encoded(pair.trim().to_string()) else {
                continue;
            };
            match c.name() {
                SESSION_COOKIE => sessions += 1,
                CSRF_COOKIE => csrfs += 1,
                _ => {}
            }
        }
    }
    (sessions, csrfs)
}

/// Whether the `Cookie` header(s) carry the same egret cookie name more than once
/// (after percent-decoding, see [`egret_cookie_counts`]).
///
/// Over plain http the `__Host-` prefix is unavailable, so a page on a sibling host
/// (the apps origin) can toss `egret_session=<attacker's>; Domain=<parent>` and the
/// browser then sends it next to the real host-only cookie, often FIRST. A browser
/// never sends two cookies of one name unless one of them came from a different scope,
/// so a duplicate of an egret name is the signature of a toss and the request is
/// refused rather than guessing which value is real. Secure deployments do not need
/// this: only the `__Host-` names are read there, and those cannot be tossed.
pub fn has_duplicate_egret_cookie(headers: &axum::http::HeaderMap) -> bool {
    let (sessions, csrfs) = egret_cookie_counts(headers);
    sessions > 1 || csrfs > 1
}

/// Message sent with a refusal caused by a duplicated egret cookie.
pub const DUPLICATE_COOKIE_HELP: &str = "duplicate egret cookie: delete this site's cookies \
(egret_session, egret_csrf) in the browser, or use a private window, then sign in again";

/// Response header that marks a refusal as the duplicate-cookie case.
pub const COOKIE_CONFLICT_HEADER: &str = "x-egret-cookie-conflict";

/// `Set-Cookie` values that expire `egret_session` and `egret_csrf` for every scope a
/// tossed copy could live in, so a locked-out user recovers by retrying instead of
/// having to find the cookie in the browser.
///
/// A cookie is removed only by a `Set-Cookie` with the same name, `Domain` and `Path`,
/// and the attacker's `Domain`/`Path` are unknown, so this expires: host-only plus
/// `Domain=` the request host and each of its parents down to two labels (a tossed
/// cookie must be set for a parent of the apps origin, which shares those), for
/// `Path=/` and every prefix of the request path. The real, host-only session is cleared
/// too: the user signs in again, which is the point.
pub fn clear_duplicate_cookie_headers(
    headers: &axum::http::HeaderMap,
    request_path: &str,
) -> Vec<axum::http::HeaderValue> {
    let host = headers
        .get(axum::http::header::HOST)
        .and_then(|v| v.to_str().ok())
        .map(|h| {
            h.rsplit_once(':')
                .filter(|(_, p)| p.bytes().all(|b| b.is_ascii_digit()))
                .map_or(h, |(n, _)| n)
        })
        .unwrap_or("");
    let valid_host = !host.is_empty()
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-');
    let mut domains: Vec<Option<String>> = vec![None];
    if valid_host && !host.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        let labels: Vec<&str> = host.split('.').collect();
        for i in 0..labels.len().saturating_sub(1) {
            domains.push(Some(labels[i..].join(".")));
        }
    }
    let mut paths = vec!["/".to_string()];
    let mut acc = String::new();
    for seg in request_path
        .split('?')
        .next()
        .unwrap_or("")
        .split('/')
        .filter(|s| !s.is_empty())
        .take(8)
    {
        if !seg
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._~".contains(&b))
        {
            break;
        }
        acc.push('/');
        acc.push_str(seg);
        paths.push(acc.clone());
    }
    let mut out = Vec::new();
    for name in [SESSION_COOKIE, CSRF_COOKIE] {
        for path in &paths {
            for domain in &domains {
                let mut v = format!("{name}=; Max-Age=0; Path={path}");
                if let Some(d) = domain {
                    v.push_str("; Domain=");
                    v.push_str(d);
                }
                if let Ok(hv) = axum::http::HeaderValue::from_str(&v) {
                    out.push(hv);
                }
            }
        }
    }
    out
}

/// Build the session cookie (HttpOnly).
pub fn session_cookie(value: String, secure: bool, max_age_secs: i64) -> Cookie<'static> {
    Cookie::build((session_cookie_name(secure), value))
        .http_only(true)
        .same_site(SameSite::Lax)
        .secure(secure)
        .path("/")
        .max_age(time::Duration::seconds(max_age_secs))
        .build()
}

/// Build the CSRF cookie (NOT HttpOnly — the SPA reads it to echo in a header).
pub fn csrf_cookie(value: String, secure: bool, max_age_secs: i64) -> Cookie<'static> {
    Cookie::build((csrf_cookie_name(secure), value))
        .http_only(false)
        .same_site(SameSite::Lax)
        .secure(secure)
        .path("/")
        .max_age(time::Duration::seconds(max_age_secs))
        .build()
}

/// Build an expired cookie to clear one on logout.
///
/// A browser ignores a `__Host-` `Set-Cookie` that lacks `Secure`, so clearing one
/// without it would leave the cookie in place.
pub fn clear_cookie(name: &'static str) -> Cookie<'static> {
    let mut b = Cookie::build((name, "")).path("/");
    if name.starts_with("__Host-") {
        b = b.secure(true);
    }
    b.max_age(time::Duration::seconds(0)).build()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_cookie_is_http_only_lax() {
        let c = session_cookie("tok".into(), true, 3600);
        assert_eq!(c.name(), HOST_SESSION_COOKIE);
        assert_eq!(c.http_only(), Some(true));
        assert_eq!(c.same_site(), Some(SameSite::Lax));
        assert_eq!(c.secure(), Some(true));
    }

    #[test]
    fn a_secure_deployment_uses_host_prefixed_names_that_cannot_carry_a_domain() {
        let s = session_cookie("tok".into(), true, 3600);
        let c = csrf_cookie("csrf".into(), true, 3600);
        assert_eq!(s.name(), "__Host-egret_session");
        assert_eq!(c.name(), "__Host-egret_csrf");
        for cookie in [&s, &c] {
            // The `__Host-` rules: Secure, Path=/, and no Domain attribute at all.
            assert_eq!(cookie.secure(), Some(true));
            assert_eq!(cookie.path(), Some("/"));
            assert_eq!(cookie.domain(), None);
        }
    }

    #[test]
    fn a_plain_http_deployment_keeps_the_plain_names() {
        assert_eq!(
            session_cookie("t".into(), false, 60).name(),
            "egret_session"
        );
        assert_eq!(csrf_cookie("t".into(), false, 60).name(), "egret_csrf");
    }

    #[test]
    fn a_secure_deployment_reads_only_host_prefixed_cookies() {
        // A tossed plain-name cookie (set with `Domain=` from a sibling host) must
        // not authenticate or satisfy CSRF once cookies are Secure.
        let jar = CookieJar::new()
            .add(Cookie::new("egret_session", "tossed"))
            .add(Cookie::new("egret_csrf", "tossed"));
        assert!(read_session(&jar, true).is_none());
        assert!(read_csrf(&jar, true).is_none());
        let jar = jar
            .add(Cookie::new("__Host-egret_session", "real"))
            .add(Cookie::new("__Host-egret_csrf", "real"));
        assert_eq!(read_session(&jar, true).unwrap().value(), "real");
        assert_eq!(read_csrf(&jar, true).unwrap().value(), "real");
    }

    #[test]
    fn a_plain_deployment_reads_only_plain_cookies() {
        let jar = CookieJar::new()
            .add(Cookie::new("__Host-egret_session", "other"))
            .add(Cookie::new("egret_session", "mine"));
        assert_eq!(read_session(&jar, false).unwrap().value(), "mine");
    }

    #[test]
    fn clearing_a_host_prefixed_cookie_is_itself_secure() {
        // A browser ignores a `__Host-` Set-Cookie that lacks Secure, so a clear
        // without it would leave the cookie in place.
        assert_eq!(clear_cookie(HOST_SESSION_COOKIE).secure(), Some(true));
        assert_eq!(clear_cookie(SESSION_COOKIE).secure(), None);
    }

    #[test]
    fn a_duplicated_plain_cookie_is_flagged_as_a_toss() {
        use axum::http::{header::COOKIE, HeaderMap, HeaderValue};
        let h = |v: &[&str]| {
            let mut m = HeaderMap::new();
            for x in v {
                m.append(COOKIE, HeaderValue::from_str(x).unwrap());
            }
            m
        };
        assert!(!has_duplicate_egret_cookie(&h(&[])));
        assert!(!has_duplicate_egret_cookie(&h(&[
            "egret_session=a; egret_csrf=b; other=c"
        ])));
        assert!(has_duplicate_egret_cookie(&h(&[
            "egret_session=evil; egret_session=real"
        ])));
        assert!(has_duplicate_egret_cookie(&h(&[
            "egret_csrf=evil; x=1; egret_csrf=real"
        ])));
        // Across two Cookie headers (HTTP/2) too.
        assert!(has_duplicate_egret_cookie(&h(&[
            "egret_session=a",
            "egret_session=b"
        ])));
        // A percent-encoded spelling of the name is the same name to the jar (the later
        // pair wins there), so it counts as a duplicate, for both cookies.
        assert!(has_duplicate_egret_cookie(&h(&[
            "egret_session=real; egret%5Fsession=evil"
        ])));
        assert!(has_duplicate_egret_cookie(&h(&[
            "egret_session=real; %65gret_session=evil"
        ])));
        assert!(has_duplicate_egret_cookie(&h(&[
            "egret_csrf=real; egret%5Fcsrf=evil"
        ])));
        assert!(has_duplicate_egret_cookie(&h(&[
            "egret%5Fcsrf=a; %65gret_csrf=b"
        ])));
        // Whatever the check says, the jar must agree: one name left means one value.
        for v in ["egret_session=a; egret_csrf=b", "egret%5Fsession=a"] {
            assert!(!has_duplicate_egret_cookie(&h(&[v])));
        }
        // A different name that merely contains ours is not a duplicate.
        assert!(!has_duplicate_egret_cookie(&h(&[
            "xegret_session=a; egret_session=b"
        ])));
    }

    #[test]
    fn clearing_headers_cover_host_parents_and_path_prefixes() {
        use axum::http::{header::HOST, HeaderMap, HeaderValue};
        let mut m = HeaderMap::new();
        m.insert(HOST, HeaderValue::from_static("egret.localtest.me:8080"));
        let v: Vec<String> = clear_duplicate_cookie_headers(&m, "/api/me?x=1")
            .iter()
            .map(|h| h.to_str().unwrap().to_string())
            .collect();
        for want in [
            "egret_session=; Max-Age=0; Path=/",
            "egret_session=; Max-Age=0; Path=/; Domain=localtest.me",
            "egret_session=; Max-Age=0; Path=/; Domain=egret.localtest.me",
            "egret_csrf=; Max-Age=0; Path=/api/me; Domain=localtest.me",
        ] {
            assert!(v.iter().any(|x| x == want), "missing {want}: {v:?}");
        }
        // Never a bare TLD, never an IP as a Domain.
        assert!(!v.iter().any(|x| x.ends_with("Domain=me")));
        let mut ip = HeaderMap::new();
        ip.insert(HOST, HeaderValue::from_static("127.0.0.1:8080"));
        assert!(!clear_duplicate_cookie_headers(&ip, "/")
            .iter()
            .any(|h| h.to_str().unwrap().contains("Domain=")));
    }

    #[test]
    fn csrf_cookie_is_readable_by_js() {
        let c = csrf_cookie("csrf".into(), false, 3600);
        assert_eq!(c.http_only(), Some(false));
    }
}
