//! BI domain error + its HTTP mapping. The auth/validation arm now lives in
//! `egret_core::ApiError` (shared); this file keeps only the BI-domain arm.

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use egret_core::ApiError;

#[derive(Debug, thiserror::Error)]
pub enum BiError {
    #[error("not found: {0}")]
    NotFound(String),
    #[error("forbidden")]
    Forbidden,
    #[error("bad request: {0}")]
    BadRequest(String),
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("engine: {0}")]
    Engine(String),
    /// Two mask (or row-filter) policies would decide one request differently
    /// — a tag write's recompile refused, or the write created such a pair
    /// among the stored policies (SP4d-4 Task 3). 409 with
    /// `egret_perm_compile::overlap::refusal_body`, served as is, so the tag
    /// UI gets the same `{error, code: "rule_overlap", rules, coordinate,
    /// kind}` the rule routes answer.
    #[error("rule overlap: {body}")]
    Overlap { body: serde_json::Value },
    /// A refusal with a stable `code` for the UI (classification UX spec
    /// C5/C10/C11). `body` is `{error, code, ...fields}`, served as is with
    /// `status`; `error` is always a full sentence, so a client that reads only
    /// `error` keeps working.
    #[error("{}", .body["error"].as_str().unwrap_or("refused"))]
    Coded {
        status: StatusCode,
        body: serde_json::Value,
    },
    /// A delete or rename that would break (or silently delete) the charts built on the object.
    /// 409 `{error, code: "in_use", charts: [{id, name, viz_type, trashed}]}`, so the UI can name
    /// them and ask for the typed confirmation that overrides the refusal.
    #[error("{message}")]
    InUse {
        message: String,
        charts: Vec<crate::dataset::DatasetUsage>,
    },
    #[error(transparent)]
    Db(#[from] sqlx::Error),
}

impl BiError {
    /// `{error, code}` merged with `fields` (an object; anything else is ignored).
    pub fn coded(
        status: StatusCode,
        code: &str,
        error: impl Into<String>,
        fields: serde_json::Value,
    ) -> Self {
        let mut body = serde_json::json!({ "error": error.into(), "code": code });
        if let (Some(b), serde_json::Value::Object(extra)) = (body.as_object_mut(), fields) {
            b.extend(extra);
        }
        BiError::Coded { status, body }
    }

    /// The stable code of a coded, overlap or in-use refusal.
    pub fn code(&self) -> Option<&str> {
        match self {
            BiError::Coded { body, .. } | BiError::Overlap { body } => body["code"].as_str(),
            BiError::InUse { .. } => Some("in_use"),
            _ => None,
        }
    }
}

impl BiError {
    /// KI-247: an engine error that is the USER's SQL being rejected (a parse
    /// or semantic error), not an engine fault: a 400 that says so, instead of
    /// the 502 every `Engine` answers. Only the shapes known to be a verdict
    /// on the statement qualify; everything else (transport, `http 5xx`,
    /// decode, internal errors, anything unrecognised) stays an `Engine`
    /// fault, so a real outage is never mislabelled.
    ///
    /// - Trino: every parse/analysis failure is positioned, `line L:C: …`
    ///   (`SYNTAX_ERROR`, `COLUMN_NOT_FOUND`, `TABLE_NOT_FOUND`, …).
    /// - StarRocks (MySQL protocol): `ERROR <code> (42xxx): …`, SQLSTATE class
    ///   42 is "syntax error or access rule violation".
    pub fn classify_engine(msg: String) -> BiError {
        Self::classify_engine_with_code(None, msg)
    }

    /// Like [`BiError::classify_engine`] but prefers the engine's machine-readable
    /// error name/code (Trino `errorName`, e.g. `TABLE_NOT_FOUND`) when present,
    /// falling back to the message only for engines that only have the text.
    pub fn classify_engine_with_code(code: Option<&str>, msg: String) -> BiError {
        if let Some(missing) = missing_source(code, &msg) {
            return source_table_missing(missing, position_prefix(&msg));
        }
        if is_user_sql_error(&msg) {
            BiError::BadRequest(msg)
        } else {
            BiError::Engine(msg)
        }
    }
}

