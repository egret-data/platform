//! The edit lease (spec 2026-12-25-r5-sheets-s5-collaboration-design.md §4): one editor at a
//! time, a user *and* a browser tab (`client`).
//!
//! The lease is a row in `sheets.edit_leases`. Every decision compares with Postgres
//! `clock_timestamp()`: `now()` is the transaction start and is old after a lock wait, and the
//! server's own clock is never used. Lock order everywhere: the `sheets.workbooks` row, then the
//! lease row; renew and release lock only the lease row.
//!
//! `lease_id` is a capability of the tab that holds the lease. It is never logged, never in an
//! audit row or an error, and every struct here that carries it prints it redacted.

use std::fmt;

use egret_core::ids::{UserId, WorkspaceId};
use egret_core::{Error, Result};
use egret_metastore::Db;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::collab::dto::HandoverReason;
use crate::collab::hub::{notify, LiveKind};

/// The tab renews this often.
pub const RENEW_EVERY_MS: u64 = 15_000;
/// A lease lives this long after its last renewal or accepted write.
pub const TTL_SECS: f64 = 60.0;
/// Hand-over grace: the holder's writes are accepted this long after a take over or a given
/// request (B3).
pub const GRACE_SECS: f64 = 10.0;
/// After a release or the grace, only the receiver may start for this long.
pub const RESERVE_SECS: f64 = 30.0;
/// An ask to edit is open this long (B3).
pub const ASK_SECS: f64 = 60.0;
/// An unanswered ask gets control after the holder was idle this long (B3).
pub const IDLE_ASK_SECS: f64 = 300.0;
/// At most this many open asks per workbook (§4.4), one per person.
pub const MAX_ASKS: i64 = 10;

/// Shown for a holder whose account is gone (§9.2 `Person`).
pub const FORMER_USER: &str = "Former user";

const REDACTED: &str = "<redacted>";

fn row_err(e: sqlx::Error) -> Error {
    Error::Internal(e.into())
}

/// Who writes, and the lease headers of the request (§9.1: `X-Egret-Sheet-Lease`,
/// `X-Egret-Sheet-Write`). Both are optional: an old client or a script sends neither.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct WriteGuard {
    pub user: UserId,
    pub lease: Option<Uuid>,
    pub write_id: Option<Uuid>,
}

impl WriteGuard {
    /// A write without lease headers (internal callers, old clients).
    pub fn none(user: UserId) -> Self {
        Self {
            user,
            lease: None,
            write_id: None,
        }
    }
}

impl fmt::Debug for WriteGuard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WriteGuard")
            .field("user", &self.user)
            .field("lease", &self.lease.map(|_| REDACTED))
            .field("write_id", &self.write_id)
            .finish()
    }
}

/// What the lease says about one guarded write (§4.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeaseCheck {
    /// Nobody holds it, or it expired and nobody wants it (the expired row is then deleted).
    Free,
    /// The writer's own lease: accepted, and the accepted write renews it.
    Held,
    /// Held (live) or reserved for someone else, and the write sent no lease: `409 edit_locked`.
    Locked,
    /// The write sent a lease that is not the current one: `409 edit_lost`.
    Lost,
}

impl LeaseCheck {
    /// Whether the write may go on.
    pub fn accepts(self) -> bool {
        matches!(self, Self::Free | Self::Held)
    }
}

/// Someone named in the lease, as stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeaseUser {
    pub user: Uuid,
    pub client: Uuid,
    /// `None` when the account is gone.
    pub name: Option<String>,
}

impl LeaseUser {
    pub fn display_name(&self) -> String {
        self.name.clone().unwrap_or_else(|| FORMER_USER.into())
    }
}

/// A hand-over in progress (B3 creates them; B2 honours them).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeaseHandover {
    pub to: LeaseUser,
    pub reason: HandoverReason,
    /// The receiver may call `start` now.
    pub ready: bool,
    /// Not ready: until the grace ends. Ready: until the reservation ends.
    pub remaining_ms: u64,
}

/// The lease as stored, with its times turned into durations by the database clock. It never
/// holds `lease_id`, so building an `EditState` from it cannot leak one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LeaseRow {
    /// A lease id exists (live or expired).
    pub holder: Option<LeaseUser>,
    /// The holder's lease has not expired.
    pub live: bool,
    /// Until the holder's lease expires (`0` when it has).
    pub remaining_ms: Option<u64>,
    /// Since the holder's last accepted write or grant.
    pub idle_ms: Option<u64>,
    /// A hand-over whose reservation is still open.
    pub handover: Option<LeaseHandover>,
    /// Open asks to edit, oldest first (§4.4). Who may see which is decided per receiver.
    pub requests: Vec<LeaseRequest>,
}

/// An open ask to edit: younger than [`ASK_SECS`], or older with `can_start`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeaseRequest {
    pub id: Uuid,
    pub user: LeaseUser,
    /// Until the holder's time to answer ends (`0` after).
    pub expires_in_ms: u64,
    /// Unanswered for [`ASK_SECS`] and the holder idle for [`IDLE_ASK_SECS`]: the asker's
    /// `start` begins a hand-over.
    pub can_start: bool,
}

