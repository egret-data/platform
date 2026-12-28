//! Comment threads on rows of a connected table (S5 spec
//! 2026-12-25-r5-sheets-s5-collaboration-design.md §7.2).
//!
//! A row has no number to hold on to, so a thread keeps the row's **key**: 1 to 4 columns an
//! editor chose ([`put_key`]) and their values. Whether a person may know of the thread is asked
//! every time, as that person: [`Table::visible`] looks the keys up through their own row filters
//! and masks, at the workbook's refresh point. Exactly one row must match. No row, several rows,
//! a masked, dropped or retyped key column, another source under the same table id, a refused
//! table and every engine error all mean "not visible" (**fail closed**).
//!
//! By id, a thread that is not visible answers `comment_gone` like an id nobody has, and an
//! unknown id asks the engine the same kind of question ([`require_visible`]), so the time taken
//! does not tell them apart either.
//!
//! What stays visible: the key is unique **as its author sees the table**. Two rows with one key,
//! of which the author and a reader each see a different one, cannot be told apart here; the docs
//! ask for a key that is unique in the whole table.
//!
//! Key values are bound parameters. They are never logged, audited or put into an error.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::time::Duration;

use egret_core::authz::AuthTarget as _;
use egret_core::http::ApiError;
use egret_core::{ColumnMeta, Error, WorkspaceContext};
use egret_perm_compile::ColumnMask;
use egret_query_api::{Engine, Limits, Param};
use egret_workspace::context::{for_user, ContextError};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::collab::comments::{cursor_of, db, invalid, load_threads, parse_cursor, target, viewer};
use crate::collab::comments::{MAX_THREADS, PAGE};
use crate::collab::dto::{CommentPage, RowCommentsQuery, RowKey};
use crate::collab::mentions::ReadAccess;
use crate::collab::places::source_ref;
use crate::dto::{TabSource, Workbook};
use crate::index::CacheStatus;
use crate::refresh::point::{open_at, resolve_primary};
use crate::routes_workbook::{
    describe, domain, object_allowed, object_ref_for, resolve, session_error, source_error,
    tab_context, SheetsApiState, SheetsHttpError, SheetsResult, PERM_WRITE,
};
use crate::seek::{order_by_clause, quote_ident};
use crate::source::{self, ResolvedSource};
use crate::window::base_type;
use crate::{audit, doc, mask};

const MAX_KEY_COLUMNS: usize = 4;
const MAX_KEY_CHARS: usize = 256;
/// Keys one lookup statement asks about.
const LOOKUP_ROWS: usize = 200;
pub const LOOKUP_TIMEOUT: Duration = Duration::from_secs(15);
/// The uniqueness check when a row key is chosen groups the whole table.
const UNIQUE_TIMEOUT: Duration = Duration::from_secs(30);
/// A row's place needs the whole table sorted, so a table known to be larger gives none.
const PLACE_MAX_ROWS: u64 = 1_000_000;
/// Tables one mentions list looks into, newest mention first; a mention beyond them is left out.
const MENTION_TABLES: usize = 20;
/// All lookups of one mentions list together; a table that has not answered by then is left out.
const MENTIONS_TIMEOUT: Duration = Duration::from_secs(3);

// ── The key ─────────────────────────────────────────────────────────────────────────────────

/// The column types a row key may have.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum KeyType {
    Int,
    Text,
    Date,
    Uuid,
}

fn key_type(engine_type: &str) -> Option<KeyType> {
    match base_type(engine_type).as_str() {
        "tinyint" | "smallint" | "integer" | "int" | "bigint" => Some(KeyType::Int),
        "varchar" => Some(KeyType::Text),
        "date" => Some(KeyType::Date),
        "uuid" => Some(KeyType::Uuid),
        _ => None,
    }
}

impl KeyType {
    /// `raw` in the one form it is stored and compared in; `None` when it is no value of this type.
    fn canonical(self, raw: &str) -> Option<String> {
        match self {
            Self::Int => raw.parse::<i64>().ok().map(|n| n.to_string()),
            // Postgres cannot store a NUL.
            Self::Text => (!raw.contains('\0')).then(|| raw.to_string()),
            Self::Date => chrono::NaiveDate::parse_from_str(raw, "%Y-%m-%d")
                .ok()
                .map(|d| d.format("%Y-%m-%d").to_string()),
            Self::Uuid => Uuid::parse_str(raw).ok().map(|u| u.to_string()),
        }
    }

    fn placeholder(self) -> &'static str {
        match self {
            Self::Uuid => "CAST(? AS uuid)",
            _ => "?",
        }
    }

    fn param(self, value: &str) -> Param {
        match self {
            // A stored value went through `canonical`, so it parses.
            Self::Int => value.parse().map_or(Param::Null, Param::I64),
            Self::Date => Param::Date(value.to_string()),
            Self::Text | Self::Uuid => Param::Str(value.to_string()),
        }
    }

    /// A value of this type that no row is expected to have.
    fn made_up(self) -> String {
        let id = Uuid::new_v4();
        match self {
            Self::Int => (-((id.as_u128() >> 66) as i64)).to_string(),
            Self::Text | Self::Uuid => id.to_string(),
            Self::Date => "0001-01-01".into(),
        }
    }
}