enum MissingSource {
    Table(String),
    Schema(String),
    Catalog(String),
}

fn source_table_missing(missing: MissingSource, position: Option<String>) -> BiError {
    let (field, noun, name) = match missing {
        MissingSource::Table(n) => ("table", "table", n),
        MissingSource::Schema(n) => ("schema", "schema", n),
        MissingSource::Catalog(n) => ("catalog", "catalog", n),
    };
    let sentence = format!("source {noun} \"{name}\" does not exist");
    let error = match position {
        Some(pos) => format!("{pos}: {sentence}"),
        None => sentence,
    };
    BiError::coded(
        StatusCode::UNPROCESSABLE_ENTITY,
        "source_table_missing",
        error,
        serde_json::json!({ field: name }),
    )
}

/// The leading `line L:C:` a positioned engine error carries (Trino's JSON
/// `errorLocation`, put in front of the message by the connector).
fn position_prefix(msg: &str) -> Option<String> {
    let rest = msg.trim_start().strip_prefix("line ")?;
    let line_len = rest.bytes().take_while(u8::is_ascii_digit).count();
    if line_len == 0 {
        return None;
    }
    let after_line = rest[line_len..].strip_prefix(':')?;
    let col_len = after_line.bytes().take_while(u8::is_ascii_digit).count();
    if col_len == 0 {
        return None;
    }
    after_line[col_len..]
        .starts_with(':')
        .then(|| format!("line {}:{}", &rest[..line_len], &after_line[..col_len]))
}

/// The name under `needle` (lowercase) inside the quotes that follow it, e.g.
/// `Table 'memory.default.qa_drop' does not exist` → `memory.default.qa_drop`.
fn quoted_after(msg: &str, needle: &str) -> Option<String> {
    let lower = msg.to_ascii_lowercase();
    let idx = lower.find(needle)?;
    let rest = &msg[idx + needle.len()..];
    let end = rest.find('\'')?;
    (end > 0).then(|| rest[..end].to_string())
}

/// The quoted name after `needle` when `tail` (if any) immediately follows the
/// closing quote and the phrase ends there or at punctuation. The whole engine
/// phrasing must match: a message that merely mentions a table and an unrelated
/// "not found" elsewhere does not qualify.
fn quoted_phrase(msg: &str, needle: &str, tail: Option<&str>) -> Option<String> {
    let lower = msg.to_ascii_lowercase();
    let idx = lower.find(needle)?;
    let after = &msg[idx + needle.len()..];
    let end = after.find('\'')?;
    if end == 0 {
        return None;
    }
    if let Some(tail) = tail {
        let rest = &lower[idx + needle.len() + end + 1..];
        if !rest.starts_with(tail) {
            return None;
        }
        let trailing = &rest[tail.len()..];
        let boundary = trailing.trim().is_empty()
            || matches!(trailing.chars().next(), Some('.' | ',' | ';' | ')' | '\n'));
        if !boundary {
            return None;
        }
    }
    Some(after[..end].to_string())
}

/// `ERROR <code> (<sqlstate>): …` as the StarRocks MySQL driver renders it.
fn mysql_error_code(msg: &str) -> Option<u32> {
    let lower = msg.to_ascii_lowercase();
    let idx = lower.find("error ")?;
    let rest = &msg[idx + "error ".len()..];
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 {
        return None;
    }
    let after = rest[digits..].trim_start();
    if !after.starts_with('(') {
        return None;
    }
    rest[..digits].parse().ok()
}

