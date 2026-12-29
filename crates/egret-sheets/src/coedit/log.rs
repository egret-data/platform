//! `sheets.workbook_ops`: what each write of a co-edited workbook moved and changed. One row per
//! write, `seq` its rev. The rows are never returned by a route, audited or logged.

use egret_core::{Error, Result};
use egret_metastore::Db;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::coedit::steps::Step;
use crate::coedit::transform::Entry;
use crate::collab::comments::{shown_name, UNNAMED_USER};
use crate::collab::dto::Person;
use crate::collab::lease::FORMER_USER;
use crate::dto::CellOp;

/// An `inverse` larger than this is not kept: a retry is then answered without it.
pub const INVERSE_MAX_BYTES: usize = 256 * 1024;
/// How long after it wrote a browser tab counts as editing (C7).
pub const EDITING_SECS: i32 = 60;

/// What a write adds to the log.
#[derive(Debug, Clone)]
pub struct Write {
    pub client: Uuid,
    pub write_id: Uuid,
    pub steps: Vec<Step>,
    pub inverse: Vec<CellOp>,
    /// The writes this one takes back.
    pub undoes: Vec<i64>,
    /// The extent of the request's tab, for the answer to a retry.
    pub rows: u32,
    pub cols: u32,
}

/// The answer to a write, as its retry gets it again.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FirstAnswer {
    #[serde(default)]
    pub version: i64,
    #[serde(default)]
    pub rows: u32,
    #[serde(default)]
    pub cols: u32,
    #[serde(default)]
    pub inverse: Vec<CellOp>,
}

fn db_err(e: sqlx::Error) -> Error {
    Error::Internal(e.into())
}

/// The writes after rev `after`, up to rev `upto`, oldest first. `None` when one of them is not
/// in the log or cannot be read: there is no walking across it.
pub async fn tail(db: &Db, wb: Uuid, after: i64, upto: i64) -> Result<Option<Vec<Entry>>> {
    let rows = rows(db, wb, after, upto).await?;
    if i64::try_from(rows.len()).ok() != Some(upto - after) {
        return Ok(None);
    }
    Ok(rows.into_iter().map(entry).collect())
}

/// The newest writes up to rev `upto`, at most `most`, oldest first: as far back as the log has
/// each of them.
pub async fn before(db: &Db, wb: Uuid, upto: i64, most: i64) -> Result<Vec<Entry>> {
    let rows = rows(db, wb, upto.saturating_sub(most), upto).await?;
    let mut out: Vec<Entry> = rows
        .into_iter()
        .rev()
        .zip(0..)
        .map_while(|(row, back)| entry(row).filter(|e| e.seq == upto - back))
        .collect();
    out.reverse();
    Ok(out)
}

type Row = (
    i64,
    Uuid,
    Option<String>,
    bool,
    Uuid,
    Value,
    Option<Vec<i64>>,
);

async fn rows(db: &Db, wb: Uuid, after: i64, upto: i64) -> Result<Vec<Row>> {
    sqlx::query_as(
        "SELECT o.seq, o.author, \
                btrim(u.name), (u.id IS NOT NULL), \
                o.client, o.steps, o.undoes \
           FROM sheets.workbook_ops o \
           LEFT JOIN users u ON u.id = o.author \
          WHERE o.workbook_id = $1 AND o.seq > $2 AND o.seq <= $3 \
          ORDER BY o.seq",
    )
    .bind(wb)
    .bind(after)
    .bind(upto)
    .fetch_all(&db.pool)
    .await
    .map_err(db_err)
}

fn entry((seq, author, name, present, client, steps, undoes): Row) -> Option<Entry> {
    let name = if present {
        shown_name(name.as_deref())
            .unwrap_or(UNNAMED_USER)
            .to_string()
    } else {
        FORMER_USER.to_string()
    };
    Some(Entry {
        seq,
        author: Some(Person { id: author, name }),
        client: Some(client),
        steps: serde_json::from_value(steps).ok()?,
        undoes: undoes.unwrap_or_default(),
    })
}

/// The write `author` already made under `write_id`: its rev and the answer it got.
pub async fn find_write(
    db: &Db,
    wb: Uuid,
    author: Uuid,
    write_id: Uuid,
) -> Result<Option<(i64, FirstAnswer)>> {
    let row: Option<(i64, Option<Value>)> = sqlx::query_as(
        "SELECT seq, inverse FROM sheets.workbook_ops \
          WHERE workbook_id = $1 AND author = $2 AND write_id = $3",
    )
    .bind(wb)
    .bind(author)
    .bind(write_id)
    .fetch_optional(&db.pool)
    .await
    .map_err(db_err)?;
    Ok(row.map(|(seq, answer)| {
        let answer = answer.and_then(|v| serde_json::from_value(v).ok());
        (seq, answer.unwrap_or_default())
    }))
}

/// People other than `author` who wrote cells in the last minute, however many tabs each has. A
/// row under the nil client is a save of the whole document, not an edit.
pub async fn other_editors(tx: &mut PgConnection, wb: Uuid, author: Uuid) -> Result<i64> {
    sqlx::query_scalar(
        "SELECT count(DISTINCT author) FROM sheets.workbook_ops \
          WHERE workbook_id = $1 AND author <> $2 AND client <> $3 \
            AND created_at > now() - make_interval(secs => $4)",
    )
    .bind(wb)
    .bind(author)
    .bind(Uuid::nil())
    .bind(f64::from(EDITING_SECS))
    .fetch_one(tx)
    .await
    .map_err(db_err)
}

/// Adds the row of the write that made rev `seq`, in that write's transaction. `client` is kept as
/// sent: a browser tab knows its own write by `author` and `client` together.
pub async fn append(
    tx: &mut PgConnection,
    wb: Uuid,
    seq: i64,
    author: Uuid,
    version: i64,
    write: &Write,
) -> Result<()> {
    let internal = |e: serde_json::Error| Error::Internal(e.into());
    let steps = serde_json::to_value(&write.steps).map_err(internal)?;
    let mut answer = FirstAnswer {
        version,
        rows: write.rows,
        cols: write.cols,
        inverse: write.inverse.clone(),
    };
    let mut stored = serde_json::to_string(&answer).map_err(internal)?;
    if stored.len() > INVERSE_MAX_BYTES {
        // The size still answers a retry; only the inverse does not fit.
        answer.inverse = Vec::new();
        stored = serde_json::to_string(&answer).map_err(internal)?;
    }
    sqlx::query(
        "INSERT INTO sheets.workbook_ops \
         (workbook_id, seq, author, client, write_id, steps, inverse, undoes) \
         VALUES ($1, $2, $3, $4, $5, $6, $7::jsonb, $8)",
    )
    .bind(wb)
    .bind(seq)
    .bind(author)
    .bind(write.client)
    .bind(write.write_id)
    .bind(steps)
    .bind(Some(stored))
    .bind((!write.undoes.is_empty()).then_some(&write.undoes))
    .execute(tx)
    .await
    .map_err(db_err)?;
    Ok(())
}