/// `sheets.comment_threads.row_key`: the key as it was when the thread was made.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct RowAnchor {
    pub columns: Vec<String>,
    pub values: Vec<String>,
    types: Vec<KeyType>,
    pub column: Option<String>,
    /// [`source_ref`] of the table: the same id over another source is another table.
    pub source: String,
}

/// The lookup of `n` keys over `columns` of `relation`: how many rows each has, by its position.
/// A key without a row has no line in the answer. Values are placeholders.
fn lookup_sql(relation: &str, columns: &[String], types: &[KeyType], n: usize) -> String {
    joined_sql(
        "count(*)",
        &format!("SELECT {} FROM {relation}", key_list(columns)),
        types,
        n,
    )
}

/// `"a" AS k0, "b" AS k1`
fn key_list(columns: &[String]) -> String {
    let named = columns
        .iter()
        .enumerate()
        .map(|(i, c)| format!("{} AS k{i}", quote_ident(c)));
    named.collect::<Vec<_>>().join(", ")
}

fn joined_sql(answer: &str, rows: &str, types: &[KeyType], n: usize) -> String {
    let holes: Vec<&str> = types.iter().map(|t| t.placeholder()).collect();
    let holes = holes.join(", ");
    let tuples: Vec<String> = (0..n).map(|i| format!("({i}, {holes})")).collect();
    let names: Vec<String> = (0..types.len()).map(|i| format!("k{i}")).collect();
    let on: Vec<String> = names.iter().map(|k| format!("s.{k} = t.{k}")).collect();
    format!(
        "SELECT t.i, {answer} FROM (VALUES {}) AS t(i, {}) JOIN ({rows}) AS s ON {} GROUP BY t.i",
        tuples.join(", "),
        names.join(", "),
        on.join(" AND "),
    )
}

fn cell_u64(v: Option<&Value>) -> Option<u64> {
    match v? {
        Value::Number(n) => n.as_u64(),
        Value::String(s) => s.parse().ok(),
        _ => None,
    }
}

/// An engine failure without the engine's words, which may quote a key value.
fn plain(e: Error) -> Error {
    match e {
        Error::Forbidden => Error::Forbidden,
        Error::TooManyRequests => Error::TooManyRequests,
        _ => {
            tracing::warn!(kind = "row_lookup_failed", "sheets row comments");
            Error::DependencyUnavailable("The table could not be read. Try again.".into())
        }
    }
}

// ── A connected table as one person reads it ────────────────────────────────────────────────

pub(crate) struct Table {
    spec: TabSource,
    src: ResolvedSource,
    pins: BTreeMap<String, i64>,
    columns: Vec<ColumnMeta>,
    calculated: Vec<String>,
    source: String,
}

impl Table {
    /// The table `object` of `wb` as `ctx` reads it, at the workbook's refresh point.
    pub async fn open(
        st: &SheetsApiState,
        ctx: &WorkspaceContext,
        wb: &Workbook,
        object: &str,
    ) -> SheetsResult<Self> {
        let tab = doc::resolve_source(&wb.doc, object)
            .ok_or_else(|| Error::NotFound("table".into()))?
            .to_data_tab();
        let spec = tab
            .source
            .clone()
            .ok_or_else(|| Error::NotFound("table".into()))?;
        let src = source::resolve(&st.db, &*st.pdp, ctx, &spec)
            .await
            .map_err(source_error)?;
        if src.engine != Engine::Trino {
            return Err(domain(SheetsHttpError::UnsupportedEngine));
        }
        let at = open_at(st, wb.id, false).await?;
        let primary = resolve_primary(st, ctx, &src, &at).await?;
        let columns = match primary.columns {
            Some(c) => c,
            None => describe(st, ctx, &src, &primary.pins).await?,
        };
        Ok(Self {
            source: source_ref(&spec),
            spec,
            src,
            pins: primary.pins,
            columns,
            calculated: tab.calculated.iter().map(|c| c.id.clone()).collect(),
        })
    }

    /// The same table and snapshot for somebody else: their own right to the source is checked
    /// here, their right to the table when the lookup runs as them.
    async fn as_person(&self, st: &SheetsApiState, ctx: &WorkspaceContext) -> SheetsResult<Self> {
        let src = source::resolve(&st.db, &*st.pdp, ctx, &self.spec)
            .await
            .map_err(source_error)?;
        let mut pins = self.pins.clone();
        crate::pin_guard::keep(st, ctx, &src, &mut pins).await;
        Ok(Self {
            spec: self.spec.clone(),
            src,
            pins,
            columns: self.columns.clone(),
            calculated: self.calculated.clone(),
            source: self.source.clone(),
        })
    }