/// StarRocks error numbers: 5502 unknown table, 5501 unknown database, 5078 unknown
/// catalog. Any other one (denial, syntax, …) is not missing.
fn missing_starrocks_source(code: u32, msg: &str) -> Option<MissingSource> {
    match code {
        5502 => Some(MissingSource::Table(
            quoted_after(msg, "unknown table '").unwrap_or_else(|| "unknown".into()),
        )),
        5501 => Some(MissingSource::Schema(
            quoted_after(msg, "unknown database '").unwrap_or_else(|| "unknown".into()),
        )),
        5078 => Some(MissingSource::Catalog(
            quoted_after(msg, "unknown catalog '").unwrap_or_else(|| "unknown".into()),
        )),
        _ => None,
    }
}

fn missing_source(code: Option<&str>, msg: &str) -> Option<MissingSource> {
    if let Some(code) = code {
        // Trust an explicit engine error name: a known non-missing code (error
        // like `PERMISSION_DENIED`) never becomes a missing table because its
        // message quotes a table-shaped name.
        return match code.to_ascii_uppercase().as_str() {
            "TABLE_NOT_FOUND" => Some(MissingSource::Table(
                quoted_after(msg, "table '").unwrap_or_else(|| "unknown".into()),
            )),
            "SCHEMA_NOT_FOUND" => Some(MissingSource::Schema(
                quoted_after(msg, "schema '").unwrap_or_else(|| "unknown".into()),
            )),
            "CATALOG_NOT_FOUND" => Some(MissingSource::Catalog(
                quoted_after(msg, "catalog '").unwrap_or_else(|| "unknown".into()),
            )),
            other => other
                .parse()
                .ok()
                .and_then(|n| missing_starrocks_source(n, msg)),
        };
    }
    if let Some(code) = mysql_error_code(msg) {
        return missing_starrocks_source(code, msg);
    }
    let lower = msg.to_ascii_lowercase();
    if lower.contains("access denied") || lower.contains("permission denied") {
        return None;
    }
    // Engines with no code in the error string (Trino's plain engine text):
    // only the engines' exact missing-object phrasings qualify — a message
    // that merely says "not found" next to a table name is not a verdict.
    if let Some(name) = quoted_phrase(msg, "table '", Some(" does not exist")) {
        return Some(MissingSource::Table(name));
    }
    if let Some(name) = quoted_phrase(msg, "unknown table '", None) {
        return Some(MissingSource::Table(name));
    }
    if let Some(name) = quoted_phrase(msg, "schema '", Some(" does not exist")) {
        return Some(MissingSource::Schema(name));
    }
    if let Some(name) = quoted_phrase(msg, "unknown database '", None) {
        return Some(MissingSource::Schema(name));
    }
    if let Some(name) = quoted_phrase(msg, "catalog '", Some(" does not exist")) {
        return Some(MissingSource::Catalog(name));
    }
    if let Some(name) = quoted_phrase(msg, "unknown catalog '", None) {
        return Some(MissingSource::Catalog(name));
    }
    None
}

fn is_user_sql_error(msg: &str) -> bool {
    fn digits(s: &str) -> Option<&str> {
        let n = s.bytes().take_while(u8::is_ascii_digit).count();
        (n > 0).then(|| &s[n..])
    }
    let msg = msg.trim_start();
    // `line L:C: …`
    if let Some(rest) = msg.strip_prefix("line ") {
        if let Some(rest) = digits(rest).and_then(|r| r.strip_prefix(':')) {
            if let Some(rest) = digits(rest) {
                return rest.starts_with(':');
            }
        }
    }
    // `ERROR 1064 (42000): …`
    if let Some(rest) = msg.strip_prefix("ERROR ") {
        if let Some(rest) = digits(rest).and_then(|r| r.strip_prefix(" (42")) {
            let b = rest.as_bytes();
            return b.len() >= 4 && b[..3].iter().all(u8::is_ascii_digit) && b[3] == b')';
        }
    }
    false
}