fn reason_of(s: Option<&str>) -> Option<HandoverReason> {
    match s? {
        "take_over" => Some(HandoverReason::TakeOver),
        "request" => Some(HandoverReason::Request),
        "own_tab" => Some(HandoverReason::OwnTab),
        _ => None,
    }
}

/// How control was got, for the `sheet.edit_start` audit row (§9.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Via {
    Free,
    Expired,
    TakeOver,
    Request,
    IdleRequest,
    OwnTab,
}

impl Via {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Free => "free",
            Self::Expired => "expired",
            Self::TakeOver => "take_over",
            Self::Request => "request",
            Self::IdleRequest => "idle_request",
            Self::OwnTab => "own_tab",
        }
    }

    fn of(reason: HandoverReason) -> Self {
        match reason {
            HandoverReason::TakeOver => Self::TakeOver,
            HandoverReason::Request => Self::Request,
            HandoverReason::OwnTab => Self::OwnTab,
        }
    }
}

/// The answer of [`start`].
#[derive(Clone, PartialEq, Eq)]
pub enum StartOutcome {
    Granted {
        lease_id: Uuid,
        /// `None` when the holder's own tab started again: no new edit, no audit row.
        via: Option<Via>,
        from_user: Option<Uuid>,
        version: i64,
    },
    /// Someone else holds it or it is reserved for someone else; `own_tab` when the caller
    /// holds it in another tab.
    Locked { own_tab: bool },
    /// No such workbook in the workspace, or it is in the trash.
    NotFound,
}

impl fmt::Debug for StartOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Granted {
                lease_id: _,
                via,
                from_user,
                version,
            } => f
                .debug_struct("Granted")
                .field("lease_id", &REDACTED)
                .field("via", via)
                .field("from_user", from_user)
                .field("version", version)
                .finish(),
            Self::Locked { own_tab } => f.debug_struct("Locked").field("own_tab", own_tab).finish(),
            Self::NotFound => f.write_str("NotFound"),
        }
    }
}

/// The lease decision of §4.5 for one guarded write, inside the write's transaction, right after
/// the workbook row was locked. Locks the lease row. Deletes an expired row nobody wants when the
/// write sent no lease (the delete rolls back with a refused write).
pub async fn check_write(tx: &mut PgConnection, wb: Uuid, g: &WriteGuard) -> Result<LeaseCheck> {
    let row: Option<(Option<Uuid>, Option<Uuid>, bool, bool)> = sqlx::query_as(
        "SELECT lease_id, holder_user, \
                (lease_id IS NOT NULL AND expires_at > clock_timestamp()), \
                (to_user IS NOT NULL \
                 AND to_deadline + make_interval(secs => $2) > clock_timestamp()) \
           FROM sheets.edit_leases WHERE workbook_id = $1 FOR UPDATE",
    )
    .bind(wb)
    .bind(RESERVE_SECS)
    .fetch_optional(&mut *tx)
    .await
    .map_err(row_err)?;
    let Some((lease_id, holder, live, reserved)) = row else {
        return Ok(match g.lease {
            Some(_) => LeaseCheck::Lost,
            None => LeaseCheck::Free,
        });
    };
    if let Some(sent) = g.lease {
        // Both the id and the user: an id is only good for the user it was granted to.
        let held = lease_id == Some(sent) && holder == Some(g.user.0);
        return Ok(if held {
            LeaseCheck::Held
        } else {
            LeaseCheck::Lost
        });
    }
    if live || reserved {
        return Ok(LeaseCheck::Locked);
    }
    sqlx::query("DELETE FROM sheets.edit_leases WHERE workbook_id = $1")
        .bind(wb)
        .execute(&mut *tx)
        .await
        .map_err(row_err)?;
    Ok(LeaseCheck::Free)
}

/// [`check_write`] without writing: in a transaction that rolls back, for a route that does slow
/// work (reading an import) before its write and wants to refuse early. The write itself still
/// runs [`check_write`].
pub async fn peek(db: &Db, wb: Uuid, g: &WriteGuard) -> Result<(LeaseCheck, LeaseRow)> {
    let mut tx = db.pool.begin().await.map_err(row_err)?;
    let check = check_write(&mut tx, wb, g).await?;
    let row = match check.accepts() {
        true => LeaseRow::default(),
        false => state_in(&mut tx, wb).await?,
    };
    tx.rollback().await.map_err(row_err)?;
    Ok((check, row))
}

/// After an accepted guarded write, in its transaction (the workbook `rev` already moved):
/// remember the write id, move `doc_rev` / `layout_rev` to the new `rev` when asked, and renew
/// the writer's lease when the write was [`LeaseCheck::Held`].
pub async fn accept(
    tx: &mut PgConnection,
    wb: Uuid,
    g: &WriteGuard,
    check: LeaseCheck,
    doc: bool,
    layout: bool,
) -> Result<()> {
    sqlx::query(
        "UPDATE sheets.workbooks \
            SET last_write_id = $2, \
                doc_rev = CASE WHEN $3 THEN rev ELSE doc_rev END, \
                layout_rev = CASE WHEN $4 THEN rev ELSE layout_rev END \
          WHERE id = $1",
    )
    .bind(wb)
    .bind(g.write_id)
    .bind(doc)
    .bind(layout)
    .execute(&mut *tx)
    .await
    .map_err(row_err)?;
    // Readers hear of the write when this transaction commits (§6.3).
    notify(tx, wb, LiveKind::Rev).await?;
    renew_held(tx, wb, g, check).await
}

