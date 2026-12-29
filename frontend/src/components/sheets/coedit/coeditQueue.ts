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
import { CONNECTION_LOST_TEXT, NotSent, sheetOpsErrorText } from "../grid/sheet/sheetOpsErrors";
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

/** `POST …/tabs/{tab}/cells` takes at most 500 ops. */
export const COEDIT_MAX_OPS = 500;
/** And at most this many cells. */
export const COEDIT_MAX_CELLS = 100_000;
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
}

export interface CoeditHost {
  tab: string;
  client: string;
  session: string | null;
  /** Workbook rev when the tab opened. */
  initialRev: number;
  refreshMinMs?: number;
  /** POST one request; throws an ApiError on a refusal. */
  send: (body: ApplyOpsRequest, headers: Record<string, string>) => Promise<ApplyOpsResponse>;
  /** Reads the visible rows into the source; resolves with the rev they are at, when known. */
  read: () => Promise<number | void>;
  /** Sets the pending cells the source shows (the whole overlay). */
  setOverlay: (cells: OverlayCell[]) => void;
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
  now?: () => number;
}

interface Work {
  id: number;
  kind: "edit" | "ask" | "once" | "change";
  ops: CellOp[];
  /** The layout the ops were made on, sent as `base_rev`; never raised. */
  baseRev: number;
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
  private waiting: "write" | "read" | null = null;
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
  private myCells: { r: number; c: number }[] = [];
  private readTimer: ReturnType<typeof setTimeout> | null = null;
  private readWanted: "answer" | "event" | "resync" | null = null;
  private readBusy = false;
  private lastReadAt: number | null = null;
  private snap: CoeditSnapshot;
  private waiters: (() => void)[] = [];

