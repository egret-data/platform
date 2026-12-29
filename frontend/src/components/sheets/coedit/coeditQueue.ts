// Co-editing T13: the write queue and the overlay of my unanswered edits for one sheet tab.
//
// The screen is always the server's cells at rev R + my unanswered edits, moved through the
// steps of other people's writes since they were typed (the contract of T13). One request is in
// flight at a time. An answer is not merged into the cells here: it moves the write's cells to
// their new place (when the server rebased it) and a visible read brings the server's values;
// the write's overlay clears on that read, never earlier and never later, so no typed text is
// lost or shown twice in any order of answer, event and reload.

import { ApiError } from "@/api/client";
import type { ApplyOpsRequest, EditsEvent, OpRejected, Person, ResyncEvent, ResyncReason, WireStep } from "@/api/generated/model";
import { describeOps } from "../collab/reapply";
import type { ApplyOpsResponse, CellOp } from "../grid/sheet/types";
import { CONNECTION_LOST_TEXT, NotSent, sheetOpsErrorText } from "../grid/sheet/sheetOpsErrors";
import { cellName } from "../grid/theme/sheetTheme";
import type { KeptRow, KeptView, SheetOpsProblem } from "../grid/sheet/useSheetOps";
import {
  COEDIT_SENTENCES,
  answerCells,
  cellsOfOps,
  droppedText,
  opRejectedText,
  remapOps,
  whoName,
  type OverlayCell,
} from "./overlay";
import { remap } from "./positions";
import { hashPresenceColor } from "./presenceStore";

/** `POST …/tabs/{tab}/cells` takes at most 500 ops. */
export const COEDIT_MAX_OPS = 500;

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
  onRev?: (rev: number) => void;
  onReply?: (reply: ApplyOpsResponse) => void;
  onObjects?: (rev: number, changed: NonNullable<ApplyOpsResponse["objects"]>) => void;
  onExtracts?: (reply: ApplyOpsResponse) => void;
  onReload?: () => void | Promise<void>;
  now?: () => number;
}

