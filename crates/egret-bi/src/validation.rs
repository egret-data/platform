//! Shared name / saved-query SQL validation for BI entities.

use axum::http::StatusCode;
use unicode_normalization::UnicodeNormalization;

use crate::error::BiError;

pub const MAX_NAME_CHARS: usize = 255;

/// Trim, refuse blank or over-long names with stable 422 codes, and return the
/// NFC-normalised name that is stored.
pub fn validate_name(code_prefix: &str, display: &str, name: &str) -> Result<String, BiError> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(BiError::coded(
            StatusCode::UNPROCESSABLE_ENTITY,
            &format!("{code_prefix}_name_blank"),
            format!("{display} name cannot be blank"),
            serde_json::json!({}),
        ));
    }
    if trimmed.chars().count() > MAX_NAME_CHARS {
        return Err(BiError::coded(
            StatusCode::UNPROCESSABLE_ENTITY,
            &format!("{code_prefix}_name_too_long"),
            format!("{display} name cannot exceed {MAX_NAME_CHARS} characters"),
            serde_json::json!({ "max": MAX_NAME_CHARS }),
        ));
    }
    Ok(trimmed.nfc().collect())
}

/// A saved query must have non-empty SQL (whitespace-only is empty).
pub fn validate_saved_query_sql(sql: &str) -> Result<(), BiError> {
    if sql.trim().is_empty() {
        return Err(BiError::coded(
            StatusCode::UNPROCESSABLE_ENTITY,
            "saved_query_sql_empty",
            "saved query SQL cannot be empty",
            serde_json::json!({}),
        ));
    }
    Ok(())
}

/// Validate the name an edit supplies: when it is byte-for-byte the stored
/// name, keep it as it is (legacy rows over 255 characters or not in NFC stay
/// editable); only a name that actually changes goes through [`validate_name`].
pub fn validate_name_change(
    code_prefix: &str,
    display: &str,
    stored: &str,
    incoming: &str,
) -> Result<String, BiError> {
    if incoming == stored {
        Ok(stored.to_string())
    } else {
        validate_name(code_prefix, display, incoming)
    }
}

/// Unicode NFC + case-folding key for comparing names (é/é, Straße/STRASSE,
/// Đ/đ). Compare these keys instead of raw bytes.
pub fn casefold_key(name: &str) -> String {
    let normalized: String = name.nfc().collect();
    let mut folded = String::with_capacity(normalized.len());
    for c in normalized.chars() {
        match c {
            'ß' | 'ẞ' => folded.push_str("ss"),
            _ => folded.extend(c.to_lowercase()),
        }
    }
    folded.nfc().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn casefold_pairs_match() {
        for (a, b) in [
            ("Café", "Cafe\u{301}"),
            ("Straße", "STRASSE"),
            ("Đà Nẵng", "đà nẵng"),
            ("ALBUM", "album"),
        ] {
            assert_eq!(casefold_key(a), casefold_key(b), "{a:?} vs {b:?}");
        }
        assert_ne!(casefold_key("alpha"), casefold_key("beta"));
    }

    #[test]
    fn names_are_trimmed_nfc_and_bounded() {
        assert_eq!(
            validate_name("dataset", "dataset", "  Cafe\u{301}  ").unwrap(),
            "Café"
        );
        for blank in ["", " ", "\t\n"] {
            assert_eq!(
                validate_name("chart", "chart", blank).unwrap_err().code(),
                Some("chart_name_blank")
            );
        }
        let long = "y".repeat(MAX_NAME_CHARS + 1);
        assert_eq!(
            validate_name("dashboard", "dashboard", &long)
                .unwrap_err()
                .code(),
            Some("dashboard_name_too_long")
        );
        assert!(validate_name("dashboard", "dashboard", &"y".repeat(MAX_NAME_CHARS)).is_ok());
    }

    #[test]
    fn an_unchanged_legacy_name_skips_the_rules_and_a_changed_one_does_not() {
        let long = "l".repeat(MAX_NAME_CHARS + 40);
        let decomposed = "Cafe\u{301} legacy";
        for legacy in [long.as_str(), decomposed] {
            assert_eq!(
                validate_name_change("chart", "chart", legacy, legacy).unwrap(),
                legacy,
                "an edit that leaves the stored name alone keeps it"
            );
        }
        assert_eq!(
            validate_name_change("chart", "chart", "Old", "  ")
                .unwrap_err()
                .code(),
            Some("chart_name_blank")
        );
        assert_eq!(
            validate_name_change("chart", "chart", "Old", &long)
                .unwrap_err()
                .code(),
            Some("chart_name_too_long")
        );
        assert_eq!(
            validate_name_change("chart", "chart", "Old", "  New  ").unwrap(),
            "New"
        );
    }
}