  constructor(host: CoeditHost) {
    this.host = host;
    this.rev = host.initialRev;
    this.latestRev = host.initialRev;
    this.coordRev = host.initialRev;
    this.refreshMinMs = host.refreshMinMs ?? 250;
    this.snap = this.build();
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
    };
  }

  private notify(): void {
    this.snap = this.build();
    for (const listener of [...this.listeners]) listener();
  }

  get currentRev(): number {
    return this.rev;
  }

  setRefreshMinMs(ms: number): void {
    if (Number.isFinite(ms) && ms > 0) this.refreshMinMs = ms;
  }

  dispose(): void {
    this.disposed = true;
    for (const timer of [this.readTimer, this.retryTimer, this.noticeTimer, this.eventTimer]) if (timer !== null) clearTimeout(timer);
    this.readTimer = this.retryTimer = this.noticeTimer = this.eventTimer = null;
    for (const resolve of this.waiters.splice(0)) resolve();
  }

  // --- writing -----------------------------------------------------------------------------------------------------------

  /** Sends `ops` as batches within the request limits, one request at a time, in order. Resolves when they are answered or refused. */
  submit(ops: CellOp[]): Promise<void> {
    if (ops.length === 0) return Promise.resolve();
    if (this.fatal) {
      // Nothing is sent until Reload: what is typed now is kept with the rest, not left waiting.
      this.keptOps = [...this.keptOps, ...ops];
      this.notify();
      return Promise.resolve();
    }
    const chunks = splitOps(ops);
    let left = chunks.length;
    return new Promise<void>(resolve => {
      const settle = () => {
        left -= 1;
        if (left === 0) resolve();
      };
      for (const chunk of chunks) {
        this.queue.push(this.work("edit", chunk, settle, () => settle(), null));
      }
      this.recomputeOverlay();
      this.notify();
      void this.pump();
    });
  }

  /** One batch as one write step, made when its turn comes (a dialog or menu that keeps what it asks for). */
  ask(make: () => CellOp[]): Promise<void> {
    if (this.fatal) return Promise.reject(this.stopped());
    return new Promise<void>((resolve, reject) => {
      const work = this.work("ask", [], () => resolve(), reject, make);
      this.queue.push(work);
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

  private stopped(): ApiError {
    return new ApiError(409, this.keptWhy ?? "Reload the sheet first.", "coedit_stopped");
  }

  private sendNow(kind: "once" | "change", ops: CellOp[]): Promise<ApplyOpsResponse> {
    if (this.fatal) return Promise.reject(this.stopped());
    return new Promise<ApplyOpsResponse>((resolve, reject) => {
      const work = this.work(kind, ops, reply => {
        if (reply === null) reject(new NotSent());
        else resolve(reply);
      }, reject, null);
      this.queue.push(work);
      this.notify();
      void this.pump();
    });
  }

  private work(kind: Work["kind"], ops: CellOp[], done: (reply: ApplyOpsResponse | null) => void, fail: (error: unknown) => void, make: (() => CellOp[]) | null): Work {
    return {
      id: ++nextId,
      kind,
      ops,
      baseRev: this.coordRev,
      state: "queued",
      make,
      made: make === null,
      requestId: null,
      answerRev: null,
      answer: null,
      cells: cellsOfOps(ops, this.host.tab),
      done,
      fail,
    };
  }

  private async pump(): Promise<void> {
    if (this.busy || this.disposed || this.offline || this.fatal) return;
    this.busy = true;
    try {
      while (this.queue.length > 0 && !this.fatal) {
        const work = this.queue[0]!;
        if (work.make !== null && !work.made) {
          try {
            const [first = [], ...rest] = splitOps(work.make());
            work.ops = first;
            work.made = true;
            work.baseRev = this.coordRev;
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
        if (work.requestId === null) work.requestId = newWriteId();
        work.state = "inflight";
        const body: ApplyOpsRequest = {
          session: this.host.session,
          ops: work.ops,
          base_rev: work.baseRev,
          client: this.host.client,
        };
        try {
          const reply = await this.host.send(body, { "Content-Type": "application/json", "X-Egret-Sheet-Write": work.requestId });
          this.queue.shift();
          this.writeFailures = 0;
          if (this.queue.length === 0 && this.waiting === "write") this.clearProblem();
          this.onAnswered(work, reply);
          work.done(reply);
        } catch (error) {
          const outcome = this.onFailed(work, error);
          if (outcome === "stop") break;
        }
        this.notify();
      }
    } finally {
      this.busy = false;
      if (this.fatal || this.offline) this.finishStopped();
      // A read held back while my write was on its way goes now that none is.
      if (this.readWanted !== null) this.scheduleRead();
    }
  }

  /** The further requests of one `ask`: its caller hears when the last one is answered. */
  private queueRest(head: Work, rest: CellOp[][]): void {
    if (rest.length === 0) return;
    const { done, fail } = head;
    head.done = () => undefined;
    const more = rest.map((ops, i) => {
      const work = this.work(head.kind, ops, i === rest.length - 1 ? done : () => undefined, fail, null);
      work.baseRev = head.baseRev;
      return work;
    });
    this.queue.splice(1, 0, ...more);
  }

  /** Handles a failed request: returns `continue` when the queue goes on, `stop` when it waits or ends. */
  private onFailed(work: Work, error: unknown): "continue" | "stop" {
    if (isApiError(error, 409, "op_rejected")) {
      const details = errorDetails<OpRejected>(error);
      const said = opRejectedText(details);
      this.queue.shift();
      if (work.kind === "edit") {
        this.refusal = said;
        this.keptOps = [...this.keptOps, ...work.ops];
        this.keptWhy = "Someone else changed this first. Copy the text and enter it again.";
        work.done(null);
      } else {
        work.fail(new ApiError(error.status, said, error.code, error.body, error.requestId));
      }
      this.afterRefusal();
      return "continue";
    }
    if (isApiError(error, 409, "object_overlap")) {
      const said = sheetOpsErrorText(error, "This change does not fit where it was made, so it was not saved.");
      this.queue.shift();
      if (work.kind === "edit") {
        this.refusal = /[.!?]$/.test(said) ? said : `${said}.`;
        this.keptOps = [...this.keptOps, ...work.ops];
        this.keptWhy = "This change does not fit where it was made. Copy the text and enter it again.";
        work.done(null);
      } else {
        work.fail(error);
      }
      this.afterRefusal();
      return "continue";
    }
    if (isApiError(error, 409, "version_too_old")) {
      this.stopWith(error, COEDIT_SENTENCES.versionTooOld, "version_too_old", work);
      return "stop";
    }
    if (isApiError(error, 409, "coedit_full")) {
      this.stopWith(error, COEDIT_SENTENCES.coeditFull, "coedit_full", work);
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
    if (error instanceof ApiError && error.status < 500 && error.status !== 429) {
      // Any other refusal of this one write: its caller hears why; the queue goes on.
      this.queue.shift();
      if (work.kind === "edit") {
        this.fatalError(error, work);
      } else {
        work.fail(error);
        this.afterRefusal();
      }
      return this.fatal ? "stop" : "continue";
    }
    // Network or a 5xx: the server may have applied it. Keep it at the head with its write id, so a
    // retry is the same write to the server (its log answers the first answer, not a second write).
    work.state = "queued";
    this.offline = true;
    this.waiting = "write";
    this.retryLater();
    this.setProblem({
      kind: "error",
      message: sheetOpsErrorText(error, CONNECTION_LOST_TEXT),
      code: error instanceof ApiError ? error.code : undefined,
      unsent: [...this.queue.map(w => w.ops), ...this.answered.map(w => w.ops)],
      uncertain: true,
    });
    return "stop";
  }

  /** What was refused leaves the screen, and the server's cells are read in its place. */
  private afterRefusal(): void {
    if (this.queue.length === 0 && this.waiting === "write") this.clearProblem();
    this.recomputeOverlay();
    this.requestRead("answer");
    this.notify();
  }

  private retryLater(): void {
    if (this.retryTimer !== null) clearTimeout(this.retryTimer);
    const pause = COEDIT_RETRY_MS[Math.min(this.writeFailures, COEDIT_RETRY_MS.length - 1)]!;
    this.writeFailures += 1;
    this.retryTimer = setTimeout(() => {
      this.retryTimer = null;
      this.sendAgain();
    }, pause);
  }

  private sendAgain(): void {
    if (this.disposed || !this.offline) return;
    if (this.retryTimer !== null) clearTimeout(this.retryTimer);
    this.retryTimer = null;
    this.offline = false;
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
    this.notify();
  }

  private stopWith(error: unknown, sentence: string, code: string, work: Work): void {
    this.fatal = true;
    this.waiting = null;
    const unsent = this.allUnsent(work);
    this.setProblem({ kind: "error", message: sentence, code, unsent, uncertain: false });
    this.keptOps = [...this.keptOps, ...unsent.flat()];
    this.keptWhy = sentence;
    this.failAll(error);
    this.notify();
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
    const mine = event.client === this.host.client;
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
      this.requestRead("event");
    } else if (event.steps.some(s => s.step === "lines" || s.step === "moved")) {
      this.requestRead("event");
    }
    this.notify();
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
    this.myCells = remapCells(this.myCells, tab, layout);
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
    if (reply.reload) this.dirty.push(ALL_ROWS);
    for (const cell of reply.changed) if (cell.tab == null || cell.tab === this.host.tab) this.dirty.push({ from: cell.r, to: cell.r });
    this.answered.push(work);
    this.catchUp();
    this.applyShapes();
    this.requestRead("answer");
    this.recomputeOverlay();
  }

  private requestRead(reason: "answer" | "event" | "resync"): void {
    if (this.disposed) return;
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
    if (this.disposed || this.readBusy || this.readTimer !== null || this.readWanted === null || !this.canReadNow()) return;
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
    if (this.readBusy || this.disposed || this.readWanted === null || !this.canReadNow()) return;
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

  /** A `resync` event: the steps in between are not to be had; read the workbook again. */
  applyResync(event: ResyncEvent): void {
    this.refusal = null;
    this.say(resyncSentence(event.reason));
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
    const map = new Map<string, OverlayCell>();
    // Oldest first: what was typed last is what shows.
    for (const work of [...this.answered, ...this.queue]) {
      for (const cell of work.cells) map.set(`${cell.r}:${cell.c}`, cell);
    }
    this.host.setOverlay([...map.values()]);
  }

  // --- what the screen asks ----------------------------------------------------------------------------------------------

  dismissProblem(): void {
    // A message about something still being tried stays until it got through.
    if (this.waiting === "write") return;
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
    this.notify();
  }

  /** Lists ops for the person to copy instead of sending them (their cells moved or are refused). */
  setAside(ops: readonly CellOp[]): void {
    if (ops.length === 0) return;
    this.keptOps = [...this.keptOps, ...ops];
    this.notify();
  }

  reload(): void {
    if (this.offline) {
      this.sendAgain();
      return;
    }
    this.clearProblem();
    this.fatal = false;
    this.notify();
    this.reopen();
  }

  idle(): Promise<void> {
    if (!this.busy && this.queue.length === 0) return Promise.resolve();
    return new Promise<void>(resolve => this.waiters.push(resolve));
  }

  settled(): boolean {
    return !this.busy && this.queue.length === 0 && this.answered.length === 0 && this.problem === null && !this.offline;
  }

  seenRev(): number {
    return this.latestRev;
  }
}

function resyncSentence(reason: ResyncReason): string {
  if (reason === "mode") return COEDIT_SENTENCES.coeditOff;
  return COEDIT_SENTENCES.versionTooOld;
}