    fn key_type(&self, column: &str) -> Option<KeyType> {
        let c = self.columns.iter().find(|c| c.name == column)?;
        key_type(&c.ty)
    }

    /// The key is of this table: the same source, and every column still there with its type.
    fn holds(&self, a: &RowAnchor) -> bool {
        a.source == self.source
            && !a.columns.is_empty()
            && a.columns.len() == a.values.len()
            && a.columns.len() == a.types.len()
            && a.columns
                .iter()
                .zip(&a.types)
                .all(|(c, t)| self.key_type(c) == Some(*t))
    }

    async fn ask(
        &self,
        st: &SheetsApiState,
        ctx: &WorkspaceContext,
        sql: &str,
        params: &[Param],
        max_rows: usize,
        timeout: Duration,
    ) -> Result<Vec<Vec<Value>>, Error> {
        st.exec
            .execute_as_with_params(
                ctx.workspace_id.0,
                self.src.database_id,
                ctx.principal.user_id,
                sql,
                params,
                Limits { max_rows, timeout },
            )
            .await
            .map(|r| r.rows)
            .map_err(plain)
    }

    /// Those of `columns` that `ctx` reads masked, or may: profiles that serve the catalog and give
    /// no single answer count as a mask. A catalog no profile serves has no masks Egret knows of.
    /// A lookup that fails is an error, not "none".
    async fn masked(
        &self,
        st: &SheetsApiState,
        ctx: &WorkspaceContext,
        columns: &[String],
    ) -> Result<HashSet<String>, Error> {
        let flags = mask::lookup(&st.db.pool, ctx, &self.src, columns)
            .await
            .map_err(|_| plain(Error::DependencyUnavailable("masks".into())))?;
        Ok(columns
            .iter()
            .zip(flags.unwrap_or_default())
            .filter(|(_, m)| matches!(m, ColumnMask::Masked | ColumnMask::Undecided))
            .map(|(c, _)| c.clone())
            .collect())
    }

    /// How many rows `ctx` sees for each of `keys`, which share columns and types.
    async fn counts(
        &self,
        st: &SheetsApiState,
        ctx: &WorkspaceContext,
        keys: &[&RowAnchor],
    ) -> Result<Vec<u64>, Error> {
        let mut out = vec![0; keys.len()];
        let Some(first) = keys.first() else {
            return Ok(out);
        };
        let sql = lookup_sql(
            &self.src.from_clause(&self.pins),
            &first.columns,
            &first.types,
            keys.len(),
        );
        let rows = self
            .ask(st, ctx, &sql, &params_of(keys), keys.len(), LOOKUP_TIMEOUT)
            .await?;
        for row in rows {
            let (Some(i), Some(n)) = (cell_u64(row.first()), cell_u64(row.get(1))) else {
                return Err(plain(Error::DependencyUnavailable("shape".into())));
            };
            if let Some(slot) = out.get_mut(i as usize) {
                *slot = n;
            }
        }
        Ok(out)
    }

    /// The threads of `threads` whose row `ctx` sees, asked as `ctx`: one statement per set of
    /// key columns and [`LOOKUP_ROWS`] keys. A masked key is still asked about, so it takes as
    /// long as one that is not, and never counts.
    pub async fn visible(
        &self,
        st: &SheetsApiState,
        ctx: &WorkspaceContext,
        threads: &[(Uuid, RowAnchor)],
    ) -> Result<HashSet<Uuid>, Error> {
        let mut sets: BTreeMap<&[String], Vec<(Uuid, &RowAnchor)>> = BTreeMap::new();
        for (id, a) in threads.iter().filter(|(_, a)| self.holds(a)) {
            sets.entry(&a.columns).or_default().push((*id, a));
        }
        let mut out = HashSet::new();
        if sets.is_empty() {
            return Ok(out);
        }
        let columns: BTreeSet<&String> = sets.keys().flat_map(|c| c.iter()).collect();
        let columns: Vec<String> = columns.into_iter().cloned().collect();
        let masked = self.masked(st, ctx, &columns).await?;
        for (columns, list) in sets {
            let clear = !columns.iter().any(|c| masked.contains(c));
            for part in list.chunks(LOOKUP_ROWS) {
                let keys: Vec<&RowAnchor> = part.iter().map(|(_, a)| *a).collect();
                let counts = self.counts(st, ctx, &keys).await?;
                for ((id, _), n) in part.iter().zip(counts) {
                    if clear && n == 1 {
                        out.insert(*id);
                    }
                }
            }
        }
        Ok(out)
    }