/// An accepted write made under its lease renews it and stamps `last_edit_at` (§4.5). A
/// refused write never comes here.
pub async fn renew_held(
    tx: &mut PgConnection,
    wb: Uuid,
    g: &WriteGuard,
    check: LeaseCheck,
) -> Result<()> {
    if check == LeaseCheck::Held {
        sqlx::query(
            "UPDATE sheets.edit_leases \
                SET expires_at = clock_timestamp() + make_interval(secs => $3), \
                    last_edit_at = clock_timestamp() \
              WHERE workbook_id = $1 AND lease_id = $2",
        )
        .bind(wb)
        .bind(g.lease)
        .bind(TTL_SECS)
        .execute(&mut *tx)
        .await
        .map_err(row_err)?;
    }
    Ok(())
}

/// A refused write's `applied` (§5.2): the write id is the last accepted one and the current
/// version is the writer's, so the write whose answer was lost did land.
pub async fn applied(conn: &mut PgConnection, wb: Uuid, g: &WriteGuard) -> Result<bool> {
    let Some(write_id) = g.write_id else {
        return Ok(false);
    };
    let hit: Option<bool> = sqlx::query_scalar(
        "SELECT w.last_write_id IS NOT DISTINCT FROM $2 AND v.author = $3 \
           FROM sheets.workbooks w \
           JOIN sheets.workbook_versions v ON v.workbook_id = w.id AND v.version = w.version \
          WHERE w.id = $1",
    )
    .bind(wb)
    .bind(write_id)
    .bind(g.user.0)
    .fetch_optional(&mut *conn)
    .await
    .map_err(row_err)?;
    Ok(hit.unwrap_or(false))
}

/// Take the lease for `user` in `client` (§4.3, §4.4). Waits for a write in progress (the
/// workbook row lock), so the caller's next load includes it.
pub async fn start(
    db: &Db,
    ws: WorkspaceId,
    wb: Uuid,
    user: UserId,
    client: Uuid,
) -> Result<StartOutcome> {
    let mut tx = db.pool.begin().await.map_err(row_err)?;
    let locked: Option<(i64, bool)> = sqlx::query_as(
        "SELECT version, deleted_at IS NOT NULL FROM sheets.workbooks \
          WHERE id = $1 AND workspace_id = $2 FOR UPDATE",
    )
    .bind(wb)
    .bind(ws.0)
    .fetch_optional(&mut *tx)
    .await
    .map_err(row_err)?;
    let Some((version, false)) = locked else {
        return Ok(StartOutcome::NotFound);
    };
    #[allow(clippy::type_complexity)]
    let row: Option<(
        bool,
        Option<Uuid>,
        Option<Uuid>,
        bool,
        Option<Uuid>,
        Option<Uuid>,
        Option<String>,
        bool,
        bool,
    )> = sqlx::query_as(
        "SELECT lease_id IS NOT NULL, holder_user, holder_client, \
                (lease_id IS NOT NULL AND expires_at > clock_timestamp()), \
                to_user, to_client, to_reason, \
                (to_user IS NOT NULL \
                 AND to_deadline + make_interval(secs => $2) > clock_timestamp()), \
                (to_user IS NOT NULL \
                 AND (lease_id IS NULL OR to_deadline <= clock_timestamp())) \
           FROM sheets.edit_leases WHERE workbook_id = $1 FOR UPDATE",
    )
    .bind(wb)
    .bind(RESERVE_SECS)
    .fetch_optional(&mut *tx)
    .await
    .map_err(row_err)?;

    let (via, from_user) = match row {
        None => (Some(Via::Free), None),
        Some((has, h_user, h_client, live, to_user, to_client, to_reason, reserved, ready)) => {
            let receiver = reserved && to_user == Some(user.0) && to_client == Some(client);
            let mine = h_user == Some(user.0) && h_client == Some(client);
            if receiver && ready {
                let via = reason_of(to_reason.as_deref()).map_or(Via::Free, Via::of);
                (Some(idle_via(&mut tx, wb, user, via).await?), h_user)
            } else if live && mine {
                (None, None)
            } else if live {
                let own_tab = h_user == Some(user.0);
                // §4.4 Q1: an unanswered ask whose holder is idle begins a hand-over; the
                // answer is still `edit_locked`, with the hand-over in the state. A hand-over
                // already in progress (a take over, say) is left alone.
                if !own_tab && !reserved && idle_ask(&mut tx, wb, user).await? {
                    begin_handover(&mut tx, wb, (user, client), HandoverReason::Request).await?;
                    notify(&mut tx, wb, LiveKind::Lease).await?;
                    tx.commit().await.map_err(row_err)?;
                }
                return Ok(StartOutcome::Locked { own_tab });
            } else if reserved && !receiver {
                return Ok(StartOutcome::Locked { own_tab: false });
            } else if reserved {
                // The receiver before the grace is over: the holder's lease expired meanwhile.
                let via = reason_of(to_reason.as_deref()).map_or(Via::Expired, Via::of);
                (Some(idle_via(&mut tx, wb, user, via).await?), h_user)
            } else if has {
                (Some(Via::Expired), h_user)
            } else {
                (Some(Via::Free), None)
            }
        }
    };
    let lease_id = Uuid::new_v4();
    if via.is_none() {
        // The holder's own tab again (a reload that kept its client): a new id, the old one
        // stops working; a hand-over in progress stays.
        sqlx::query(
            "UPDATE sheets.edit_leases \
                SET lease_id = $2, expires_at = clock_timestamp() + make_interval(secs => $3) \
              WHERE workbook_id = $1",
        )
        .bind(wb)
        .bind(lease_id)
        .bind(TTL_SECS)
        .execute(&mut *tx)
        .await
        .map_err(row_err)?;
        notify(&mut tx, wb, LiveKind::Lease).await?;
        tx.commit().await.map_err(row_err)?;
        return Ok(StartOutcome::Granted {
            lease_id,
            via,
            from_user,
            version,
        });
    }
    sqlx::query(
        "INSERT INTO sheets.edit_leases \
             (workbook_id, lease_id, holder_user, holder_client, acquired_at, expires_at, \
              last_edit_at) \
         VALUES ($1, $2, $3, $4, clock_timestamp(), \
                 clock_timestamp() + make_interval(secs => $5), clock_timestamp()) \
         ON CONFLICT (workbook_id) DO UPDATE SET \
             lease_id = EXCLUDED.lease_id, holder_user = EXCLUDED.holder_user, \
             holder_client = EXCLUDED.holder_client, acquired_at = EXCLUDED.acquired_at, \
             expires_at = EXCLUDED.expires_at, last_edit_at = EXCLUDED.last_edit_at, \
             to_user = NULL, to_client = NULL, to_reason = NULL, to_deadline = NULL",
    )
    .bind(wb)
    .bind(lease_id)
    .bind(user.0)
    .bind(client)
    .bind(TTL_SECS)
    .execute(&mut *tx)
    .await
    .map_err(row_err)?;
    sqlx::query("DELETE FROM sheets.edit_requests WHERE workbook_id = $1 AND user_id = $2")
        .bind(wb)
        .bind(user.0)
        .execute(&mut *tx)
        .await
        .map_err(row_err)?;
    notify(&mut tx, wb, LiveKind::Lease).await?;
    tx.commit().await.map_err(row_err)?;
    Ok(StartOutcome::Granted {
        lease_id,
        via,
        from_user,
        version,
    })
}

