//! Who a text of an issue or a pull request names, and who may be named (slice A10 T6).
//!
//! A person is checked before the transaction of the write opens (a check takes connections of
//! its own). Under the lock the change is worked out again, and somebody it would add who was
//! not checked refuses the write. People already named are never checked again.

use uuid::Uuid;

use crate::planning::errors::{PlanError, StoreError};
use crate::planning::people;
use crate::planning::text::mentions_in_text;
use crate::routes::DbtState;

/// People one text may name, each counted once.
pub const MAX_MENTIONS: usize = 20;

/// The people a saved text names; more than [`MAX_MENTIONS`] is refused.
pub fn in_text(body: &str) -> Result<Vec<Uuid>, PlanError> {
    let ids = mentions_in_text(body);
    if ids.len() > MAX_MENTIONS {
        return Err(PlanError::TooMany {
            field: "mentions",
            max: MAX_MENTIONS as u32,
        });
    }
    Ok(ids)
}

/// Who a save adds to and takes from the text.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Change {
    pub added: Vec<Uuid>,
    pub removed: Vec<Uuid>,
}

/// The change from `old` (empty for a new text) to `new`.
pub fn change(old: &str, new: &str) -> Result<Change, PlanError> {
    if old == new {
        return Ok(Change::default());
    }
    let had = mentions_in_text(old);
    let has = in_text(new)?;
    Ok(Change {
        added: has.iter().copied().filter(|u| !had.contains(u)).collect(),
        removed: had.iter().copied().filter(|u| !has.contains(u)).collect(),
    })
}

/// The writer `by` may always name themselves; anybody else added must have been checked.
pub fn all_checked(change: &Change, by: Uuid, checked: &[Uuid]) -> Result<(), PlanError> {
    if change
        .added
        .iter()
        .any(|u| *u != by && !checked.contains(u))
    {
        return Err(PlanError::PersonNotAllowed);
    }
    Ok(())
}

/// For an issue text: everybody the save adds must be able to read plans. They join `checked`.
pub async fn check_readers(
    st: &DbtState,
    ws: Uuid,
    by: Uuid,
    old: &str,
    new: &str,
    checked: &mut Vec<Uuid>,
) -> Result<(), StoreError> {
    for user in change(old, new)?.added {
        if user == by || checked.contains(&user) {
            continue;
        }
        if !people::can_read_plans(st, ws, user).await? {
            return Err(PlanError::PersonNotAllowed.into());
        }
        checked.push(user);
    }
    Ok(())
}
