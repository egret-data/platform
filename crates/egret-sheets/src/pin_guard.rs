//! Whether a person may read a table at an older snapshot.
//!
//! Policies name columns, so a table is read at an older snapshot only while its columns still
//! have the names they had then. Every pinned read is checked here first:
//!
//! 1. The columns of the snapshot and those of the table now, matched by Iceberg field id: from
//!    the embedded catalog's own tables when it holds the table (one metastore read, no engine),
//!    else from the engine's metadata log ([`log_agrees`]). The same names: everybody may.
//! 2. Otherwise only a person the policies surely show the whole table to
//!    ([`egret_perm_compile::reads_everything`]), and only when no column was dropped since.
//!
//! What is not certain is a "no", and the table is then read as it is now, under the names the
//! policies know. A "no" is never an error, and never says why to the person.
//!
//! Adding, reordering or retyping columns changes no name, so it changes nothing here.

use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use egret_core::WorkspaceContext;
use egret_perm_compile::table_columns::{snapshot_fields_via, SnapshotFields};
use egret_query_api::SchemaLogLine;
use uuid::Uuid;

use crate::routes_workbook::SheetsApiState;
use crate::source::ResolvedSource;

/// How long an answer that is dear to get is kept: no longer than an engine takes to ask for new
/// policies. The metastore's own answer about names is never kept.
const KEPT_FOR: Duration = Duration::from_secs(30);

/// Bound of the engine's metadata log read, as the snapshot read's.
const LOG_TIMEOUT: Duration = Duration::from_secs(10);