/// The SQL condition of an ask `r` that may start (§4.4): unanswered for [`ASK_SECS`]
/// while the live holder `l` was idle for [`IDLE_ASK_SECS`]. `$2` is `ASK_SECS`, `$3`
/// `IDLE_ASK_SECS`, `c.t` the database clock.
macro_rules! can_start {
    () => {
        "(r.created_at + make_interval(secs => $2) <= c.t \
         AND l.lease_id IS NOT NULL AND l.expires_at > c.t \
         AND l.last_edit_at + make_interval(secs => $3) <= c.t)"
    };
}

/// Whether `user` has an ask that may start now (§4.4 Q1).
async fn idle_ask(tx: &mut PgConnection, wb: Uuid, user: UserId) -> Result<bool> {
    let sql = concat!(
        "SELECT EXISTS (SELECT 1 FROM sheets.edit_requests r \
           CROSS JOIN (SELECT clock_timestamp() AS t) c \
           JOIN sheets.edit_leases l ON l.workbook_id = r.workbook_id \
          WHERE r.workbook_id = $1 AND r.user_id = $4 AND ",
        can_start!(),
        ")"
    );
    sqlx::query_scalar(sql)
        .bind(wb)
        .bind(ASK_SECS)
        .bind(IDLE_ASK_SECS)
        .bind(user.0)
        .fetch_one(&mut *tx)
        .await
        .map_err(row_err)
}

/// A hand-over by request whose ask is still stored began from the idle rule (a given ask is
/// deleted by the answer): `idle_request` in the audit row. The schema stores only the reason
/// `request`, so the ask row tells the two apart.
async fn idle_via(tx: &mut PgConnection, wb: Uuid, user: UserId, via: Via) -> Result<Via> {
    if via != Via::Request {
        return Ok(via);
    }
    let kept: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM sheets.edit_requests \
                         WHERE workbook_id = $1 AND user_id = $2)",
    )
    .bind(wb)
    .bind(user.0)
    .fetch_one(&mut *tx)
    .await
    .map_err(row_err)?;
    Ok(if kept { Via::IdleRequest } else { Via::Request })
}

