//! Pure planning rules (slice A10, T2a): single-line names and the status/reason state
//! machine. No database, no HTTP.

use egret_dbt_api::{DbtPlanningCloseReason, DbtPlanningStatus};

use crate::planning::errors::PlanError;

/// The longest issue title; labels allow 50 and milestones 100, and pass their own limit to
/// [`clean_text`].
pub const TITLE_MAX: u32 = 200;
/// The longest description.
pub const DESCRIPTION_MAX: u32 = 60_000;
/// The longest comment.
pub const COMMENT_MAX: u32 = 10_000;

/// Characters never allowed in a title, label name or milestone title: control characters
/// (newlines, NUL, ...) and the bidirectional overrides and isolates.
fn is_forbidden(c: char) -> bool {
    c.is_control() || matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// Trims one single-line text and checks it: 1 to `max` characters, no control or
/// bidirectional override characters. `field` names it in `plan_text_too_long` details.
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
            "{field} must not contain control characters or bidirectional overrides"
        )));
    }
    Ok(trimmed.to_string())
}

/// An issue title: trimmed, 1 to 200 characters.
pub fn clean_title(s: &str) -> Result<String, PlanError> {
    clean_text(s, "title", TITLE_MAX)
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
