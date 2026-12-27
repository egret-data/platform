//! Whether one user reads each column of a table masked, as the engines that
//! serve the catalog would apply it (R5 Sheets `SheetColumnMeta.masked`).
//!
//! Answered by the same evaluation `POST /perm/explain` gives for a column
//! read — the artifact each profile's plugin downloads, or an OPA profile's
//! snapshot — never by the model oracle (`egret_perm::eval`), which the crate
//! root explains is retired from production. Metastore reads only: no engine
//! is asked.
//!
//! The answer per column is tri-state, and `None` is an answer:
//! - `Some(true)`: every profile serving the catalog masks the column for the user.
//! - `Some(false)`: every one of them applies no transform (no mask, or `MASK_NONE`).
//! - `None`: no profile serves the catalog, a profile's answer is undecidable
//!   or missing, a cleared clearance mask decided (the engine's transform is
//!   then a replay explain reports separately), or two profiles disagree.

use uuid::Uuid;

use super::{explain_users_memo, ExplainMemo, ExplainProfile, PermHttpError};
use crate::explain_wire::{WireMaskDecision, WireMechanism};
use egret_perm::{Action, Scope};

/// One profile's answer for one column (see the module doc).
pub(crate) fn profile_masks(p: &ExplainProfile) -> Option<bool> {
    match p.mechanism {
        WireMechanism::Opa => p.opa.as_ref().map(|o| o.column_mask.is_some()),
        WireMechanism::Ranger => {
            let mask = p.mask.as_ref()?;
            if mask.replayed.is_some() {
                return None;
            }
            match &mask.decision {
                WireMaskDecision::NoMask => Some(false),
                // A decision naming no mask type says nothing about the
                // transform the engine applies: unknown, never "clear".
                WireMaskDecision::Masked { result } => {
                    result.mask_type.as_deref().map(|t| t != "MASK_NONE")
                }
                WireMaskDecision::Undecidable { .. } => None,
            }
        }
    }
}

/// Every profile's answer, when they all agree.
pub(crate) fn agreed(profiles: &[ExplainProfile]) -> Option<bool> {
    let mut answers = profiles.iter().map(profile_masks);
    let first = answers.next()??;
    answers.all(|a| a == Some(first)).then_some(first)
}

/// Whether a column is masked for a user, with the two reasons for "unknown" kept apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColumnMask {
    Masked,
    Clear,
    /// Profiles serve the catalog and give no single answer (see the module doc).
    Undecided,
    /// No profile serves the catalog: Egret does not manage its masks.
    NoProfile,
}

impl ColumnMask {
    /// The flag of [`column_masks_for_user`].
    pub fn known(self) -> Option<bool> {
        match self {
            Self::Masked => Some(true),
            Self::Clear => Some(false),
            Self::Undecided | Self::NoProfile => None,
        }
    }

    fn of(profiles: &[ExplainProfile]) -> Self {
        match agreed(profiles) {
            Some(true) => Self::Masked,
            Some(false) => Self::Clear,
            None if profiles.is_empty() => Self::NoProfile,
            None => Self::Undecided,
        }
    }
}

/// [`ColumnMask::known`] of [`column_mask_answers`].
pub async fn column_masks_for_user(
    conn: &mut sqlx::PgConnection,
    user: &str,
    catalog_id: Uuid,
    schema: &str,
    table: &str,
    columns: &[String],
) -> Result<Vec<Option<bool>>, PermHttpError> {
    let answers = column_mask_answers(conn, user, catalog_id, schema, table, columns).await?;
    Ok(answers.into_iter().map(ColumnMask::known).collect())
}

