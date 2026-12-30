// Co-editing T13: the write queue and the overlay of my unanswered edits for one sheet tab.
//
// The screen is the server's cells in the layout of rev `coordRev`, plus my unanswered edits. `coordRev` advances only when
// the line steps of an `edits` event (mine too) have been applied to the shown cells, so `base_rev` of new work is the layout
// the person really typed on. An op is sent exactly as made, with that `base_rev`: the server moves it (and rewrites its
// formulas); here only what is shown moves. A write's overlay clears on the first successful read that started after its
// answer; rows that read did not cover are forgotten, so the grid reads them again. One request is in flight at a time.

import { ApiError } from "@/api/client";
import type { ApplyOpsRequest, CellRange, EditsEvent, OpRejected, Person, ResyncEvent, ResyncReason, WireStep } from "@/api/generated/model";
import { copyTextOf, describeOps } from "../collab/reapply";
import type { ApplyOpsResponse, CellOp } from "../grid/sheet/types";
import { NotSent, sheetOpsErrorText } from "../grid/sheet/sheetOpsErrors";
import { cellName } from "../grid/theme/sheetTheme";
import type { KeptRow, KeptView, SheetOpsProblem } from "../grid/sheet/useSheetOps";
import {
  COEDIT_SENTENCES,
  cellsOfOps,
  droppedText,
  opRejectedText,
  remapCells,
  whoName,
  type OverlayCell,
} from "./overlay";
import { hashPresenceColor } from "./presenceStore";
import { isSheetOp } from "./docOps";
import type { StepStore } from "../doc/stepStore";
import { CoeditUndo, type CoeditStep, type HistorySide } from "./undo";
import { loadCoeditUnsent, saveCoeditUnsent } from "../collab/unsentStore";
import { isSignedOut, onSignOut } from "../collab/signOutSync";

/** `POST …/tabs/{tab}/cells` takes at most 500 ops. */
export const COEDIT_MAX_OPS = 500;
/** And at most this many cells. */
export const COEDIT_MAX_CELLS = 100_000;
/** How long an offline write waits before the banner says so. */
export const COEDIT_OFFLINE_MS = 5_000;
/** While offline, at most this many ops wait in memory; more typing is read-only until the queue drains. */
export const COEDIT_OFFLINE_MAX_OPS = 2_000;
/** Pauses between tries of a write or a read that did not get through; the last one repeats. */
export const COEDIT_RETRY_MS = [1_000, 2_000, 4_000, 8_000, 16_000, 30_000];
/** How long "Lan changed C4" stays. */
export const COEDIT_NOTICE_MS = 10_000;
/** How long an answer waits for the events before it (they carry the line moves) until the tab is opened again. */
export const COEDIT_EVENT_WAIT_MS = 3_000;
export const COEDIT_READ_FAILED_TEXT = "The sheet could not be refreshed. Trying again.";

type Rows = { from: number; to: number };
const ALL_ROWS: Rows = { from: 0, to: Number.MAX_SAFE_INTEGER };

export interface CoeditFlash {
  tab: string;
  r: number;
  c: number;
  /** One of 8 colours (0..7), the person's presence colour. */
  color: number;
  who: string;
}

export interface CoeditSnapshot {
  pending: number;
  problem: SheetOpsProblem | null;
  kept: KeptView | null;
  refusal: string | null;
  notice: string | null;
  flash: CoeditFlash | null;
  busy: boolean;
  offline: boolean;
  /** The latest revision the server's cells are known to be at (or the last one asked for). */
  rev: number;
  /** Something typed is not saved yet: leaving the page would lose it. */
  unsent: boolean;
  /** The sheet is read-only while this sentence stands (offline backlog full, 20 editors, lost write access). */
  readOnly: string | null;
  /** The stored copy could not hold everything: the rest is only in this tab. */
  storeTrimmed: boolean;
  /** The stack holds only my own cell steps; undoing the newest is possible, also while it waits for its answer. */
  canUndo: boolean;
  canRedo: boolean;
}

export interface CoeditHost {
  tab: string;
  client: string;
  session: string | null;
  /** Who is signed in and the workbook, to keep unsent work and kept text across a reload. */
  user?: string | null;
  workbookId?: string;
  /** The sheet's name now, stored with what waits so a deleted sheet is known by its name. */
  tabName?: () => string | undefined;
  /** Workbook rev when the tab opened. */
  initialRev: number;
  refreshMinMs?: number;
  /** The shared undo stack of the screen (holds only cell steps while edited together). */
  steps?: StepStore;
  /** POST one request; throws an ApiError on a refusal. `tab` overrides the path's tab for a step made on another sheet. */
  send: (body: ApplyOpsRequest, headers: Record<string, string>, tab?: string) => Promise<ApplyOpsResponse>;
  /** Reads the visible rows into the source; resolves with the rev they are at, when known. */
  read: () => Promise<number | void>;
  /** Sets the pending cells the source shows (the whole overlay). */
  setOverlay: (cells: OverlayCell[]) => void;
  /** Pending cells that a cut moved to another sheet, by that sheet's tab. */
  setOverlays?: (others: Record<string, OverlayCell[]>) => void;
  /** Moves the shown cells by the `lines` and `moved` steps of a write. */
  applySteps?: (steps: readonly WireStep[]) => void;
  /** The rows `read` is about to cover (inclusive). */
  readWindow?: () => Rows | null;
  /** Rows whose cells may have changed and that the last read did not cover. */
  invalidate?: (rows: Rows[], covered: Rows | null) => void;
  /** Takes a reply's sizes, merges, pivots and formats, once the screen has that write's layout. */
  applyShape?: (reply: ApplyOpsResponse, ops: CellOp[]) => void;
  /** The layout of the screen is now that of `rev` (where the event stream goes on from). */
  onLayoutRev?: (rev: number) => void;
  onRev?: (rev: number) => void;
  onReply?: (reply: ApplyOpsResponse) => void;
  onObjects?: (rev: number, changed: NonNullable<ApplyOpsResponse["objects"]>) => void;
  onExtracts?: (reply: ApplyOpsResponse) => void;
  /** Opens the tab and workbook again; resolves with a rev the new cells are at least at. */
  onReload?: () => void | Promise<number | null | void>;
  /** A document change (a sheet op answer or another person's `Doc` step): read the workbook document again. */
  onWorkbookReload?: () => void | Promise<void>;
  now?: () => number;
}

interface Work {
  id: number;
  kind: "edit" | "ask" | "once" | "change" | "undo" | "redo";
  ops: CellOp[];
  /** The layout the ops were made on, sent as `base_rev`; raised only for the parts after a line op of the same batch. */
  baseRev: number;
  /** The parts of one submit or ask (0: none): later parts follow the answer of a part that moved lines, and all are one step for undo. */
  group: number;
  /** The sheet path for the request when it is not the open tab (a step from another sheet, being undone here). */
  tab?: string;
  /** The stack step an undo or redo takes back. */
  historyStep?: CoeditStep;
  state: "queued" | "inflight" | "answered";
  make: (() => CellOp[]) | null;
  made: boolean;
  requestId: string | null;
  answerRev: number | null;
  answer: ApplyOpsResponse | null;
  /** The cells that show typed text, at their place on the screen now. */
  cells: OverlayCell[];
  /** The tab was opened again under it: where its cells are now is not known once the server has it. */
  stale?: boolean;
  done: (reply: ApplyOpsResponse | null) => void;
  fail: (error: unknown) => void;
}