impl From<egret_query::DatabaseError> for BiError {
    fn from(e: egret_query::DatabaseError) -> Self {
        match e {
            egret_query::DatabaseError::NotFound(s) => BiError::NotFound(s),
            other => BiError::Engine(other.to_string()),
        }
    }
}
impl From<egret_query::EngineError> for BiError {
    fn from(e: egret_query::EngineError) -> Self {
        match e {
            egret_query::EngineError::NotFound(s) => BiError::NotFound(s),
            // The engine's own words. `EngineError::Engine` already reads
            // "engine: …", and `BiError::Engine` adds that prefix again (KI-087).
            egret_query::EngineError::Engine(s) => match missing_source(None, &s) {
                Some(missing) => source_table_missing(missing, position_prefix(&s)),
                None => BiError::Engine(s),
            },
            egret_query::EngineError::EngineCode { code, message } => {
                match missing_source(Some(&code), &message) {
                    Some(missing) => source_table_missing(missing, position_prefix(&message)),
                    None => BiError::Engine(message),
                }
            }
            egret_query::EngineError::Storage(egret_storage::StorageError::BucketNotFound(
                bucket,
            )) => {
                let message = format!("object store bucket '{bucket}' does not exist");
                tracing::error!(error = %message, "dependency unavailable");
                BiError::Coded {
                    status: StatusCode::INTERNAL_SERVER_ERROR,
                    body: serde_json::json!({ "error": message }),
                }
            }
            other => BiError::Engine(other.to_string()),
        }
    }
}

/// SP3c-2 Task 6: a clearance write maintains its withhold rule through the
/// perm-compile helpers, whose refusals (a dangling group, a missing tag) must
/// keep their meaning rather than collapse into an opaque 500.
impl From<egret_perm_compile::PermHttpError> for BiError {
    fn from(e: egret_perm_compile::PermHttpError) -> Self {
        use egret_perm_compile::PermHttpError as P;
        match e {
            P::NotFound => BiError::NotFound("tag".into()),
            P::Missing(s) => BiError::NotFound(s),
            P::BadRequest(s) => BiError::BadRequest(s),
            P::Conflict(s) => BiError::Conflict(s),
            P::Overlap { body } => BiError::Overlap { body },
            P::Coded { status, body } => BiError::Coded { status, body },
            other => BiError::Engine(other.to_string()),
        }
    }
}

/// SP4a Task 7: a catalog-tag write recompiles every StarRocks profile it can
/// stale (D5), and a genuine `CompileError` (an authoring/resolution bug —
/// `WorkspaceMembers` is skipped, not surfaced as an error; see
/// `egret-perm-compile::trigger`'s module doc) must not disappear into an
/// opaque 500. `Engine` already means "a downstream policy/engine operation
/// failed" and renders the message, not just a generic label.
impl From<egret_perm::CompileError> for BiError {
    fn from(e: egret_perm::CompileError) -> Self {
        if let Some(body) = egret_perm_compile::overlap::refusal_body(&e) {
            return BiError::Overlap { body };
        }
        // A ceiling refuses the steward's own write (D2, U3): a 409, not a
        // failing engine.
        if let Some(body) = e.expansion_ceiling_body() {
            return BiError::Coded {
                status: StatusCode::CONFLICT,
                body,
            };
        }
        // The profile set grew under the write (#792): retryable, a 409.
        if let Some(body) = e.profile_set_changed_body() {
            return BiError::Coded {
                status: StatusCode::CONFLICT,
                body,
            };
        }
        BiError::Engine(format!("permission recompile failed: {e}"))
    }
}

impl BiError {
    /// The refusal of a TAG ASSIGNMENT whose overlap check found a pair the
    /// assignment creates. The 409 body is the compiler's, but its `error` is
    /// rewritten: the compiler's own sentence leads with "recompiling profile X
    /// would emit", which describes a recompile the steward did not ask for,
    /// where this write is an assignment. Any other failure is mapped as ever.
    pub(crate) fn from_assignment_check(e: egret_perm::CompileError, assignment: &str) -> Self {
        let refusal = match &e {
            egret_perm::CompileError::AmbiguousMaskOrFilterArbitration { refusal, .. } => {
                refusal.clone()
            }
            _ => return e.into(),
        };
        match egret_perm_compile::overlap::refusal_body(&e) {
            Some(mut body) => {
                body["error"] = serde_json::Value::String(format!(
                    "assigning {assignment} would create an order-ambiguous pair: {refusal}"
                ));
                BiError::Overlap { body }
            }
            None => e.into(),
        }
    }
}