    /// Asks about a key nobody has, over `columns` or, when the table lacks one of them, over its
    /// first possible key column. Only the time it takes and whether it failed mean anything.
    async fn decoy(
        &self,
        st: &SheetsApiState,
        ctx: &WorkspaceContext,
        columns: &[String],
    ) -> Result<(), Error> {
        let known = |c: &String| self.key_type(c).is_some();
        let columns = if !columns.is_empty() && columns.iter().all(known) {
            columns.to_vec()
        } else {
            let first = self.columns.iter().find(|c| key_type(&c.ty).is_some());
            first.map(|c| c.name.clone()).into_iter().collect()
        };
        let types: Vec<KeyType> = columns.iter().filter_map(|c| self.key_type(c)).collect();
        let made_up = RowAnchor {
            values: types.iter().map(|t| t.made_up()).collect(),
            columns,
            types,
            column: None,
            source: self.source.clone(),
        };
        let asked = self.visible(st, ctx, &[(Uuid::nil(), made_up)]).await;
        asked.map(|_| ())
    }
}

fn params_of(keys: &[&RowAnchor]) -> Vec<Param> {
    keys.iter()
        .flat_map(|a| a.types.iter().zip(&a.values).map(|(t, v)| t.param(v)))
        .collect()
}

// ── By thread id ────────────────────────────────────────────────────────────────────────────

type StoredThread = (String, String, Option<String>, Option<Value>);

async fn stored(
    st: &SheetsApiState,
    workbook: Uuid,
    thread: Uuid,
) -> SheetsResult<Option<StoredThread>> {
    sqlx::query_as(
        "SELECT kind, tab, detached, row_key FROM sheets.comment_threads \
          WHERE workbook_id = $1 AND id = $2",
    )
    .bind(workbook)
    .bind(thread)
    .fetch_optional(&st.db.pool)
    .await
    .map_err(db)
}

fn anchor_of(row_key: Option<Value>) -> Option<RowAnchor> {
    serde_json::from_value(row_key?).ok()
}

/// What [`require_visible`] found.
pub(crate) struct Seen {
    /// The thread is on a row of a connected table: that table and the row, as the caller sees it.
    pub row: Option<(Table, RowAnchor)>,
}

/// `Ok` when `ctx` may know of `thread`: it sits on a cell or row of a sheet tab, or on a row of
/// a connected table they see. Anything else is `404 comment_gone`, after the same work.
pub(crate) async fn require_visible(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    wb: &Workbook,
    thread: Uuid,
) -> SheetsResult<Seen> {
    let gone = || domain(SheetsHttpError::CommentGone);
    let row = match stored(st, wb.id, thread).await? {
        Some((kind, ..)) if kind != "table_row" => return Ok(Seen { row: None }),
        Some((_, object, None, key)) => anchor_of(key).map(|a| (object, a)),
        _ => None,
    };
    let Some((object, anchor)) = row else {
        some_decoy(st, ctx, wb).await;
        return Err(gone());
    };
    let Ok(table) = Table::open(st, ctx, wb, &object).await else {
        return Err(gone());
    };
    if !table.holds(&anchor) {
        let _ = table.decoy(st, ctx, &anchor.columns).await;
        return Err(gone());
    }
    let one = [(thread, anchor)];
    let seen = table.visible(st, ctx, &one).await.unwrap_or_default();
    let [(_, anchor)] = one;
    if !seen.contains(&thread) {
        return Err(gone());
    }
    Ok(Seen {
        row: Some((table, anchor)),
    })
}

/// The work of a lookup for an id that has none: on the first table with a row key. A workbook
/// without one has no row threads to hide.
async fn some_decoy(st: &SheetsApiState, ctx: &WorkspaceContext, wb: &Workbook) {
    let keys: Vec<(String, Vec<String>)> = sqlx::query_as(
        "SELECT object_id, columns FROM sheets.table_keys WHERE workbook_id = $1 \
          ORDER BY object_id",
    )
    .bind(wb.id)
    .fetch_all(&st.db.pool)
    .await
    .unwrap_or_default();
    let known = |object: &str| doc::resolve_source(&wb.doc, object).is_some();
    if let Some((object, columns)) = keys.iter().find(|(o, _)| known(o)) {
        if let Ok(table) = Table::open(st, ctx, wb, object).await {
            let _ = table.decoy(st, ctx, columns).await;
        }
    }
}

// ── The row key of a table ──────────────────────────────────────────────────────────────────

async fn stored_key(
    st: &SheetsApiState,
    workbook: Uuid,
    object: &str,
) -> SheetsResult<Option<Vec<String>>> {
    sqlx::query_scalar(
        "SELECT columns FROM sheets.table_keys WHERE workbook_id = $1 AND object_id = $2",
    )
    .bind(workbook)
    .bind(object)
    .fetch_optional(&st.db.pool)
    .await
    .map_err(db)
}

fn require_table(wb: &Workbook, object: &str) -> SheetsResult<()> {
    match doc::resolve_source(&wb.doc, object) {
        Some(_) => Ok(()),
        None => Err(Error::NotFound("table".into()).into()),
    }
}

pub(crate) async fn get_key(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    id: Uuid,
    object: &str,
) -> SheetsResult<RowKey> {
    let wb = target(st, ctx, id).await?;
    require_table(&wb, object)?;
    let columns = stored_key(st, wb.id, object).await?.unwrap_or_default();
    Ok(RowKey { columns })
}