/// One answer per entry of `columns`, in order, for `user` (the engine username)
/// reading `catalog_id`.`schema`.`table`. The profiles' inputs (served
/// artifact, catalog map, plugin version, OPA snapshot) are read once for the
/// whole table and shared by every column; what is left per column is the
/// tag resolution and the in-memory evaluation. Still a metastore walk, so a
/// caller asks once per open, never per window.
pub async fn column_mask_answers(
    conn: &mut sqlx::PgConnection,
    user: &str,
    catalog_id: Uuid,
    schema: &str,
    table: &str,
    columns: &[String],
) -> Result<Vec<ColumnMask>, PermHttpError> {
    let users = [user.to_string()];
    let mut memo = ExplainMemo::default();
    let mut out = Vec::with_capacity(columns.len());
    for column in columns {
        let target = Scope {
            catalog_id,
            schema: Some(schema.to_string()),
            table: Some(table.to_string()),
            column: Some(column.clone()),
        };
        let answer =
            explain_users_memo(&mut *conn, &users, Action::Read, &target, None, &mut memo).await?;
        out.push(
            answer
                .first()
                .map_or(ColumnMask::Undecided, |r| ColumnMask::of(&r.profiles)),
        );
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::{agreed, profile_masks, ColumnMask};
    use crate::explain_wire::{
        ExplainOpa, WireEngineType, WireMaskDecision, WireMaskResult, WireMechanism,
    };
    use crate::routes::{ExplainMask, ExplainProfile};

    fn profile(mechanism: WireMechanism) -> ExplainProfile {
        ExplainProfile {
            service_id: 1,
            service_name: "p".into(),
            engine: WireEngineType::Trino,
            mechanism,
            opa: None,
            engines_not_reapplied: Vec::new(),
            no_tag_service_warning: None,
            accesses: Vec::new(),
            tags: Vec::new(),
            tag_policies_in_download: 0,
            mask: None,
            row_filter: None,
            clearance_masks_missing: Vec::new(),
            effect_lines: Vec::new(),
            masked_read_skips_access: false,
            other_columns_access: None,
        }
    }

    fn ranger(decision: WireMaskDecision) -> ExplainProfile {
        ExplainProfile {
            mask: Some(ExplainMask {
                access_type: "select".into(),
                decision,
                attribution: None,
                exemption: None,
                replayed: None,
            }),
            ..profile(WireMechanism::Ranger)
        }
    }

    fn masked(mask_type: Option<&str>) -> ExplainProfile {
        ranger(WireMaskDecision::Masked {
            result: WireMaskResult {
                policy_id: Some(1),
                policy_name: "m".into(),
                mask_type: mask_type.map(str::to_string),
                masked_value: None,
                mask_condition: None,
            },
        })
    }

    fn opa(mask: Option<&str>) -> ExplainProfile {
        ExplainProfile {
            opa: Some(ExplainOpa {
                column_mask: mask.map(str::to_string),
                column_mask_type: None,
                row_filter: None,
            }),
            ..profile(WireMechanism::Opa)
        }
    }

    /// A mask decision that names no transform says nothing about what the
    /// engine does: unknown, never "clear".
    #[test]
    fn a_masked_decision_without_a_mask_type_is_unknown() {
        assert_eq!(profile_masks(&masked(None)), None);
        assert_eq!(profile_masks(&masked(Some("MASK_NONE"))), Some(false));
        assert_eq!(profile_masks(&masked(Some("MASK_HASH"))), Some(true));
        assert_eq!(
            profile_masks(&ranger(WireMaskDecision::NoMask)),
            Some(false)
        );
    }

    /// Two profiles that disagree cannot be one flag.
    #[test]
    fn two_profiles_that_disagree_are_unknown() {
        let on = masked(Some("MASK_HASH"));
        let off = ranger(WireMaskDecision::NoMask);
        assert_eq!(agreed(&[on.clone(), off.clone()]), None);
        assert_eq!(
            ColumnMask::of(&[on.clone(), off.clone()]),
            ColumnMask::Undecided
        );
        assert_eq!(ColumnMask::of(&[]), ColumnMask::NoProfile);
        assert_eq!(agreed(&[off.clone(), on.clone()]), None);
        assert_eq!(agreed(&[on.clone(), on.clone()]), Some(true));
        assert_eq!(agreed(&[off.clone(), off.clone()]), Some(false));
        assert_eq!(agreed(&[]), None);
    }

    /// OPA: a rendered column mask is masked, none is clear, no answer is unknown.
    #[test]
    fn an_opa_profile_answers_from_its_rendered_mask() {
        assert_eq!(profile_masks(&opa(Some("'***'"))), Some(true));
        assert_eq!(profile_masks(&opa(None)), Some(false));
        assert_eq!(profile_masks(&profile(WireMechanism::Opa)), None);
        assert_eq!(
            agreed(&[opa(Some("x")), masked(Some("MASK_HASH"))]),
            Some(true)
        );
        assert_eq!(agreed(&[opa(None), masked(Some("MASK_HASH"))]), None);
    }
}