interface Work {
  id: number;
  kind: "edit" | "ask" | "once" | "change";
  ops: CellOp[];
  /** The rev the ops' coordinates correspond to (and `base_rev` of the request). */
  baseRev: number;
  state: "queued" | "inflight" | "answered";
  make: (() => CellOp[]) | null;
  made: boolean;
  requestId: string | null;
  answerRev: number | null;
  answer: ApplyOpsResponse | null;
  answerOverlay: OverlayCell[] | null;
  hidden: boolean;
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
    total: rows.length,
    copyText: rows.map(r => `${r.tab === "" ? "" : `${r.tab}!`}${r.cell}\t${r.text}`).join("\n"),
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
  /** The rev the coordinates on screen (and of a new write) correspond to: it follows the steps applied. */
  private coordRev: number;
  private refreshMinMs: number;
  private problem: SheetOpsProblem | null = null;
  private keptOps: CellOp[] = [];
  private keptWhy: string | null = null;
  private refusal: string | null = null;
  private notice: string | null = null;
  private flash: CoeditFlash | null = null;
  /** Foreign edits events seen so far, by rev, for remapping works created before or after them. */
  private foreignEvents: { rev: number; steps: WireStep[] }[] = [];
  private appliedForeignRevs = new Set<number>();
  private myCells: { tab: string; r: number; c: number }[] = [];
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
    if (this.readTimer !== null) clearTimeout(this.readTimer);
    this.readTimer = null;
    for (const resolve of this.waiters.splice(0)) resolve();
  }

  // --- writing -----------------------------------------------------------------------------------------------------------

  /** Sends `ops` as batches of at most 500, one request at a time, in order. Resolves when they are answered or refused. */
  submit(ops: CellOp[]): Promise<void> {
    if (ops.length === 0) return Promise.resolve();
    const chunks: CellOp[][] = [];
    for (let i = 0; i < ops.length; i += COEDIT_MAX_OPS) chunks.push(ops.slice(i, i + COEDIT_MAX_OPS));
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

  private sendNow(kind: "once" | "change", ops: CellOp[]): Promise<ApplyOpsResponse> {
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
      answerOverlay: null,
      hidden: false,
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
            work.ops = work.make();
            work.made = true;
            work.baseRev = this.coordRev;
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
      this.notify();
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
      this.notify();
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
      } else work.fail(error);
      return this.fatal ? "stop" : "continue";
    }
    // Network or a 5xx: the server may have applied it. Keep it at the head with its write id, so a
    // retry is the same write to the server (its log answers the first answer, not a second write).
    work.state = "queued";
    this.offline = true;
    this.setProblem({
      kind: "error",
      message: sheetOpsErrorText(error, CONNECTION_LOST_TEXT),
      code: error instanceof ApiError ? error.code : undefined,
      unsent: [...this.queue.map(w => w.ops), ...this.answered.map(w => w.ops)],
      uncertain: true,
    });
    return "stop";
  }

  private fatalError(error: unknown, work: Work): void {
    this.fatal = true;
    const said = sheetOpsErrorText(error, "The change did not save.");
    this.setProblem({ kind: "error", message: said, code: error instanceof ApiError ? error.code : undefined, unsent: this.allUnsent(work), uncertain: !(error instanceof ApiError && error.status < 500) });
    this.keptOps = [...this.keptOps, ...this.allUnsent(work).flat()];
    this.keptWhy = said;
    this.failAll(error);
    this.notify();
  }

  private stopWith(error: unknown, sentence: string, code: string, work: Work): void {
    this.fatal = true;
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
    void error;
  }

  private finishStopped(): void {
    for (const resolve of this.waiters.splice(0)) resolve();
  }

  private setProblem(problem: SheetOpsProblem | null): void {
    this.problem = problem;
    this.notify();
  }

  // --- receiving ---------------------------------------------------------------------------------------------------------

  /** An `edits` event from the stream: my own is ignored for remapping and reads nothing. */
  applyEdits(event: EditsEvent): void {
    if (event.refresh_min_ms > 0) this.refreshMinMs = event.refresh_min_ms;
    if (event.client === this.host.client) {
      // My own write: its steps are never applied to my pending edits (their coordinates already
      // include my earlier writes), and it reads nothing — the answer moves the screen on.
      this.latestRev = Math.max(this.latestRev, event.rev);
      return;
    }
    const key = event.rev;
    if (!this.appliedForeignRevs.has(key)) {
      this.appliedForeignRevs.add(key);
      this.foreignEvents.push({ rev: event.rev, steps: event.steps });
      this.foreignEvents.sort((a, b) => a.rev - b.rev);
    }
    this.latestRev = Math.max(this.latestRev, event.rev);
    this.coordRev = Math.max(this.coordRev, event.rev);
    this.remapPendingThrough(event.rev, event.steps);
    this.detectOverwrite(event.rev, event.author, event.steps);
    this.recomputeOverlay();
    this.requestRead("event");
    this.notify();
  }

  private remapPendingThrough(rev: number, steps: readonly WireStep[]): void {
    for (const work of this.queue) {
      if (work.state === "answered" || work.baseRev >= rev) continue;
      work.ops = remapOps(work.ops, this.host.tab, steps);
      work.baseRev = rev;
    }
  }

  private detectOverwrite(rev: number, author: Person, steps: readonly WireStep[]): void {
    const tab = this.host.tab;
    let cells = this.currentCells();
    let hit: { tab: string; r: number; c: number } | null = null;
    for (const step of steps) {
      if (step.step === "lines" || step.step === "moved") {
        const moved: { tab: string; r: number; c: number }[] = [];
        for (const cell of cells) {
          const at = remap(cell, [step]);
          if (at !== null) moved.push(at);
        }
        cells = moved;
      } else if (step.step === "cells" && step.tab === tab) {
        for (const cell of cells) {
          if (hit === null && cell.tab === tab && step.ranges.some(r => cell.r >= r.r0 && cell.r <= r.r1 && cell.c >= r.c0 && cell.c <= r.c1)) {
            hit = { tab, r: cell.r, c: cell.c };
          }
        }
      }
    }
    if (hit !== null) {
      const who = whoName(author);
      this.flash = { tab, r: hit.r, c: hit.c, color: hashPresenceColor(author.id), who };
      this.notice = COEDIT_SENTENCES.changedCell(who, cellName(hit.r, hit.c));
    }
    void rev;
  }

  /** My recent cells (answered writes and pending overlay), at the current coordinates. */
  private currentCells(): { tab: string; r: number; c: number }[] {
    const out = new Map<string, { tab: string; r: number; c: number }>();
    for (const c of this.myCells) out.set(`${c.tab}:${c.r}:${c.c}`, c);
    for (const work of this.queue) {
      if (work.state === "answered") continue;
      for (const cell of cellsOfOps(work.ops, this.host.tab)) out.set(`${this.host.tab}:${cell.r}:${cell.c}`, { tab: this.host.tab, r: cell.r, c: cell.c });
    }
    return [...out.values()];
  }

  private onAnswered(work: Work, reply: ApplyOpsResponse): void {
    work.state = "answered";
    work.answer = reply;
    work.answerRev = reply.rev;
    work.answerOverlay = answerCells(cellsOfOps(work.ops, this.host.tab), reply, this.host.tab);
    this.latestRev = Math.max(this.latestRev, reply.rev);
    this.coordRev = Math.max(this.coordRev, reply.rev);
    this.host.onRev?.(reply.rev);
    this.host.onReply?.(reply);
    if (reply.objects !== undefined && reply.objects.length > 0) this.host.onObjects?.(reply.rev, reply.objects);
    this.host.onExtracts?.(reply);
    const drop = droppedText(reply.dropped);
    if (drop !== null) this.notice = drop;
    for (const cell of work.answerOverlay) this.myCells.push({ tab: this.host.tab, r: cell.r, c: cell.c });
    if (this.myCells.length > 200) this.myCells = this.myCells.slice(-200);
    // A read already past this rev has this write in the source: its overlay is not shown again.
    if (reply.rev > this.rev && !work.hidden) this.answered.push(work);
    else work.hidden = true;
    this.requestRead("answer");
    this.recomputeOverlay();
  }

  private requestRead(reason: "answer" | "event" | "resync"): void {
    if (this.disposed) return;
    if (this.readWanted === null || reason === "answer" || reason === "resync") this.readWanted = reason;
    this.scheduleRead();
  }

  /** A read waits while my unanswered write is on its way (or the connection is down): it must not show that write twice. */
  private canReadNow(): boolean {
    if (this.offline) return false;
    return !this.queue.some(w => w.state === "inflight");
  }

  private scheduleRead(): void {
    if (this.disposed || this.readBusy || this.readTimer !== null || this.readWanted === null || !this.canReadNow()) return;
    let wait = 0;
    if (this.readWanted !== "answer" && this.lastReadAt !== null) {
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
    let got: number | void = undefined;
    try {
      got = await this.host.read();
    } catch {
      // Keep what is shown; a later event asks again.
    }
    if (this.disposed) {
      this.readBusy = false;
      return;
    }
    const reported = typeof got === "number" && got > 0 ? got : 0;
    const reached = Math.max(this.rev, captured, reported);
    this.rev = reached;
    this.coordRev = Math.max(this.coordRev, reached);
    this.answered = this.answered.filter(w => (w.answerRev ?? 0) > this.rev);
    this.recomputeOverlay();
    this.readBusy = false;
    this.lastReadAt = this.host.now ? this.host.now() : Date.now();
    this.notify();
    if (this.readWanted !== null) this.scheduleRead();
    void wanted;
  }

  /** A `resync` event: the steps in between are not to be had; read the workbook again. */
  applyResync(event: ResyncEvent): void {
    this.foreignEvents = [];
    this.appliedForeignRevs.clear();
    this.refusal = null;
    this.notice = resyncSentence(event.reason);
    this.requestRead("resync");
    void this.host.onReload?.();
    this.notify();
  }

  /** The stream came back (a `hello` after a reconnect): the failed write goes again, as the same write. */
  onReconnect(): void {
    if (this.disposed) return;
    if (this.offline) {
      this.offline = false;
      this.problem = null;
      this.notify();
      void this.pump();
    }
    this.requestRead("event");
  }

  /** Retry an offline or failed write now (the tests' reconnect; the stream calls `onReconnect`). */
  retry(): void {
    this.onReconnect();
  }

  /** The tab was opened again at `rev`: the source holds that revision's cells. */
  resetRev(rev: number): void {
    this.rev = Math.max(this.rev, rev);
    this.latestRev = Math.max(this.latestRev, rev);
    this.coordRev = Math.max(this.coordRev, rev);
    this.answered = this.answered.filter(w => (w.answerRev ?? 0) > this.rev);
    this.recomputeOverlay();
    this.notify();
  }

  private recomputeOverlay(): void {
    const map = new Map<string, OverlayCell>();
    for (const work of [...this.queue, ...this.answered]) {
      if (work.hidden) continue;
      const cells = work.state === "answered" ? (work.answerOverlay ?? []) : cellsOfOps(work.ops, this.host.tab);
      for (const cell of cells) map.set(`${cell.r}:${cell.c}`, cell);
    }
    this.host.setOverlay([...map.values()]);
  }

  // --- what the screen asks ----------------------------------------------------------------------------------------------

  dismissProblem(): void {
    this.problem = null;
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
    this.problem = null;
    this.offline = false;
    this.fatal = false;
    this.notify();
    void this.host.onReload?.();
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
