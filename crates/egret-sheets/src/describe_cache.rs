//! A table's columns as the engine described them to one viewer, kept for the replies to their
//! edits (G4 T6): every edit of a sheet with a table and a pivot answers the headers of both, and
//! without this it would describe the table each time.
//!
//! * Per viewer, and per snapshot read: a description without a pin is never kept.
//! * For 60 s from the engine's answer, as lifted values and pivot results are
//!   ([`crate::sheet::cache::DEFAULT_LIFT_TTL`]), so a lost permission shows as soon as there.
//! * Opening a sheet always asks, and an answer or a refusal then replaces what is kept.
//! * The right to the source and the mask flags are checked on every request; they are not here.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use egret_core::ColumnMeta;
use uuid::Uuid;

use crate::sheet::cache::DEFAULT_LIFT_TTL;
use crate::viz::cache::Clock;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DescribeKey {
    pub viewer: Uuid,
    pub database: Uuid,
    /// The table, as a statement names it without a snapshot.
    pub table: String,
    /// The table at its snapshot.
    pub from: String,
}

impl DescribeKey {
    /// `None`: read at no snapshot, so nothing says when it changes.
    pub fn new(
        viewer: Uuid,
        src: &crate::source::ResolvedSource,
        pins: &BTreeMap<String, i64>,
    ) -> Option<Self> {
        (!pins.is_empty()).then(|| Self {
            viewer,
            database: src.database_id,
            table: src.from_clause(&BTreeMap::new()),
            from: src.from_clause(pins),
        })
    }
}

type Kept = HashMap<DescribeKey, (Vec<ColumnMeta>, Instant)>;

pub struct DescribeCache {
    now: Clock,
    kept: Mutex<Kept>,
}

impl Default for DescribeCache {
    fn default() -> Self {
        Self::with_clock(Arc::new(Instant::now))
    }
}

impl DescribeCache {
    const CAP: usize = 2_000;

    pub fn with_clock(now: Clock) -> Self {
        Self {
            now,
            kept: Mutex::default(),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Kept> {
        self.kept.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn get(&self, key: &DescribeKey) -> Option<Vec<ColumnMeta>> {
        let now = (self.now)();
        let g = self.lock();
        let (columns, at) = g.get(key)?;
        (now.saturating_duration_since(*at) < DEFAULT_LIFT_TTL).then(|| columns.clone())
    }

    /// What the engine just said.
    pub fn put(&self, key: DescribeKey, columns: Vec<ColumnMeta>) {
        let now = (self.now)();
        let mut g = self.lock();
        if g.len() >= Self::CAP && !g.contains_key(&key) {
            g.retain(|_, (_, at)| now.saturating_duration_since(*at) < DEFAULT_LIFT_TTL);
            if g.len() >= Self::CAP {
                g.clear();
            }
        }
        g.insert(key, (columns, now));
    }

    /// The viewer was refused the table, or it could not be read: nothing older is told of it, at
    /// any snapshot.
    pub fn forget(&self, viewer: Uuid, src: &crate::source::ResolvedSource) {
        let table = src.from_clause(&BTreeMap::new());
        self.lock()
            .retain(|k, _| k.viewer != viewer || k.database != src.database_id || k.table != table);
    }
}