let nextId = 0;
let nextGroup = 0;
function newWriteId(): string {
  if (typeof crypto !== "undefined" && typeof crypto.randomUUID === "function") return crypto.randomUUID();
  const hex = () => Math.floor(Math.random() * 0x10000).toString(16).padStart(4, "0");
  return `${hex()}${hex()}-${hex()}-4${hex().slice(1)}-8${hex().slice(1)}-${hex()}${hex()}${hex()}`;
}

function isApiError(error: unknown, status: number, code?: string): error is ApiError {
  return error instanceof ApiError && error.status === status && (code === undefined || error.code === code);
}

function areaOf(range: CellRange): number {
  return (Math.abs(range.r1 - range.r0) + 1) * (Math.abs(range.c1 - range.c0) + 1);
}

/** The cells an op counts for against the request limit. */
function cellsCovered(op: CellOp): number {
  if (op.op === "set") return 1;
  if (op.op === "set_range") return op.inputs.reduce((n, row) => n + row.length, 0);
  return "range" in op && op.range != null ? areaOf(op.range as CellRange) : 0;
}

/** `ops` as requests within both limits, in order. A `set_range` over the cell limit is cut between its rows. */
export function splitOps(ops: readonly CellOp[]): CellOp[][] {
  const pieces = ops.flatMap((op): CellOp[] => {
    if (op.op !== "set_range" || cellsCovered(op) <= COEDIT_MAX_CELLS) return [op];
    const widest = op.inputs.reduce((n, row) => Math.max(n, row.length), 1);
    const step = Math.max(1, Math.floor(COEDIT_MAX_CELLS / widest));
    const out: CellOp[] = [];
    for (let i = 0; i < op.inputs.length; i += step) out.push({ ...op, r: op.r + i, inputs: op.inputs.slice(i, i + step) });
    return out;
  });
  const chunks: CellOp[][] = [];
  let chunk: CellOp[] = [];
  let cells = 0;
  for (const op of pieces) {
    const n = cellsCovered(op);
    if (chunk.length > 0 && (chunk.length === COEDIT_MAX_OPS || cells + n > COEDIT_MAX_CELLS)) {
      chunks.push(chunk);
      chunk = [];
      cells = 0;
    }
    chunk.push(op);
    cells += n;
  }
  if (chunk.length > 0) chunks.push(chunk);
  return chunks;
}

const movesCells = (op: CellOp): boolean =>
  op.op === "insert_rows" || op.op === "delete_rows" || op.op === "insert_cols" || op.op === "delete_cols" || op.op === "move";

function errorDetails<T>(error: unknown): T | null {
  const details = (error as { body?: { details?: unknown } | null } | null)?.body?.details;
  return typeof details === "object" && details !== null ? (details as T) : null;
}

/** A kept list for typed ops that did not send, for the banner to copy. */
export function keptFor(ops: readonly CellOp[], why: string | null): KeptView | null {
  if (ops.length === 0) return null;
  const rows: KeptRow[] = describeOps([...ops]).map(row => ({ ...row, now: "" }));
  return {
    rows,
    total: ops.reduce((n, op) => n + (op.op === "set_range" ? op.inputs.reduce((m, row) => m + row.length, 0) : 1), 0),
    copyText: copyTextOf(ops),
    canReapply: false,
    why,
  };
}

/**
 * One sheet tab's co-edit queue. It knows no React: `useCoedit` binds it to the hook and
 * `SheetCellSource`; the tests drive it with a fake host and the mock server drives the app.
 */
export class CoeditController {
  private readonly host: CoeditHost;
  private readonly listeners = new Set<() => void>();
  private queue: Work[] = [];
  private answered: Work[] = [];
  private busy = false;
  private disposed = false;
  private fatal = false;
  private offline = false;
  private rev: number;
  private latestRev: number;
  /** The rev whose layout the screen has. */
  private coordRev: number;
  private refreshMinMs: number;
  private problem: SheetOpsProblem | null = null;
  /** Whether `problem` is one that goes away by itself once the write or the read gets through. */
  private waiting: "write" | "read" | "full" | null = null;
  private keptOps: CellOp[] = [];
  private keptWhy: string | null = null;
  private refusal: string | null = null;
  private notice: string | null = null;
  private flash: CoeditFlash | null = null;
  private noticeTimer: ReturnType<typeof setTimeout> | null = null;
  private retryTimer: ReturnType<typeof setTimeout> | null = null;
  private writeFailures = 0;
  private readFailures = 0;
  private eventTimer: ReturnType<typeof setTimeout> | null = null;
  /** Replies whose layout the screen does not have yet. */
  private replies: { reply: ApplyOpsResponse; ops: CellOp[] }[] = [];
  /** Rows that may hold old cells, to forget where the next read does not cover them. */
  private dirty: Rows[] = [];
  /** Goes up each time the screen's layout changes: a read started before is for another layout. */
  private layoutSeq = 0;
  private myCells: { r: number; c: number; tab?: string }[] = [];
  private readTimer: ReturnType<typeof setTimeout> | null = null;
  private readWanted: "answer" | "event" | "resync" | null = null;
  private readBusy = false;
  private lastReadAt: number | null = null;
  private snap: CoeditSnapshot;
  private waiters: (() => void)[] = [];
  private readonly history: CoeditUndo;
  private offlineTimer: ReturnType<typeof setTimeout> | null = null;
  /** Offline since the first failure, until a write gets through: the 5 s sentence waits on this, not on one attempt. */
  private offlineWait = false;
  private storeTrimmed = false;
  private tabName: string | null = null;
  private full = false;
  private readOnly: { kind: "offline" | "full" | "lost"; sentence: string } | null = null;
  private persistQueued = false;
  private readonly unsubscribeSignOut: () => void;
  private drained = false;
  private draining = false;
  private pumpWaiter: (() => void) | null = null;

  constructor(host: CoeditHost) {
    this.host = host;
    this.history = new CoeditUndo(host.steps);
    this.unsubscribeSignOut = onSignOut(() => this.clearKeptOnSignOut());
    this.rev = host.initialRev;
    this.latestRev = host.initialRev;
    this.coordRev = host.initialRev;
    this.refreshMinMs = host.refreshMinMs ?? 250;
    this.restore();
    // What a reload kept is shown in its cells while it waits.
    if (this.queue.length > 0) this.recomputeOverlay();
    this.snap = this.build();
    if (this.queue.length > 0) void this.pump();
  }

