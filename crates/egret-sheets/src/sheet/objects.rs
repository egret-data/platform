//! Connected objects placed on a sheet tab (tables, pivots). G7a needs only their footprints, so
//! a merge cannot cut across one; until G2 places objects on tabs this is a stub (G2 T7 replaces
//! it with the real footprints).

use crate::dto::CellRange;

/// The cells each connected object on tab `tab` covers, as (object name, range).
pub fn footprints(_tab: &str) -> Vec<(String, CellRange)> {
    Vec::new()
}