pub(crate) async fn put_key(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    id: Uuid,
    object: &str,
    req: RowKey,
) -> SheetsResult<RowKey> {
    let wb = target(st, ctx, id).await?;
    if !object_allowed(st, ctx, PERM_WRITE, object_ref_for(ctx, &wb)).await? {
        return Err(Error::Forbidden.into());
    }
    require_table(&wb, object)?;
    let columns = req.columns;
    if columns.is_empty() || columns.len() > MAX_KEY_COLUMNS {
        return Err(invalid("columns", "a row key has 1 to 4 columns"));
    }
    if columns.iter().collect::<HashSet<_>>().len() != columns.len() {
        return Err(invalid("columns", "a row key names each column once"));
    }
    let table = Table::open(st, ctx, &wb, object).await?;
    for c in &columns {
        if !table.columns.iter().any(|t| t.name == *c) {
            return Err(invalid("columns", "this table has no such column"));
        }
        if table.key_type(c).is_none() {
            return Err(invalid(
                "columns",
                "a row key takes integer, text, date and uuid columns",
            ));
        }
    }
    if !table.masked(st, ctx, &columns).await?.is_empty() {
        return Err(invalid(
            "columns",
            "you see one of these columns masked, or Egret cannot tell",
        ));
    }
    let quoted: Vec<String> = columns.iter().map(|c| quote_ident(c)).collect();
    let filled: Vec<String> = quoted.iter().map(|c| format!("{c} IS NOT NULL")).collect();
    let sql = format!(
        "SELECT 1 FROM {} WHERE {} GROUP BY {} HAVING count(*) > 1 LIMIT 1",
        table.src.from_clause(&table.pins),
        filled.join(" AND "),
        quoted.join(", "),
    );
    match table.ask(st, ctx, &sql, &[], 1, UNIQUE_TIMEOUT).await {
        Ok(rows) if rows.is_empty() => {}
        Ok(_) => return Err(domain(SheetsHttpError::RowKeyNotUnique)),
        Err(Error::Forbidden) => {
            return Err(domain(SheetsHttpError::SourceForbidden {
                object: table.src.object.clone(),
            }))
        }
        Err(Error::TooManyRequests) => return Err(Error::TooManyRequests.into()),
        // Too large to check in time: every new comment checks its own row.
        Err(_) => {}
    }
    sqlx::query(
        "INSERT INTO sheets.table_keys (workbook_id, object_id, columns, set_by) \
         VALUES ($1, $2, $3, $4) \
         ON CONFLICT (workbook_id, object_id) DO UPDATE \
            SET columns = EXCLUDED.columns, set_by = EXCLUDED.set_by, set_at = now()",
    )
    .bind(wb.id)
    .bind(object)
    .bind(&columns)
    .bind(ctx.principal.user_id.0)
    .execute(&st.db.pool)
    .await
    .map_err(db)?;
    audit::emit(
        &st.audit,
        ctx,
        audit::ROW_KEY,
        wb.id,
        wb.version,
        json!({ "object": object, "columns": columns.len() }),
    );
    Ok(RowKey { columns })
}

// ── A new thread ────────────────────────────────────────────────────────────────────────────

/// `session` was issued to `ctx` for this table. A table that opened without one (a live
/// source) sends an empty string. The session proves whose view the row was picked in and gives
/// its order; the row itself is read at the refresh point, as for every other reader.
fn check_session(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    wb: Uuid,
    object: &str,
    session: &str,
) -> SheetsResult<()> {
    if session.is_empty() {
        return Ok(());
    }
    let now = chrono::Utc::now();
    st.signer
        .validate(session, wb, object, ctx.principal.user_id.0, now)
        .map(|_| ())
        .map_err(session_error)
}

