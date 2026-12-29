//! Presence (co-editing T10): where each browser tab of a workbook is, kept in memory for a
//! moment and passed between replicas on the channel `sheets_presence`. Never stored, never
//! logged. What is kept is already redacted: a selection in a table or pivot is only its object.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use egret_core::{Error, WorkspaceContext};
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;
use uuid::Uuid;

use crate::coedit::dto::PresenceEvent;
use crate::collab::dto::Person;
use crate::dto::{CellRange, SheetObject, TabKind, Workbook};
use crate::sheet::content::{MAX_COLS, MAX_ROWS};
use crate::sheet::objects::footprint;
use crate::SheetsApiState;

/// The `NOTIFY` channel between replicas.
pub const CHANNEL: &str = "sheets_presence";
/// A tab that says nothing for this long is gone.
pub const TTL: Duration = Duration::from_secs(30);
/// Postgres refuses a notification of 8000 bytes or more; a larger one is not sent.
const MAX_PAYLOAD: usize = 7_999;
const PER_SECOND: usize = 20;
/// Tabs of one person shown on one workbook.
const MAX_TABS: usize = 10;
/// How long a `client` stays its first user's after it was last heard from.
const OWNED_FOR: Duration = Duration::from_secs(3_600);
const MAX_OWNED: usize = 1_000;
/// Events a stream may be behind before the oldest are dropped.
const BACKLOG: usize = 256;
const MAX_NAME_CHARS: usize = 100;
const COLORS: u8 = 8;

/// One event as it travels between replicas.
#[derive(Serialize, Deserialize)]
struct Note {
    /// The replica that sent it, which already has it.
    from: Uuid,
    wb: Uuid,
    user: Uuid,
    event: PresenceEvent,
}

struct Entry {
    user: Uuid,
    data: Arc<str>,
    heard: Instant,
}

struct Room {
    entries: HashMap<Uuid, Entry>,
    /// client → the first person who used it, and when it was last used.
    owners: HashMap<Uuid, (Uuid, Instant)>,
    /// client → when its requests of the last second came.
    rate: HashMap<Uuid, VecDeque<Instant>>,
    /// client → streams open here.
    streams: HashMap<Uuid, u32>,
    tx: broadcast::Sender<Arc<str>>,
}

impl Default for Room {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            owners: HashMap::new(),
            rate: HashMap::new(),
            streams: HashMap::new(),
            tx: broadcast::channel(BACKLOG).0,
        }
    }
}

impl Room {
    /// Whether `client` is `user`'s: it becomes theirs if it is nobody's.
    fn claim(&mut self, client: Uuid, user: Uuid) -> bool {
        if !self.owners.contains_key(&client) && self.owners.len() >= MAX_OWNED {
            let oldest = self.owners.iter().min_by_key(|(_, (_, used))| *used);
            if let Some(oldest) = oldest.map(|(c, _)| *c) {
                self.owners.remove(&oldest);
            }
        }
        let owner = self.owners.entry(client).or_insert((user, Instant::now()));
        if owner.0 != user {
            return false;
        }
        owner.1 = Instant::now();
        true
    }

    fn leave(&mut self, client: Uuid) {
        if self.entries.remove(&client).is_some() {
            if let Ok(data) = serde_json::to_string(&left(client)) {
                let _ = self.tx.send(data.into());
            }
        }
    }
}

fn left(client: Uuid) -> PresenceEvent {
    PresenceEvent {
        client,
        user: None,
        color: None,
        tab: None,
        sel: None,
        object: None,
        editing: false,
        left: true,
    }
}

/// The presence this replica knows of, per workbook.
pub(crate) struct Registry {
    pub(crate) replica: Uuid,
    rooms: Mutex<HashMap<Uuid, Room>>,
}

impl Default for Registry {
    fn default() -> Self {
        Self {
            replica: Uuid::new_v4(),
            rooms: Mutex::default(),
        }
    }
}