/// What is known of a snapshot's column names against the table's own.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Names {
    /// Each column of the snapshot has the same name now.
    Same,
    /// At least one was renamed, and none dropped. The names now.
    Renamed(Vec<String>),
    /// At least one is gone.
    Dropped,
    /// Nobody could say.
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Asked {
    /// A table's metadata log, by connection and table.
    Log(Uuid, String),
    /// Whether a person reads everything of a table, by its columns; none when only the engine
    /// knows them.
    Person(Uuid, Uuid, String, Vec<String>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Answer {
    /// `None`: Egret may not read it.
    Log(Option<Vec<SchemaLogLine>>),
    Person(bool),
}

/// The answers of the last [`KEPT_FOR`].
#[derive(Default)]
pub struct PinGuard(Mutex<HashMap<Asked, (Answer, Instant)>>);

impl PinGuard {
    const CAP: usize = 5_000;

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<Asked, (Answer, Instant)>> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn get(&self, asked: &Asked) -> Option<Answer> {
        let kept = self.lock();
        let (answer, at) = kept.get(asked)?;
        (at.elapsed() < KEPT_FOR).then(|| answer.clone())
    }

    /// `since`: when the question was put, so that an answer slow to come is not kept longer.
    fn put(&self, asked: Asked, answer: Answer, since: Instant) {
        let mut kept = self.lock();
        if kept.len() >= Self::CAP {
            kept.retain(|_, (_, at)| at.elapsed() < KEPT_FOR);
            if kept.len() >= Self::CAP {
                kept.clear();
            }
        }
        kept.insert(asked, (answer, since));
    }
}

/// Names as the policies compare them.
fn fold(name: &str) -> String {
    name.to_lowercase()
}

fn compare(f: &SnapshotFields) -> Names {
    let now: HashMap<i64, &String> = f.now.iter().map(|(id, name)| (*id, name)).collect();
    let mut renamed = false;
    for (id, was) in &f.at_snapshot {
        match now.get(id) {
            None => return Names::Dropped,
            Some(is) => renamed |= fold(is) != fold(was),
        }
    }
    if renamed {
        Names::Renamed(f.columns_now.clone())
    } else {
        Names::Same
    }
}

/// Whether the metadata log proves that the columns at `snap` are the table's own.
///
/// A line names the schema of the snapshot that was current, not the table's: columns that were
/// changed without writing a row show only as a second entry with the same snapshot. So the
/// newest snapshot must stand there exactly once, and `snap` have its schema. Other changes that
/// write no row (a property, statistics) look the same and count as a change too.
fn log_agrees(log: &[SchemaLogLine], snap: i64) -> bool {
    let Some(newest) = log.first() else {
        return false;
    };
    let (Some(current), Some(schema)) = (newest.snapshot, newest.schema) else {
        return false;
    };
    let of = |id: i64| log.iter().filter(move |l| l.snapshot == Some(id));
    of(current).map(|l| l.entries).sum::<i64>() == 1
        && of(snap).count() > 0
        && of(snap).all(|l| l.schema == Some(schema))
}

/// Whether `ctx` may read `src` at `snap`. `true` for a source that is never pinned.
pub(crate) async fn holds(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    src: &ResolvedSource,
    snap: i64,
) -> bool {
    let Some(table) = src.pin_key() else {
        return true;
    };
    let ok = match names(st, ctx, src, &table, snap).await {
        Names::Same => true,
        Names::Dropped => false,
        Names::Renamed(now) => reads_everything(st, ctx, src, &table, now).await,
        Names::Unknown => reads_everything(st, ctx, src, &table, Vec::new()).await,
    };
    if !ok {
        tracing::debug!(%table, snap, "sheets: read at the latest data instead of a snapshot");
    }
    ok
}

/// Leaves in `pins` the snapshot of `src` only when `ctx` may read it there.
pub(crate) async fn keep(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    src: &ResolvedSource,
    pins: &mut BTreeMap<String, i64>,
) {
    if let Some((key, snap)) = pinned(src, pins) {
        if !holds(st, ctx, src, snap).await {
            pins.remove(&key);
        }
    }
}

/// The snapshot `pins` read `src` at.
pub(crate) fn pinned(src: &ResolvedSource, pins: &BTreeMap<String, i64>) -> Option<(String, i64)> {
    let key = src.pin_key()?;
    let snap = *pins.get(&key)?;
    Some((key, snap))
}

async fn names(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    src: &ResolvedSource,
    table: &str,
    snap: i64,
) -> Names {
    match from_catalog(st, src, snap).await {
        Ok(Some(fields)) => return compare(&fields),
        Ok(None) => {}
        Err(e) => tracing::warn!(error = %e, %table, "sheets: a snapshot's columns are unknown"),
    }
    let asked = Asked::Log(src.database_id, table.to_string());
    let agrees = match st.sheets.pin_guard.get(&asked) {
        Some(Answer::Log(None)) => false,
        Some(Answer::Log(Some(log))) if log_agrees(&log, snap) => true,
        // A log that proves nothing may only be older than the snapshot.
        _ => read_log(st, ctx, src, asked)
            .await
            .is_some_and(|log| log_agrees(&log, snap)),
    };
    if agrees {
        Names::Same
    } else {
        Names::Unknown
    }
}

async fn read_log(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    src: &ResolvedSource,
    asked: Asked,
) -> Option<Vec<SchemaLogLine>> {
    let since = Instant::now();
    let t = src.pin_target()?;
    let log = st
        .exec
        .schema_log_as_service(
            ctx.workspace_id.0,
            src.database_id,
            t.catalog.as_deref()?,
            &t.schema,
            &t.table,
            LOG_TIMEOUT,
        )
        .await
        .ok();
    st.sheets
        .pin_guard
        .put(asked, Answer::Log(log.clone()), since);
    log
}

/// Reads what [`holds`] will need of the engine about `src`, while its snapshot id is being
/// read: an open then waits for the slower of the two, not for one after the other.
pub(crate) async fn prefetch(st: &SheetsApiState, ctx: &WorkspaceContext, src: &ResolvedSource) {
    let Some(table) = src.pin_key() else { return };
    // The embedded catalog answers by itself.
    if !matches!(warehouse(st, src).await, Ok(None)) {
        return;
    }
    let asked = Asked::Log(src.database_id, table);
    if !matches!(st.sheets.pin_guard.get(&asked), Some(Answer::Log(None))) {
        read_log(st, ctx, src, asked).await;
    }
}

/// The embedded warehouse behind the catalog `src` names.
async fn warehouse(st: &SheetsApiState, src: &ResolvedSource) -> anyhow::Result<Option<Uuid>> {
    let catalog = src.pin_target().and_then(|t| t.catalog.as_deref());
    Ok(
        sqlx::query_scalar("SELECT warehouse_id FROM registry.catalogs WHERE name = $1")
            .bind(catalog)
            .fetch_optional(&st.db.pool)
            .await?
            .flatten(),
    )
}

/// The columns as the embedded catalog keeps them; `None` when it does not hold this table at
/// this snapshot. A snapshot id is random, so the one it knows is this table's and not that of a
/// table with the same name in another catalog.
async fn from_catalog(
    st: &SheetsApiState,
    src: &ResolvedSource,
    snap: i64,
) -> anyhow::Result<Option<SnapshotFields>> {
    let Some(t) = src.pin_target() else {
        return Ok(None);
    };
    let Some(warehouse) = warehouse(st, src).await? else {
        return Ok(None);
    };
    let mut conn = st.db.pool.acquire().await?;
    snapshot_fields_via(&mut conn, warehouse, &t.schema, &t.table, snap)
        .await
        .map_err(|e| anyhow::anyhow!("{e}"))
}

/// Whether the policies surely show `ctx` all of `src`. `columns` are its columns now, or none
/// when only the engine can name them.
async fn reads_everything(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    src: &ResolvedSource,
    table: &str,
    columns: Vec<String>,
) -> bool {
    let viewer = ctx.principal.user_id;
    let asked = Asked::Person(viewer.0, src.database_id, table.into(), columns.clone());
    if let Some(Answer::Person(answer)) = st.sheets.pin_guard.get(&asked) {
        return answer;
    }
    let since = Instant::now();
    let ask = async {
        let mut columns = columns;
        if columns.is_empty() {
            if !crate::mask::can_tell(&st.db.pool, ctx, src).await? {
                return Ok(false);
            }
            let sql = src.describe_sql(&BTreeMap::new());
            let (ws, db) = (ctx.workspace_id.0, src.database_id);
            let now = st.exec.describe_as(ws, db, viewer, &sql).await?;
            columns = now.into_iter().map(|c| c.name).collect();
        }
        crate::mask::reads_everything(&st.db.pool, ctx, src, &columns).await
    };
    let answer = ask.await.unwrap_or_else(|e: anyhow::Error| {
        tracing::warn!(error = %e, %table, "sheets: a person's rules are unknown");
        false
    });
    st.sheets
        .pin_guard
        .put(asked, Answer::Person(answer), since);
    answer
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fields(at_snapshot: &[(i64, &str)], now: &[(i64, &str)]) -> SnapshotFields {
        let own = |l: &[(i64, &str)]| l.iter().map(|(i, n)| (*i, n.to_string())).collect();
        SnapshotFields {
            at_snapshot: own(at_snapshot),
            now: own(now),
            columns_now: now.iter().map(|(_, n)| n.to_string()).collect(),
        }
    }

    #[test]
    fn columns_are_compared_by_id_not_by_name() {
        let was = [(1, "id"), (2, "pay"), (3, "hours")];
        let same = |now: &[(i64, &str)]| compare(&fields(&was, now));
        assert_eq!(same(&was), Names::Same);
        // Added, reordered, or written in another case.
        assert_eq!(
            same(&[(3, "hours"), (1, "ID"), (2, "pay"), (4, "new")]),
            Names::Same
        );
        assert_eq!(
            same(&[(1, "id"), (2, "wage"), (3, "hours")]),
            Names::Renamed(vec!["id".into(), "wage".into(), "hours".into()])
        );
        // Swapped: the set of names is the same.
        assert!(matches!(
            same(&[(1, "id"), (2, "hours"), (3, "pay")]),
            Names::Renamed(_)
        ));
        assert_eq!(same(&[(1, "id"), (3, "hours")]), Names::Dropped);
        // Dropped and made again under its old name: another column.
        assert_eq!(same(&[(1, "id"), (3, "hours"), (4, "pay")]), Names::Dropped);
    }

    #[test]
    fn the_log_must_prove_that_nothing_changed() {
        let line = |snapshot: i64, schema: i64, entries: i64| SchemaLogLine {
            snapshot: Some(snapshot),
            schema: Some(schema),
            entries,
        };
        assert!(log_agrees(&[line(2, 0, 1), line(1, 0, 3)], 1));
        assert!(log_agrees(&[line(2, 0, 1), line(1, 0, 3)], 2));
        // The columns changed after the newest write.
        assert!(!log_agrees(&[line(2, 0, 2), line(1, 0, 1)], 2));
        assert!(!log_agrees(&[line(2, 0, 2), line(1, 0, 1)], 1));
        // They changed between the two writes.
        assert!(!log_agrees(&[line(2, 1, 1), line(1, 0, 1)], 1));
        assert!(log_agrees(&[line(2, 1, 1), line(1, 0, 1)], 2));
        // Not there, or not readable.
        assert!(!log_agrees(&[line(2, 0, 1)], 1));
        assert!(!log_agrees(&[line(2, 0, 0)], 2));
        assert!(!log_agrees(&[], 1));
        let empty = SchemaLogLine {
            snapshot: None,
            schema: None,
            entries: 1,
        };
        assert!(!log_agrees(&[empty, line(1, 0, 1)], 1));
    }

    #[test]
    fn answers_are_kept_for_a_short_time_only() {
        let g = PinGuard::default();
        let asked = || Asked::Person(Uuid::nil(), Uuid::nil(), "c.s.t".into(), vec![]);
        g.put(asked(), Answer::Person(true), Instant::now());
        assert_eq!(g.get(&asked()), Some(Answer::Person(true)));
        if let Some(old) = Instant::now().checked_sub(KEPT_FOR) {
            g.put(asked(), Answer::Person(true), old);
            assert_eq!(g.get(&asked()), None);
        }
    }
}