/// The row a new thread names, read as its author: exactly one, or the error that says why not.
pub(crate) async fn settle(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    wb: &Workbook,
    object: &str,
    session: &str,
    key: &[Option<String>],
    column: Option<&str>,
) -> SheetsResult<(Table, RowAnchor)> {
    let columns = stored_key(st, wb.id, object)
        .await?
        .ok_or_else(|| domain(SheetsHttpError::RowKeyMissing))?;
    check_session(st, ctx, wb.id, object, session)?;
    let table = Table::open(st, ctx, wb, object).await?;
    // The table changed since the key was chosen.
    let types: Vec<KeyType> = columns
        .iter()
        .map(|c| table.key_type(c))
        .collect::<Option<_>>()
        .ok_or_else(|| domain(SheetsHttpError::RowKeyMissing))?;
    if key.len() != columns.len() {
        return Err(invalid("anchor.key", "give one value per key column"));
    }
    let mut values = Vec::with_capacity(key.len());
    for (raw, ty) in key.iter().zip(&types) {
        let Some(raw) = raw else {
            return Err(invalid(
                "anchor.key",
                "a row with an empty key takes no comments",
            ));
        };
        if raw.chars().count() > MAX_KEY_CHARS {
            return Err(invalid(
                "anchor.key",
                "a key value has at most 256 characters",
            ));
        }
        let value = ty.canonical(raw);
        values.push(value.ok_or_else(|| invalid("anchor.key", "not a value of the key column"))?);
    }
    if let Some(c) = column {
        let known =
            table.columns.iter().any(|t| t.name == c) || table.calculated.iter().any(|id| id == c);
        if !known {
            return Err(invalid("anchor.column", "this table has no such column"));
        }
    }
    let anchor = RowAnchor {
        columns,
        values,
        types,
        column: column.map(str::to_string),
        source: table.source.clone(),
    };
    let refused = |e: Error| match e {
        Error::Forbidden => domain(SheetsHttpError::SourceForbidden {
            object: table.src.object.clone(),
        }),
        e => e.into(),
    };
    let masked = table
        .masked(st, ctx, &anchor.columns)
        .await
        .map_err(refused)?;
    let counts = table.counts(st, ctx, &[&anchor]).await.map_err(refused)?;
    match counts.first() {
        Some(1) if masked.is_empty() => Ok((table, anchor)),
        Some(n) if *n > 1 && masked.is_empty() => Err(domain(SheetsHttpError::RowKeyNotUnique)),
        _ => Err(domain(SheetsHttpError::RowNotFound)),
    }
}

// ── The threads of a table ──────────────────────────────────────────────────────────────────

#[derive(sqlx::FromRow)]
struct Listed {
    id: Uuid,
    row_key: Option<Value>,
    open: bool,
    last_at: chrono::DateTime<chrono::Utc>,
}

/// `GET …/comments/rows`: the threads on rows the caller sees. Every number in the answer counts
/// those only, and there is a next page only when another visible thread is on it.
pub(crate) async fn list(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    id: Uuid,
    q: RowCommentsQuery,
    max_calc_columns: usize,
) -> SheetsResult<CommentPage> {
    let wb = target(st, ctx, id).await?;
    let v = viewer(st, ctx, &wb).await?;
    let after = q.cursor.as_deref().map(parse_cursor).transpose()?;
    let Some(key) = stored_key(st, wb.id, &q.object).await? else {
        return Err(domain(SheetsHttpError::RowKeyMissing));
    };
    check_session(st, ctx, wb.id, &q.object, &q.session)?;
    // A table that cannot be read says so here, before anything is known of its threads.
    let table = Table::open(st, ctx, &wb, &q.object).await?;
    let all: Vec<Listed> = sqlx::query_as(
        "SELECT id, row_key, resolved_at IS NULL AS open, last_at FROM sheets.comment_threads \
          WHERE workbook_id = $1 AND kind = 'table_row' AND tab = $2 AND detached IS NULL \
          ORDER BY last_at DESC, id DESC LIMIT $3",
    )
    .bind(wb.id)
    .bind(&q.object)
    .bind(MAX_THREADS)
    .fetch_all(&st.db.pool)
    .await
    .map_err(db)?;
    let anchors: Vec<(Uuid, RowAnchor)> = all
        .iter()
        .filter_map(|t| Some((t.id, anchor_of(t.row_key.clone())?)))
        .collect();
    // Without a thread to look up the engine is asked all the same: neither `unavailable` nor the
    // time may tell that there are hidden ones.
    let seen = if anchors.iter().any(|(_, a)| table.holds(a)) {
        table.visible(st, ctx, &anchors).await
    } else {
        table.decoy(st, ctx, &key).await.map(|()| HashSet::new())
    };
    let unavailable = seen.is_err();
    let seen = seen.unwrap_or_default();
    let shown: Vec<&Listed> = all.iter().filter(|t| seen.contains(&t.id)).collect();
    let open_count = shown.iter().filter(|t| t.open).count() as u64;
    let mut ids: Vec<Uuid> = shown
        .iter()
        .filter(|t| after.is_none_or(|a| (t.last_at, t.id) < a))
        .map(|t| t.id)
        .collect();
    let more = ids.len() > PAGE;
    ids.truncate(PAGE);
    let page: Vec<&(Uuid, RowAnchor)> = anchors.iter().filter(|(t, _)| ids.contains(t)).collect();
    let places = if q.session.is_empty() || page.is_empty() {
        HashMap::new()
    } else {
        places_in_window(st, ctx, wb.id, &q, &page, max_calc_columns).await
    };
    let mut conn = st.db.pool.acquire().await.map_err(db)?;
    let mut threads = load_threads(&mut conn, ctx.workspace_id.0, wb.id, &ids, &v).await?;
    let next = more.then(|| threads.last().map(cursor_of)).flatten();
    for t in &mut threads {
        t.anchor.row = places.get(&t.id).copied();
    }
    Ok(CommentPage {
        threads,
        next,
        open_count,
        unavailable,
    })
}