/// Domain arm only — the shared `Auth` arm is in `egret_core::ApiError`.
impl IntoResponse for BiError {
    fn into_response(self) -> Response {
        let msg = self.to_string();
        let error = |m: &str| serde_json::json!({ "error": m });
        let (status, body) = match self {
            BiError::NotFound(_) => (StatusCode::NOT_FOUND, error(&msg)),
            BiError::Forbidden => (StatusCode::FORBIDDEN, error("forbidden")),
            BiError::BadRequest(_) => (StatusCode::BAD_REQUEST, error(&msg)),
            BiError::Conflict(_) => (StatusCode::CONFLICT, error(&msg)),
            BiError::Engine(_) => (StatusCode::BAD_GATEWAY, error(&msg)),
            // The structured body, served as is: its `error` is the sentence.
            BiError::Overlap { body } => (StatusCode::CONFLICT, body),
            BiError::Coded { status, body } => (status, body),
            BiError::InUse { message, charts } => (
                StatusCode::CONFLICT,
                serde_json::json!({
                    "error": message,
                    "code": "in_use",
                    "charts": charts.iter().map(|c| serde_json::json!({
                        "id": c.id,
                        "name": c.name,
                        "viz_type": c.viz_type,
                        "trashed": c.trashed,
                    })).collect::<Vec<_>>(),
                }),
            ),
            // A move into a folder that was deleted while the request ran.
            BiError::Db(e) if egret_metastore::folder_gone(&e) => {
                (StatusCode::NOT_FOUND, error("not found: folder"))
            }
            BiError::Db(_) => (StatusCode::INTERNAL_SERVER_ERROR, error("internal error")),
        };
        (status, Json(body)).into_response()
    }
}

/// The BI handler error type. `From<egret_core::Error>` comes from core;
/// this adds the domain-side `From` so `?` works on `BiError` too.
pub type BiApiError = ApiError<BiError>;