/// Name the receiver of control (§4.4), in a transaction that holds the workbook row lock.
/// The holder's writes stay accepted until the receiver's `start` is granted. While a holder
/// has the lease, the receiver may start after [`GRACE_SECS`] or the holder's release; when
/// nobody holds it (released), at once. Either way the reservation lasts [`RESERVE_SECS`]
/// more. A later hand-over replaces the receiver. No lease row: nothing to hand over.
pub async fn begin_handover(
    tx: &mut PgConnection,
    wb: Uuid,
    to: (UserId, Uuid),
    reason: HandoverReason,
) -> Result<()> {
    let reason = match reason {
        HandoverReason::TakeOver => "take_over",
        HandoverReason::Request => "request",
        HandoverReason::OwnTab => "own_tab",
    };
    sqlx::query(
        "UPDATE sheets.edit_leases \
            SET to_user = $2, to_client = $3, to_reason = $4, \
                to_deadline = CASE WHEN lease_id IS NULL THEN clock_timestamp() \
                                   ELSE clock_timestamp() + make_interval(secs => $5) END \
          WHERE workbook_id = $1",
    )
    .bind(wb)
    .bind(to.0 .0)
    .bind(to.1)
    .bind(reason)
    .bind(GRACE_SECS)
    .execute(&mut *tx)
    .await
    .map_err(row_err)?;
    Ok(())
}

/// The lease row of a hand-over decision, locked (after the workbook row).
#[derive(sqlx::FromRow)]
struct Locked {
    holder_user: Option<Uuid>,
    holder_client: Option<Uuid>,
    live: bool,
    to_user: Option<Uuid>,
    to_client: Option<Uuid>,
    reserved: bool,
}

/// Lock the workbook row (live, in `ws`) and then the lease row. `None`: no such workbook or
/// in the trash. The inner `None`: no lease row.
async fn lock_both(
    tx: &mut PgConnection,
    ws: WorkspaceId,
    wb: Uuid,
) -> Result<Option<(i64, Option<Locked>)>> {
    let version: Option<(i64, bool)> = sqlx::query_as(
        "SELECT version, deleted_at IS NOT NULL FROM sheets.workbooks \
          WHERE id = $1 AND workspace_id = $2 FOR UPDATE",
    )
    .bind(wb)
    .bind(ws.0)
    .fetch_optional(&mut *tx)
    .await
    .map_err(row_err)?;
    let Some((version, false)) = version else {
        return Ok(None);
    };
    let row: Option<Locked> = sqlx::query_as(
        "SELECT holder_user, holder_client, \
                (lease_id IS NOT NULL AND expires_at > clock_timestamp()) AS live, \
                to_user, to_client, \
                (to_user IS NOT NULL \
                 AND to_deadline + make_interval(secs => $2) > clock_timestamp()) AS reserved \
           FROM sheets.edit_leases WHERE workbook_id = $1 FOR UPDATE",
    )
    .bind(wb)
    .bind(RESERVE_SECS)
    .fetch_optional(&mut *tx)
    .await
    .map_err(row_err)?;
    Ok(Some((version, row)))
}

/// The answer of [`take_over`] and [`move_here`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandoverOutcome {
    /// The hand-over is set; `from_user` is the holder it comes from, if one holds the lease.
    Begun {
        from_user: Option<Uuid>,
        version: i64,
    },
    /// Nobody holds or reserves it, or the caller's own tab does: nothing to hand over.
    Free,
    /// `move_here`: someone else holds or reserves it.
    Locked,
    NotFound,
}

/// Take over (§4.4): control goes to `user` in `client` after the grace. The caller checked
/// `sheet:write` and owner or `sheet:manage`. A later take over replaces the receiver.
pub async fn take_over(
    db: &Db,
    ws: WorkspaceId,
    wb: Uuid,
    user: UserId,
    client: Uuid,
) -> Result<HandoverOutcome> {
    let mut tx = db.pool.begin().await.map_err(row_err)?;
    let Some((version, row)) = lock_both(&mut tx, ws, wb).await? else {
        return Ok(HandoverOutcome::NotFound);
    };
    let Some(row) = row.filter(|r| r.live || r.reserved) else {
        return Ok(HandoverOutcome::Free);
    };
    let mine = row.holder_user == Some(user.0) && row.holder_client == Some(client);
    if row.live && mine {
        return Ok(HandoverOutcome::Free);
    }
    let from_user = row.holder_user.filter(|_| row.live);
    begin_handover(&mut tx, wb, (user, client), HandoverReason::TakeOver).await?;
    notify(&mut tx, wb, LiveKind::Lease).await?;
    tx.commit().await.map_err(row_err)?;
    Ok(HandoverOutcome::Begun { from_user, version })
}

/// Edit here (§4.3, §4.4): the caller's own lease, or a hand-over to the caller, moves to
/// `client`. Anyone else's: [`HandoverOutcome::Locked`].
pub async fn move_here(
    db: &Db,
    ws: WorkspaceId,
    wb: Uuid,
    user: UserId,
    client: Uuid,
) -> Result<HandoverOutcome> {
    let mut tx = db.pool.begin().await.map_err(row_err)?;
    let Some((version, row)) = lock_both(&mut tx, ws, wb).await? else {
        return Ok(HandoverOutcome::NotFound);
    };
    let Some(row) = row.filter(|r| r.live || r.reserved) else {
        return Ok(HandoverOutcome::Free);
    };
    let others = if row.live {
        row.holder_user != Some(user.0)
    } else {
        row.to_user != Some(user.0)
    };
    if others {
        return Ok(HandoverOutcome::Locked);
    }
    let here = if row.live {
        row.holder_client == Some(client)
    } else {
        row.to_client == Some(client)
    };
    if here {
        return Ok(HandoverOutcome::Free);
    }
    begin_handover(&mut tx, wb, (user, client), HandoverReason::OwnTab).await?;
    notify(&mut tx, wb, LiveKind::Lease).await?;
    tx.commit().await.map_err(row_err)?;
    Ok(HandoverOutcome::Begun {
        from_user: None,
        version,
    })
}