/// The 0-based place of each row in the window order of the caller's session, through the tab's
/// own filters. Empty when the order is not known (an unsorted, unfiltered table shows its first
/// screen in the engine's order), the table is large, or the statement fails.
async fn places_in_window(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    wb: Uuid,
    q: &RowCommentsQuery,
    page: &[&(Uuid, RowAnchor)],
    max_calc_columns: usize,
) -> HashMap<Uuid, u64> {
    let mut out = HashMap::new();
    let session = Some(q.session.as_str());
    let Ok(tc) = tab_context(st, ctx, wb, &q.object, session, max_calc_columns).await else {
        return out;
    };
    let ordered =
        !tc.index_key.sort.is_empty() || !tc.index_key.filters.is_empty() || tc.calc.has_calc();
    let large = matches!(st.windows.cache.status(&tc.cache_key),
        CacheStatus::Ready(index) if index.total > PLACE_MAX_ROWS);
    if !ordered || large {
        return out;
    }
    let tab = &tc.plan.resolved;
    let mut sets: BTreeMap<&[String], Vec<&(Uuid, RowAnchor)>> = BTreeMap::new();
    for t in page {
        sets.entry(&t.1.columns).or_default().push(t);
    }
    for (columns, list) in sets {
        let keys: Vec<&RowAnchor> = list.iter().map(|t| &t.1).collect();
        let rows = format!(
            "SELECT {}, row_number() OVER (ORDER BY {}) - 1 AS rn FROM {}{}",
            key_list(columns),
            order_by_clause(&tab.keys),
            tab.source_sql,
            tab.where_clause(),
        );
        let sql = joined_sql("min(s.rn)", &rows, &keys[0].types, keys.len());
        let mut params = params_of(&keys);
        params.extend(tab.filters.params.iter().cloned());
        let limits = Limits {
            max_rows: keys.len(),
            timeout: LOOKUP_TIMEOUT,
        };
        let answer = st
            .exec
            .execute_as_with_params(
                ctx.workspace_id.0,
                tc.src.database_id,
                ctx.principal.user_id,
                &sql,
                &params,
                limits,
            )
            .await;
        let Ok(answer) = answer.map_err(plain) else {
            return HashMap::new();
        };
        for row in answer.rows {
            if let (Some(i), Some(n)) = (cell_u64(row.first()), cell_u64(row.get(1))) {
                if let Some(t) = list.get(i as usize) {
                    out.insert(t.0, n);
                }
            }
        }
    }
    out
}

// ── Other people: mentions, candidates, mail ────────────────────────────────────────────────

/// Whether `user` sees the row of `anchor`, asked as them. `false` on every error.
pub(crate) async fn person_sees(
    st: &SheetsApiState,
    workspace: Uuid,
    user: Uuid,
    table: &Table,
    anchor: &RowAnchor,
) -> bool {
    let Ok(ctx) = for_user(&st.db, workspace, user).await else {
        return false;
    };
    let Ok(theirs) = table.as_person(st, &ctx).await else {
        return false;
    };
    let one = [(Uuid::nil(), anchor.clone())];
    let seen = theirs.visible(st, &ctx, &one).await;
    seen.is_ok_and(|s| !s.is_empty())
}

/// Whether `user` may be told of `thread` now: always for a cell or row of a sheet tab; for a row
/// of a connected table when they see that row. `Unknown` when it could not be asked.
pub async fn row_access(
    st: &SheetsApiState,
    workspace: Uuid,
    user: Uuid,
    workbook: Uuid,
    thread: Uuid,
) -> ReadAccess {
    let anchor = match stored(st, workbook, thread).await {
        Err(_) => return ReadAccess::Unknown,
        Ok(Some((kind, ..))) if kind != "table_row" => return ReadAccess::Yes,
        Ok(Some((_, object, None, key))) => anchor_of(key).map(|a| (object, a)),
        Ok(_) => None,
    };
    let Some((object, anchor)) = anchor else {
        return ReadAccess::No;
    };
    let ctx = match for_user(&st.db, workspace, user).await {
        Ok(ctx) => ctx,
        Err(ContextError::Lookup(_)) => return ReadAccess::Unknown,
        Err(_) => return ReadAccess::No,
    };
    let table = match resolve(st, &ctx, workbook).await {
        Ok((_, wb)) => Table::open(st, &ctx, &wb, &object).await,
        Err(e) => Err(e),
    };
    let table = match table {
        Ok(t) => t,
        Err(ApiError::Auth(Error::Forbidden | Error::NotFound(_)))
        | Err(ApiError::Domain(
            SheetsHttpError::SourceForbidden { .. }
            | SheetsHttpError::Validation(_)
            | SheetsHttpError::UnsupportedEngine,
        )) => return ReadAccess::No,
        Err(_) => return ReadAccess::Unknown,
    };
    match table.visible(st, &ctx, &[(thread, anchor)]).await {
        Ok(seen) if seen.contains(&thread) => ReadAccess::Yes,
        Ok(_) | Err(Error::Forbidden) => ReadAccess::No,
        Err(_) => ReadAccess::Unknown,
    }
}

