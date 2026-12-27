# R5 Egret Sheets — real-time co-editing (after G6) — design

- **Status:** approved by the owner 2026-12-28 with every default of section 12 (D-C1 to D-C12).
- **Direction approved by the owner 2026-12-24 12:49:** S5 stays as planned (one editor at a time, comments,
  mentions, near-live view). After G6: true concurrent editing with a **server-ordered op queue per workbook**
  (no client CRDT/OT), a live push channel, presence, per-user undo, and values recomputed **per viewer**.
- **Code read at:** `feat/r5-sheets-g2` @ `c8b731699` (= `origin/main` after #1328) for the backend and
  frontend; `feat/r5-sheets-g7a-be` @ `745115728` for merges; `feat/r5-sheets-s4-b4` @ `b6dfe2f92` for the
  S4 advisory lock. Paths below are relative to the platform repo.
- Labels: **[Fact]** = read in code/docs (source given); **[Proposal]** = this spec's design.

## 1. Summary

Every edit becomes a batch of ops sent with the rev it was made against (`base_rev`). The server takes the
workbook row lock (as today), **transforms** the batch against every op committed after `base_rev`, applies it,
appends the result to a new **op log** (`seq = rev`), and pushes the *transformed ops* (never values) to every
open stream. Each stream computes values **as its own viewer** on that viewer's cached model and pushes only
those. Clients never transform: they apply server ops in order, show their own unacknowledged edits as an
overlay, and remap the overlay's positions with a small index-shift helper. Presence is ephemeral. Undo is
per user: an undo is just a late op (the stored inverse with `base_rev` = the rev it undoes), so the same
transform applies.

## 2. The current model **[Fact]**

| Topic | What happens today | Source |
|---|---|---|
| Concurrency token | `sheets.workbooks.rev`, bumped on every write; ETag / `If-Match` | `migrations/0303_sheets.sql:13` |
| Ops endpoint | `POST …/sheets/{id}/tabs/{tab}/cells`, ≤ 500 ops, `If-Match` required (428), all-or-nothing | `crates/egret-sheets/src/routes_cells.rs:248-285` |
| Lost update | `wb.rev != If-Match` → 409 `version_conflict { current_rev }`, checked before apply and again under the row lock | `routes_cells.rs:298`, `store.rs:727-745` |
| Serialisation | `SELECT … FOR UPDATE` on the workbook row inside the save transaction | `store.rs:727-731` |
| Op set | `set, set_range, set_all, copy, move, fill, clear, format, insert/delete rows/cols, resize, freeze`, G2 `object_insert/move/resize/update/delete` | `dto.rs:1265-1435` |
| G7a | `merge {range, mode}`, `unmerge`, `set_style`, `borders`; sheet gains `merges` | `g7a-be: dto.rs:1022-1084, 1372-1406` |
| Object ops | Frozen on the wire, refused with 409 `doc_schema` until G2 T5 | `routes_cells.rs:302-305` |
| Inverse ops | Every op pushes exact inverses; response `inverse` restores the content byte for byte (same hash); fuzz test exists | `sheet/ops.rs:1-10, 299-343, 1450-1466` |
| Ref rewrite | `shift::rewrite(input, here, Edit::{Offset, Insert, Delete, Move, …})`, token level on IronCalc's lexer; insert/delete/move rewrite every sheet tab | `sheet/shift.rs:39-64, 122` |
| Values read at apply | `copy/fill/move` read source values from the **author's** model (`value_sources`) | `routes_cells.rs:342-347` |
| What is stored | No op log. Each batch stores the full content of every changed tab (content-addressed by hash) and the doc | `store.rs:787-792`, `routes_cells.rs:412-430` |
| Versions | A version row per save; same author within 60 s coalesces; 200 kept | `store.rs:18, 21, 658, 805-813` |
| Doc edits | Tab add/rename/delete, objects in doc, settings go through `PUT …/sheets/{id}` with the same `If-Match`; renames rewrite formulas | `routes_workbook.rs:881`, `store.rs:445-456, 756` |
| Per-viewer model | IronCalc model cached by `(workbook, rev, viewer, session-hash)`; 512 MB cap; built on miss | `sheet/cache.rs:15-45, 81-96` |
| Lift | Data-tab calls are answered by the engine **as the viewer**, written into hidden `__x` cells of the viewer's model; nothing stored | `sheet/lift.rs:1-14` |
| Permission freshness | Cache key has no permission version; lifted values served ≤ 60 s (`DEFAULT_LIFT_TTL`) | `sheet/cache.rs:19-21` |
| Eval limits | Workbook + global permits (`EvalGate`), eval timeout → 503 `sheet_eval_timeout` | `routes_cells.rs:85-140` |
| Sessions | Signed token, 8 h TTL, snapshot pins + open time per viewer | `session.rs:24, 43-102`, `routes_cells.rs:148` |
| Big change | > 20,000 changed cells → `changed: []`, `reload: true` | `sheet/mod.rs:24`, `routes_cells.rs:460` |
| Frontend save | One request in flight, `If-Match: rev`; 409 → banner "changed by someone else", unsent ops kept as local copies | `frontend/src/components/sheets/grid/sheet/useSheetOps.ts:107-190`, `SheetOpsBanner.tsx:34-37`, `doc/useWorkbookEditor.ts:22-24` |
| Frontend undo | Local stack of `{undo: inverse, redo: ops}` steps, sent through the same queue | `useSheetOps.ts:198-290` |
| Push / fan-out patterns | SSE with `id` = seq for resume (`egret-dbt` run logs); `pg_notify` + `PgListener` | `crates/egret-dbt/src/runs.rs:529-597`; `egret-perm-compile/src/view_tags.rs:114-143`; `egret-catalog-engine/src/lineage_sweep.rs:604` |
| S4 claim lock | `pg_try_advisory_xact_lock(hashtext('sheets.refresh:' || id))` | `s4-b4: refresh/point.rs:315` |
| Product scope | §6.10: one editor at a time, "Ask to edit", "Take over", comments, mentions; co-editing "Later" | `docs/en/specs/2026-12-12-egret-sheets-product-design.md:163-167` |

**Consequence:** today two editors always collide (409 on every second write) and the cache misses for every
other viewer after each write (the key carries `rev`).

## 3. Server-ordered op queue **[Proposal]**

### 3.1 Wire

`POST …/tabs/{tab}/cells` keeps its body and adds, in co-edit mode:

```jsonc
{ "ops": [...], "session": "…", "base_rev": 4182, "client": "c_7f3a", "client_seq": 57 }
```

- `If-Match` is replaced by `base_rev` (428 stays when both are missing). `(client, client_seq)` is idempotent:
  a retried batch returns the original answer (kept 10 min).
- Answer 200 adds `seq` (= new rev), `applied` (the transformed ops actually stored), `dropped[]`
  (`{index, reason}` for ops that became no-ops, e.g. "row deleted by Lan").
- 409 `version_conflict` disappears in co-edit mode except when `base_rev` is older than the log retention
  (`version_too_old` → client resyncs). New 409 `op_rejected {index, reason}`: the batch cannot apply after
  transform (target object deleted, source range of a move deleted…). Batches stay **atomic**.

### 3.2 Commit path

1. Read `base_rev` → `head`; load log entries `(base_rev, head]` (they are tiny, see §3.3).
2. Transform the batch op by op through each entry (`sheet::transform::through(op, &entry) -> Result<Vec<CellOp>, Drop>`).
3. Apply exactly as today (`ops::apply_in`, overlap checks, limits, inverses) on the **writer's** model
   advanced to `head` (§5.2). The inverse is computed **after** transform.
4. In the save transaction (row lock held): re-check `rev == head` (else loop to 1, max 3 tries, then 503
   `busy`), write content + doc as today, insert the log row, `pg_notify('sheets_ops', '{wb}:{seq}')`.
5. Answer the writer.

### 3.3 Op log

```sql
CREATE TABLE sheets.workbook_ops (
  workbook_id uuid NOT NULL REFERENCES sheets.workbooks(id) ON DELETE CASCADE,
  seq         bigint NOT NULL,              -- = workbooks.rev after the commit
  author      uuid NOT NULL,
  client      text NOT NULL, client_seq bigint NOT NULL,
  ops         jsonb NOT NULL,               -- transformed ops as applied
  inverse     jsonb NOT NULL,
  touched     jsonb NOT NULL,               -- {tab: [[r0,c0,r1,c1],…]} for undo checks
  created_at  timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (workbook_id, seq)
);
```

Retention: last 5,000 entries or 24 h per workbook, whichever is larger; pruned by a sweeper that claims each
workbook with `pg_try_advisory_xact_lock(hashtext('sheets.ops:' || id))` (S4 pattern). Doc-only writes
(`PUT`) also get a log row (`ops: [{op:"doc", …}]`) so the seq has no holes.

### 3.4 Doc edits become ops

`PUT …/sheets/{id}` cannot be transformed. In co-edit mode it answers 409 `coedit_active` while another stream
is open, and the client uses new ops instead: `tab_insert`, `tab_rename` (rewrites formulas as `store.rs:445`
does), `tab_delete`, `tab_move`, `tab_settings`. Rarely used doc fields (workbook name, refresh policy) stay
on `PUT` with a per-field merge.

## 4. Transform rules **[Proposal]**

Notation: incoming op **X** (made at `base_rev`) is transformed through committed op **Y**. Server order wins
ties: if X and Y insert at the same index, X lands **after** Y's lines.

| X \ Y | Y = cell write (`set`, `set_range`, `clear`, `format`, `set_style`, `borders`, `resize`) | Y = insert rows/cols `at, n` | Y = delete rows/cols `at..at+n` | Y = `move src→dst` | Y = merge / unmerge | Y = object op |
|---|---|---|---|---|---|---|
| **cell write** | No change. Same cell: last commit wins (LWW); the loser sees it flash with the winner's colour | Positions ≥ `at` shift by `n`; a range spanning `at` is **split** in two (values keep their rows) | Cells inside are **dropped** (reported in `dropped`); after it shift by −n; empty → no-op | Targets inside `src` follow to `dst` (Excel cut semantics) | Write into a hidden cell of a new merge → dropped ("merged by Lan") | Write with input into a new footprint → `op_rejected` `object_overlap` (existing 409 rule, `g2 plan` lines 48-52) |
| **formula input** in X | As above | Refs rewritten with `shift::rewrite(…, Edit::Insert)` exactly as stored formulas are | `Edit::Delete` → `#REF!` where the ref died | `Edit::Move` | — | Refs to a table column by name need no change |
| **insert** `at₂, n₂` | No change | `at₂ ≥ at` → `at₂+n` (tie: after) | `at₂` inside → clamps to `at`; after → `at₂−n` | — | Insert strictly inside a merge grows it (Excel) | Inside a table/pivot footprint → `op_rejected` (G2 rule) |
| **delete** `at₂..+n₂` | No change | Insert inside X's span: X **splits** so the inserted lines survive | Already-deleted lines removed from X; nothing left → no-op | Lines X deletes that hold `dst` take the moved cells (same as today) | Merge shrinks or disappears (G7a rule) | Delete that meets a table/pivot → `op_rejected` (G2 rule) |
| **copy / fill / move** | Source values are read **at apply time on the server** (current state), not at `base_rev` | `src`, `dst` shift/split as ranges | Any part of `src` deleted → `op_rejected` ("source rows were deleted"); `dst` clipped | `src` moved → follow | — | `dst` meets new footprint → `op_rejected` |
| **merge / unmerge** | Merge whose hidden cells became non-empty after `base_rev` → `op_rejected` (no silent data loss) | Range shifts/grows | Range shrinks; empty → no-op | Follows `src` | Overlapping merge → later one `op_rejected` | Across a footprint → `op_rejected` (G7a §12.3) |
| **object_insert / move / resize** | Footprint now meets filled cells → `op_rejected` | Anchor shifts (G2 T5 rule) | Chart anchor clamps (G2 rule); table/pivot anchor row deleted → `op_rejected` | — | Meets a merge → `op_rejected` | Same object deleted → no-op; overlapping footprints → later `op_rejected` |
| **object_update** (table sort/filter/columns, pivot/chart `viz`) | — | — | — | — | — | Same object updated after `base_rev` → `op_rejected` `object_changed` (the panel reloads); never a blind overwrite (D-C4) |
| **tab ops** | Ops on a deleted tab → dropped | — | — | — | — | Rename: ops carry tab **keys**, not names, so nothing changes |

Rules that hold everywhere:

- **Sort range** (if G6 adds it) is an *intent* op `sort_range {range, keys}`: sorted on the server at apply
  time over current values, so a concurrent write inside the range is sorted with the rest. Table sort/filter
  is `object_update` (shared, as in Google Sheets' sheet filter).
- **Pivot output** (G4) is derived by the server, never a client op; it is recomputed per viewer (§5).
- **`set_all`** is transformed like a cell write on its range; **`freeze`** is LWW.
- `transform::through` is a pure function in a new `sheet/transform.rs`; positions reuse `shift.rs` helpers.
  The frontend gets a TS twin limited to **index shifting** (`remapPosition`, no formula work) for overlays,
  tested against the same JSON fixtures as the Rust code.

## 5. Transport, catch-up, values per viewer **[Proposal]**

### 5.1 Channel: SSE + POST (D-C1)

- `GET …/sheets/{id}/stream?session=…&from=<rev>` → `text/event-stream`, `id` = seq, keep-alive 15 s, same
  shape as `egret-dbt/src/runs.rs:529-597`. Writes stay on `POST …/cells` (auth, PDP, limits, audit unchanged).
- Presence: `POST …/sheets/{id}/presence` `{tab, sel: [r0,c0,r1,c1], editing: bool}`, client throttle 5/s.
- Why not WebSocket: no WS route in the API today except the apps proxy; SSE works through the existing
  proxies/CSP, resumes with `Last-Event-ID`, and keeps every write on one audited endpoint. HTTP/2 removes the
  per-connection limit.

Events:

| event | data | to whom |
|---|---|---|
| `ops` | `{seq, author: {id, name, color}, tab, ops}` (transformed ops; inputs only) | every stream with read access |
| `values` | `{seq, cells: [{tab,r,c,v,fmt}], reload?}` computed **for this stream's viewer** | that stream only |
| `presence` | `{user, name, color, tab, sel, editing}` / `{user, left: true}` | every stream |
| `role` | `{can_write}` after a permission change | that stream |
| `resync` | `{reason}` (log too old, queue overflow) | that stream; client re-opens the tab |
| `revoked` | `{}` then close | that stream |

### 5.2 Per-viewer values

- Each stream task owns its viewer's cached model. On an `ops` event it **advances** the model
  (`ModelCache::advance(key, entry)`: apply the logged ops, re-run lift only for formulas that touch a data tab
  and changed), then diffs the visible window and sends `values`. Coalescing: if several seqs arrive while a
  recompute runs, the next run jumps to the latest seq (natural back-pressure).
- Today's cache misses on every rev (key has `rev`); `advance` keeps one model per viewer per workbook and
  re-keys it. On failure or eval timeout the stream sends `values {reload: true}`.
- The writer's POST answer keeps `changed` (computed for the writer), so the writer gets values without
  waiting for the stream.

### 5.3 Reconnect and catch-up

- Reconnect with `Last-Event-ID`: replay `ops` from the log, then one `values` for the current window.
  Older than retention → `resync`.
- Pending local batches keep their `base_rev`; they are re-sent after reconnect (idempotent by
  `client_seq`). If their base fell out of retention they become local copies (today's conflict-copy flow).

### 5.4 Multi-instance

- Commit → `pg_notify('sheets_ops', '{wb}:{seq}')` (payload ids only, < 8 KB limit). Every instance runs one
  `PgListener` (pattern `lineage_sweep.rs:604`), fans out to its local streams, which read the log row by
  `(wb, seq)`. A listener gap (reconnect) triggers a re-read from each stream's last seq.
- Presence: `pg_notify('sheets_presence', …)` with the small payload; kept in memory per instance with a 30 s
  expiry, never stored.
- Ordering needs no new lock: the workbook row lock already serialises commits; the log sweeper uses the
  advisory lock (§3.3).

### 5.5 Back-pressure

Per stream a bounded channel (256 events). Full → drop the stream with `resync`. Values recompute is
coalesced (§5.2). Per workbook ≤ 50 commits/s; per user ≤ 20 POST/s (429 `rate_limited`, client backs off).

## 6. Security rules **[Proposal]**

1. **The broadcast carries only what a reload would show that recipient.** `ops` contain stored inputs, styles,
   object definitions: the same bytes `GET` returns to anyone with read access. **No computed value, lifted
   value, masked column or row-policy result is ever broadcast.** Test: capture viewer B's raw stream and assert
   none of A's lifted values appear (e2e §9).
2. `copy/fill/move` source values are read on the server at apply time, as the **writer** (unchanged from today,
   `routes_cells.rs:342`). The resulting literals are stored inputs, readable by all as today. Pasting from a
   data tab remains governed by `sheets.paste_from_data` (advisory, as today).
3. **Values are computed only inside the recipient's stream, as the recipient, with the recipient's session
   pins** (`check_session`). The model is never shared across viewers.
4. **Errors are private.** `op_rejected`, `dropped` and eval errors go to the writer only. `ops` events carry
   no error text. Lift error text stays per viewer, as today.
5. **Presence** shows display name, colour, tab and a cell range only, to users who can open the workbook. No
   cell contents, no email.
6. **Revocation mid-session:** each stream re-checks the PDP every 30 s and on a share/grant change (a new `sheets_acl` notify, same
   pattern as the classification channel in `view_tags.rs:114-143`; no such channel exists for grants today). Read lost → `revoked` + close + drop the model. Write lost → `role
   {can_write:false}`; POST answers 403 anyway (checked per request today). Lifted values follow the viewer's new
   rights at the next recompute (the advanced model drops lifted values older than `DEFAULT_LIFT_TTL`).
7. Stream auth = the normal session cookie + the signed sheet session; the stream closes at session expiry (8 h,
   `session.rs:24`) with `resync`.
8. Audit stays per POST (`sheet.update`), plus `sheet.coedit_join` / `leave` (no per-presence audit).

## 7. Per-user undo **[Proposal]**

- Each client keeps its own stack of `{seq, inverse, redo}`; other users' ops never enter it.
- Undo = POST the stored `inverse` with `base_rev = seq` of the op it undoes; the server transforms it through
  everything after (same path as a late op).
- **A cell another user changed after `seq` is skipped** (kept as they left it): the server checks the log's
  `touched` ranges. The answer lists `dropped` and the client shows "1 cell kept because Lan changed it".
- Structural undo (re-insert deleted rows and their cells) transforms like any insert; if the target object or
  tab no longer exists the undo step is `op_rejected` and removed from the stack with a toast.
- Redo uses the inverse returned by the undo. The stack is cleared on `resync`/reload. Depth 100 (as today).

## 8. UX **[Proposal]**

- **Presence:** avatars (initials, colour) in the menu bar, max 5 + "+3". Each user gets one of 8 fixed colours
  (hash of user id within the workbook, collisions shifted). Their selection: 2 px outline in their colour plus a
  name tag on the active cell (fades after 3 s idle). Editing a cell → dashed outline. Sheet tabs show a dot for
  tabs others are on. Viewers appear too, with "viewing".
- **Same cell LWW:** when a remote write overwrites the cell you just wrote, the cell flashes in the other
  user's colour and the status bar says "Lan changed C4". While you are typing in a cell someone else changes,
  your editor keeps your text; their value appears behind it and Enter wins (LWW).
- **Pending edits:** your unacknowledged cells render normally; a small spinner shows in the status bar after
  500 ms; `dropped`/`op_rejected` → toast naming the reason and the other user.
- **Offline:** banner "Offline — your changes will be sent when you reconnect" after 5 s; edits keep queueing
  in memory (max 2,000 ops, then read-only). Back online → re-send. `version_too_old` → today's conflict-copy
  flow ("N unsaved entries are kept for you to copy", `SheetOpsBanner.tsx:35`).
- **Lost write access:** grid turns read-only with a banner; pending edits become local copies.

## 9. Limits **[Proposal]**

| Limit | Value | Over it |
|---|---|---|
| Concurrent editors per workbook | 20 (`sheets.coedit_max_editors`) | Extra users open read-only "20 people are editing" |
| Streams per workbook (incl. viewers) | 100 | Later viewers poll on `values` reload every 10 s |
| Ops per batch / cells touched | 500 / 100,000 (unchanged) | 400 / 413 as today |
| Commits per workbook | 50/s | 429 |
| Presence updates | 5/s per user client-side, 20/s server cap | dropped silently |
| `ops` event payload | 256 KB | event carries `{seq, reload_ranges}`; clients re-fetch those windows |
| Changed cells in `values` | 20,000 (`RELOAD_OVER`) | `reload: true` |
| Op log retention | 5,000 entries or 24 h | `version_too_old` / `resync` |

**Versions:** today's coalescing is per author (`store.rs:805-813`); interleaved authors would create a version
row per alternation and burn the 200-row retention in minutes. In co-edit mode coalesce per **workbook** in a
60 s window and store `authors[]` on the version row.

**S5 migration:** workspace setting `sheets.coedit = off | on`. `off` keeps S5's single-editor lease, "Ask to
edit" and "Take over". `on` ignores the lease (the lease table stays) and hides those buttons; comments and
mentions are unchanged. **S5's near-live view should be built on this same SSE stream** (`ops` + `values`
events, read-only clients), so co-editing reuses it (D-C9). First release ships `off` by default, then `on`
after a soak week.

## 10. Slices **[Proposal]**

Sizes: S ≈ 1–2 bot-days, M ≈ 3–5, L ≈ 6–10. One Rust build at a time.

| Slice | Content | Owner | Size | Depends on |
|---|---|---|---|---|
| **C0** | Contract: OpenAPI for `base_rev`, `applied/dropped`, `op_rejected`, `version_too_old`, stream events, presence, tab ops; migration for `workbook_ops` | Lead + Backend (Sonnet) | S | G6 merged, S5 stream (if D-C9) |
| **C1** | `sheet/transform.rs`: all §4 rules + seeded fuzz (§11) + JSON fixtures | Backend (Sonnet) | L | C0 |
| **C2** | Commit path: op log, idempotency, retry loop, notify, sweeper with advisory lock, version coalescing per workbook | Backend (Sonnet; migration) | M | C0, C1 |
| **C3** | Tab/doc edits as ops; `PUT` → 409 `coedit_active` | Backend DS | M | C2 |
| **C4** | Stream: SSE, `PgListener` fan-out, catch-up, back-pressure, PDP re-check, revocation, presence relay | Backend (Sonnet; security) | M (S if S5 built the stream) | C2 |
| **C5** | `ModelCache::advance`, per-viewer `values` with coalescing, lift reuse | Backend (Sonnet; perf) | M | C2, C4 |
| **C6** | Server undo support: `touched` check, skip cells changed by others | Backend DS | S | C2 |
| **C7** | Frontend op queue: `base_rev`, `client_seq`, apply remote `ops`, overlay + `remapPosition` (fixtures from C1), `values`, per-user undo | Frontend (Sonnet) | L | C0; real stack after C4 |
| **C8** | Presence UI, offline/lost-access/conflict UX, settings toggle | Frontend DS | M | C7 |
| **C9** | Two-browser e2e, security stream capture, load test (20 editors), docs (`egret-data/docs` Platform → Sheets) + screenshots | QA + Frontend DS | M | C5, C8 |

Order: C0 → C1 → C2 → {C3, C4, C6 ‖ C7} → C5 → C8 → C9.
Effort ≈ 36–44 bot-days. Calendar ≈ **3–4 weeks** with 2 backend + 1–2 frontend bots in parallel; ≈ 3 weeks if
S5 already ships the SSE stream. This is above the rough 2–3 weeks: C1 (transform + fuzz) and C5 (per-viewer
advance) are the long poles.

## 11. Test strategy **[Proposal]**

- **Transform unit tests:** one test per cell of the §4 table, both orders, with formula refs, merges and
  anchors.
- **Deterministic concurrent fuzz** (`sheet/transform.rs` tests): seed from `SHEETS_FUZZ_SEED` (CI: 3 fixed seeds
  × 2,000 rounds; nightly: random seed, printed on failure). K = 2–5 simulated clients make random ops on stale
  snapshots; a simulated server commits them in a random order. Invariants:
  1. every client that replays the log reaches the **same content hash** as the server;
  2. a cell write whose row/col survived ends at the remapped position with its input; refs evaluate the same as
     a hand-written sequential oracle (IronCalc);
  3. no footprint overlaps, no merge overlaps, no input under a footprint;
  4. per-user undo of all of user U's ops leaves every cell last written by others unchanged;
  5. TS `remapPosition` equals Rust on every generated (op, position) pair (fixtures exported by the fuzz).
- **Backend integration (real Postgres):** two instances, one notify bus; kill the listener mid-stream → no
  missed seq; idempotent retry; `version_too_old`; revocation closes the stream within 30 s.
- **Real-stack e2e (Playwright, two browser contexts):** A types, B sees it < 1 s; A inserts rows while B types
  below → B's value lands shifted; same-cell LWW flash; per-user undo skips B's cell; B (row policy) and A
  (full) read the same `=SUM(Orders[Revenue])` differently and **B's raw stream contains no A value**; owner
  revokes B → banner < 30 s; offline/online re-send.
- **Load:** 20 editors × 5 batches/s for 5 min on one workbook: p95 commit < 150 ms, p95 remote visible < 1 s,
  no `resync` under normal load.

## 12. Open decisions (recommended default first)

| # | Decision | Default | Alternative |
|---|---|---|---|
| D-C1 | Transport | **SSE stream + POST writes** | WebSocket for both |
| D-C2 | Same-cell conflict | **Last commit wins + flash with the other user's colour** | Ask the user / keep both |
| D-C3 | Batch atomicity after transform | **Atomic: whole batch rejected on `op_rejected`; ops that became no-ops are just `dropped`** | Partial apply |
| D-C4 | Concurrent `object_update` (table filters, chart settings) | **Later one rejected, panel reloads** | Field-level merge |
| D-C5 | Undo over another user's change | **Skip that cell and say so** | Overwrite it (Excel-like single-user feel) |
| D-C6 | Offline queue | **In memory only (lost on tab close; warn on close)** | Persist in IndexedDB |
| D-C7 | Max editors | **20 editors, 100 streams per workbook** | 50 / 200 |
| D-C8 | Storage | **Keep writing full tab content per batch + op log (proven path); add snapshot compaction only if p95 misses the target** | Op log as primary record with periodic snapshots |
| D-C9 | S5 live view | **Build it on this SSE stream now** (saves ~1 week later) | S5 polls, co-edit builds the stream |
| D-C10 | Rollout | **`sheets.coedit = off` by default for one release, then `on`** | `on` from day one |
| D-C11 | Doc-level `PUT` in co-edit mode | **409 `coedit_active` while others are connected; tab edits become ops** | Keep `PUT` with last-writer-wins |
| D-C12 | Version history | **Coalesce per workbook per 60 s, `authors[]` on the row** | One version per author run |

## 13. Risks

- **Per-viewer recompute cost** with many viewers and heavy lifts: mitigated by `advance`, coalescing and
  the stream cap; measured in C9 load test.
- **Transform correctness** across merges, objects and formulas: fuzz with a sequential oracle; atomic rejection
  instead of guessing.
- **Version table growth** if coalescing per workbook is not done (D-C12).
- **S5 built without the stream** would cost a rewrite of its live view (D-C9).