impl Registry {
    fn rooms(&self) -> MutexGuard<'_, HashMap<Uuid, Room>> {
        self.rooms.lock().expect("presence lock")
    }

    /// Whether this request of `client` is taken: the client is `user`'s and has not sent more
    /// than [`PER_SECOND`] in the last second.
    pub(crate) fn admit(&self, wb: Uuid, client: Uuid, user: Uuid) -> bool {
        let mut rooms = self.rooms();
        let room = rooms.entry(wb).or_default();
        if !room.claim(client, user) {
            return false;
        }
        let now = Instant::now();
        let times = room.rate.entry(client).or_default();
        while times
            .front()
            .is_some_and(|t| now.duration_since(*t) >= Duration::from_secs(1))
        {
            times.pop_front();
        }
        if times.len() >= PER_SECOND {
            return false;
        }
        times.push_back(now);
        true
    }

    /// Takes `event` of `user` in and hands it to the streams here.
    fn apply(&self, wb: Uuid, user: Uuid, event: &PresenceEvent) {
        let mut rooms = self.rooms();
        let room = rooms.entry(wb).or_default();
        let client = event.client;
        if !room.claim(client, user) {
            return;
        }
        if event.left {
            room.leave(client);
            return;
        }
        let tabs = room.entries.values().filter(|e| e.user == user).count();
        if tabs >= MAX_TABS && !room.entries.contains_key(&client) {
            return;
        }
        let Ok(data) = serde_json::to_string(event) else {
            return;
        };
        let data: Arc<str> = data.into();
        let heard = Instant::now();
        let entry = Entry {
            user,
            data: data.clone(),
            heard,
        };
        room.entries.insert(client, entry);
        let _ = room.tx.send(data);
    }

    /// A notification from the channel.
    pub(crate) fn hear(&self, payload: &str) {
        match serde_json::from_str::<Note>(payload) {
            Ok(note) if note.from != self.replica => self.apply(note.wb, note.user, &note.event),
            _ => {}
        }
    }

    /// Takes an event made here, and gives the payload the other replicas are to get.
    pub(crate) fn publish(&self, wb: Uuid, user: Uuid, event: PresenceEvent) -> Option<String> {
        self.apply(wb, user, &event);
        let note = Note {
            from: self.replica,
            wb,
            user,
            event,
        };
        let payload = serde_json::to_string(&note).ok()?;
        (payload.len() <= MAX_PAYLOAD).then_some(payload)
    }

    /// A stream of `client` opened here: what comes from now, and who is there already.
    pub(crate) fn join(
        &self,
        wb: Uuid,
        client: Uuid,
        user: Uuid,
    ) -> (broadcast::Receiver<Arc<str>>, Vec<Arc<str>>) {
        let mut rooms = self.rooms();
        let room = rooms.entry(wb).or_default();
        room.claim(client, user);
        *room.streams.entry(client).or_default() += 1;
        let others = room.entries.iter().filter(|(c, _)| **c != client);
        let there = others.map(|(_, e)| e.data.clone()).collect();
        (room.tx.subscribe(), there)
    }

    /// A stream of `client` closed. True when it was the last one here and `user` had a presence
    /// under it, which is then to be taken away.
    pub(crate) fn part(&self, wb: Uuid, client: Uuid, user: Uuid) -> bool {
        let mut rooms = self.rooms();
        let Some(room) = rooms.get_mut(&wb) else {
            return false;
        };
        let Some(n) = room.streams.get_mut(&client) else {
            return false;
        };
        *n -= 1;
        if *n > 0 {
            return false;
        }
        room.streams.remove(&client);
        room.entries.get(&client).is_some_and(|e| e.user == user)
    }

    /// The event that takes `client` away.
    pub(crate) fn gone(client: Uuid) -> PresenceEvent {
        left(client)
    }

    /// Takes away who has said nothing for `ttl`, and forgets what is no longer needed.
    pub(crate) fn sweep(&self, ttl: Duration) {
        let mut rooms = self.rooms();
        rooms.retain(|_, room| {
            let silent: Vec<Uuid> = room
                .entries
                .iter()
                .filter(|(_, e)| e.heard.elapsed() >= ttl)
                .map(|(c, _)| *c)
                .collect();
            for client in silent {
                room.leave(client);
            }
            room.owners
                .retain(|_, (_, used)| used.elapsed() < OWNED_FOR);
            room.rate.retain(|_, t| {
                t.back()
                    .is_some_and(|t| t.elapsed() < Duration::from_secs(1))
            });
            !(room.entries.is_empty() && room.streams.is_empty() && room.owners.is_empty())
        });
    }
}