/// The answer of [`ask`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AskOutcome {
    Open(LeaseRequest),
    TooMany,
    NotFound,
}

/// Ask to edit (§4.4): one open ask per person (a second replaces the first), at most
/// [`MAX_ASKS`] per workbook. Closed asks are removed first, so they free their place.
pub async fn ask(
    db: &Db,
    ws: WorkspaceId,
    wb: Uuid,
    user: UserId,
    client: Uuid,
) -> Result<AskOutcome> {
    let mut tx = db.pool.begin().await.map_err(row_err)?;
    // The workbook row lock serialises asks, so the count cannot be passed by a race.
    if lock_both(&mut tx, ws, wb).await?.is_none() {
        return Ok(AskOutcome::NotFound);
    }
    let prune = concat!(
        "DELETE FROM sheets.edit_requests r USING (SELECT clock_timestamp() AS t) c \
          WHERE r.workbook_id = $1 AND NOT EXISTS ( \
                SELECT 1 FROM sheets.edit_leases l \
                 WHERE l.workbook_id = r.workbook_id AND ",
        can_start!(),
        ") AND r.created_at + make_interval(secs => $2) <= c.t"
    );
    sqlx::query(prune)
        .bind(wb)
        .bind(ASK_SECS)
        .bind(IDLE_ASK_SECS)
        .execute(&mut *tx)
        .await
        .map_err(row_err)?;
    let others: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM sheets.edit_requests WHERE workbook_id = $1 AND user_id <> $2",
    )
    .bind(wb)
    .bind(user.0)
    .fetch_one(&mut *tx)
    .await
    .map_err(row_err)?;
    if others >= MAX_ASKS {
        return Ok(AskOutcome::TooMany);
    }
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO sheets.edit_requests (id, workbook_id, user_id, client, created_at) \
         VALUES ($1, $2, $3, $4, clock_timestamp()) \
         ON CONFLICT (workbook_id, user_id) DO UPDATE SET \
             id = EXCLUDED.id, client = EXCLUDED.client, created_at = EXCLUDED.created_at",
    )
    .bind(id)
    .bind(wb)
    .bind(user.0)
    .bind(client)
    .execute(&mut *tx)
    .await
    .map_err(row_err)?;
    let req = requests_in(&mut tx, wb)
        .await?
        .into_iter()
        .find(|r| r.id == id)
        .ok_or_else(|| Error::Internal(anyhow::anyhow!("the new ask is not open")))?;
    notify(&mut tx, wb, LiveKind::Lease).await?;
    tx.commit().await.map_err(row_err)?;
    Ok(AskOutcome::Open(req))
}

/// Withdraw the caller's own ask. `false`: no such ask of theirs.
pub async fn withdraw(db: &Db, wb: Uuid, user: UserId, request: Uuid) -> Result<bool> {
    let mut tx = db.pool.begin().await.map_err(row_err)?;
    let res = sqlx::query(
        "DELETE FROM sheets.edit_requests WHERE id = $1 AND workbook_id = $2 AND user_id = $3",
    )
    .bind(request)
    .bind(wb)
    .bind(user.0)
    .execute(&mut *tx)
    .await
    .map_err(row_err)?;
    let gone = res.rows_affected() > 0;
    if gone {
        notify(&mut tx, wb, LiveKind::Lease).await?;
    }
    tx.commit().await.map_err(row_err)?;
    Ok(gone)
}

/// The answer of [`answer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnswerOutcome {
    Done,
    /// The caller's tab does not hold the lease: `403`.
    NotHolder,
    /// The ask is not open: `404 request_closed`.
    Closed,
    NotFound,
}

/// The holder answers an ask (§4.4): `give` begins the hand-over to the asker's tab; either
/// way the ask is closed.
#[allow(clippy::too_many_arguments)]
pub async fn answer(
    db: &Db,
    ws: WorkspaceId,
    wb: Uuid,
    user: UserId,
    client: Uuid,
    lease: Uuid,
    request: Uuid,
    give: bool,
) -> Result<AnswerOutcome> {
    let mut tx = db.pool.begin().await.map_err(row_err)?;
    if lock_both(&mut tx, ws, wb).await?.is_none() {
        return Ok(AnswerOutcome::NotFound);
    }
    let holder: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM sheets.edit_leases \
          WHERE workbook_id = $1 AND lease_id = $2 AND holder_user = $3 AND holder_client = $4)",
    )
    .bind(wb)
    .bind(lease)
    .bind(user.0)
    .bind(client)
    .fetch_one(&mut *tx)
    .await
    .map_err(row_err)?;
    if !holder {
        return Ok(AnswerOutcome::NotHolder);
    }
    let Some(req) = requests_in(&mut tx, wb)
        .await?
        .into_iter()
        .find(|r| r.id == request)
    else {
        return Ok(AnswerOutcome::Closed);
    };
    sqlx::query("DELETE FROM sheets.edit_requests WHERE id = $1")
        .bind(request)
        .execute(&mut *tx)
        .await
        .map_err(row_err)?;
    if give {
        let to = (UserId(req.user.user), req.user.client);
        begin_handover(&mut tx, wb, to, HandoverReason::Request).await?;
    }
    notify(&mut tx, wb, LiveKind::Lease).await?;
    tx.commit().await.map_err(row_err)?;
    Ok(AnswerOutcome::Done)
}