impl From<BiError> for BiApiError {
    fn from(e: BiError) -> Self {
        ApiError::Domain(e)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egret_perm::{CompileError, OverlapKind, OverlapRule};

    fn overlap() -> CompileError {
        CompileError::AmbiguousMaskOrFilterArbitration {
            profile: "trino-main".into(),
            refusal: "two mask policies would be served".into(),
            kind: OverlapKind::Mask,
            coordinate: "wh.sales.orders.email".into(),
            rules: vec![
                OverlapRule {
                    id: None,
                    name: "a".into(),
                },
                OverlapRule {
                    id: None,
                    name: "b".into(),
                },
            ],
        }
    }

    #[test]
    fn an_assignment_refusal_describes_the_assignment_and_keeps_the_structured_body() {
        let BiError::Overlap { body } =
            BiError::from_assignment_check(overlap(), "this tag to wh.sales.orders.email")
        else {
            panic!("expected an overlap");
        };
        let error = body["error"].as_str().unwrap();
        assert!(
            error.starts_with("assigning this tag to wh.sales.orders.email would create"),
            "{error}"
        );
        assert!(
            error.ends_with("two mask policies would be served"),
            "{error}"
        );
        assert!(!error.contains("recompiling profile"), "{error}");
        assert_eq!(body["code"], "rule_overlap");
        assert_eq!(body["coordinate"], "wh.sales.orders.email");
        assert_eq!(body["kind"], "mask");
        assert_eq!(body["rules"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn a_recompile_refusal_keeps_the_compilers_own_sentence() {
        let BiError::Overlap { body } = BiError::from(overlap()) else {
            panic!("expected an overlap");
        };
        assert!(body["error"]
            .as_str()
            .unwrap()
            .starts_with("recompiling profile"));
    }

    #[tokio::test]
    async fn a_missing_source_table_is_a_coded_422_from_code_or_message() {
        use http_body_util::BodyExt;

        async fn body_of(e: BiError) -> (StatusCode, serde_json::Value) {
            let resp = e.into_response();
            let status = resp.status();
            let bytes = resp.into_body().collect().await.unwrap().to_bytes();
            (status, serde_json::from_slice(&bytes).unwrap())
        }

        let cases = [
            (
                Some("TABLE_NOT_FOUND"),
                "line 1:15: Table 'memory.default.qa_drop' does not exist",
                "table",
                "memory.default.qa_drop",
                Some("line 1:15"),
            ),
            (
                Some("SCHEMA_NOT_FOUND"),
                "line 1:1: Schema 'memory.nope' not found",
                "schema",
                "memory.nope",
                Some("line 1:1"),
            ),
            (
                Some("CATALOG_NOT_FOUND"),
                "line 1:1: Catalog 'nope' does not exist",
                "catalog",
                "nope",
                Some("line 1:1"),
            ),
            (
                None,
                "ERROR 5502 (42602): Getting analyzing error. Detail message: Unknown table 'qa.default.qa_drop'.",
                "table",
                "qa.default.qa_drop",
                None,
            ),
            (
                None,
                "ERROR 5501 (3F000): Getting analyzing error. Detail message: Unknown database 'qa_db'.",
                "schema",
                "qa_db",
                None,
            ),
            (
                None,
                "ERROR 5078 (42000): Getting analyzing error. Detail message: Unknown catalog 'qa_cat'.",
                "catalog",
                "qa_cat",
                None,
            ),
            (
                None,
                "Getting analyzing error. Detail message: Unknown table 'qa.t'.",
                "table",
                "qa.t",
                None,
            ),
            (
                None,
                "Getting analyzing error. Detail message: Unknown database 'qa_db'.",
                "schema",
                "qa_db",
                None,
            ),
            (
                None,
                "Getting analyzing error. Detail message: Unknown catalog 'qa_cat'.",
                "catalog",
                "qa_cat",
                None,
            ),
            (
                None,
                "line 1:15: Table 'c.s.t' does not exist",
                "table",
                "c.s.t",
                Some("line 1:15"),
            ),
            // #1365: the StarRocks connector hands the number over.
            (
                Some("5502"),
                "Server error: `ERROR 5502 (42602): Getting analyzing error. Detail message: Unknown table 'db.gone'.'",
                "table",
                "db.gone",
                None,
            ),
            (
                Some("5501"),
                "Server error: `ERROR 5501 (3F000): Unknown database 'gone'.'",
                "schema",
                "gone",
                None,
            ),
            (
                Some("TABLE_NOT_FOUND"),
                "the requested object is unavailable",
                "table",
                "unknown",
                None,
            ),
        ];
        for (name, msg, field, value, position) in cases {
            let e = BiError::classify_engine_with_code(name, msg.to_string());
            let (status, body) = body_of(e).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{name:?} {msg}");
            assert_eq!(body["code"], "source_table_missing", "{body}");
            assert_eq!(body[field], value, "{body}");
            let error = body["error"].as_str().unwrap_or("");
            match position {
                Some(pos) => assert!(
                    error.starts_with(&format!("{pos}: ")),
                    "the engine position {pos} must be carried: {body}"
                ),
                None => assert!(!error.contains("line "), "no position to carry: {body}"),
            }
            let raw = body.to_string();
            assert!(!raw.contains("Table '"), "raw engine dump leaked: {raw}");
            assert!(
                !raw.contains("Getting analyzing error"),
                "raw engine dump leaked: {raw}"
            );
        }
        // A denial that quotes a missing-looking name is not a missing table,
        // and a message that merely says "not found" next to a source name is
        // not one of the engines' missing-object phrasings either.
        for (name, msg) in [
            (
                None,
                "ERROR 5203 (42000): Access denied; you need the SELECT privilege on TABLE unknown table 'x'",
            ),
            (None, "ERROR 1064 (42000): You have an error in your SQL syntax"),
            (Some("5203"), "ERROR 5203 (42000): Access denied on unknown table 'x'"),
            (Some("PERMISSION_DENIED"), "Access Denied: Table 'x' does not exist"),
            (Some("COLUMN_NOT_FOUND"), "line 1:15: Column 'x' cannot be resolved"),
            (None, "Access Denied: Table 'x' does not exist"),
            (None, "Permission denied: Schema 'x' does not exist"),
            (None, "line 1:1: Table 'x' not found"),
            (None, "line 1:1: Column 'y' not found in Table 'x'"),
            (None, "line 1:1: Function 'f' not found while resolving Table 'x'"),
            (None, "line 1:1: Schema 'memory.nope' not found"),
            (None, "line 1:1: Catalog 'nope' not found"),
            (None, "line 1:1: Table 'x' does not exist in the cache"),
        ] {
            let e = BiError::classify_engine_with_code(name, msg.to_string());
            assert_ne!(e.code(), Some("source_table_missing"), "{name:?} {msg}");
        }
    }

    #[test]
    fn a_users_sql_error_is_a_400_and_an_engine_fault_stays_a_502() {
        for m in [
            "line 1:14: mismatched input 'FROM'. Expecting: <expression>",
            "line 2:8: Column 'x' cannot be resolved",
            "ERROR 1064 (42000): You have an error in your SQL syntax",
        ] {
            let r = BiError::classify_engine(m.into()).into_response();
            assert_eq!(r.status(), StatusCode::BAD_REQUEST, "{m}");
        }
        for m in [
            "http 503 Service Unavailable",
            "decode: expected value at line 1 column 1",
            "Trino refused the X-Forwarded-Proto header (HTTP 406)",
            "connect: connection refused",
            "Query exceeded maximum time limit of 15.00s",
            "line one of the log",
            "ERROR 2013 (HY000): Lost connection to server",
        ] {
            let r = BiError::classify_engine(m.into()).into_response();
            assert_eq!(r.status(), StatusCode::BAD_GATEWAY, "{m}");
        }
    }

    #[test]
    fn an_engine_error_carries_one_engine_prefix() {
        let e = BiError::from(egret_query::EngineError::Engine(
            "line 1:14: mismatched input".into(),
        ));
        assert_eq!(e.to_string(), "engine: line 1:14: mismatched input");
    }

    #[test]
    fn a_missing_bucket_on_a_chart_query_is_a_named_500_not_a_502() {
        let e = BiError::from(egret_query::EngineError::Storage(
            egret_storage::StorageError::BucketNotFound("warehouse".into()),
        ));
        let BiError::Coded { status, body } = &e else {
            panic!("expected a coded refusal, got {e:?}");
        };
        assert_eq!(*status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(
            body["error"],
            "object store bucket 'warehouse' does not exist"
        );
        assert_eq!(
            e.into_response().status(),
            StatusCode::INTERNAL_SERVER_ERROR
        );
    }

    /// #792: a profile set that grew under the write is a retryable 409 with
    /// a stable code, not the 502 a compile failure otherwise becomes.
    #[test]
    fn a_grown_profile_set_is_a_retryable_409() {
        let e = BiError::from(CompileError::ProfileSetChanged { added: vec![7] });
        let response = e.into_response();
        assert_eq!(response.status(), StatusCode::CONFLICT);
        let BiError::Coded { body, .. } =
            BiError::from(CompileError::ProfileSetChanged { added: vec![7] })
        else {
            panic!("expected a coded refusal");
        };
        assert_eq!(body["code"], "profile_set_changed");
        assert_eq!(body["retryable"], true);
        assert!(body["error"].as_str().unwrap().ends_with("retry"), "{body}");
    }

    #[test]
    fn a_non_overlap_failure_is_not_an_overlap() {
        assert!(matches!(
            BiError::from_assignment_check(CompileError::Db("x".into()), "a tag"),
            BiError::Engine(_)
        ));
    }
}
