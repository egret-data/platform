//! Pure planning rules (slice A10, T2a): single-line names and the status/reason state
//! machine. No database, no HTTP.

use egret_dbt_api::{DbtPlanningCloseReason, DbtPlanningStatus};
use unicode_normalization::UnicodeNormalization;

use crate::planning::errors::PlanError;

/// The longest issue title; labels allow 50 and milestones 100, and pass their own limit to
/// [`clean_text`].
pub const TITLE_MAX: u32 = 200;
/// The longest description.
pub const DESCRIPTION_MAX: u32 = 60_000;
/// The longest comment.
pub const COMMENT_MAX: u32 = 10_000;
/// A label name.
pub const LABEL_NAME_MAX: u32 = 50;
/// A milestone title.
pub const MILESTONE_TITLE_MAX: u32 = 100;
/// A milestone description.
pub const MILESTONE_DESCRIPTION_MAX: u32 = 5000;

/// Characters never allowed in a title, label name or milestone title: control characters
/// (newlines, NUL, ...), the bidirectional overrides and isolates, and the invisible format
/// characters (zero-width space, soft hyphen, byte-order mark, ...).
fn is_hidden_format(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{034F}'
            | '\u{0600}'..='\u{0605}'
            | '\u{061C}'
            | '\u{06DD}'
            | '\u{070F}'
            | '\u{0890}'..='\u{0891}'
            | '\u{08E2}'
            | '\u{115F}'
            | '\u{1160}'
            | '\u{17B4}'
            | '\u{17B5}'
            | '\u{180B}'..='\u{180F}'
            | '\u{200B}'..='\u{200F}'
            | '\u{2028}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}'
            | '\u{2800}'
            | '\u{3164}'
            | '\u{FE00}'..='\u{FE0E}'
            | '\u{FEFF}'
            | '\u{FFA0}'
            | '\u{FFF9}'..='\u{FFFB}'
            | '\u{110BD}'
            | '\u{110CD}'
            | '\u{13430}'..='\u{1343F}'
            | '\u{1BCA0}'..='\u{1BCA3}'
            | '\u{1D173}'..='\u{1D17A}'
            | '\u{E0001}'
            | '\u{E0020}'..='\u{E007F}'
            | '\u{E0100}'..='\u{E01EF}'
    )
}

fn is_forbidden(c: char) -> bool {
    c.is_control() || is_hidden_format(c)
}

/// Bidi controls refused in an issue title (spec section 14): overrides, isolates and the
/// directional marks; zero-width non-joiner and joiner are not here.
fn is_bidi_control(c: char) -> bool {
    matches!(
        c,
        '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
    )
}

/// A title written elsewhere, without the characters [`clean_title`] refuses.
pub(crate) fn without_controls(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_control() && !is_bidi_control(*c))
        .collect()
}

/// Trims one single-line text and checks it: 1 to `max` characters, no control or hidden
/// format characters. `field` names it in `plan_text_too_long` details.
pub fn clean_text(s: &str, field: &'static str, max: u32) -> Result<String, PlanError> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Err(PlanError::Invalid(format!("{field} must not be empty")));
    }
    let count = trimmed.chars().count() as u32;
    if count > max {
        return Err(PlanError::TextTooLong { field, max });
    }
    if trimmed.chars().any(is_forbidden) {
        return Err(PlanError::Invalid(format!(
            "{field} must not contain control characters or hidden characters"
        )));
    }
    Ok(trimmed.to_string())
}

