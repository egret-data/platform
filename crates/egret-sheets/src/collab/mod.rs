//! S5 collaboration: one editor at a time (the edit lease), a live stream for readers, and
//! comments with @mentions (spec 2026-12-25-r5-sheets-s5-collaboration-design.md).
//!
//! B1 froze the contract: [`dto`] holds the wire types of §9.2 and every route of §9.1
//! answers `501 not_implemented`. Lease logic stays in `lease.rs` and `routes_edit.rs` (§12).

pub mod comments;
pub mod dto;
pub mod hub;
pub mod lease;
pub mod mentions;
pub mod places;
pub mod routes_comments;
pub mod routes_edit;
pub mod routes_stream;
pub mod row_threads;