#[derive(sqlx::FromRow)]
struct RequestRow {
    id: Uuid,
    user_id: Uuid,
    client: Uuid,
    name: Option<String>,
    gone: bool,
    expires_in_ms: Option<i64>,
    can_start: bool,
}

/// The open asks of `wb`, oldest first.
async fn requests_in(conn: &mut PgConnection, wb: Uuid) -> Result<Vec<LeaseRequest>> {
    let sql = concat!(
        "SELECT r.id, r.user_id, r.client, \
                COALESCE(NULLIF(btrim(u.name), ''), split_part(u.email::text, '@', 1)) AS name, \
                (u.id IS NULL) AS gone, \
                (EXTRACT(EPOCH FROM (r.created_at + make_interval(secs => $2) - c.t)) * 1000) \
                    ::bigint AS expires_in_ms, COALESCE(",
        can_start!(),
        ", false) AS can_start \
           FROM sheets.edit_requests r \
          CROSS JOIN (SELECT clock_timestamp() AS t) c \
           LEFT JOIN sheets.edit_leases l ON l.workbook_id = r.workbook_id \
           LEFT JOIN users u ON u.id = r.user_id \
          WHERE r.workbook_id = $1 \
            AND COALESCE(r.created_at + make_interval(secs => $2) > c.t OR ",
        can_start!(),
        ", false) ORDER BY r.created_at, r.id"
    );
    let rows: Vec<RequestRow> = sqlx::query_as(sql)
        .bind(wb)
        .bind(ASK_SECS)
        .bind(IDLE_ASK_SECS)
        .fetch_all(&mut *conn)
        .await
        .map_err(row_err)?;
    Ok(rows
        .into_iter()
        .map(|r| LeaseRequest {
            id: r.id,
            user: LeaseUser {
                user: r.user_id,
                client: r.client,
                name: if r.gone { None } else { r.name },
            },
            expires_in_ms: ms(r.expires_in_ms).unwrap_or(0),
            can_start: r.can_start,
        })
        .collect())
}

/// Extend the lease of this tab by [`TTL_SECS`]. `false` when it is not this tab's lease any
/// more. An expired lease nobody took is renewed (the laptop woke up, §4.3).
pub async fn renew(db: &Db, wb: Uuid, user: UserId, client: Uuid, lease: Uuid) -> Result<bool> {
    let res = sqlx::query(
        "UPDATE sheets.edit_leases \
            SET expires_at = clock_timestamp() + make_interval(secs => $5) \
          WHERE workbook_id = $1 AND lease_id = $2 AND holder_user = $3 AND holder_client = $4",
    )
    .bind(wb)
    .bind(lease)
    .bind(user.0)
    .bind(client)
    .bind(TTL_SECS)
    .execute(&db.pool)
    .await
    .map_err(row_err)?;
    Ok(res.rows_affected() > 0)
}

/// Give up this tab's lease. With a hand-over pending the row stays, reserved for the receiver
/// from now; otherwise it is deleted. Not this tab's lease: nothing happens.
pub async fn release(db: &Db, wb: Uuid, user: UserId, client: Uuid, lease: Uuid) -> Result<()> {
    let mut tx = db.pool.begin().await.map_err(row_err)?;
    sqlx::query(
        "UPDATE sheets.edit_leases \
            SET lease_id = NULL, holder_user = NULL, holder_client = NULL, expires_at = NULL, \
                to_deadline = clock_timestamp() \
          WHERE workbook_id = $1 AND lease_id = $2 AND holder_user = $3 AND holder_client = $4 \
            AND to_user IS NOT NULL",
    )
    .bind(wb)
    .bind(lease)
    .bind(user.0)
    .bind(client)
    .execute(&mut *tx)
    .await
    .map_err(row_err)?;
    revoke_in(&mut tx, wb, user, client, lease).await?;
    notify(&mut tx, wb, LiveKind::Lease).await?;
    tx.commit().await.map_err(row_err)?;
    Ok(())
}

/// End this tab's lease, hand-over or not (its holder lost `sheet:write`).
pub async fn revoke(db: &Db, wb: Uuid, user: UserId, client: Uuid, lease: Uuid) -> Result<()> {
    let mut tx = db.pool.begin().await.map_err(row_err)?;
    revoke_in(&mut tx, wb, user, client, lease).await?;
    notify(&mut tx, wb, LiveKind::Lease).await?;
    tx.commit().await.map_err(row_err)?;
    Ok(())
}