/// A label or milestone name: NFC, whitespace runs collapsed to one space, trimmed, 1 to `max`
/// characters, no control or hidden characters, at least one visible character, and U+FE0F
/// only after a visible one. U+FE0F right after a letter or digit is dropped: it does not make
/// a different name. `field` names it in errors.
fn clean_name(s: &str, field: &'static str, max: u32) -> Result<String, PlanError> {
    if s.chars().any(is_forbidden) {
        return Err(PlanError::Invalid(format!(
            "{field} must not contain control characters or hidden characters"
        )));
    }
    let nfc: String = s.nfc().collect();
    let mut out = String::with_capacity(nfc.len());
    let mut pending_space = false;
    for c in nfc.chars() {
        if c.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
        } else {
            if pending_space {
                out.push(' ');
                pending_space = false;
            }
            if c == '\u{FE0F}'
                && out
                    .chars()
                    .next_back()
                    .is_some_and(|prev| prev.is_alphanumeric())
            {
                continue;
            }
            out.push(c);
        }
    }
    if out.is_empty() {
        return Err(PlanError::Invalid(format!("{field} must not be empty")));
    }
    let count = out.chars().count() as u32;
    if count > max {
        return Err(PlanError::TextTooLong { field, max });
    }
    let mut has_visible = false;
    let mut prev_visible = false;
    for c in out.chars() {
        if c == '\u{FE0F}' {
            if !prev_visible {
                return Err(PlanError::Invalid(format!(
                    "{field} must not contain a variation selector without a visible character before it"
                )));
            }
            prev_visible = false;
        } else if c.is_whitespace() {
            prev_visible = false;
        } else {
            has_visible = true;
            prev_visible = true;
        }
    }
    if !has_visible {
        return Err(PlanError::Invalid(format!(
            "{field} must contain at least one visible character"
        )));
    }
    Ok(out)
}

/// An issue title: trimmed, 1 to 200 characters, at least one visible character. Only control
/// and bidi control characters are refused (spec section 14); joined emoji and Persian text
/// pass.
pub fn clean_title(s: &str) -> Result<String, PlanError> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Err(PlanError::Invalid("title must not be empty".into()));
    }
    let count = trimmed.chars().count() as u32;
    if count > TITLE_MAX {
        return Err(PlanError::TextTooLong {
            field: "title",
            max: TITLE_MAX,
        });
    }
    if trimmed
        .chars()
        .any(|c| c.is_control() || is_bidi_control(c))
    {
        return Err(PlanError::Invalid(
            "title must not contain control characters or bidi override characters".into(),
        ));
    }
    if !trimmed
        .chars()
        .any(|c| !c.is_whitespace() && !is_hidden_format(c) && c != '\u{FE0F}')
    {
        return Err(PlanError::Invalid(
            "title must contain at least one visible character".into(),
        ));
    }
    Ok(trimmed.to_string())
}

/// A label or milestone text used in the `label:` and `milestone:` search terms: a comma or a
/// double quote would break them, so both are refused on create and rename.
fn check_search_safe(s: &str, what: &str) -> Result<(), PlanError> {
    if s.contains(',') || s.contains('"') {
        return Err(PlanError::Invalid(format!(
            "{what} must not contain a comma or a double quote"
        )));
    }
    Ok(())
}

/// A label name: trimmed, 1 to 50 characters, no invisible characters, no comma or quote.
pub fn clean_label_name(s: &str) -> Result<String, PlanError> {
    let name = clean_name(s, "name", LABEL_NAME_MAX)?;
    check_search_safe(&name, "a label name")?;
    Ok(name)
}

/// A milestone title: trimmed, 1 to 100 characters, no invisible characters, no comma or quote.
pub fn clean_milestone_title(s: &str) -> Result<String, PlanError> {
    let title = clean_name(s, "title", MILESTONE_TITLE_MAX)?;
    check_search_safe(&title, "a milestone title")?;
    Ok(title)
}

/// A milestone description: markdown, at most 5,000 characters, no NUL.
pub fn check_milestone_description(s: &str) -> Result<(), PlanError> {
    check_markdown(s, "description", MILESTONE_DESCRIPTION_MAX)
}

/// A description: markdown, newlines allowed, at most 60,000 characters. NUL is refused:
/// Postgres text cannot hold it, and letting it through turns a bad request into a 500.
pub fn check_description(s: &str) -> Result<(), PlanError> {
    check_markdown(s, "description", DESCRIPTION_MAX)
}

/// A comment: markdown, newlines allowed, at most 10,000 characters, no NUL.
pub fn check_comment(s: &str) -> Result<(), PlanError> {
    check_markdown(s, "comment", COMMENT_MAX)
}

fn check_markdown(s: &str, field: &'static str, max: u32) -> Result<(), PlanError> {
    if s.chars().count() as u32 > max {
        return Err(PlanError::TextTooLong { field, max });
    }
    if s.contains('\0') {
        return Err(PlanError::Invalid(format!(
            "{field} must not contain a NUL character"
        )));
    }
    Ok(())
}

/// What a status and close-reason change does (spec section 5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StateChange {
    /// Nothing sent or the same values: no write, no event.
    None,
    /// An open issue moves to another open status.
    Move,
    /// An open issue is closed with this reason.
    Close(DbtPlanningCloseReason),
    /// A closed issue is reopened; the caller sets the status that was sent.
    Reopen,
    /// A closed issue keeps its status and takes another reason.
    Reason(DbtPlanningCloseReason),
}