/// The selection `sel` on `tab` as the others may be told it. A table or pivot is named, never a
/// cell in it: which row it is would tell how many rows the person sees. A pivot's size is the one
/// the person saw last; before there is one, everything right of and below its anchor counts.
fn redact(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    wb: &Workbook,
    tab: &str,
    sel: Option<CellRange>,
) -> (Option<CellRange>, Option<String>) {
    let Some(tab) = wb.doc.tabs.iter().find(|t| t.key == tab) else {
        return (None, None);
    };
    let Some(sel) = sel.filter(|_| tab.kind == TabKind::Sheet) else {
        return (None, None);
    };
    let seen = crate::pivot_engine::last_seen(st, ctx, wb.id);
    let meets =
        |a: &CellRange| sel.r0 <= a.r1 && a.r0 <= sel.r1 && sel.c0 <= a.c1 && a.c0 <= sel.c1;
    let mut unsized_pivot = None;
    for obj in &tab.objects {
        let area = match obj {
            SheetObject::Pivot { anchor, .. } => {
                let extent = seen.remembered.as_ref().and_then(|f| f(obj));
                let Some(e) = extent else {
                    let rest = CellRange {
                        r0: anchor.r,
                        c0: anchor.c,
                        r1: MAX_ROWS - 1,
                        c1: MAX_COLS - 1,
                    };
                    if meets(&rest) {
                        unsized_pivot.get_or_insert_with(|| obj.id().to_string());
                    }
                    continue;
                };
                Some(CellRange {
                    r0: anchor.r,
                    c0: anchor.c,
                    r1: anchor.r.saturating_add(e.rows.max(1) - 1),
                    c1: anchor.c.saturating_add(e.cols.max(1) - 1),
                })
            }
            _ => footprint(obj, (MAX_ROWS, MAX_COLS)),
        };
        if area.is_some_and(|a| meets(&a)) {
            return (None, Some(obj.id().to_string()));
        }
    }
    match unsized_pivot {
        Some(id) => (None, Some(id)),
        None => (Some(sel), None),
    }
}

/// What the others are told of a `presence` request.
pub(crate) async fn event(
    st: &SheetsApiState,
    ctx: &WorkspaceContext,
    wb: &Workbook,
    req: crate::coedit::dto::PresenceRequest,
) -> egret_core::Result<PresenceEvent> {
    let user = ctx.principal.user_id.0;
    let name: Option<String> = sqlx::query_scalar(
        "SELECT COALESCE(NULLIF(btrim(name), ''), split_part(email::text, '@', 1)) \
           FROM users WHERE id = $1",
    )
    .bind(user)
    .fetch_optional(&st.db.pool)
    .await
    .map_err(|e| Error::Internal(e.into()))?;
    let name: String = name
        .unwrap_or_default()
        .chars()
        .take(MAX_NAME_CHARS)
        .collect();
    let (sel, object) = redact(st, ctx, wb, &req.tab, req.sel);
    Ok(PresenceEvent {
        client: req.client,
        user: Some(Person { id: user, name }),
        color: Some(user.as_bytes()[15] % COLORS),
        tab: Some(req.tab),
        sel,
        object,
        editing: req.editing,
        left: false,
    })
}
