import { useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import { ApiError, apiFetch } from "@/api/client";
import { errorText } from "@/lib/errorText";
import { pasteProblemText } from "../clipboard/pasteParse";
import { canRedoStep, canUndoStep, createSteps, popRedoStep, popUndoStep, pushStep, type Step } from "../../doc/docHistory";
import { StepStore } from "../../doc/stepStore";
import type { SheetCellSource } from "./SheetCellSource";
import { cellsOf } from "./cellsOf";
import { readsTable, tabOf } from "./opTab";
import { LayoutMoved, NotSent, sheetOpsErrorText } from "./sheetOpsErrors";
import { OPEN_GATE, type LeaseGate } from "../../collab/gate";
import { TEXT } from "../../collab/leaseController";
import { appliedOf, leaseCode } from "../../collab/leaseErrors";
import type { TabObjects, WorkbookDoc } from "@/api/generated/model";
import { splitKeptOps, tabNamesIn } from "../../collab/keptFormulas";
import { canReapply, copyTextOf, describeOps, MERGE_TEXT, UNMERGE_TEXT, type OpRow } from "../../collab/reapply";
import { isSignedOut, onSignOut } from "../../collab/signOutSync";
import { aboutOf, clearUnsent, clearUnsentExcept, entriesOf, loadUnsent, onLeftBehind, saveUnsent, splitByTab, unsentOf, updateLeftBehind, type Unsent, type UnsentEntry } from "../../collab/unsentStore";
import type { ApplyOpsResponse, CellOp, ExtractOp } from "./types";
import type { LinkedBlock } from "@/api/generated/model";
import { EarlierChange, isUnanswered } from "../../extract/extractErrors";
import { useCoedit, type CoeditMode } from "../../coedit/useCoedit";
import { MODE_OFF_KEPT_TEXT, MODE_OFF_TEXT } from "../../coedit/modeText";
import { writeIdFor } from "../../collab/writeId";

/** `POST …/cells` takes at most 500 ops. */
const MAX_OPS_PER_REQUEST = 500;

let writers = 0;
/** Unique also after a page reload: a copy from before it is nobody's. */
const newWriter = () => `${Date.now().toString(36)}.${++writers}`;


export interface SheetOpsProblem {
  /** `conflict`: another save got there first (409); `error`: anything else. */
  kind: "conflict" | "error";
  message: string;
  code?: string;
  /** Every batch not applied, in order: the failed one and the ones queued behind it. */
  unsent: CellOp[][];
  /** The revision the first unsent batch was typed on; zero or absent when the screen did not know it. */
  baseRev?: number;
  /** The request for the first of them got no answer (the network or the server failed): the server may have applied it. */
  uncertain?: boolean;
}

export interface UseSheetOpsOptions {
  ws: string;
  workbookId: string;
  tab: string;
  /** `null` for a live view. */
  session: string | null;
  /** The revision the tab was opened at, `null` when unknown; every reply moves it on. */
  rev: number | null;
  source: SheetCellSource;
  /** The workbook revision to send as `If-Match` right now, when the document editor owns it (a document save moves it too); `null`: this hook's own count. */
  currentRev?: () => number | null;
  /** Every reply of ours moved the workbook revision on. A 409 does not: it is someone else's write, see `onConflict`. */
  onRev?: (rev: number) => void;
  /** A reply carried the objects (tables, pivots, charts) of the sheets it changed, each list in full, at this revision. */
  onObjects?: (rev: number, changed: readonly TabObjects[]) => void;
  /** After a reply is in the source: what it says of the pivots (`headers`, `pivots_pending`) for the sheet to calculate them. */
  onReply?: (reply: ApplyOpsResponse) => void;
  /** The blocks of this sheet that are linked to a table, after every reply. */
  onExtracts?: (links: readonly LinkedBlock[]) => void;
  /** A request lost a version conflict (with the revision the server reports, when it does): the document must not take that revision, only a Reload may. */
  onConflict?: (currentVersion?: number) => void;
  /** Re-reads the workbook, document and token together, for Reload after a conflict; runs before the tab is re-opened. */
  reloadWorkbook?: () => Promise<void>;
  /** Re-reads the workbook's revision from the server; used when none is known and before a Reload re-opens the tab. */
  refreshRev?: () => Promise<number | null>;
  /** Runs one workbook write at a time, shared with the document's autosave: both move the same `If-Match`. */
  exclusive?: <T>(write: () => Promise<T>) => Promise<T>;
  /**
   * The server asked for a re-open (`reload: true`, or the user chose Reload after a conflict). A promise resolves once the new
   * snapshot is in `source` and `session` is the new one: until then nothing is sent, and what is typed waits.
   */
  onReload: () => void | Promise<void>;
  /** The edit lease (spec §4): asked before a batch is sent, and its headers go with the request. Without one nothing changes. */
  gate?: LeaseGate;
  /** Who is signed in. The ops not yet answered are kept for this user and workbook (S5 §5.1); `null` keeps nothing. */
  user?: string | null;
  /** The workbook's `layout_rev` as this tab last read it: kept ops are reapplied only when nothing moved since (S5 §5.3). */
  layoutRev?: () => number;
  /** The workbook's tab names now: a kept formula naming one that is gone is listed, never reapplied. */
  tabNames?: () => string[];
  /** The keys of the tabs, in the order of `tabNames`. */
  tabKeys?: () => string[];
  /** The top of the mixed undo stack is a doc change: the workbook editor applies it. */
  onDocStep?: (direction: "undo" | "redo", step: Extract<Step<unknown, CellOp>, { kind: "doc" }>) => void;
  /** The sheet's undo stack, when it must outlive this grid; its own otherwise. Fixed for the life of the hook. */
  steps?: StepStore;
  /** Edited together (`EditState.mode = "coedit"`): the co-edit queue replaces the lease write path. Absent: today's path. */
  coedit?: CoeditMode;
}

/** `epoch`: the layout the batch was made on (see `SheetOps.layoutEpoch`). */
type Batch = ({ kind: "edit"; ops: CellOp[]; ask?: Ask } | { kind: "undo" } | { kind: "redo" }) & { epoch: number; baseRev: number };

/** A batch whose asker waits for the answer: it is told of a refusal, and holds what to send again itself. */
interface Ask {
  /** Made when its turn comes, so it is built on what the batches before it left. */
  make: () => CellOp[];
  /** It names cells by address: refused when rows or columns moved since it was asked. */
  addressed: boolean;
  resolve: () => void;
  reject: (error: unknown) => void;
}

const isAsk = (batch: Batch | undefined): boolean => batch?.kind === "edit" && batch.ask !== undefined;

/** One line of the recovery list: what I typed and what the cell holds now. */
export interface KeptRow extends OpRow {
  now: string;
}

/** What the tab kept of unsent edits, for the recovery banner. */
export interface KeptView {
  rows: KeptRow[];
  /** How many changes there are, also past the 500 rows listed. */
  total: number;
  /** `address<TAB>text` for every change, for Copy all. */
  copyText: string;
  /** Nothing moved since, and this tab may write: Reapply is offered. */
  canReapply: boolean;
  /** Why Reapply is not offered, or null. */
  why: string | null;
}

export interface SheetOps {
  /** The key of the sheet these are the ops of. */
  tab: string;
  /** Sends one batch as one request and one undo step (a paste or fill is one batch). Refused while a problem stands. */
  /** `writeId` and `typedRev`: only for text the one-editor queue sent already and got no success for. */
  submit: (ops: CellOp[], writeId?: string, typedRev?: number) => Promise<void>;
  /**
   * Sends one extract op (G6) by itself, after the edits before it. It is one undo step. A refusal is thrown to the caller, who tells the
   * person: the op is never queued, kept in this browser or sent again, because it reads the table anew each time.
   */
  once: (op: ExtractOp) => Promise<ApplyOpsResponse>;
  /**
   * One change of an object (a move, a resize), sent once like `once` and refused to whoever asked; it can be redone. It names cells:
   * refused with `LayoutMoved` when rows or columns moved while it waited.
   */
  change: (ops: CellOp[]) => Promise<ApplyOpsResponse>;
  /**
   * One batch as one undo step, like `submit`, for a caller that keeps what was asked (a dialog, a menu): resolves once it is
   * applied, rejects with the server's error and then leaves no banner, nothing unsent and nothing kept. `make` runs when its
   * turn comes; no ops is nothing to do. The same array sent again after a lost connection is the same write to the server.
   * `addressed` (the default): it names cells, so it is refused with `LayoutMoved` when they moved since it was asked.
   */
  ask: (make: () => CellOp[], options?: { addressed?: boolean }) => Promise<void>;
  undo: () => Promise<void>;
  redo: () => Promise<void>;
  /** Also while the change to take back waits for its answer. */
  canUndo: boolean;
  canRedo: boolean;
  /** When the step that Undo would take was made (`stamp`), read live: Infinity for a change that is not answered yet, undefined for none. */
  undoTop: () => number | undefined;
  /** Batches typed but not yet answered. */
  pending: number;
  problem: SheetOpsProblem | null;
  /** What the user typed that never reached the server, kept for them to bring back: after Reload, and after the page was reloaded. */
  kept: KeptView | null;
  /** The browser could not store the unsent edits: they are lost if the page reloads, and typing goes on. */
  keepFailed: boolean;
  /** Sends the kept ops again; does nothing unless `kept.canReapply`. */
  reapplyKept: () => Promise<void>;
  /** Drops the kept edits (the banner asks first). */
  discardKept: () => void;
  reload: () => void;
  /** Opens the tab again in place. Nothing is sent meanwhile; what is typed waits and goes out on the new session. */
  reopen: () => Promise<void>;
  /** Rows, columns or tabs moved since this grid's cells were read: the tab must be opened again before anything typed is sent. */
  layoutMoved: () => boolean;
  /** This tab's own document save landed: it was made on this very grid, so a layout it moved (a tab added or renamed) is not a move under what is typed. */
  noteSave: () => void;
  /** Goes up each time a re-open brought moved rows or columns: a draft begun before it belongs to another layout. */
  layoutEpoch: () => number;
  /** Lists ops for the person to enter again (Copy all) instead of sending them: their cells moved. */
  setAside: (ops: CellOp[]) => void;
  /** Co-editing: shows what waits again after the source read its cells anew. */
  redraw?: () => void;
  /** Resolves once every queued batch has been answered (or the queue stopped on a problem): what must wait for the server's latest state. */
  idle: () => Promise<void>;
  /** Nothing is waiting, in flight or refused: every batch the user made has been answered. Reads the live state, not the last render's. */
  settled: () => boolean;
  /** Puts a document change (a tab added, renamed, moved…) on the same undo stack as the cell batches. */
  recordDocStep: (before: unknown, after: unknown) => void;
  dismissProblem: () => void;
  /** Why the last edit was refused for where it is (a table or pivot in the way). Nothing of it was made, and later edits are saved. */
  refusal?: string | null;
  dismissRefusal?: () => void;
  /** Edited together: a short message for the status bar or the top of the grid (`Lan changed C4`, dropped cells). */
  notice?: string | null;
  /** Edited together: the co-edit banner replaces the one-editor banner. */
  coedit?: boolean;
  /** Edited together: the sheet is read-only while this sentence stands. */
  readOnly?: string | null;
  /** Edited together: a cell of mine another person changed, to flash in their colour. */
  flash?: { tab: string; r: number; c: number; color: number; who: string } | null;
  dismissNotice?: () => void;
}

/** The server refused the edit for where it is: the workbook is not newer than ours, and the next edit may well be fine. */
const isOverlap = (error: unknown): boolean => error instanceof ApiError && error.status === 409 && error.code === "object_overlap";
/** Refused for what the server is set to, not for its version. */
const isSetting = (error: unknown) => error instanceof ApiError && error.status === 409 && error.code === "doc_schema";
/** Text a person typed or pasted: worth keeping when it is refused. */
const holdsText = (op: CellOp) => op.op === "set" || op.op === "set_all" || op.op === "set_range";

/** A chunk failed after earlier chunks of the same batch were applied: carries their replies. */
class ChunkFailure {
  constructor(
    readonly cause: unknown,
    readonly replies: ApplyOpsResponse[],
  ) {}
}

function combine(replies: ApplyOpsResponse[]): ApplyOpsResponse {
  const last = replies[replies.length - 1]!;
  return {
    ...last,
    changed: replies.flatMap(r => r.changed),
    styles: replies.flatMap(r => r.styles),
    inverse: [...replies].reverse().flatMap(r => r.inverse),
    reload: replies.some(r => r.reload),
  };
}

const countOf = (op: CellOp): number => (op.op === "set_range" ? op.inputs.reduce((n, row) => n + row.length, 0) : 1);

/** The text each cell of an op holds now, in the order `describeOps` lists them: for an op that is not a set, its first target cell; "" where there is none. */
function nowOf(op: CellOp, tab: string, source: SheetCellSource): string[] {
  if ((tabOf(op) ?? tab) !== tab) return op.op === "set_range" ? op.inputs.flatMap(row => row.map(() => "")) : [""];
  const first = (r: { r0: number; c0: number; r1: number; c1: number }) => [source.input(Math.min(r.r0, r.r1), Math.min(r.c0, r.c1))];
  switch (op.op) {
    case "set":
      return [source.input(op.r, op.c)];
    case "set_range":
      return op.inputs.flatMap((row, i) => row.map((_, j) => source.input(op.r + i, op.c + j)));
    case "set_all":
    case "clear":
      return first(op.range);
    case "copy":
    case "fill":
      return first(op.dst);
    case "move":
      return [source.input(op.dst.r, op.dst.c)];
    case "merge": {
      const at = source.mergeAt(Math.min(op.range.r0, op.range.r1), Math.min(op.range.c0, op.range.c1));
      return [at === undefined ? "Not merged" : MERGE_TEXT[op.mode]];
    }
    case "unmerge":
      return [source.mergeAt(Math.min(op.range.r0, op.range.r1), Math.min(op.range.c0, op.range.c1)) === undefined ? UNMERGE_TEXT : "Still merged"];
    default:
      return [""];
  }
}

/**
 * Doing these twice is not the same as doing them once: a move empties its source, an insert or delete shifts rows again,
 * and a copy (a paint format is a copy of formats) can read cells that its first run already changed.
 * Opening a group again closes it.
 * Everything else sets an absolute state (typed text, a style patch, a border preset, a merge or unmerge of a range, a
 * clear, a resize, a freeze), so a second run leaves the sheet as the first did.
 */
const NOT_REPEATABLE = new Set<string>(["pivot_toggle", "move", "copy", "insert_rows", "insert_cols", "delete_rows", "delete_cols"]);

/** An extract's own step cannot be sent again: what redoes it is what the answer to its undo names. */
const NO_REDO: CellOp[] = [];

const foldName = (name: string) => name.trim().normalize("NFC").toLowerCase();

/** Typed text of ops that is a formula. */
function formulaInputs(ops: readonly CellOp[]): string[] {
  return ops.flatMap(op => (op.op === "set" || op.op === "set_all" ? [op.input] : op.op === "set_range" ? op.inputs.flat() : [])).filter(i => i.startsWith("="));
}

/** A kept formula that names a tab that existed when it was typed and is not there now (renamed or deleted). Formulas are never rewritten. */
function namesGoneTab(kept: Unsent, tabNamesNow: readonly string[], tabKeysNow: readonly string[]): boolean {
  if (kept.tabNames === undefined) return false;
  if (kept.tabKeys !== undefined && kept.tabKeys.length === kept.tabNames.length && tabKeysNow.length === tabNamesNow.length) {
    // Names against keys, then and now: a name that changed tab, a name that is gone, or a formula that may name a tab by text.
    const doc = (names: readonly string[], keys: readonly string[]) => ({ tabs: names.map((name, i) => ({ key: keys[i], name })) }) as unknown as WorkbookDoc;
    return splitKeptOps(kept.ops, doc(kept.tabNames, kept.tabKeys), doc(tabNamesNow, tabKeysNow)).list.length > 0;
  }
  const then = new Set(kept.tabNames.map(foldName));
  const now = new Set(tabNamesNow.map(foldName));
  return formulaInputs(kept.ops).some(input => tabNamesIn(input).names.some(n => then.has(n) && !now.has(n)));
}

/** Typing and clearing that never got a yes: the server would take it as new typing. Anything else stays listed for the person. */
function canHandOver(problem: SheetOpsProblem): boolean {
  // Not an answer about the text itself: none at all, a version that moved, or another's control.
  const unanswered = problem.uncertain === true || problem.code === "version_conflict" || problem.code === "edit_locked";
  return unanswered && problem.unsent.length > 0 && problem.unsent.every(ops => ops.every(op => holdsText(op) || op.op === "clear"));
}

function knownRev(rev: number | undefined): rev is number {
  return typeof rev === "number" && Number.isFinite(rev) && rev > 0;
}

/**
 * Sends cell ops to `POST …/tabs/{tab}/cells`: one request in flight at a time with `If-Match: rev`, later batches
 * queued in order, the typed text shown at once and the server's value merged on reply. A 409 or any error stops the queue and
 * keeps the unsent ops. Undo and redo send the `inverse` the server returned, through the same queue.
 */
export function useSheetOps(options: UseSheetOpsOptions): SheetOps {
  const handbackRef = useRef<(drained: { ops: CellOp[]; why: string | null }) => boolean>(() => false);
  const coeditOps = useCoedit(options, handbackRef);
  const alive = useRef(true);
  const [modeOffNotice, setModeOffNotice] = useState<string | null>(null);
  const dismissModeOffNotice = useCallback(() => setModeOffNotice(null), []);
  const optionsRef = useRef(options);
  useEffect(() => {
    optionsRef.current = options;
  });
  const revRef = useRef(options.rev);
  const queue = useRef<Batch[]>([]);
  const busy = useRef(false);
  const [steps] = useState(() => options.steps ?? new StepStore());
  const problemRef = useRef<SheetOpsProblem | null>(null);
  const idleWaiters = useRef<(() => void)[]>([]);
  /**
   * The requests of a big undo/redo that already went through while a later one is still to be sent. `ops`: what they sent, so the
   * step is whole again once the rest lands. `inverse`: what undoes them; null once one landed without an answer to read it from.
   */
  const carry = useRef<{ kind: "undo" | "redo"; ops: CellOp[]; inverse: CellOp[] | null } | null>(null);
  const [pending, setPending] = useState(0);
  /** One op sent by itself (`alone`) is on its way. */
  const aloneNow = useRef(false);
  /** Of the changes that wait for their answer, how many an Undo pressed now can take back, those already asked for left out. */
  const [ahead, setAhead] = useState(0);
  const [problem, setProblem] = useState<SheetOpsProblem | null>(null);
  const [refusal, setRefusal] = useState<string | null>(null);
  const [kept, setKeptState] = useState<Unsent | null>(() => {
    const { user, workbookId } = options;
    if (user == null || isSignedOut()) return null;
    // Another person signed in on this browser tab since: their kept edits are not ours to keep either.
    clearUnsentExcept(user);
    const found = loadUnsent(user, workbookId);
    return found !== null && found.ops.length > 0 ? found : null;
  });
  const keptRef = useRef(kept);
  const [keepFailed, setKeepFailed] = useState(false);
  /** The workbook revision the ops waiting in the queue were made on: the reply of my own last write moves it on. */
  const baseRef = useRef(0);
  /** The revision up to which the grid's rows and columns are known to be right: its open, then each reply to our own writes. */
  const gridRev = useRef(options.rev ?? 0);
  const epoch = useRef(0);
  /** A re-open in progress; every request waits for it. */
  const hold = useRef<{ done: Promise<void>; release: () => void; count: number; landed: boolean } | null>(null);
  const sending = useRef<Promise<unknown> | null>(null);
  const stepState = useSyncExternalStore(steps.subscribe, () => steps.current);

  useEffect(
    () => () => {
      alive.current = false;
      const waiters = idleWaiters.current;
      idleWaiters.current = [];
      for (const resolve of waiters) resolve();
      // The tab was left before its re-open landed. Whether rows moved is not known, and the write would carry the revision the workbook
      // read brought, so the server could not refuse an old address: nothing is sent, what waits stays in the kept copy.
      if (hold.current !== null) epoch.current += 1;
      hold.current?.release();
      hold.current = null;
    },
    [],
  );

  useEffect(() => {
    if (!busy.current) revRef.current = options.rev;
  }, [options.rev]);

  /** Marks this queue's ops in the kept copy. A new one each time its ops move to the list: from then on they wait for no answer. */
  const writer = useRef<string>(newWriter());
  /** The tab was left; requests on their way still get their answers. */
  const left = useRef(false);
  useEffect(() => {
    left.current = false;
    return () => {
      left.current = true;
    };
  }, []);

  const setKept = useCallback((next: Unsent | null) => {
    keptRef.current = next;
    setKeptState(next);
    writer.current = newWriter();
  }, []);

  // A tab that was left (this one, opened again since, or another) got an answer: its saved edits leave the list.
  useEffect(
    () =>
      onLeftBehind((user, wb, from, entries) => {
        const now = keptRef.current;
        if (now === null || user !== optionsRef.current.user || wb !== optionsRef.current.workbookId) return;
        const before = entriesOf(now);
        if (!before.some(e => e.by === from)) return;
        const next = unsentOf([...before.filter(e => e.by !== from), ...entries], aboutOf(now));
        keptRef.current = next;
        setKeptState(next);
      }),
    [],
  );

  const typedEntries = useCallback((batches: readonly CellOp[][], inFlight: boolean): UnsentEntry[] => {
    const { tab } = optionsRef.current;
    // The first batch is the one in a request (or the one whose request just failed without an answer): the server may have it.
    return batches.flatMap((ops, b) => ops.map((op): UnsentEntry => ({ op: tabOf(op) == null && !readsTable(op) ? ({ ...op, tab } as CellOp) : op, sent: inFlight && b === 0, by: writer.current })));
  }, []);

  /**
   * The kept copy as it should be now: this tab's list on screen, then `batches`, beside what the other tabs keep. Theirs is read
   * again each time: a tab that was left gets its answers meanwhile, and writing back the copy this tab found when it opened would
   * list edits that are saved.
   */
  const compose = useCallback((batches: readonly CellOp[][], baseRev: number, inFlight: boolean): { next: Unsent | null; others: Unsent | null } => {
    const { user, workbookId, tab, tabNames, tabKeys } = optionsRef.current;
    const stored = user == null ? null : loadUnsent(user, workbookId);
    const others = stored === null ? null : splitByTab(stored, tab).rest;
    const listed = entriesOf(keptRef.current).filter(e => (tabOf(e.op) ?? tab) === tab);
    const typed = typedEntries(batches, inFlight);
    const bases = [...(others === null ? [] : [others.baseRev]), ...(listed.length === 0 ? [] : [keptRef.current!.baseRev]), ...(typed.length === 0 ? [] : [baseRev])];
    const about = { baseRev: Math.min(...bases), tabNames: tabNames?.(), ...(tabKeys === undefined ? {} : { tabKeys: tabKeys() }) };
    return { next: unsentOf([...entriesOf(others), ...listed, ...typed], about), others };
  }, [typedEntries]);

  /** Keeps `batches` (and the list on screen) for this user and workbook; nothing when none is signed in. */
  const keep = useCallback((batches: readonly CellOp[][], baseRev: number, inFlight = false) => {
    const { user, workbookId, tabNames, tabKeys } = optionsRef.current;
    if (user == null || isSignedOut()) return;
    if (left.current) {
      updateLeftBehind(user, workbookId, writer.current, typedEntries(batches, inFlight), { baseRev, tabNames: tabNames?.(), ...(tabKeys === undefined ? {} : { tabKeys: tabKeys() }) });
      return;
    }
    const { next, others } = compose(batches, baseRev, inFlight);
    if (next === null) clearUnsent(user, workbookId);
    // Too large or refused: the older copy went with it, and what the other tabs keep must not.
    else if (saveUnsent(user, workbookId, next) === "too_large") {
      if (others !== null) saveUnsent(user, workbookId, others);
      setKeepFailed(batches.length > 0);
      return;
    }
    setKeepFailed(false);
  }, [compose, typedEntries]);

  /** The ops not yet answered, batch by batch, in the order they will be sent. */
  const waiting = useCallback((): CellOp[][] => {
    const out: CellOp[][] = [];
    let changes = 0;
    for (const batch of queue.current) {
      if (batch.kind === "edit") {
        changes += 1;
        if (batch.ask === undefined) out.push(batch.ops);
      } else if (batch.kind === "undo" && changes > 0) {
        // It takes back a change of this very queue: what it will send is in the answer that has not come.
        changes -= 1;
      } else {
        const step = batch.kind === "undo" ? steps.current.undo.at(-1) : steps.current.redo[0];
        if (step?.kind === "cells") out.push(batch.kind === "undo" ? step.undo : step.redo);
      }
    }
    return out;
  }, [steps]);

  /** How many changes that are not answered yet stand on top of the steps: a queued undo takes the newest, then a step. */
  const unanswered = useCallback((): { changes: number; steps: number } => {
    let changes = aloneNow.current ? 1 : 0;
    let left = steps.current.undo.length;
    for (const batch of queue.current) {
      if (batch.kind !== "undo") changes += 1;
      else if (changes > 0) changes -= 1;
      else left -= 1;
    }
    return { changes, steps: Math.max(0, left) };
  }, [steps]);
  const countPending = useCallback(() => {
    setPending(queue.current.length + (aloneNow.current ? 1 : 0));
    const { changes, steps: left } = unanswered();
    setAhead(changes + left);
  }, [unanswered]);
  /** Undo pressed right after a change was about that change: when it is refused, the undo goes with it and takes nothing else back. */
  const dropItsUndo = useCallback(() => {
    if (queue.current[0]?.kind === "undo") queue.current.shift();
  }, []);

  /** Tells the askers still in the queue that their batch will not be sent. */
  const refuseAsks = useCallback((error: unknown) => {
    for (const batch of queue.current) if (batch.kind === "edit") batch.ask?.reject(error);
  }, []);

  useEffect(
    () =>
      onSignOut(() => {
        // Signing out here or in another tab: the list and the kept copy are the previous person's, and so is what waits for a re-open.
        if (hold.current !== null) {
          epoch.current += 1;
          refuseAsks(new NotSent());
          queue.current = [];
        }
        keptRef.current = null;
        setKeptState(null);
        setKeepFailed(false);
      }),
    [refuseAsks],
  );

  const layoutMoved = useCallback(() => (optionsRef.current.layoutRev?.() ?? 0) > gridRev.current, []);

  /** The re-open is in: what waits goes on, unless rows or columns moved under it. */
  const landed = useCallback(() => {
    const { source, currentRev } = optionsRef.current;
    if (layoutMoved()) {
      carry.current = null;
      epoch.current += 1;
      steps.current = createSteps();
      baseRef.current = gridRev.current;
    } else {
      // The document was read again too, so its own steps would bring an old one back; the cells' steps still fit.
      const cells = (list: Step<unknown, CellOp>[]) => list.filter(s => s.kind === "cells");
      steps.current = { ...steps.current, undo: cells(steps.current.undo), redo: cells(steps.current.redo) };
      source.setPending(queue.current.flatMap(b => (b.kind === "edit" ? b.ops.flatMap(cellsOf) : [])));
    }
    gridRev.current = Math.max(gridRev.current, currentRev?.() ?? revRef.current ?? 0);
  }, [layoutMoved, steps]);

  /** Opens the tab again (after `read`, which reads the workbook) with every request on hold from this moment. */
  const reopenAfter = useCallback(
    async (read?: () => Promise<unknown>): Promise<void> => {
      if (hold.current === null) {
        let release = () => {};
        const done = new Promise<void>(resolve => {
          release = resolve;
        });
        hold.current = { done, release, count: 0, landed: false };
      }
      const mine = hold.current;
      mine.count += 1;
      try {
        // A request already on its way changes what the new snapshot must hold.
        if (sending.current !== null) await sending.current.catch(() => undefined);
        if (read !== undefined) await read().catch(() => undefined);
        await optionsRef.current.onReload();
        mine.landed = true;
      } catch {
        // No new snapshot: the screen says why. What waited must not go out on the old grid.
        mine.landed = false;
      } finally {
        mine.count -= 1;
        if (mine.count === 0 && hold.current === mine) {
          if (mine.landed) landed();
          else epoch.current += 1;
          hold.current = null;
          mine.release();
        }
      }
    },
    [landed],
  );
  const reopen = useCallback(() => reopenAfter(), [reopenAfter]);

  /** Keeps `batches` and shows them in the list (with Copy all) at once; `base` says which revision they were typed on. */
  const list = useCallback(
    (batches: CellOp[][], base: number, uncertain: boolean) => {
      keep(batches, base, uncertain);
      setKept(compose(batches, base, uncertain).next);
    },
    [compose, keep, setKept],
  );
  /** The revision of the grid the ops now being typed belong to: while a re-open is on its way the workbook's own revision is ahead of it. */
  const typedOn = useCallback((): number => {
    const now = optionsRef.current.currentRev?.() ?? revRef.current ?? 0;
    return hold.current !== null || layoutMoved() ? Math.min(now, gridRev.current) : now;
  }, [layoutMoved]);
  /** A revision older than the last move, so the list says why it is not offered to be sent again. */
  const beforeMove = useCallback(() => Math.max(0, Math.min(baseRef.current, (optionsRef.current.layoutRev?.() ?? 0) - 1)), []);

  const setAside = useCallback(
    (ops: CellOp[]) => {
      if (ops.length === 0) return;
      list([ops], beforeMove(), false);
      if (queue.current.length > 0) keep(waiting(), baseRef.current, busy.current);
    },
    [beforeMove, keep, list, waiting],
  );

  // When co-editing is turned off, what its queue could not answer goes to the visible one-editor kept list.
  handbackRef.current = ({ ops }) => {
    if (!alive.current) return false;
    if (ops.length > 0) list([ops], beforeMove(), false);
    const hasKept = ops.length > 0 || keptRef.current !== null;
    setModeOffNotice(hasKept ? MODE_OFF_KEPT_TEXT : MODE_OFF_TEXT);
    return true;
  };
  const coeditOn = coeditOps !== null;
  useEffect(() => {
    if (coeditOn) setModeOffNotice(null);
  }, [coeditOn]);

  const fail = useCallback((error: unknown) => {
    const { source } = optionsRef.current;
    const failedBase = queue.current[0]?.baseRev ?? baseRef.current;
    const unsent = waiting();
    refuseAsks(new NotSent());
    queue.current = [];
    source.clearPending();
    if (error instanceof LayoutMoved) {
      countPending();
      // Never past the grid they were typed on: Reapply is offered only when the workbook read next shows that nothing moved.
      if (unsent.length > 0) list(unsent, Math.min(baseRef.current, gridRev.current), false);
      return;
    }
    // `edit_locked` and `edit_lost` are about control, not the version: the document is not stale, nothing to reload.
    const lease = leaseCode(error);
    if (lease !== null && error instanceof ApiError) optionsRef.current.gate?.refused(lease, error.body);
    const conflict = error instanceof ApiError && error.status === 409 && lease === null && !isOverlap(error) && !isSetting(error);
    if (conflict) {
      // The write that beat ours moved the workbook on, and its document may be newer than ours: nothing sends its revision before a Reload has read both.
      const current = (error.body as { details?: { current_version?: unknown } } | undefined)?.details?.current_version;
      const rev = typeof current === "number" ? current : typeof current === "string" ? Number.parseInt(current.replace(/[^0-9]/g, ""), 10) : Number.NaN;
      optionsRef.current.onConflict?.(Number.isFinite(rev) ? rev : undefined);
    }
    const next: SheetOpsProblem = {
      kind: conflict ? "conflict" : "error",
      message: lease !== null ? (lease === "edit_lost" ? TEXT.lost : ((optionsRef.current.gate ?? OPEN_GATE).refusal() ?? "Someone else is editing this workbook.")) : (pasteProblemText(error instanceof ApiError && unsent[0]?.some(op => op.op === "set_range" && op.from_data_tab != null) === true ? error.code : undefined) ?? sheetOpsErrorText(error, "The change did not save.")),
      code: error instanceof ApiError ? error.code : undefined,
      unsent,
      baseRev: failedBase,
      uncertain: !(error instanceof ApiError && error.status < 500),
    };
    // What was not answered stays in this tab's storage: a reload, a sign-in again or a tab that lost control finds it there.
    if (lease === "edit_lost" && unsent.length > 0) {
      // Control went to someone else: nothing here is wrong to retry. The typed values are listed now (with Copy all), not after a Reload.
      problemRef.current = null;
      setProblem(null);
      countPending();
      list(unsent, baseRef.current, next.uncertain === true);
      return;
    }
    problemRef.current = next;
    setProblem(next);
    countPending();
    keep(unsent, baseRef.current, next.uncertain === true);
  }, [countPending, keep, list, refuseAsks, waiting]);

  const carriedOps = useCallback((kind: "undo" | "redo"): CellOp[] => (carry.current?.kind === kind ? carry.current.ops : []), []);

  /** The part of an undo/redo that is still to be sent stays on its side of the stack. */
  const cutStep = useCallback((kind: "undo" | "redo", rest: CellOp[]) => {
    const now = steps.current;
    const top = kind === "undo" ? now.undo.at(-1) : now.redo[0];
    if (top?.kind !== "cells") return;
    steps.current = kind === "undo" ? { ...now, undo: [...now.undo.slice(0, -1), { ...top, undo: rest }] } : { ...now, redo: [{ ...top, redo: rest }, ...now.redo.slice(1)] };
  }, [steps]);

  /** An undo/redo is done: its step goes to the other side, whole, with what the server said undoes it (`sent` and `inverse` are the last request's). */
  const crossOver = useCallback((kind: "undo" | "redo", sent: CellOp[], inverse: CellOp[]) => {
    const now = steps.current;
    const top = kind === "undo" ? now.undo.at(-1) : now.redo[0];
    const before = carry.current?.kind === kind ? carry.current : null;
    carry.current = null;
    if (top?.kind !== "cells") return;
    const done = [...(before?.ops ?? []), ...sent];
    // One answer was lost, so the inverse is not complete: the step's own ops for that direction are.
    const back = before === null ? inverse : before.inverse === null ? (kind === "undo" ? top.redo : top.undo) : [...inverse, ...before.inverse];
    const popped = kind === "undo" ? popUndoStep(now, { kind: "cells", undo: done, redo: back }) : popRedoStep(now, { kind: "cells", undo: back, redo: done });
    if (popped !== null) steps.current = popped.history;
  }, [steps]);

  /**
   * `details.applied`: the answer to this write was lost and its retry found it already landed. That one request is done; the workbook
   * and the tab are read again (the next write needs the new revision), and what was typed behind it waits for that and is sent.
   */
  const landedAlready = useCallback(
    (batch: Batch, ops: CellOp[]) => {
      const { source, reloadWorkbook, refreshRev } = optionsRef.current;
      const rest = ops.slice(MAX_OPS_PER_REQUEST);
      let landedAsk: Ask | null = null;
      if (batch.kind === "edit") {
        if (rest.length > 0) queue.current[0] = { ...batch, ops: rest };
        else {
          queue.current.shift();
          landedAsk = batch.ask ?? null;
        }
      } else {
        // Its inverse was in the lost answer: the step crosses over with the ops it already has for the other direction.
        carry.current = { kind: batch.kind, ops: [...carriedOps(batch.kind), ...ops.slice(0, MAX_OPS_PER_REQUEST)], inverse: null };
        if (rest.length > 0) cutStep(batch.kind, rest);
        else {
          queue.current.shift();
          crossOver(batch.kind, [], []);
        }
      }
      source.clearPending();
      source.setPending(queue.current.flatMap(b => (b.kind === "edit" ? b.ops.flatMap(cellsOf) : [])));
      keep(waiting(), baseRef.current);
      countPending();
      // The asker hears it once the document read again holds what it asked for.
      void reopenAfter(reloadWorkbook ?? refreshRev).then(() => landedAsk?.resolve());
    },
    [carriedOps, countPending, crossOver, cutStep, keep, reopenAfter, waiting],
  );

  /** Control is held and no re-open is on its way. `madeOn`: the layout a batch was typed on; null for one that names no cell. Answers the layout now. */
  const ready = useCallback(async (madeOn: number | null): Promise<number> => {
    const gate = optionsRef.current.gate ?? OPEN_GATE;
    // Control first, outside the write queue: getting it may load the latest revision, which needs a turn of that queue.
    for (;;) {
      if (!(await gate.ensure())) throw new ApiError(409, gate.refusal() ?? "Someone else is editing this workbook.", "edit_locked");
      if (hold.current === null) break;
      // The tab is being opened again: the request waits, then goes with the new session, or not at all when its cells moved.
      while (hold.current !== null) await hold.current.done;
      if (madeOn !== null && madeOn !== epoch.current) break;
      // Control may have gone while it waited: ask again.
    }
    if (madeOn !== null && madeOn !== epoch.current) throw new LayoutMoved();
    return epoch.current;
  }, []);

  const postOne = useCallback(async (ops: (CellOp | ExtractOp)[], madeOn: number): Promise<ApplyOpsResponse> => {
    const { ws, workbookId, tab } = optionsRef.current;
    const path = `/v1/ws/${encodeURIComponent(ws)}/sheets/${encodeURIComponent(workbookId)}/tabs/${encodeURIComponent(tab)}/cells`;
    const gate = optionsRef.current.gate ?? OPEN_GATE;
    await ready(madeOn);
    const { session, exclusive } = optionsRef.current;
    const send = async (): Promise<ApplyOpsResponse> => {
      const { currentRev, refreshRev } = optionsRef.current;
      // It waited its turn behind a read of the workbook that brought moved rows: the revision is new, the address is not.
      if (madeOn !== epoch.current || layoutMoved()) throw new LayoutMoved();
      let rev = currentRev?.() ?? revRef.current;
      if (rev === null && refreshRev !== undefined) rev = await refreshRev();
      // From here the server may have it, whatever happens to the page: a reload must not offer a move or an insert again.
      keep(waiting(), baseRef.current, !isAsk(queue.current[0]));
      const res = await apiFetch(path, {
        method: "POST",
        headers: { "Content-Type": "application/json", "If-Match": String(rev), ...gate.headers(ops) },
        body: JSON.stringify({ session, ops }),
      });
      gate.settle(ops);
      const body = (await res.json()) as ApplyOpsResponse;
      revRef.current = body.rev;
      optionsRef.current.onRev?.(body.rev);
      // Inside the write's turn: a document save waiting behind it must already hold these objects.
      optionsRef.current.onExtracts?.(body.extracts ?? []);
      if (body.objects != null && body.objects.length > 0) optionsRef.current.onObjects?.(body.rev, body.objects);
      return body;
    };
    try {
      const request = exclusive === undefined ? send() : exclusive(send);
      sending.current = request;
      return await request;
    } catch (error) {
      // A reply that says no ends this write; a lost connection leaves its id for the same write sent again.
      if (error instanceof ApiError && error.status < 500) gate.settle(ops);
      throw error;
    } finally {
      sending.current = null;
    }
  }, [keep, layoutMoved, ready, waiting]);

  /** One batch as one undo step, sent in requests of at most 500 ops; the inverse of the whole is the chunks' inverses, last chunk first. */
  const post = useCallback(
    async (ops: CellOp[], madeOn: number): Promise<ApplyOpsResponse> => {
      if (ops.length <= MAX_OPS_PER_REQUEST) return postOne(ops, madeOn);
      const replies: ApplyOpsResponse[] = [];
      try {
        for (let i = 0; i < ops.length; i += MAX_OPS_PER_REQUEST) replies.push(await postOne(ops.slice(i, i + MAX_OPS_PER_REQUEST), madeOn));
      } catch (error) {
        throw new ChunkFailure(error, replies);
      }
      return combine(replies);
    },
    [postOne],
  );

  /** Earlier chunks of a failed batch are applied on the server: show them, give them an undo step, and leave only the rest unsent. */
  const keepApplied = useCallback((batch: Batch, ops: CellOp[], done: ApplyOpsResponse[]) => {
    if (done.length === 0) return;
    const { source } = optionsRef.current;
    const appliedOps = ops.slice(0, done.length * MAX_OPS_PER_REQUEST);
    const rest = ops.slice(done.length * MAX_OPS_PER_REQUEST);
    const combined = combine(done);
    source.merge(combined);
    source.applyLayout(appliedOps);
    optionsRef.current.onReply?.(combined);
    if (combined.reload && source.canRead) void source.reloadVisible().catch(() => undefined);
    if (batch.kind !== "edit") {
      const earlier = carry.current?.kind === batch.kind ? carry.current.inverse : [];
      carry.current = { kind: batch.kind, ops: [...carriedOps(batch.kind), ...appliedOps], inverse: earlier === null ? null : [...combined.inverse, ...earlier] };
    }
    baseRef.current = done[done.length - 1]!.rev;
    gridRev.current = Math.max(gridRev.current, baseRef.current);
    if (batch.kind === "edit") {
      steps.current = pushStep(steps.current, { kind: "cells", undo: combined.inverse, redo: appliedOps });
      queue.current[0] = { ...batch, ops: rest };
    } else cutStep(batch.kind, rest);
  }, [carriedOps, cutStep, steps]);

  /** The asker at the head of the queue is told no; what waits behind it goes on. */
  const refuseAsk = useCallback((asker: Ask, error: unknown) => {
    queue.current.shift();
    dropItsUndo();
    countPending();
    const lease = leaseCode(error);
    if (lease !== null && error instanceof ApiError) optionsRef.current.gate?.refused(lease, error.body);
    asker.reject(error);
  }, [countPending, dropItsUndo]);

  /** One batch was refused for where it is: it leaves the queue with its reason, its text is listed, and what was made after it goes on. */
  const turnedAway = useCallback(
    (batch: Batch, error: ApiError) => {
      const { source } = optionsRef.current;
      queue.current.shift();
      if (batch.kind === "edit") dropItsUndo();
      source.clearPending();
      source.setPending(queue.current.flatMap(b => (b.kind === "edit" ? b.ops.flatMap(cellsOf) : [])));
      const typed = batch.kind === "edit" ? batch.ops.filter(holdsText) : [];
      if (typed.length > 0) list([typed], baseRef.current, false);
      keep(waiting(), baseRef.current);
      const said = errorText(error, "This change does not fit where it was made, so it was not saved.");
      setRefusal(/[.!?]$/.test(said) ? said : `${said}.`);
      countPending();
    },
    [countPending, dropItsUndo, keep, list, waiting],
  );

  const pump = useCallback(async (): Promise<void> => {
    if (busy.current) return;
    busy.current = true;
    try {
      while (queue.current.length > 0 && problemRef.current === null && optionsRef.current.coedit?.enabled !== true) {
        const batch = queue.current[0]!;
        let ops: CellOp[];
        if (batch.kind === "edit") {
          if (batch.ask !== undefined) {
            try {
              // Getting control can load what somebody else changed meanwhile: the ops are made on that, not on what was on screen.
              batch.epoch = await ready(batch.ask.addressed ? batch.epoch : null);
              batch.ops = batch.ask.make();
            } catch (error) {
              refuseAsk(batch.ask, error);
              continue;
            }
            if (batch.ops.length === 0) {
              queue.current.shift();
              countPending();
              batch.ask.resolve();
              continue;
            }
          }
          ops = batch.ops;
        } else {
          const step = batch.kind === "undo" ? steps.current.undo.at(-1) : steps.current.redo[0];
          if (step === undefined) {
            queue.current.shift();
            countPending();
            continue;
          }
          if (step.kind === "doc") {
            queue.current.shift();
            countPending();
            const popped = batch.kind === "undo" ? popUndoStep(steps.current) : popRedoStep(steps.current);
            if (popped !== null) steps.current = popped.history;
            optionsRef.current.onDocStep?.(batch.kind, step);
            continue;
          }
          ops = batch.kind === "undo" ? step.undo : step.redo;
          // The undo of an extract landed without its answer: the cells it removed were never named, so there is nothing to bring back.
          if (ops === NO_REDO) {
            queue.current.shift();
            countPending();
            steps.current = { ...steps.current, redo: steps.current.redo.slice(1) };
            continue;
          }
        }
        let response: ApplyOpsResponse;
        try {
          response = await post(ops, batch.epoch);
        } catch (error) {
          const chunked = error instanceof ChunkFailure;
          const cause = chunked ? error.cause : error;
          if (chunked) keepApplied(batch, ops, error.replies);
          if (cause instanceof ApiError && leaseCode(cause) === null && cause.status === 409 && appliedOf(cause.body)) {
            landedAlready(batch, chunked ? ops.slice(error.replies.length * MAX_OPS_PER_REQUEST) : ops);
            continue;
          }
          if (batch.kind === "edit" && batch.ask !== undefined) {
            refuseAsk(batch.ask, cause);
            continue;
          }
          if (isOverlap(cause)) {
            // Parts of it that went before are made: then only the rest is refused.
            turnedAway(queue.current[0]!, cause as ApiError);
            continue;
          }
          fail(cause);
          return;
        }
        queue.current.shift();
        revRef.current = response.rev;
        // My own write moved the workbook, and nobody wrote in between (`If-Match`): what still waits was made on this revision.
        baseRef.current = response.rev;
        gridRev.current = Math.max(gridRev.current, response.rev);
        keep(waiting(), response.rev);
        const { source } = optionsRef.current;
        const merged = source.merge(response);
        optionsRef.current.onReply?.(response);
        if (batch.kind === "edit") steps.current = pushStep(steps.current, { kind: "cells", undo: response.inverse, redo: ops });
        else crossOver(batch.kind, ops, response.inverse);
        source.applyLayout(ops);
        if (merged.reload) {
          source.clearPending();
          if (source.canRead) {
            try {
              await source.reloadVisible();
            } catch (error) {
              if (batch.kind === "edit") batch.ask?.resolve();
              fail(error);
              return;
            }
          } else void reopen();
        } else if (queue.current.length === 0) source.clearPending();
        countPending();
        if (batch.kind === "edit") batch.ask?.resolve();
      }
    } finally {
      busy.current = false;
      if (queue.current.length === 0 || problemRef.current !== null) {
        const waiters = idleWaiters.current;
        idleWaiters.current = [];
        for (const resolve of waiters) resolve();
      }
    }
  }, [countPending, crossOver, fail, keep, keepApplied, landedAlready, post, ready, refuseAsk, reopen, steps, turnedAway, waiting]);

  // A refused paste (`paste_blocked`, an admin's rule) applied nothing and is not waiting to be sent: it has its own notice and
  // must not keep the sheet "unsent", or Done editing, a hand-over and the idle release would fail with nothing to say why.
  const settled = useCallback(() => !busy.current && queue.current.length === 0 && (problemRef.current === null || problemRef.current.code === "paste_blocked"), []);
  const coeditSettled = coeditOps?.settled;
  const bothSettled = useCallback(() => settled() && (coeditSettled?.() ?? true), [settled, coeditSettled]);

  const idle = useCallback(
    () =>
      busy.current || (queue.current.length > 0 && problemRef.current === null)
        ? new Promise<void>(resolve => {
            idleWaiters.current.push(resolve);
          })
        : Promise.resolve(),
    [],
  );

  const submit = useCallback(
    async (ops: CellOp[]) => {
      if (ops.length === 0) return;
      setRefusal(null);
      const shown = problemRef.current;
      if (shown !== null) {
        // Typing goes on while the banner is up: the value joins the unsent list (and the kept copy) instead of being dropped.
        if (shown.code === "paste_blocked") return;
        const next: SheetOpsProblem = { ...shown, unsent: [...shown.unsent, ops] };
        problemRef.current = next;
        setProblem(next);
        keep(next.unsent, baseRef.current, shown.uncertain === true);
        return;
      }
      optionsRef.current.source.setPending(ops.flatMap(cellsOf));
      carry.current = null;
      if (queue.current.length === 0) baseRef.current = typedOn();
      queue.current.push({ kind: "edit", ops, epoch: epoch.current, baseRev: baseRef.current });
      countPending();
      keep(waiting(), baseRef.current);
      await pump();
    },
    [countPending, keep, pump, typedOn, waiting],
  );

  const ask = useCallback(
    (make: () => CellOp[], { addressed = true }: { addressed?: boolean } = {}) =>
      new Promise<void>((resolve, reject) => {
        const shown = problemRef.current;
        if (shown !== null && shown.code !== "paste_blocked") {
          reject(new NotSent());
          return;
        }
        problemRef.current = null;
        setProblem(null);
        carry.current = null;
        if (queue.current.length === 0) baseRef.current = typedOn();
        queue.current.push({ kind: "edit", ops: [], ask: { make, addressed, resolve, reject }, epoch: epoch.current, baseRev: baseRef.current });
        countPending();
        void pump();
      }),
    [countPending, pump, typedOn],
  );

  const enqueueHistory = useCallback(
    async (kind: "undo" | "redo") => {
      if (problemRef.current !== null) return;
      const now = unanswered();
      if (kind === "undo" ? now.changes + now.steps === 0 : !canRedoStep(steps.current)) return;
      if (queue.current.length === 0) baseRef.current = typedOn();
      queue.current.push({ kind, epoch: epoch.current, baseRev: baseRef.current });
      countPending();
      keep(waiting(), baseRef.current);
      await pump();
    },
    [countPending, keep, pump, steps, typedOn, unanswered, waiting],
  );

  const recordDocStep = useCallback((before: unknown, after: unknown) => {
    steps.current = pushStep(steps.current, { kind: "doc", before, after });
  }, [steps]);

  const undoTop = useCallback((): number | undefined => {
    const now = unanswered();
    return now.changes > 0 ? Infinity : now.steps > 0 ? steps.tops.undo : undefined;
  }, [steps, unanswered]);
  const undo = useCallback(() => enqueueHistory("undo"), [enqueueHistory]);
  const redo = useCallback(() => enqueueHistory("redo"), [enqueueHistory]);

  const reload = useCallback(() => {
    const failed = problemRef.current;
    carry.current = null;
    problemRef.current = null;
    setProblem(null);
    if (failed !== null && failed.unsent.length > 0) setKept(compose(failed.unsent, baseRef.current, failed.uncertain === true).next);
    // Read the revision again first, so the ops after the re-open send the token the server holds now.
    const { refreshRev, reloadWorkbook } = optionsRef.current;
    void reopenAfter(reloadWorkbook ?? refreshRev);
  }, [compose, reopenAfter, setKept]);

  const noteSave = useCallback(() => {
    if (hold.current === null) gridRev.current = Math.max(gridRev.current, optionsRef.current.currentRev?.() ?? 0);
  }, []);

  const layoutEpoch = useCallback(() => epoch.current, []);

  const dismissProblem = useCallback(() => {
    problemRef.current = null;
    setProblem(null);
  }, []);

  const dismissRefusal = useCallback(() => setRefusal(null), []);

  const discardKept = useCallback(() => {
    // Only this tab's ops: what other tabs of the workbook kept stays for them.
    const current = keptRef.current;
    setKept(current === null ? null : splitByTab(current, optionsRef.current.tab).rest);
    setKeepFailed(false);
    // What is still being sent, or stands under the banner, is not on the list and stays kept.
    const failed = problemRef.current;
    if (failed !== null) keep(failed.unsent, baseRef.current, failed.uncertain === true);
    else keep(waiting(), baseRef.current, busy.current);
  }, [keep, setKept, waiting]);

  // Evaluated on each render: the layout revision and the lease move without this hook knowing.
  const gate = options.gate ?? OPEN_GATE;
  const layoutNow = options.layoutRev?.() ?? 0;
  const tabNamesNow = options.tabNames?.() ?? [];
  const tabKeysNow = options.tabKeys?.() ?? [];
  const tabNamesKey = tabNamesNow.join("\u0000") + "\u0001" + tabKeysNow.join("\u0000");
  const holds = gate.blocked();
  const controlLost = gate.lost?.() === true;
  // Control was lost after a write failed without an answer (offline): what that write held is listed, like after an `edit_lost` answer.
  useEffect(() => {
    const p = problemRef.current;
    if (!controlLost || p === null || p.kind !== "error" || p.unsent.length === 0) return;
    problemRef.current = null;
    setProblem(null);
    setKept(compose(p.unsent, baseRef.current, p.uncertain === true).next);
  }, [compose, controlLost, problem, setKept]);
  const { source: sourceNow, tab: tabNow } = options;
  const keptView = useMemo((): KeptView | null => {
    if (kept === null) return null;
    // Kept edits are stored per workbook; this tab lists and reapplies only its own (an op without a tab is this tab's).
    const { mine, mineSent } = splitByTab(kept, tabNow);
    if (mine.length === 0) return null;
    const nows = mine.flatMap(op => nowOf(op, tabNow, sourceNow));
    // The person knows the tab by its name; the op holds its key.
    const nameOf = (key: string) => tabNamesNow[tabKeysNow.indexOf(key)] ?? key;
    const rows = describeOps(mine).map((row, i): KeptRow => ({ ...row, tab: nameOf(row.tab), now: nows[i] ?? "" }));
    const moved = !canReapply(kept, { layout_rev: layoutNow });
    const gone = !moved && namesGoneTab({ ...kept, ops: mine }, tabNamesNow, tabKeysNow);
    const twice = !moved && !gone && mine.some((op, i) => mineSent[i] === true && NOT_REPEATABLE.has(op.op));
    const why = moved
      ? "Rows, columns, tabs or objects changed since you typed this, so a cell such as B7 may be another cell now. Copy the list and enter it again."
      : gone
        ? "A formula names a tab that was renamed or removed since you typed it. Copy the list and enter it again with the new name."
        : twice
          ? "Some of these changes were being sent when the page closed, so they may already be applied. Doing a move, copy, insert or delete twice would damage the sheet. Check the sheet, then copy the list and enter what is missing."
          : holds
            ? (gate.refusal() ?? "Someone else is editing this workbook.")
            : null;
    return { rows, total: mine.reduce((n, op) => n + countOf(op), 0), copyText: copyTextOf(mine), canReapply: why === null, why };
    // `tabNamesNow` is a new array each render; `tabNamesKey` is its content.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [kept, layoutNow, tabNamesKey, holds, gate, sourceNow, tabNow]);

  const reapplyKept = useCallback(async () => {
    const current = keptRef.current;
    if (current === null || problemRef.current !== null || keptView?.canReapply !== true) return;
    // The ops go through the queue like typing, which keeps them again until each is answered; other tabs' ops stay kept.
    const { mine, rest } = splitByTab(current, optionsRef.current.tab);
    setKept(rest);
    await submit(mine);
  }, [keptView, setKept, submit]);

  const alone = useCallback(
    async (ops: (CellOp | ExtractOp)[], redo: CellOp[], madeOn: number | null): Promise<ApplyOpsResponse> => {
      while (busy.current || (queue.current.length > 0 && problemRef.current === null)) await idle();
      if (problemRef.current !== null) throw new EarlierChange();
      busy.current = true;
      aloneNow.current = true;
      countPending();
      carry.current = null;
      try {
        const response = await postOne(ops, madeOn ?? epoch.current);
        baseRef.current = response.rev;
        gridRev.current = Math.max(gridRev.current, response.rev);
        steps.current = pushStep(steps.current, { kind: "cells", undo: response.inverse, redo });
        const { source } = optionsRef.current;
        const merged = source.merge(response);
        // A pivot run on its way holds the cells of before this write: the pivots must hear of it.
        optionsRef.current.onReply?.(response);
        if (merged.reload) {
          if (source.canRead) await source.reloadVisible().catch(() => undefined);
          else void reopen();
        }
        return response;
      } catch (error) {
        dropItsUndo();
        const lease = leaseCode(error);
        if (lease !== null) optionsRef.current.gate?.refused(lease, (error as ApiError).body);
        // Every later write would meet the same conflict: the sheet's banner offers Reload, with nothing of ours to send again.
        else if (error instanceof ApiError && error.code === "version_conflict") fail(error);
        else if (isUnanswered(error)) void reopenAfter(optionsRef.current.reloadWorkbook ?? optionsRef.current.refreshRev);
        throw error;
      } finally {
        busy.current = false;
        aloneNow.current = false;
        countPending();
        if (queue.current.length > 0) void pump();
        else for (const resolve of idleWaiters.current.splice(0)) resolve();
      }
    },
    [countPending, dropItsUndo, fail, idle, postOne, pump, reopen, reopenAfter, steps],
  );
  // Redo of an extract sends what the undo's answer recorded; without that answer there is nothing to send again.
  const once = useCallback((op: ExtractOp) => alone([op], NO_REDO, null), [alone]);
  const change = useCallback((ops: CellOp[]) => alone(ops, ops, epoch.current), [alone]);

  // Typed before the screen knew the workbook is edited together: it is still this queue's, and it must not drop out of sight.
  const early = coeditOps !== null && (pending > 0 || problem !== null || kept !== null);
  // That queue paints and clears the same cells, so the co-edit text is put back whenever it moves.
  const redrawCoedit = coeditOps?.redraw;
  useEffect(() => {
    redrawCoedit?.();
  }, [pending, problem, redrawCoedit]);
  // What it could not send (no answer, or refused for a version or for another's control), and what still waits here when the
  // workbook became edited together, is handed to the co-edit queue. Under the same write id: a write that did land is not applied twice.
  const handOver = coeditOps?.submit;
  const coeditAsk = coeditOps?.ask;
  useEffect(() => {
    if (coeditOps === null || busy.current) return;
    const failed = problemRef.current;
    if (failed !== null) {
      if (!canHandOver(failed)) return;
      problemRef.current = null;
      setProblem(null);
      const failedBase = failed.baseRev ?? baseRef.current;
      if (knownRev(failedBase)) {
        for (const ops of failed.unsent) void handOver?.(ops, writeIdFor(ops), failedBase).catch(() => undefined);
        keep([], failedBase);
      } else list(failed.unsent, failedBase, failed.uncertain === true);
      countPending();
      return;
    }
    if (queue.current.length === 0) return;
    const works = queue.current.splice(0);
    optionsRef.current.source.clearPending();
    for (const batch of works) {
      if (batch.kind !== "edit") continue;
      const typedBase = batch.baseRev ?? baseRef.current;
      if (batch.ask !== undefined) {
        const ask = batch.ask;
        if (batch.ops.length > 0 && knownRev(typedBase)) void handOver?.(batch.ops, writeIdFor(batch.ops), typedBase).then(ask.resolve, ask.reject);
        else if (batch.ops.length === 0 && coeditAsk !== undefined) void coeditAsk(ask.make).then(ask.resolve, ask.reject);
        else if (batch.ops.length > 0) {
          list([batch.ops], typedBase, false);
          ask.resolve();
        }
      } else if (batch.ops.length > 0) {
        if (knownRev(typedBase)) void handOver?.(batch.ops, writeIdFor(batch.ops), typedBase).catch(() => undefined);
        else list([batch.ops], typedBase, false);
      }
    }
    keep([], baseRef.current);
    countPending();
  }, [coeditOps, coeditAsk, handOver, problem, pending, keep, list, countPending]);
  if (coeditOps !== null && !early) return coeditOps;

  const own = {
    tab: tabNow,
    submit,
    once,
    change,
    ask,
    undo,
    redo,
    canUndo: pending > 0 ? ahead > 0 : canUndoStep(stepState),
    canRedo: canRedoStep(stepState),
    undoTop,
    pending,
    problem,
    kept: keptView,
    keepFailed,
    reapplyKept,
    discardKept,
    reload,
    reopen,
    layoutMoved,
    layoutEpoch,
    noteSave,
    setAside,
    idle,
    settled,
    recordDocStep,
    dismissProblem,
    refusal,
    dismissRefusal,
    notice: modeOffNotice,
    dismissNotice: dismissModeOffNotice,
  };
  if (coeditOps === null) return own;
  const fromEarlier = problem !== null || kept !== null;
  return {
    ...coeditOps,
    pending: coeditOps.pending + own.pending,
    settled: bothSettled,
    ...(fromEarlier && coeditOps.problem === null && coeditOps.kept === null
      ? { problem: own.problem, kept: own.kept === null ? null : { ...own.kept, canReapply: false }, reload: own.reload, discardKept: own.discardKept, dismissProblem: own.dismissProblem }
      : {}),
  };
}
