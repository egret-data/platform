//! S4 refresh: modes, the shared refresh point and the schedule (spec 2026-12-23-r5-sheets-s4-design.md §4).
//!
//! [`policy`] is a workbook's mode and schedule and who may change them; [`point`] is the point
//! itself, the run that moves it and the read at it.

pub mod point;
pub mod policy;
pub mod reconcile;
pub mod schedule;