async fn revoke_in(
    conn: &mut PgConnection,
    wb: Uuid,
    user: UserId,
    client: Uuid,
    lease: Uuid,
) -> Result<()> {
    sqlx::query(
        "DELETE FROM sheets.edit_leases \
          WHERE workbook_id = $1 AND lease_id = $2 AND holder_user = $3 AND holder_client = $4",
    )
    .bind(wb)
    .bind(lease)
    .bind(user.0)
    .bind(client)
    .execute(&mut *conn)
    .await
    .map_err(row_err)?;
    Ok(())
}

/// The workbook went to the trash: no lease and no open asks, in the trash transaction.
pub async fn end(tx: &mut PgConnection, wb: Uuid) -> Result<()> {
    sqlx::query("DELETE FROM sheets.edit_leases WHERE workbook_id = $1")
        .bind(wb)
        .execute(&mut *tx)
        .await
        .map_err(row_err)?;
    sqlx::query("DELETE FROM sheets.edit_requests WHERE workbook_id = $1")
        .bind(wb)
        .execute(&mut *tx)
        .await
        .map_err(row_err)?;
    Ok(())
}

#[derive(sqlx::FromRow)]
struct StateRow {
    holder_user: Option<Uuid>,
    holder_client: Option<Uuid>,
    holder_name: Option<String>,
    holder_gone: bool,
    live: bool,
    remaining_ms: Option<i64>,
    idle_ms: Option<i64>,
    to_user: Option<Uuid>,
    to_client: Option<Uuid>,
    to_reason: Option<String>,
    to_name: Option<String>,
    to_gone: bool,
    to_live: bool,
    to_ready: bool,
    to_remaining_ms: Option<i64>,
}

fn ms(v: Option<i64>) -> Option<u64> {
    v.map(|n| n.max(0) as u64)
}

/// The lease of `wb` now (B3 and B4 build `EditState` from it). No row: the default (free).
pub async fn state(db: &Db, wb: Uuid) -> Result<LeaseRow> {
    let mut conn = db.pool.acquire().await.map_err(row_err)?;
    state_in(&mut conn, wb).await
}

/// [`state`] on a connection: a refused write reads it inside its own transaction.
pub async fn state_in(conn: &mut PgConnection, wb: Uuid) -> Result<LeaseRow> {
    let row: Option<StateRow> = sqlx::query_as(
        "SELECT l.holder_user, l.holder_client, \
                COALESCE(NULLIF(btrim(hu.name), ''), split_part(hu.email::text, '@', 1)) \
                    AS holder_name, \
                (l.holder_user IS NOT NULL AND hu.id IS NULL) AS holder_gone, \
                (l.lease_id IS NOT NULL AND l.expires_at > c.t) AS live, \
                (EXTRACT(EPOCH FROM (l.expires_at - c.t)) * 1000)::bigint AS remaining_ms, \
                (EXTRACT(EPOCH FROM (c.t - l.last_edit_at)) * 1000)::bigint AS idle_ms, \
                l.to_user, l.to_client, l.to_reason, \
                COALESCE(NULLIF(btrim(tu.name), ''), split_part(tu.email::text, '@', 1)) \
                    AS to_name, \
                (l.to_user IS NOT NULL AND tu.id IS NULL) AS to_gone, \
                (l.to_user IS NOT NULL \
                 AND l.to_deadline + make_interval(secs => $2) > c.t) AS to_live, \
                (l.to_user IS NOT NULL AND (l.lease_id IS NULL OR l.to_deadline <= c.t)) \
                    AS to_ready, \
                (EXTRACT(EPOCH FROM ( \
                    CASE WHEN l.lease_id IS NULL OR l.to_deadline <= c.t \
                         THEN l.to_deadline + make_interval(secs => $2) \
                         ELSE l.to_deadline END - c.t)) * 1000)::bigint AS to_remaining_ms \
           FROM sheets.edit_leases l \
          CROSS JOIN (SELECT clock_timestamp() AS t) c \
           LEFT JOIN users hu ON hu.id = l.holder_user \
           LEFT JOIN users tu ON tu.id = l.to_user \
          WHERE l.workbook_id = $1",
    )
    .bind(wb)
    .bind(RESERVE_SECS)
    .fetch_optional(&mut *conn)
    .await
    .map_err(row_err)?;
    let Some(r) = row else {
        return Ok(LeaseRow {
            requests: requests_in(conn, wb).await?,
            ..LeaseRow::default()
        });
    };
    let holder = match (r.holder_user, r.holder_client) {
        (Some(user), Some(client)) => Some(LeaseUser {
            user,
            client,
            name: if r.holder_gone { None } else { r.holder_name },
        }),
        _ => None,
    };
    let handover = match (r.to_user, r.to_client, reason_of(r.to_reason.as_deref())) {
        (Some(user), Some(client), Some(reason)) if r.to_live => Some(LeaseHandover {
            to: LeaseUser {
                user,
                client,
                name: if r.to_gone { None } else { r.to_name },
            },
            reason,
            ready: r.to_ready,
            remaining_ms: ms(r.to_remaining_ms).unwrap_or(0),
        }),
        _ => None,
    };
    Ok(LeaseRow {
        live: r.live && holder.is_some(),
        remaining_ms: holder.as_ref().and(ms(r.remaining_ms)),
        idle_ms: holder.as_ref().and(ms(r.idle_ms)),
        holder,
        handover,
        requests: requests_in(conn, wb).await?,
    })
}