/// Decides what `status` and `close_reason` do to an issue that is now in `now` (status and,
/// when closed, reason). A reason on an open issue without `done` is `invalid_input`.
pub fn state_change(
    now: (DbtPlanningStatus, Option<DbtPlanningCloseReason>),
    status: Option<DbtPlanningStatus>,
    reason: Option<DbtPlanningCloseReason>,
) -> Result<StateChange, PlanError> {
    use DbtPlanningStatus::{Done, InProgress, InReview, Todo};
    let (now_status, now_reason) = now;
    let closed = now_status == Done;
    match status {
        Some(Done) => {
            if closed {
                match reason {
                    None => Ok(StateChange::None),
                    Some(r) if Some(r) == now_reason => Ok(StateChange::None),
                    Some(r) => Ok(StateChange::Reason(r)),
                }
            } else {
                Ok(StateChange::Close(
                    reason.unwrap_or(DbtPlanningCloseReason::Completed),
                ))
            }
        }
        Some(s @ (Todo | InProgress | InReview)) => {
            if reason.is_some() {
                return Err(PlanError::Invalid(
                    "close_reason needs status \"done\"".into(),
                ));
            }
            if closed {
                Ok(StateChange::Reopen)
            } else if s != now_status {
                Ok(StateChange::Move)
            } else {
                Ok(StateChange::None)
            }
        }
        None => match reason {
            None => Ok(StateChange::None),
            Some(_) if !closed => Err(PlanError::Invalid(
                "close_reason needs status \"done\"".into(),
            )),
            Some(r) if Some(r) == now_reason => Ok(StateChange::None),
            Some(r) => Ok(StateChange::Reason(r)),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use DbtPlanningCloseReason::{Completed, Duplicate, NotPlanned};
    use DbtPlanningStatus::{Done, InProgress, InReview, Todo};

    #[test]
    fn titles() {
        assert_eq!(clean_title("  Book refunds  ").unwrap(), "Book refunds");
        assert_eq!(clean_title(&"a".repeat(200)).unwrap().len(), 200);
        assert_eq!(clean_title(&"😀".repeat(200)).unwrap(), "😀".repeat(200));
        assert_eq!(clean_title("Tính doanh thu").unwrap(), "Tính doanh thu");
        assert_eq!(clean_title("الدخل").unwrap(), "الدخل");

        assert!(matches!(clean_title(""), Err(PlanError::Invalid(_))));
        assert!(matches!(clean_title("   "), Err(PlanError::Invalid(_))));
        assert!(matches!(
            clean_title(&"a".repeat(201)),
            Err(PlanError::TextTooLong {
                field: "title",
                max: 200
            })
        ));
        for bad in [
            "two\nlines",
            "two\rlines",
            "nul\0byte",
            "right\u{202E}to left",
            "iso\u{2066}late",
            "iso\u{2067}late",
            "iso\u{2068}late",
            "iso\u{2069}late",
        ] {
            assert!(
                matches!(clean_title(bad), Err(PlanError::Invalid(_))),
                "{bad:?} must be refused"
            );
        }
    }

    #[test]
    fn variation_selectors_in_names_and_blank_titles() {
        for code in 0xFE00u32..=0xFE0E {
            let c = char::from_u32(code).expect("scalar value");
            for name in [c.to_string(), format!("a{c}b")] {
                assert!(
                    matches!(clean_label_name(&name), Err(PlanError::Invalid(_))),
                    "label {code:04X} must be refused: {name:?}"
                );
                assert!(
                    matches!(clean_milestone_title(&name), Err(PlanError::Invalid(_))),
                    "milestone {code:04X} must be refused: {name:?}"
                );
            }
        }
        for (input, want) in [
            ("bug\u{FE0F}", "bug"),
            ("Bug1\u{FE0F}", "Bug1"),
            ("7\u{FE0F}", "7"),
            ("v1\u{FE0F}", "v1"),
            ("⚠️", "⚠️"),
        ] {
            assert_eq!(clean_label_name(input).unwrap(), want, "{input:?}");
            assert_eq!(clean_milestone_title(input).unwrap(), want, "{input:?}");
        }
        for title in [
            "\u{200B}",
            "\u{3164}",
            "\u{200B}\u{200B}",
            "\u{3164} \u{200B}",
        ] {
            assert!(
                matches!(clean_title(title), Err(PlanError::Invalid(_))),
                "title {title:?} has no visible character"
            );
        }
        assert_eq!(
            clean_title("\u{200B}ok\u{3164}").unwrap(),
            "\u{200B}ok\u{3164}"
        );
    }

    #[test]
    fn markdown_text_refuses_nul_and_over_long() {
        assert!(check_description("line one\nline two").is_ok());
        assert!(check_description(&"a".repeat(60_000)).is_ok());
        assert!(matches!(
            check_description(&"a".repeat(60_001)),
            Err(PlanError::TextTooLong {
                field: "description",
                max: 60_000
            })
        ));
        assert!(matches!(
            check_description("nul\0byte"),
            Err(PlanError::Invalid(_))
        ));

        assert!(check_comment("a comment\nwith a line break").is_ok());
        assert!(check_comment(&"a".repeat(10_000)).is_ok());
        assert!(matches!(
            check_comment(&"a".repeat(10_001)),
            Err(PlanError::TextTooLong {
                field: "comment",
                max: 10_000
            })
        ));
        assert!(matches!(
            check_comment("nul\0byte"),
            Err(PlanError::Invalid(_))
        ));
    }

    #[test]
    fn state_changes() {
        struct Case {
            now: DbtPlanningStatus,
            now_reason: Option<DbtPlanningCloseReason>,
            sent_status: Option<DbtPlanningStatus>,
            sent_reason: Option<DbtPlanningCloseReason>,
            want: Result<StateChange, PlanError>,
        }
        let invalid = || {
            Err::<StateChange, PlanError>(PlanError::Invalid(
                "close_reason needs status \"done\"".into(),
            ))
        };
        let mut cases: Vec<Case> = Vec::new();
        // An open issue: todo, in progress, in review (no reason).
        for now in [Todo, InProgress, InReview] {
            for sent_reason in [None, Some(Completed), Some(NotPlanned), Some(Duplicate)] {
                // No status sent.
                cases.push(Case {
                    now,
                    now_reason: None,
                    sent_status: None,
                    sent_reason,
                    want: match sent_reason {
                        None => Ok(StateChange::None),
                        Some(_) => invalid(),
                    },
                });
                for sent_status in [Todo, InProgress, InReview] {
                    cases.push(Case {
                        now,
                        now_reason: None,
                        sent_status: Some(sent_status),
                        sent_reason,
                        want: match sent_reason {
                            Some(_) => invalid(),
                            None if sent_status == now => Ok(StateChange::None),
                            None => Ok(StateChange::Move),
                        },
                    });
                }
                cases.push(Case {
                    now,
                    now_reason: None,
                    sent_status: Some(Done),
                    sent_reason,
                    want: Ok(StateChange::Close(sent_reason.unwrap_or(Completed))),
                });
            }
        }
        // A closed issue: done with reason completed.
        for sent_reason in [None, Some(Completed), Some(NotPlanned), Some(Duplicate)] {
            let want_closed = match sent_reason {
                None | Some(Completed) => Ok(StateChange::None),
                Some(r) => Ok(StateChange::Reason(r)),
            };
            cases.push(Case {
                now: Done,
                now_reason: Some(Completed),
                sent_status: None,
                sent_reason,
                want: want_closed.clone(),
            });
            cases.push(Case {
                now: Done,
                now_reason: Some(Completed),
                sent_status: Some(Done),
                sent_reason,
                want: want_closed.clone(),
            });
            for sent_status in [Todo, InProgress, InReview] {
                cases.push(Case {
                    now: Done,
                    now_reason: Some(Completed),
                    sent_status: Some(sent_status),
                    sent_reason,
                    want: match sent_reason {
                        Some(_) => invalid(),
                        None => Ok(StateChange::Reopen),
                    },
                });
            }
        }
        assert_eq!(
            cases.len(),
            80,
            "4 current statuses x 5 sent statuses x 4 reasons"
        );
        for c in cases {
            let got = state_change((c.now, c.now_reason), c.sent_status, c.sent_reason);
            assert_eq!(
                got, c.want,
                "now={:?}/{:?} sent={:?}/{:?}",
                c.now, c.now_reason, c.sent_status, c.sent_reason
            );
        }
    }
}