  /** A reload kept this tab's unsent writes and kept text: send them again, with the write id and base they had. */
  private restore(): void {
    const user = this.host.user;
    const wb = this.host.workbookId;
    if (user == null || user === "" || wb == null || wb === "") return;
    const saved = loadCoeditUnsent(user, wb, this.host.tab);
    if (saved === null) return;
    if (saved.name !== undefined) this.tabName = saved.name;
    if (saved.kept !== undefined) {
      this.keptOps = [...saved.kept.ops];
      this.keptWhy = saved.kept.why;
    }
    for (const write of saved.writes) {
      if (write.ops.length === 0) continue;
      // Text typed before this module loaded was stored unsplit; only a write within the limits can have been sent.
      splitOps(write.ops).forEach((ops, i) => {
        const work = this.work("edit", ops, () => undefined, () => undefined, null);
        work.baseRev = write.baseRev;
        if (i === 0 && write.writeId !== null) work.requestId = write.writeId;
        if (write.tab != null) work.tab = write.tab;
        this.queue.push(work);
      });
    }
  }

  // --- store -------------------------------------------------------------------------------------------------------------

  subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  };

  getSnapshot = (): CoeditSnapshot => this.snap;

  private build(): CoeditSnapshot {
    return {
      pending: this.queue.length + (this.busy && this.queue.length === 0 ? 1 : 0),
      problem: this.problem,
      kept: keptFor(this.keptOps, this.keptWhy),
      refusal: this.refusal,
      notice: this.notice,
      flash: this.flash,
      busy: this.busy,
      offline: this.offline,
      rev: this.rev,
      unsent: this.queue.length > 0 || this.keptOps.length > 0,
      readOnly: this.readOnly?.sentence ?? null,
      storeTrimmed: this.storeTrimmed,
      canUndo: this.canUndoNow(),
      canRedo: this.history.canRedo(),
    };
  }

  private notify(): void {
    this.snap = this.build();
    for (const listener of [...this.listeners]) listener();
  }

  private pendingOwnWrites(): number {
    return this.queue.filter(w => w.kind === "edit" || w.kind === "ask" || w.kind === "once" || w.kind === "change").length;
  }

  private canUndoNow(): boolean {
    return this.history.canUndo() || this.pendingOwnWrites() > 0;
  }

  undoTop(): number | undefined {
    return this.pendingOwnWrites() > 0 ? Infinity : this.history.undoTop();
  }

  get currentRev(): number {
    return this.rev;
  }

  setRefreshMinMs(ms: number): void {
    if (Number.isFinite(ms) && ms > 0) this.refreshMinMs = ms;
  }

  dispose(): void {
    if (this.disposed) return;
    this.disposed = true;
    this.unsubscribeSignOut();
    for (const timer of [this.readTimer, this.retryTimer, this.noticeTimer, this.eventTimer, this.offlineTimer]) if (timer !== null) clearTimeout(timer);
    this.readTimer = this.retryTimer = this.noticeTimer = this.eventTimer = this.offlineTimer = null;
    this.persistQueued = false;
    for (const resolve of this.waiters.splice(0)) resolve();
  }

  // --- writing -----------------------------------------------------------------------------------------------------------

  /** Sends `ops` as batches within the request limits, one request at a time, in order. Resolves when they are answered or refused. */
  submit(ops: CellOp[], writeId?: string, typedRev?: number): Promise<void> {
    if (ops.length === 0) return Promise.resolve();
    if (this.readOnly !== null) {
      // The offline backlog is full: what is typed now is listed for the person to copy, not dropped.
      if (this.readOnly.kind === "offline") this.keepOps(ops, COEDIT_SENTENCES.offline);
      return Promise.resolve();
    }
    if (this.fatal) {
      // Nothing is sent until Reload: what is typed now is kept with the rest, not left waiting.
      this.keptOps = [...this.keptOps, ...ops];
      this.persist();
      this.notify();
      return Promise.resolve();
    }
    let send = ops;
    if (this.offline || this.offlineWait) {
      const room = COEDIT_OFFLINE_MAX_OPS - this.queuedOps();
      if (room <= 0) {
        this.keepOps(ops, COEDIT_SENTENCES.offline);
        this.setOfflineReadOnly();
        return Promise.resolve();
      }
      if (send.length > room) {
        this.keepOps(send.slice(room), COEDIT_SENTENCES.offline);
        send = send.slice(0, room);
      }
    }
    const chunks = splitOps(send);
    const group = ++nextGroup;
    let left = chunks.length;
    const done = new Promise<void>(resolve => {
      const settle = () => {
        left -= 1;
        if (left === 0) resolve();
      };
      chunks.forEach((chunk, i) => {
        const work = this.work("edit", chunk, settle, () => settle(), null, group);
        // Typed before the screen knew the workbook is edited together: sent on the revision it was typed on.
        if (typedRev !== undefined && Number.isFinite(typedRev) && typedRev > 0) work.baseRev = typedRev;
        // Sent once before, by another queue: the same id, so a write that landed is not applied twice.
        if (i === 0 && writeId !== undefined) work.requestId = writeId;
        this.queue.push(work);
      });
      this.recomputeOverlay();
      if (this.offline || this.offlineWait) {
        if (this.queuedOps() >= COEDIT_OFFLINE_MAX_OPS) this.setOfflineReadOnly();
      }
      this.persistSoon();
      this.notify();
      void this.pump();
    });
    return done;
  }

  /** One batch as one write step, made when its turn comes (a dialog or menu that keeps what it asks for). */
  ask(make: () => CellOp[]): Promise<void> {
    if (this.readOnly !== null) return Promise.reject(new ApiError(409, this.readOnly.sentence, "coedit_readonly"));
    if (this.fatal) return Promise.reject(this.stopped());
    return new Promise<void>((resolve, reject) => {
      const work = this.work("ask", [], () => resolve(), reject, make, ++nextGroup);
      this.queue.push(work);
      this.persistSoon();
      this.notify();
      void this.pump();
    });
  }

  /** One request that finds its ops at once (an extract op or an object change); a refusal rejects to its caller. */
  once(ops: CellOp[]): Promise<ApplyOpsResponse> {
    return this.sendNow("once", ops);
  }

  change(ops: CellOp[]): Promise<ApplyOpsResponse> {
    return this.sendNow("change", ops);
  }

  /** Takes back my newest write with `undo: true` and the rev that write was made at. */
  undo(): Promise<void> {
    return this.enqueueHistory("undo");
  }

  /** Puts back what the newest undo took back, with the undo write's rev. */
  redo(): Promise<void> {
    return this.enqueueHistory("redo");
  }

  private queuedOps(): number {
    return this.queue.reduce((n, work) => n + work.ops.length, 0);
  }

  private setOfflineReadOnly(): void {
    if (this.readOnly?.kind === "offline") return;
    this.readOnly = { kind: "offline", sentence: COEDIT_SENTENCES.offline };
    this.notify();
  }

  private enqueueHistory(side: HistorySide): Promise<void> {
    if (this.fatal || this.readOnly !== null) return Promise.resolve();
    return new Promise<void>(resolve => {
      const work = this.work(side, [], () => resolve(), () => resolve(), null);
      this.queue.push(work);
      this.notify();
      void this.pump();
    });
  }

  private stopped(): ApiError {
    return new ApiError(409, this.keptWhy ?? "Reload the sheet first.", "coedit_stopped");
  }

  private sendNow(kind: "once" | "change", ops: CellOp[]): Promise<ApplyOpsResponse> {
    if (this.readOnly !== null) return Promise.reject(new ApiError(409, this.readOnly.sentence, "coedit_readonly"));
    if (this.fatal) return Promise.reject(this.stopped());
    return new Promise<ApplyOpsResponse>((resolve, reject) => {
      const work = this.work(kind, ops, reply => {
        if (reply === null) reject(new NotSent());
        else resolve(reply);
      }, reject, null);
      this.queue.push(work);
      this.persistSoon();
      this.notify();
      void this.pump();
    });
  }

  private work(kind: Work["kind"], ops: CellOp[], done: (reply: ApplyOpsResponse | null) => void, fail: (error: unknown) => void, make: (() => CellOp[]) | null, group = 0): Work {
    return {
      id: ++nextId,
      kind,
      ops,
      baseRev: this.coordRev,
      group,
      state: "queued",
      make,
      made: make === null,
      requestId: newWriteId(),
      answerRev: null,
      answer: null,
      cells: cellsOfOps(ops, this.host.tab),
      done,
      fail,
    };
  }

  private async pump(): Promise<void> {
    if (this.busy || this.disposed || this.offline || this.full || this.fatal) return;
    this.busy = true;
    try {
      while (this.queue.length > 0 && !this.fatal && !this.disposed && !this.draining) {
        const work = this.queue[0]!;
        if (work.make !== null && !work.made) {
          try {
            const [first = [], ...rest] = splitOps(work.make());
            work.ops = first;
            work.made = true;
            work.cells = cellsOfOps(first, this.host.tab);
            this.queueRest(work, rest);
          } catch (error) {
            this.queue.shift();
            work.fail(error);
            continue;
          }
          if (work.ops.length === 0) {
            this.queue.shift();
            work.done(null);
            continue;
          }
          this.recomputeOverlay();
          this.notify();
        }
        if (work.kind === "undo" || work.kind === "redo") {
          if (work.historyStep === undefined) {
            const step = this.history.peek(work.kind);
            if (step === null || step.kind !== "cells") {
              this.queue.shift();
              work.done(null);
              continue;
            }
            work.historyStep = step;
            work.ops = work.kind === "undo" ? step.undo : step.redo;
            work.baseRev = step.rev ?? this.rev;
            work.tab = work.ops.some(isSheetOp) ? this.host.tab : (step.tab ?? this.host.tab);
          }
        }
        if (work.requestId === null) work.requestId = newWriteId();
        work.state = "inflight";
        // Its write id is in the copy before the request goes out: a reload retries the same write.
        this.persist();
        const body: ApplyOpsRequest = {
          session: this.host.session,
          ops: work.ops,
          base_rev: work.baseRev,
          client: this.host.client,
          ...(work.kind === "undo" || work.kind === "redo" ? { undo: true } : {}),
        };
        try {
          const reply = await this.host.send(body, { "Content-Type": "application/json", "X-Egret-Sheet-Write": work.requestId }, work.tab);
          // The screen is gone (closed, signed out, access lost): stop at once.
          if (this.disposed) return;
          this.queue.shift();
          // The next parts of a split batch hold the layout after this part: once it moved lines they must not be
          // rebased through it again, so they go on the revision its answer names.
          if (work.group !== 0 && work.ops.some(movesCells)) {
            for (const next of this.queue) if (next.group === work.group) next.baseRev = Math.max(next.baseRev, reply.rev);
          }
          this.writeFailures = 0;
          this.offline = false;
          this.offlineWait = false;
          if (this.offlineTimer !== null) {
            clearTimeout(this.offlineTimer);
            this.offlineTimer = null;
          }
          if (this.readOnly?.kind === "offline") this.readOnly = null;
          if (this.readOnly?.kind === "full") {
            this.readOnly = null;
            this.full = false;
          }
          if (this.waiting === "write" || this.waiting === "full") this.clearProblem();
          if (work.kind === "undo" || work.kind === "redo") this.crossHistory(work, reply);
          else this.history.push(work.ops, reply, work.tab ?? this.host.tab, work.group === 0 ? undefined : work.group);
          this.onAnswered(work, reply);
          work.done(reply);
          this.persist();
        } catch (error) {
          if (this.disposed) return;
          const outcome = this.onFailed(work, error);
          if (outcome === "stop") break;
        }
        this.notify();
      }
    } finally {
      this.busy = false;
      if (this.fatal || this.offline || this.full) this.finishStopped();
      // A read held back while my write was on its way goes now that none is.
      if (this.readWanted !== null && !this.draining) this.scheduleRead();
      const waiter = this.pumpWaiter;
      this.pumpWaiter = null;
      waiter?.();
    }
  }

  /** The further requests of one `ask`: its caller hears when the last one is answered. */
  private queueRest(head: Work, rest: CellOp[][]): void {
    if (rest.length === 0) return;
    if (head.group === 0) head.group = ++nextGroup;
    const { done, fail } = head;
    head.done = () => undefined;
    const more = rest.map((ops, i) => {
      const work = this.work(head.kind, ops, i === rest.length - 1 ? done : () => undefined, fail, null, head.group);
      work.baseRev = head.baseRev;
      return work;
    });
    this.queue.splice(1, 0, ...more);
  }

  private crossHistory(work: Work, reply: ApplyOpsResponse): void {
    if (work.historyStep === undefined || (work.kind !== "undo" && work.kind !== "redo")) return;
    const { group } = work.historyStep;
    this.history.cross(work.kind, work.ops, reply, work.tab ?? this.host.tab);
    work.historyStep = undefined;
    // The rest of a split change goes next, before anything queued after this.
    if (group !== undefined && this.history.peek(work.kind)?.group === group) {
      this.queue.unshift(this.work(work.kind, [], () => undefined, () => undefined, null));
    }
  }

  /**
   * A write the server did not take is no step. An undo pressed while it was on its way was meant for it, so it goes too
   * (and the redo that followed): it must not take back the step before.
   */
  private dropUndoOfRefused(work: Work): void {
    if (work.kind === "undo" || work.kind === "redo") return;
    for (const side of ["undo", "redo"] as const) {
      if (this.queue[0]?.kind !== side) return;
      this.queue.shift()?.done(null);
    }
  }

  private dropHistory(work: Work): void {
    if (work.kind === "undo" || work.kind === "redo") this.history.drop(work.kind);
    work.historyStep = undefined;
  }

  /** Handles a failed request: returns `continue` when the queue goes on, `stop` when it waits or ends. */
  private onFailed(work: Work, error: unknown): "continue" | "stop" {
    if (isApiError(error, 409, "op_rejected")) {
      const details = errorDetails<OpRejected>(error);
      const said = opRejectedText(details);
      this.queue.shift();
      if (work.kind === "undo" || work.kind === "redo") {
        this.dropHistory(work);
        this.say(said);
        work.done(null);
      } else if (work.kind === "edit") {
        this.refusal = said;
        this.keptOps = [...this.keptOps, ...work.ops];
        this.keptWhy = "Someone else changed this first. Copy the text and enter it again.";
        work.done(null);
      } else {
        work.fail(new ApiError(error.status, said, error.code, error.body, error.requestId));
      }
      this.dropUndoOfRefused(work);
      this.afterRefusal();
      return "continue";
    }
    if (isApiError(error, 409, "object_overlap")) {
      const said = sheetOpsErrorText(error, "This change does not fit where it was made, so it was not saved.");
      this.queue.shift();
      if (work.kind === "undo" || work.kind === "redo") {
        this.dropHistory(work);
        this.say(/[.!?]$/.test(said) ? said : `${said}.`);
        work.done(null);
      } else if (work.kind === "edit") {
        this.refusal = /[.!?]$/.test(said) ? said : `${said}.`;
        this.keptOps = [...this.keptOps, ...work.ops];
        this.keptWhy = "This change does not fit where it was made. Copy the text and enter it again.";
        work.done(null);
      } else {
        work.fail(error);
      }
      this.dropUndoOfRefused(work);
      this.afterRefusal();
      return "continue";
    }
    if (isApiError(error, 409, "version_too_old")) {
      if (work.kind === "undo" || work.kind === "redo") {
        this.queue.shift();
        this.dropHistory(work);
        this.say(COEDIT_SENTENCES.versionTooOld);
        work.done(null);
        this.afterRefusal();
        return "continue";
      }
      this.stopWith(error, COEDIT_SENTENCES.versionTooOld, "version_too_old", work);
      return "stop";
    }
    if (isApiError(error, 409, "coedit_full")) {
      work.state = "queued";
      this.full = true;
      this.waiting = "full";
      this.readOnly = { kind: "full", sentence: COEDIT_SENTENCES.coeditFull };
      this.retryLater();
      this.setProblem({ kind: "error", message: COEDIT_SENTENCES.coeditFull, code: "coedit_full", unsent: this.unsentLists(), uncertain: false });
      return "stop";
    }
    if (isApiError(error, 409, "coedit_off")) {
      this.stopWith(error, COEDIT_SENTENCES.coeditOff, "coedit_off", work);
      return "stop";
    }
    if (isApiError(error, 501)) {
      this.stopWith(error, sheetOpsErrorText(error, "The change did not save."), "not_implemented", work);
      return "stop";
    }
    if (error instanceof ApiError && error.status === 403 && error.code !== "source_forbidden") {
      this.stopWith(error, COEDIT_SENTENCES.lostAccess, "forbidden", work, "lost");
      return "stop";
    }
    if (error instanceof ApiError && error.status < 500 && error.status !== 429) {
      // Any other refusal of this one write: its caller hears why; the queue goes on.
      this.queue.shift();
      if (work.kind === "undo" || work.kind === "redo") {
        this.dropHistory(work);
        this.say(sheetOpsErrorText(error, "The undo did not work."));
        work.done(null);
        this.afterRefusal();
      } else if (work.kind === "edit") {
        this.fatalError(error, work);
      } else {
        work.fail(error);
        this.afterRefusal();
      }
      if (!this.fatal) this.dropUndoOfRefused(work);
      return this.fatal ? "stop" : "continue";
    }
    // Network or a 5xx: the server may have applied it. Keep it at the head with its write id, so a
    // retry is the same write to the server (its log answers the first answer, not a second write).
    work.state = "queued";
    this.offline = true;
    this.waiting = "write";
    if (this.queuedOps() >= COEDIT_OFFLINE_MAX_OPS && this.readOnly === null) {
      this.readOnly = { kind: "offline", sentence: COEDIT_SENTENCES.offline };
    }
    if (!this.offlineWait) {
      this.offlineWait = true;
      // The banner waits five seconds: a retry that gets through shows nothing at all.
      this.offlineTimer = setTimeout(() => {
        this.offlineTimer = null;
        if (this.disposed || !this.offlineWait) return;
        this.setProblem({ kind: "error", message: COEDIT_SENTENCES.offline, code: "offline", unsent: this.unsentLists(), uncertain: true });
        this.notify();
      }, COEDIT_OFFLINE_MS);
    }
    this.retryLater();
    this.persist();
    this.notify();
    return "stop";
  }

  /** What was refused leaves the screen, and the server's cells are read in its place. */
  private afterRefusal(): void {
    // The server answered, so the connection is back: no offline sentence may fire later for nothing.
    if (this.offlineTimer !== null) {
      clearTimeout(this.offlineTimer);
      this.offlineTimer = null;
    }
    this.offlineWait = false;
    this.offline = false;
    if (this.readOnly?.kind === "offline" && this.queuedOps() < COEDIT_OFFLINE_MAX_OPS) this.readOnly = null;
    if (this.queue.length === 0 && this.waiting === "write") this.clearProblem();
    this.recomputeOverlay();
    this.requestRead("answer");
    this.persistSoon();
    this.notify();
  }

  private retryLater(): void {
    if (this.draining) return;
    if (this.retryTimer !== null) clearTimeout(this.retryTimer);
    const pause = COEDIT_RETRY_MS[Math.min(this.writeFailures, COEDIT_RETRY_MS.length - 1)]!;
    this.writeFailures += 1;
    this.retryTimer = setTimeout(() => {
      this.retryTimer = null;
      this.sendAgain();
    }, pause);
  }

  private sendAgain(): void {
    if (this.disposed || (!this.offline && !this.full)) return;
    if (this.retryTimer !== null) clearTimeout(this.retryTimer);
    this.retryTimer = null;
    this.offline = false;
    this.full = false;
    this.notify();
    void this.pump();
  }

  private clearProblem(): void {
    this.waiting = null;
    this.problem = null;
  }

  private fatalError(error: unknown, work: Work): void {
    this.fatal = true;
    this.waiting = null;
    const said = sheetOpsErrorText(error, "The change did not save.");
    this.setProblem({ kind: "error", message: said, code: error instanceof ApiError ? error.code : undefined, unsent: this.allUnsent(work), uncertain: !(error instanceof ApiError && error.status < 500) });
    this.keptOps = [...this.keptOps, ...this.allUnsent(work).flat()];
    this.keptWhy = said;
    this.failAll(error);
    this.persist();
    this.notify();
  }

  private stopWith(error: unknown, sentence: string, code: string, work: Work, readOnlyKind: "lost" | null = null): void {
    this.fatal = true;
    this.waiting = null;
    if (readOnlyKind !== null) this.readOnly = { kind: readOnlyKind, sentence };
    const unsent = this.allUnsent(work);
    this.setProblem({ kind: "error", message: sentence, code, unsent, uncertain: false });
    this.keptOps = [...this.keptOps, ...unsent.flat()];
    this.keptWhy = sentence;
    this.failAll(error);
    this.persist();
    this.notify();
  }

  /** Write access was taken away (a 403 on a write, or the stream's `state` says `can.edit` is false). */
  loseWriteAccess(): void {
    if (this.disposed || this.readOnly?.kind === "lost") return;
    const sentence = COEDIT_SENTENCES.lostAccess;
    this.fatal = true;
    this.waiting = null;
    this.readOnly = { kind: "lost", sentence };
    const unsent = [...this.queue.filter(w => w.ops.length > 0).map(w => w.ops)];
    this.setProblem({ kind: "error", message: sentence, code: "forbidden", unsent, uncertain: false });
    this.keptOps = [...this.keptOps, ...unsent.flat()];
    this.keptWhy = sentence;
    this.failAll(new ApiError(403, sentence, "forbidden"));
    this.persist();
    this.notify();
  }

  /** Signing out drops what was kept for the person, as with one editor at a time. */
  clearKeptOnSignOut(): void {
    this.keptOps = [];
    this.keptWhy = null;
    this.refusal = null;
    this.queue = [];
    // A request still on its way answers nobody: stop as a disposed controller does.
    this.dispose();
    this.notify();
  }

  /** Lists ops for the person to copy instead of dropping them. */
  private keepOps(ops: readonly CellOp[], why: string | null): void {
    if (ops.length === 0) return;
    this.keptOps = [...this.keptOps, ...ops];
    if (why !== null) this.keptWhy = why;
    this.persist();
    this.notify();
  }

  private unsentLists(): CellOp[][] {
    return [...this.queue.filter(w => w.ops.length > 0).map(w => w.ops), ...this.answered.filter(w => w.ops.length > 0).map(w => w.ops)];
  }

  private persistSoon(): void {
    if (this.persistQueued) return;
    this.persistQueued = true;
    queueMicrotask(() => {
      this.persistQueued = false;
      if (!this.disposed) this.persist();
    });
  }

  /** Keeps what waits and what was kept in this browser tab's session storage, so a reload sends or lists it. */
  private persist(): void {
    if (this.disposed || this.drained) return;
    const user = this.host.user;
    const wb = this.host.workbookId;
    if (user == null || user === "" || wb == null || wb === "" || isSignedOut()) return;
    const writes = this.queue
      .filter(w => w.ops.length > 0 && w.kind !== "undo" && w.kind !== "redo")
      .map(w => ({ ops: w.ops, baseRev: w.baseRev, writeId: w.requestId, ...(w.tab === undefined ? {} : { tab: w.tab }) }));
    const name = this.host.tabName?.();
    if (name !== undefined && name !== "") this.tabName = name;
    const kept = this.keptOps.length > 0 ? { ops: this.keptOps, why: this.keptWhy } : undefined;
    const result = saveCoeditUnsent(
      user,
      wb,
      this.host.tab,
      writes.length === 0 && kept === undefined ? null : { writes, ...(kept === undefined ? {} : { kept }), ...(this.tabName === null ? {} : { name: this.tabName }) },
    );
    const trimmed = result !== "saved";
    if (trimmed !== this.storeTrimmed) {
      this.storeTrimmed = trimmed;
      this.notify();
    }
  }

  private allUnsent(work: Work | null): CellOp[][] {
    const lists: CellOp[][] = [];
    if (work !== null && work.ops.length > 0) lists.push(work.ops);
    for (const w of this.queue) if (w !== work && w.ops.length > 0) lists.push(w.ops);
    return lists;
  }

  private failAll(error: unknown): void {
    const works = [...this.queue];
    this.queue = [];
    const said = new ApiError(error instanceof ApiError ? error.status : 500, this.problem?.message ?? "The change did not save.", error instanceof ApiError ? error.code : undefined, error instanceof ApiError ? error.body : undefined);
    for (const w of works) {
      if (w.kind === "edit") w.done(null);
      else w.fail(said);
    }
    this.recomputeOverlay();
    this.requestRead("answer");
  }

  private finishStopped(): void {
    for (const resolve of this.waiters.splice(0)) resolve();
  }

  private setProblem(problem: SheetOpsProblem | null): void {
    this.problem = problem;
    this.notify();
  }

  // --- receiving ---------------------------------------------------------------------------------------------------------

  /** An `edits` event from the stream. Its steps move what is on screen; mine move it too, as my answer alone does not. */
  applyEdits(event: EditsEvent): void {
    if (event.refresh_min_ms > 0) this.refreshMinMs = event.refresh_min_ms;
    this.latestRev = Math.max(this.latestRev, event.rev);
    if (event.rev <= this.coordRev) return;
    const mine = this.wroteIt(event);
    if (!mine) this.detectOverwrite(event.author, event.steps);
    this.moveScreen(event.rev, event.steps, mine);
    this.coordRev = event.rev;
    this.host.onLayoutRev?.(event.rev);
    this.catchUp();
    this.applyShapes();
    this.recomputeOverlay();
    if (!mine) {
      for (const step of event.steps) {
        if (step.step !== "cells" || step.tab !== this.host.tab) continue;
        for (const range of step.ranges) this.dirty.push({ from: range.r0, to: range.r1 });
      }
      if (event.steps.some(s => s.step === "doc")) void this.host.onWorkbookReload?.();
      this.requestRead("event");
    } else if (event.steps.some(s => s.step === "lines" || s.step === "moved")) {
      this.requestRead("event");
    }
    this.notify();
  }

  /**
   * Whether `event` is a write of this tab. Another person can send this tab's client id, so the author counts too.
   * Until my id is known, only a write this tab is waiting for can be mine.
   */
  private wroteIt(event: EditsEvent): boolean {
    if (event.client !== this.host.client) return false;
    const me = this.host.user;
    if (me != null && me !== "") return event.author.id === me;
    return this.answered.some(w => w.answerRev === event.rev) || this.queue.some(w => w.state === "inflight" || (w.requestId !== null && this.offline));
  }

  /** A write of mine right after the screen's rev that moved nothing: the screen's layout is its rev's too. */
  private catchUp(): void {
    for (;;) {
      const next = this.answered.find(w => w.answerRev === this.coordRev + 1 && !w.ops.some(movesCells));
      if (next === undefined) return;
      this.coordRev += 1;
      this.host.onLayoutRev?.(this.coordRev);
    }
  }

  private moveScreen(rev: number, steps: readonly WireStep[], mine: boolean): void {
    const layout = steps.filter(s => s.step === "lines" || s.step === "moved");
    if (layout.length === 0) return;
    const tab = this.host.tab;
    this.layoutSeq += 1;
    this.host.applySteps?.(layout);
    // Rows the next read does not cover may hold cells read in either layout.
    this.dirty.push(ALL_ROWS);
    // The write that made these steps already holds the places it asked for.
    const own = mine ? (this.answered.find(w => w.answerRev === rev) ?? this.queue.find(w => w.state === "inflight" || (w.requestId !== null && this.offline))) : undefined;
    for (const work of [...this.answered, ...this.queue]) if (work !== own) work.cells = remapCells(work.cells, tab, layout);
    this.myCells = remapCells(this.myCells, tab, layout).filter(cell => (cell.tab ?? tab) === tab);
  }

  private applyShapes(): void {
    const ready = this.replies.filter(r => r.reply.rev <= this.coordRev);
    this.replies = this.replies.filter(r => r.reply.rev > this.coordRev);
    // A reply older than what the screen has would put old merges and sizes back.
    for (const { reply, ops } of ready) if (reply.rev === this.coordRev) this.host.applyShape?.(reply, ops);
  }

  private detectOverwrite(author: Person, steps: readonly WireStep[]): void {
    const tab = this.host.tab;
    let cells: { r: number; c: number }[] = [...this.myCells, ...this.queue.flatMap(w => w.cells)];
    let hit: { r: number; c: number } | null = null;
    for (const step of steps) {
      if (step.step === "lines" || step.step === "moved") cells = remapCells(cells, tab, [step]);
      else if (step.step === "cells" && step.tab === tab) {
        hit ??= cells.find(cell => step.ranges.some(r => cell.r >= r.r0 && cell.r <= r.r1 && cell.c >= r.c0 && cell.c <= r.c1)) ?? null;
      }
    }
    if (hit === null) return;
    const who = whoName(author);
    this.flash = { tab, r: hit.r, c: hit.c, color: hashPresenceColor(author.id), who };
    this.say(COEDIT_SENTENCES.changedCell(who, cellName(hit.r, hit.c)));
  }

  /** A sentence for the status bar that goes by itself. */
  private say(notice: string): void {
    this.notice = notice;
    if (this.noticeTimer !== null) clearTimeout(this.noticeTimer);
    this.noticeTimer = setTimeout(() => {
      this.noticeTimer = null;
      this.dismissNotice();
    }, COEDIT_NOTICE_MS);
  }

  private onAnswered(work: Work, reply: ApplyOpsResponse): void {
    work.state = "answered";
    if (work.stale === true) work.cells = [];
    work.answer = reply;
    work.answerRev = reply.rev;
    this.latestRev = Math.max(this.latestRev, reply.rev);
    this.host.onRev?.(reply.rev);
    this.host.onReply?.(reply);
    this.replies.push({ reply, ops: work.ops });
    this.applyShapes();
    if (reply.objects !== undefined && reply.objects.length > 0) this.host.onObjects?.(reply.rev, reply.objects);
    this.host.onExtracts?.(reply);
    const drop = droppedText(reply.dropped);
    if (drop !== null) this.say(drop);
    this.myCells.push(...work.cells.map(cell => ({ r: cell.r, c: cell.c })));
    if (this.myCells.length > 200) this.myCells = this.myCells.slice(-200);
    if (reply.reload) {
      this.dirty.push(ALL_ROWS);
      if (work.ops.some(isSheetOp)) void this.host.onWorkbookReload?.();
    }
    for (const cell of reply.changed) if (cell.tab == null || cell.tab === this.host.tab) this.dirty.push({ from: cell.r, to: cell.r });
    this.answered.push(work);
    this.catchUp();
    this.applyShapes();
    this.requestRead("answer");
    this.recomputeOverlay();
  }

  private requestRead(reason: "answer" | "event" | "resync"): void {
    if (this.disposed || this.draining) return;
    if (this.readWanted === null || reason === "answer" || reason === "resync") this.readWanted = reason;
    this.scheduleRead();
  }

  /**
   * A read waits while my unanswered write is on its way (or the connection is down): it must not show that write twice.
   * It also waits for the events up to my last answer, whose line moves the screen does not have yet.
   */
  private canReadNow(): boolean {
    if (this.offline || this.queue.some(w => w.state === "inflight")) return false;
    if (this.coordRev >= this.latestRev) {
      if (this.eventTimer !== null) clearTimeout(this.eventTimer);
      this.eventTimer = null;
      return true;
    }
    this.eventTimer ??= setTimeout(() => {
      this.eventTimer = null;
      if (this.coordRev < this.latestRev) this.reopen();
    }, COEDIT_EVENT_WAIT_MS);
    return false;
  }

  private scheduleRead(): void {
    if (this.disposed || this.draining || this.readBusy || this.readTimer !== null || this.readWanted === null || !this.canReadNow()) return;
    let wait = 0;
    if (this.readFailures > 0) wait = COEDIT_RETRY_MS[Math.min(this.readFailures - 1, COEDIT_RETRY_MS.length - 1)]!;
    else if (this.readWanted !== "answer" && this.lastReadAt !== null) {
      wait = Math.max(0, this.refreshMinMs - ((this.host.now ?? Date.now)() - this.lastReadAt));
    }
    if (wait <= 0) void this.runRead();
    else this.readTimer = setTimeout(() => {
      this.readTimer = null;
      void this.runRead();
    }, wait);
  }

  private async runRead(): Promise<void> {
    if (this.readBusy || this.disposed || this.draining || this.readWanted === null || !this.canReadNow()) return;
    this.readBusy = true;
    const wanted = this.readWanted;
    this.readWanted = null;
    const captured = this.latestRev;
    const layout = this.layoutSeq;
    const covered = this.host.readWindow?.() ?? null;
    // What is marked while this read is out is the next read's: this one may not hold it.
    const dirty = this.dirty;
    this.dirty = [];
    let got: number | void = undefined;
    let failed = false;
    try {
      got = await this.host.read();
    } catch {
      failed = true;
    }
    this.readBusy = false;
    if (this.disposed) return;
    this.lastReadAt = this.host.now ? this.host.now() : Date.now();
    if (failed) {
      this.dirty.push(...dirty);
      this.readFailures += 1;
      this.readWanted ??= wanted;
      if (this.problem === null) {
        this.waiting = "read";
        this.problem = { kind: "error", message: COEDIT_READ_FAILED_TEXT, unsent: [], uncertain: false };
      }
    } else {
      this.readFailures = 0;
      if (this.waiting === "read") this.clearProblem();
      if (layout !== this.layoutSeq) {
        // The screen moved under this read: its cells were not taken.
        this.readWanted ??= wanted;
        this.dirty.push(...dirty);
      } else {
        const reached = Math.max(this.rev, captured, typeof got === "number" && got > 0 ? got : 0);
        this.rev = reached;
        this.answered = this.answered.filter(w => {
          if ((w.answerRev ?? 0) > reached) return true;
          for (const cell of w.cells) dirty.push({ from: cell.r, to: cell.r });
          return false;
        });
        if (dirty.length > 0) this.host.invalidate?.(dirty, covered);
        this.recomputeOverlay();
      }
    }
    this.notify();
    if (this.readWanted !== null) this.scheduleRead();
  }

  /**
   * Stops sending and returns every unanswered write and kept text, for the one-editor kept list. A write already on
   * its way may have landed: its answer settles first, and only what did not land is listed. Every waiting promise settles.
   */
  drain(): Promise<{ ops: CellOp[]; why: string | null }> {
    if (this.drained) return Promise.resolve({ ops: [], why: null });
    return this.runDrain();
  }

  private async runDrain(): Promise<{ ops: CellOp[]; why: string | null }> {
    this.drained = true;
    this.draining = true;
    this.clearTimers();
    if (this.busy) await new Promise<void>(resolve => { this.pumpWaiter = resolve; });
    const ops: CellOp[] = [];
    for (const work of this.queue) {
      if (work.ops.length > 0) ops.push(...work.ops);
      this.settleUnsent(work);
    }
    ops.push(...this.keptOps);
    const why = this.keptWhy;
    this.queue = [];
    this.answered = [];
    this.keptOps = [];
    this.keptWhy = null;
    this.clearTimers();
    for (const resolve of this.waiters.splice(0)) resolve();
    this.host.setOverlay([]);
    this.host.setOverlays?.({});
    this.notify();
    return { ops, why };
  }

  private clearTimers(): void {
    for (const timer of [this.readTimer, this.retryTimer, this.noticeTimer, this.eventTimer, this.offlineTimer]) if (timer !== null) clearTimeout(timer);
    this.readTimer = this.retryTimer = this.noticeTimer = this.eventTimer = this.offlineTimer = null;
  }

  /** A write that did not land answers its caller now: an edit resolves (its text is listed); a request rejects NotSent. */
  private settleUnsent(work: Work): void {
    if (work.kind === "edit" || work.kind === "undo" || work.kind === "redo") work.done(null);
    else work.fail(new NotSent());
  }

  /** A `resync` event: the steps in between are not to be had; read the workbook again. */
  applyResync(event: ResyncEvent): void {
    if (event.reason === "mode") {
      // The setting changed: the page asks for the edit state again and moves to the right mode. No message, no reload.
      this.refusal = null;
      this.history.clear();
      this.notify();
      return;
    }
    this.refusal = null;
    this.history.clear();
    this.say(resyncSentence(event.reason));
    void this.host.onWorkbookReload?.();
    this.reopen();
    this.notify();
  }

  private reopen(): void {
    void Promise.resolve(this.host.onReload?.()).then(
      rev => {
        if (this.disposed) return;
        if (typeof rev === "number") this.resetRev(rev);
        else this.requestRead("resync");
      },
      () => this.requestRead("resync"),
    );
  }

  /** The stream came back (a `hello` after a reconnect): the failed write goes again, as the same write. */
  onReconnect(): void {
    if (this.disposed) return;
    this.sendAgain();
    this.requestRead("event");
  }

  /** Retry an offline or failed write now (the tests' reconnect; the stream calls `onReconnect`). */
  retry(): void {
    this.onReconnect();
  }

  /**
   * The tab's pane mounted again with a new source: show what still waits on it. A snapshot newer than the layout the
   * screen had starts the tab again, with the waiting writes kept.
   */
  rebind(initialRev: number): void {
    if (this.disposed) return;
    if (initialRev > this.coordRev) {
      this.resetRev(initialRev);
      return;
    }
    this.answered = this.answered.filter(w => (w.answerRev ?? 0) > this.coordRev);
    this.recomputeOverlay();
    this.notify();
  }

  /** The source's cells were read again: what waits is shown on them again. */
  redraw(): void {
    if (!this.disposed) this.recomputeOverlay();
  }

  /** The tab was opened again: the source holds the cells of `rev`. */
  resetRev(rev: number): void {
    this.rev = Math.max(this.rev, rev);
    this.latestRev = Math.max(this.latestRev, rev);
    if (rev > this.coordRev) {
      this.coordRev = rev;
      this.host.onLayoutRev?.(rev);
    }
    this.layoutSeq += 1;
    this.replies = [];
    this.dirty = [];
    this.answered = [];
    for (const work of this.queue) work.stale = true;
    this.recomputeOverlay();
    this.requestRead("resync");
    this.notify();
  }

  private recomputeOverlay(): void {
    const own = new Map<string, OverlayCell>();
    const others = new Map<string, Map<string, OverlayCell>>();
    // Oldest first: what was typed last is what shows.
    for (const work of [...this.answered, ...this.queue]) {
      for (const cell of work.cells) {
        const target = cell.tab ?? this.host.tab;
        const bare: OverlayCell = { r: cell.r, c: cell.c, input: cell.input };
        if (target === this.host.tab) own.set(`${cell.r}:${cell.c}`, bare);
        else {
          let at = others.get(target);
          if (at === undefined) others.set(target, (at = new Map()));
          at.set(`${cell.r}:${cell.c}`, bare);
        }
      }
    }
    this.host.setOverlay([...own.values()]);
    if (others.size > 0) {
      const record: Record<string, OverlayCell[]> = {};
      for (const [tab, map] of others) record[tab] = [...map.values()];
      this.host.setOverlays?.(record);
    } else this.host.setOverlays?.({});
  }

  // --- what the screen asks ----------------------------------------------------------------------------------------------

  dismissProblem(): void {
    // A message about something still being tried stays until it got through.
    if (this.waiting === "write" || this.waiting === "full") return;
    this.clearProblem();
    this.notify();
  }

  dismissRefusal(): void {
    this.refusal = null;
    this.notify();
  }

  dismissNotice(): void {
    this.notice = null;
    this.flash = null;
    this.notify();
  }

  discardKept(): void {
    this.keptOps = [];
    this.keptWhy = null;
    this.persist();
    this.notify();
  }

  /** Lists ops for the person to copy instead of sending them (their cells moved or are refused). */
  setAside(ops: readonly CellOp[]): void {
    if (ops.length === 0) return;
    this.keptOps = [...this.keptOps, ...ops];
    this.persist();
    this.notify();
  }

  reload(): void {
    if (this.offline) {
      this.sendAgain();
      return;
    }
    this.clearProblem();
    this.fatal = false;
    this.full = false;
    this.readOnly = null;
    this.notify();
    this.reopen();
  }

  idle(): Promise<void> {
    if (!this.busy && this.queue.length === 0) return Promise.resolve();
    return new Promise<void>(resolve => this.waiters.push(resolve));
  }

  settled(): boolean {
    return !this.busy && this.queue.length === 0 && this.answered.length === 0 && this.problem === null && !this.offline && !this.full;
  }

  seenRev(): number {
    return this.latestRev;
  }
}

function resyncSentence(reason: ResyncReason): string {
  if (reason === "mode") return COEDIT_SENTENCES.modeOff;
  return COEDIT_SENTENCES.versionTooOld;
}