/// A workbook and one of its connected tables.
type TableOf = (Uuid, String);

/// The row threads that mention the caller and whose row they see now, in live workbooks they can
/// read: one lookup per table, for the [`MENTION_TABLES`] tables mentioned last, within
/// [`MENTIONS_TIMEOUT`].
pub(crate) async fn visible_mentions(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
) -> SheetsResult<Vec<Uuid>> {
    let rows: Vec<(Uuid, Uuid, String, Option<Value>)> = sqlx::query_as(
        "SELECT t.id, t.workbook_id, t.tab, t.row_key \
           FROM sheets.comment_mentions m \
           JOIN sheets.comments c ON c.id = m.comment_id AND c.deleted_at IS NULL \
           JOIN sheets.comment_threads t ON t.id = c.thread_id \
           JOIN sheets.workbooks w ON w.id = t.workbook_id \
            AND w.workspace_id = $2 AND w.deleted_at IS NULL \
          WHERE m.user_id = $1 AND t.kind = 'table_row' AND t.detached IS NULL \
          GROUP BY t.id ORDER BY max(m.created_at) DESC, t.id LIMIT 1000",
    )
    .bind(ctx.principal.user_id.0)
    .bind(ctx.workspace_id.0)
    .fetch_all(&st.db.pool)
    .await
    .map_err(db)?;
    let mut tables: Vec<(TableOf, Vec<(Uuid, RowAnchor)>)> = Vec::new();
    for (thread, workbook, object, key) in rows {
        let Some(anchor) = anchor_of(key) else {
            continue;
        };
        let at = (workbook, object);
        match tables.iter().position(|(k, _)| *k == at) {
            Some(i) => tables[i].1.push((thread, anchor)),
            None if tables.len() < MENTION_TABLES => tables.push((at, vec![(thread, anchor)])),
            None => {}
        }
    }
    let deadline = tokio::time::Instant::now() + MENTIONS_TIMEOUT;
    let checks = futures_util::stream::iter(tables)
        .map(|((workbook, object), threads)| async move {
            let Ok((obj, wb)) = resolve(st, ctx, workbook).await else {
                return HashSet::new();
            };
            // Unaudited: asking about one's own list is no denied access.
            let subject = ctx.principal.subject();
            let object_read = egret_core::authz::Resource::Object(obj);
            let read = st
                .pdp
                .probe(&subject, crate::routes_workbook::PERM_READ, &object_read)
                .await;
            if !read.is_ok_and(|d| d.allow) {
                return HashSet::new();
            }
            match Table::open(st, ctx, &wb, &object).await {
                Ok(table) => table.visible(st, ctx, &threads).await.unwrap_or_default(),
                Err(_) => HashSet::new(),
            }
        })
        .buffer_unordered(4);
    let mut checks = std::pin::pin!(checks);
    let mut out = Vec::new();
    while let Ok(Some(seen)) = tokio::time::timeout_at(deadline, checks.next()).await {
        out.extend(seen);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lookup_binds_every_value_and_quotes_every_name() {
        let columns = vec!["a\"b".to_string(), "u".to_string()];
        let sql = lookup_sql(
            "\"c\".\"s\".\"t\" FOR VERSION AS OF 7",
            &columns,
            &[KeyType::Text, KeyType::Uuid],
            2,
        );
        assert_eq!(
            sql,
            "SELECT t.i, count(*) FROM (VALUES (0, ?, CAST(? AS uuid)), (1, ?, CAST(? AS uuid))) \
             AS t(i, k0, k1) JOIN (SELECT \"a\"\"b\" AS k0, \"u\" AS k1 FROM \
             \"c\".\"s\".\"t\" FOR VERSION AS OF 7) AS s ON s.k0 = t.k0 AND s.k1 = t.k1 \
             GROUP BY t.i"
        );
    }

    #[test]
    fn key_types_are_integers_text_dates_and_uuids() {
        for ty in ["tinyint", "INTEGER", "bigint"] {
            assert_eq!(key_type(ty), Some(KeyType::Int));
        }
        assert_eq!(key_type("varchar(20)"), Some(KeyType::Text));
        for ty in [
            "real",
            "double",
            "decimal(10, 0)",
            "char(3)",
            "boolean",
            "timestamp(3)",
            "json",
        ] {
            assert_eq!(key_type(ty), None, "{ty}");
        }
    }

    #[test]
    fn a_made_up_key_is_a_value_of_its_type() {
        for ty in [KeyType::Int, KeyType::Text, KeyType::Date, KeyType::Uuid] {
            let v = ty.made_up();
            assert_eq!(ty.canonical(&v).as_deref(), Some(v.as_str()), "{ty:?}");
        }
    }

    #[test]
    fn an_engine_failure_loses_its_words() {
        let e = plain(Error::Internal(anyhow::anyhow!("bad value CANARY_7f3a")));
        assert!(!format!("{e:?}").contains("CANARY"));
        assert!(matches!(plain(Error::Forbidden), Error::Forbidden));
    }
}
