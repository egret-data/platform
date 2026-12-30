// Co-editing T13: the React face of the co-edit queue. The queue and the overlay live in their
// own module, loaded only where the workbook is edited together (`EditState.mode = "coedit"`),
// so with the setting off none of it is loaded and nothing new is sent.
import { useCallback, useEffect, useRef, useState } from "react";
import { sheetsGetWorkbook } from "@/api/generated/sheets/sheets";
import type { Workbook } from "@/api/generated/model";
import { apiFetch } from "@/api/client";
import type { EditsEvent, ResyncEvent } from "@/api/generated/model";
import { describeOps } from "../collab/reapply";
import { isSignedOut, onSignOut } from "../collab/signOutSync";
import { aboutOf, clearUnsentWorkbook, dropOffUnsent, entriesOf, listCoeditUnsentTabs, loadCoeditUnsent, loadUnsent, saveCoeditUnsent, saveUnsent, unsentOf, type UnsentEntry } from "../collab/unsentStore";
import { cellsOf } from "../grid/sheet/cellsOf";
import { readsTable, tabOf } from "../grid/sheet/opTab";
import type { ApplyOpsResponse, CellOp } from "../grid/sheet/types";
import type { KeptView, SheetOps, UseSheetOpsOptions } from "../grid/sheet/useSheetOps";
import type { OverlayCell } from "./overlay";
import type { CoeditController, CoeditHost, CoeditSnapshot } from "./coeditQueue";

export interface CoeditMode {
  enabled: boolean;
  client: string;
  bus: CoeditBus;
  /**
   * The controllers of a workbook, held by the screen above the sheet tabs: switching sheets keeps the queue and the
   * warning. Without one this hook owns a registry that lives as long as it does.
   */
  registry?: CoeditRegistry;
}

export type CoeditBusMessage =
  | { kind: "edits"; event: EditsEvent }
  | { kind: "resync"; event: ResyncEvent }
  | { kind: "reconnect" }
  | { kind: "min"; ms: number };

/** The stream's co-edit events reach the open sheet tab through this bus (the stream lives in the screen). */
export interface CoeditBus {
  edits(event: EditsEvent): void;
  resync(event: ResyncEvent): void;
  reconnect(): void;
  refreshMin(ms: number): void;
  subscribe(listener: (message: CoeditBusMessage) => void): () => void;
  /** The `from` of the stream's next connection, or null while no co-edit tab is attached. */
  from(): number | null;
  attach(rev: number): void;
  detach(): void;
  setRev(rev: number): void;
  minMs(): number;
}

const MAX_BACKLOG = 500;

export function createCoeditBus(): CoeditBus {
  const listeners = new Set<(message: CoeditBusMessage) => void>();
  let backlog: CoeditBusMessage[] = [];
  let attached = false;
  let rev = 0;
  let min = 250;
  const emit = (message: CoeditBusMessage) => {
    if (listeners.size === 0) {
      backlog.push(message);
      if (backlog.length > MAX_BACKLOG) backlog = backlog.slice(-MAX_BACKLOG);
      return;
    }
    for (const listener of [...listeners]) listener(message);
  };
  return {
    edits: event => emit({ kind: "edits", event }),
    resync: event => emit({ kind: "resync", event }),
    reconnect: () => emit({ kind: "reconnect" }),
    refreshMin: ms => {
      if (Number.isFinite(ms) && ms > 0) min = ms;
      emit({ kind: "min", ms });
    },
    subscribe(listener) {
      listeners.add(listener);
      const held = backlog;
      backlog = [];
      for (const message of held) listener(message);
      return () => listeners.delete(listener);
    },
    from: () => (attached ? rev : null),
    attach(next) {
      attached = true;
      rev = Math.max(rev, next);
    },
    detach() {
      attached = false;
    },
    setRev(next) {
      if (attached) rev = Math.max(rev, next);
    },
    minMs: () => min,
  };
}

type CoeditModule = Pick<typeof import("./coeditQueue"), "CoeditController">;

export const COEDIT_LOAD_FAILED_TEXT = "Editing together could not load. Your text is kept and is sent once it loads. You can also copy it and reload the page.";

/** Set in session storage before the one automatic reload, cleared once the module loads: never a reload loop. */
const RELOADED_KEY = "egret:sheets:coedit-reloaded";

function newWriteId(): string {
  if (typeof crypto.randomUUID === "function") return crypto.randomUUID();
  return `held-${Date.now().toString(36)}-${Math.random().toString(36).slice(2)}`;
}

const EMPTY: CoeditSnapshot = {
  pending: 0,
  problem: null,
  kept: null,
  refusal: null,
  notice: null,
  flash: null,
  busy: false,
  offline: false,
  rev: 0,
  unsent: false,
  readOnly: null,
  canUndo: false,
  canRedo: false,
  storeTrimmed: false,
};

/** Text typed while the queue's module is not there: held here, stored for a reload, shown in its cells. */
interface HeldWrite {
  ops: CellOp[];
  writeId: string;
  baseRev: number;
  resolve: () => void;
  reject: (error: unknown) => void;
}

interface Buffered {
  submit: HeldWrite[];
  ask: { make: () => CellOp[]; resolve: () => void; reject: (error: unknown) => void }[];
  once: { ops: CellOp[]; resolve: (reply: ApplyOpsResponse) => void; reject: (error: unknown) => void }[];
  /** Listed for the person to copy, never sent. */
  kept: CellOp[];
}

function emptyBuffer(): Buffered {
  return { submit: [], ask: [], once: [], kept: [] };
}

/** Kept text of one sheet tab, for the workbook-level list when its pane is not on screen. */
export interface CoeditWorkbookKept {
  tab: string;
  /** The sheet's name, remembered so a deleted sheet is not shown by its key. */
  name?: string | null;
  kept: KeptView;
}

/** A problem or read-only sentence of one sheet tab, shown at workbook level when that tab is not open. */
export interface CoeditWorkbookProblem {
  tab: string;
  name?: string | null;
  message: string;
  readOnly: string | null;
}

/** What the workbook holds that no open pane's banner would show (a deleted or closed sheet's kept text and waits). */
export interface CoeditWorkbookTrimmed {
  tab: string;
  name?: string | null;
}

export interface CoeditWorkbookSnapshot {
  kept: CoeditWorkbookKept[];
  problems: CoeditWorkbookProblem[];
  trimmed?: CoeditWorkbookTrimmed[];
  /** Some sheet holds text the server has not confirmed (waiting, or listed to copy). */
  unsent?: boolean;
  /** Some of it waits for the connection. */
  offline?: boolean;
}

export interface TabCoeditEntry {
  tab: string;
  optionsRef: { current: UseSheetOpsOptions } | null;
  controller: CoeditController | null;
  creating: boolean;
  failed: boolean;
  disposed: boolean;
  /** How many of the stored kept ops are this buffer's own. */
  storedKept: number;
  /** The held text could not be stored: a reload would lose it. */
  unstored: boolean;
  /** The tab's pane is on screen: calls that touch its source do nothing while it is not. */
  mounted: boolean;
  /** The pane's one-editor kept list takes what the co-edit queue cannot finish; true when it is still alive. */
  handback?: (drained: { ops: CellOp[]; why: string | null }) => boolean;
  snap: CoeditSnapshot | null;
  buffer: Buffered;
  listeners: Set<() => void>;
  unsubscribeBus: (() => void) | null;
  unsubscribeSnap: (() => void) | null;
}

/**
 * The co-edit controllers of one workbook, keyed by sheet tab and held above the panes: switching sheets keeps the queue,
 * what was typed, the kept list, the offline retry and the leave-page warning. Sending goes on wherever the person is.
 */
export class CoeditRegistry {
  private readonly entries = new Map<string, TabCoeditEntry>();
  private readonly bus: CoeditBus;
  private readonly client: string;
  private readonly ws: string | null;
  private readonly workbookId: string | null;
  private readonly user: string | null;
  private readonly workbookListeners = new Set<() => void>();
  private readonly tabNames = new Map<string, string>();
  private readonly ownOverlays = new Map<string, OverlayCell[]>();
  private readonly otherOverlays = new Map<string, Map<string, OverlayCell[]>>();
  private restored = false;
  private disposed = false;
  private warningAttached = false;
  private readonly unsubscribeSignOut: () => void;

  private readonly load: () => Promise<CoeditModule>;
  private readonly reloadPage: () => void;
  private listensOnline = false;

  constructor(options: { client: string; bus: CoeditBus; ws?: string | null; workbookId?: string | null; user?: string | null; load?: () => Promise<CoeditModule>; reloadPage?: () => void }) {
    this.reloadPage = options.reloadPage ?? (() => window.location.reload());
    this.load = options.load ?? (() => import("./coeditQueue"));
    this.client = options.client;
    this.bus = options.bus;
    this.ws = options.ws ?? null;
    this.workbookId = options.workbookId ?? null;
    this.user = options.user ?? null;
    this.unsubscribeSignOut = onSignOut(() => this.onSignOut());
  }

  /** Starts the stored writes of every tab of this workbook: called from an effect, never during render. */
  restore(): void {
    if (this.disposed || this.restored) return;
    this.restored = true;
    this.restoreStored();
  }

  /** Remembers the names of the tabs seen so far; a tab later deleted keeps its name. */
  noteTabNames(keys: readonly string[], names: readonly string[]): void {
    let changed = false;
    for (let i = 0; i < keys.length && i < names.length; i++) {
      const key = keys[i]!;
      const name = names[i]!;
      if (key !== "" && name !== "" && this.tabNames.get(key) !== name) {
        this.tabNames.set(key, name);
        changed = true;
      }
    }
    if (changed) this.notifyWorkbook();
  }

  private nameFor(tab: string): string | null {
    const known = this.tabNames.get(tab);
    if (known !== undefined) return known;
    const options = this.entries.get(tab)?.optionsRef?.current;
    const names = options?.tabNames?.();
    const keys = options?.tabKeys?.();
    if (names !== undefined && keys !== undefined) {
      const i = keys.indexOf(tab);
      const name = i >= 0 ? names[i] : undefined;
      if (name !== undefined && name !== "") {
        this.tabNames.set(tab, name);
        return name;
      }
    }
    if (this.user != null && this.user !== "" && this.workbookId != null && this.workbookId !== "") {
      const stored = loadCoeditUnsent(this.user, this.workbookId, tab)?.name;
      if (stored !== undefined && stored !== "") {
        this.tabNames.set(tab, stored);
        return stored;
      }
    }
    return null;
  }

  /** After a reload every stored sheet tab of this workbook gets its controller again, not only the open one. */
  private restoreStored(): void {
    const { user, workbookId, ws } = this;
    if (user == null || user === "" || workbookId == null || workbookId === "" || ws == null || ws === "") return;
    let restored = false;
    for (const tab of listCoeditUnsentTabs(user, workbookId)) {
      const entry = this.entry(tab);
      if (entry.controller === null && !entry.creating && !entry.disposed) {
        this.start(entry);
        restored = true;
      }
    }
    if (restored) dropOffUnsent(user, workbookId);
  }

  /** Signing out drops the kept text of every tab, as with one editor at a time. */
  private onSignOut(): void {
    for (const entry of this.entries.values()) {
      if (entry.controller !== null) entry.controller.clearKeptOnSignOut();
      else {
        for (const item of entry.buffer.submit) item.resolve();
        entry.buffer = emptyBuffer();
        entry.storedKept = 0;
        entry.snap = this.heldSnapshot(entry);
        this.changed(entry);
      }
    }
  }

  /** Write access is gone for this workbook: every open sheet goes read-only and lists what waits. */
  loseWriteAccess(): void {
    for (const entry of this.entries.values()) entry.controller?.loseWriteAccess();
  }

  entry(tab: string): TabCoeditEntry {
    let entry = this.entries.get(tab);
    if (entry === undefined) {
      entry = {
        tab,
        optionsRef: null,
        controller: null,
        creating: false,
        failed: false,
        disposed: false,
        storedKept: 0,
        unstored: false,
        mounted: false,
        snap: null,
        buffer: emptyBuffer(),
        listeners: new Set(),
        unsubscribeBus: null,
        unsubscribeSnap: null,
      };
      this.entries.set(tab, entry);
    }
    return entry;
  }

  get(tab: string): CoeditSnapshot | null {
    return this.entries.get(tab)?.snap ?? null;
  }

  subscribe(tab: string, listener: () => void): () => void {
    const entry = this.entry(tab);
    entry.listeners.add(listener);
    return () => {
      entry.listeners.delete(listener);
    };
  }

  /** What no open pane shows: kept text and waits/problems of every sheet tab of the workbook. */
  workbookSnapshot(): CoeditWorkbookSnapshot {
    const kept: CoeditWorkbookKept[] = [];
    const problems: CoeditWorkbookProblem[] = [];
    const trimmed: CoeditWorkbookTrimmed[] = [];
    let unsent = false;
    let offline = false;
    for (const entry of this.entries.values()) {
      const snap = entry.snap;
      if (snap === null) continue;
      if (snap.unsent) unsent = true;
      if (snap.offline) offline = true;
      const name = this.nameFor(entry.tab);
      if (snap.kept !== null) kept.push({ tab: entry.tab, name, kept: snap.kept });
      const message = snap.readOnly ?? snap.problem?.message ?? null;
      if (message !== null) problems.push({ tab: entry.tab, name, message, readOnly: snap.readOnly });
      if (snap.storeTrimmed) trimmed.push({ tab: entry.tab, name });
    }
    return { kept, problems, trimmed, unsent, offline };
  }

  subscribeWorkbook(listener: () => void): () => void {
    this.workbookListeners.add(listener);
    return () => {
      this.workbookListeners.delete(listener);
    };
  }

  private notifyWorkbook(): void {
    for (const listener of [...this.workbookListeners]) listener();
  }

  /** Dismisses the kept text of `tabs` (or of every tab when none is named). */
  discardKept(tabs?: readonly string[]): void {
    for (const entry of this.entries.values()) {
      if (tabs !== undefined && !tabs.includes(entry.tab)) continue;
      entry.controller?.discardKept();
    }
  }

  /** Paints what waits on `tab`: its own unanswered cells and those another tab's cut moved here. */
  private flushTab(tab: string): void {
    const map = new Map<string, OverlayCell>();
    for (const [source, byTarget] of this.otherOverlays) {
      if (source === tab) continue;
      for (const cell of byTarget.get(tab) ?? []) map.set(`${cell.r}:${cell.c}`, cell);
    }
    for (const cell of this.ownOverlays.get(tab) ?? []) map.set(`${cell.r}:${cell.c}`, cell);
    const entry = this.entries.get(tab);
    const source = entry?.optionsRef?.current?.source;
    if (entry?.mounted === true && source?.replacePending !== undefined) source.replacePending([...map.values()]);
  }

  /** A pane mounted for `optionsRef`: reuse its tab's controller or make one, and show what waits on the new source. */
  attach(tab: string, optionsRef: { current: UseSheetOpsOptions }): TabCoeditEntry {
    const entry = this.entry(tab);
    entry.optionsRef = optionsRef;
    entry.mounted = true;
    if (entry.controller !== null) {
      const options = optionsRef.current;
      entry.controller.rebind(options.rev ?? options.currentRev?.() ?? 0);
      this.changed(entry);
    } else {
      this.showHeld(entry);
      if (!entry.creating && !entry.failed && !entry.disposed) this.start(entry);
    }
    this.flushTab(tab);
    return entry;
  }

  /** The pane left; the controller stays for the workbook and goes on sending. */
  detach(entry: TabCoeditEntry, optionsRef: { current: UseSheetOpsOptions }): void {
    if (entry.optionsRef === optionsRef) entry.mounted = false;
  }

  /** The workbook closed or the setting went off: every controller and its timers go. */
  dispose(): void {
    if (this.disposed) return;
    this.disposed = true;
    this.unsubscribeSignOut();
    if (this.listensOnline) window.removeEventListener("online", this.retryFailed);
    for (const entry of this.entries.values()) {
      entry.disposed = true;
      entry.unsubscribeBus?.();
      entry.unsubscribeSnap?.();
      entry.unsubscribeBus = entry.unsubscribeSnap = null;
      const controller = entry.controller;
      entry.controller = null;
      if (controller !== null) controller.dispose();
      const held = entry.buffer;
      entry.buffer = emptyBuffer();
      for (const item of held.submit) item.resolve();
      for (const item of held.ask) item.reject(new Error(COEDIT_LOAD_FAILED_TEXT));
      for (const item of held.once) item.reject(new Error(COEDIT_LOAD_FAILED_TEXT));
    }
    this.entries.clear();
    this.bus.detach();
    this.attachWarning(false);
    this.notifyWorkbook();
  }

  private changed(entry: TabCoeditEntry): void {
    this.syncWarning();
    for (const listener of [...entry.listeners]) listener();
    this.notifyWorkbook();
  }

  private syncWarning(): void {
    let unsent = false;
    for (const entry of this.entries.values()) if (entry.snap?.unsent === true) unsent = true;
    this.attachWarning(unsent);
  }

  private attachWarning(on: boolean): void {
    if (this.warningAttached === on || typeof window === "undefined") return;
    this.warningAttached = on;
    if (on) window.addEventListener("beforeunload", this.warnBeforeUnload);
    else window.removeEventListener("beforeunload", this.warnBeforeUnload);
  }

  private warnBeforeUnload = (event: BeforeUnloadEvent): void => {
    event.preventDefault();
    event.returnValue = "";
  };

  private canStart(entry: TabCoeditEntry): boolean {
    if (entry.optionsRef !== null) return true;
    const { ws, workbookId, user } = this;
    return ws !== null && ws !== "" && workbookId !== null && workbookId !== "" && user !== null && user !== "";
  }

  /** Keeps `ops` while the module is not there. Resolves once they are sent, or at once when it did not load. */
  hold(entry: TabCoeditEntry, ops: CellOp[], writeId: string = newWriteId(), typedRev?: number): Promise<void> {
    if (ops.length === 0) return Promise.resolve();
    const options = entry.optionsRef?.current;
    return new Promise<void>((resolve, reject) => {
      entry.buffer.submit.push({ ops, writeId, baseRev: typedRev ?? options?.currentRev?.() ?? options?.rev ?? 0, resolve, reject });
      this.holding(entry);
      if (entry.failed) resolve();
    });
  }

  /** Lists `ops` for the person to copy while the module is not there. */
  holdAside(entry: TabCoeditEntry, ops: readonly CellOp[]): void {
    if (ops.length === 0) return;
    entry.buffer.kept.push(...ops);
    this.holding(entry);
  }

  /** The source's cells were read again: what waits is shown on them again. */
  redraw(entry: TabCoeditEntry): void {
    if (entry.controller !== null) entry.controller.redraw();
    else this.showHeld(entry);
  }

  /** Registers a mounted pane's one-editor kept list for this tab when co-editing is turned off. */
  setHandback(tab: string, fn: (drained: { ops: CellOp[]; why: string | null }) => boolean): void {
    this.entry(tab).handback = fn;
  }

  private handbackToStore(tab: string, ops: CellOp[], why: string | null): void {
    void why;
    if (ops.length === 0) return;
    const user = this.user;
    const wb = this.workbookId;
    if (user == null || user === "" || wb == null || wb === "") return;
    const saved = loadUnsent(user, wb);
    const tag = (op: CellOp): CellOp => tabOf(op) == null && !readsTable(op) ? ({ ...op, tab } as CellOp) : op;
    const added = ops.map(op => ({ op: tag(op), sent: false, by: "" }));
    const copy = loadCoeditUnsent(user, wb, tab);
    const copyBase = copy !== null && copy.writes.length > 0 ? Math.min(...copy.writes.map(w => w.baseRev)) : null;
    const about = saved !== null ? aboutOf(saved) : { baseRev: copyBase ?? 0 };
    const next = unsentOf([...entriesOf(saved), ...added], about);
    if (next !== null) saveUnsent(user, wb, next);
  }

  /** Puts what each co-edit copy still holds into the workbook's one-editor store, tagged `by`. */
  private moveCoeditToOneEditor(by: string): { user: string; wb: string }[] {
    if (isSignedOut()) return [];
    const keys = new Map<string, { user: string; wb: string }>();
    for (const entry of this.entries.values()) {
      const key = this.storeKey(entry);
      if (key !== null) keys.set(`${key.user}\u0000${key.wb}`, key);
    }
    for (const key of keys.values()) {
      const saved = loadUnsent(key.user, key.wb);
      const added: UnsentEntry[] = [];
      let baseRev: number | null = null;
      for (const entry of this.entries.values()) {
        const k = this.storeKey(entry);
        if (k === null || k.user !== key.user || k.wb !== key.wb) continue;
        const copy = loadCoeditUnsent(key.user, key.wb, entry.tab);
        if (copy === null) continue;
        const tag = (op: CellOp): CellOp => (tabOf(op) == null && !readsTable(op) ? ({ ...op, tab: entry.tab } as CellOp) : op);
        for (const write of copy.writes) {
          if (baseRev === null || write.baseRev < baseRev) baseRev = write.baseRev;
          for (const op of write.ops) added.push({ op: tag(op), sent: true, by });
        }
        for (const op of copy.kept?.ops ?? []) added.push({ op: tag(op), sent: false, by });
      }
      if (added.length === 0) continue;
      const next = unsentOf([...entriesOf(saved), ...added], saved !== null ? aboutOf(saved) : { baseRev: baseRev ?? 0 });
      if (next !== null) saveUnsent(key.user, key.wb, next);
    }
    return [...keys.values()];
  }

  /** Takes the entries `moveCoeditToOneEditor` added out again once drain knows what did not land. */
  private dropFromOneEditor(by: string, keys: { user: string; wb: string }[]): void {
    for (const key of keys) {
      const saved = loadUnsent(key.user, key.wb);
      if (saved === null) continue;
      const entries = entriesOf(saved);
      if (!entries.some(e => e.by === by)) continue;
      const next = unsentOf(
        entries.filter(e => e.by !== by),
        aboutOf(saved),
      );
      if (next === null) clearUnsentWorkbook(key.user, key.wb);
      else saveUnsent(key.user, key.wb, next);
    }
  }

  /** The setting went off while the sheet is open: every unanswered write goes to the visible kept list. */
  async turnOff(): Promise<void> {
    if (this.disposed) return;
    const entries = [...this.entries.values()];
    // A write may hang as long as its request does: put what the co-edit copies hold into the
    // one-editor store before waiting, so a reload while drain() still waits finds it there.
    const movedBy = `off.${newWriteId()}`;
    const movedKeys = this.moveCoeditToOneEditor(movedBy);
    const drained: { tab: string; ops: CellOp[]; why: string | null }[] = [];
    const pending = entries.map(async entry => {
      if (entry.controller !== null) {
        const d = await entry.controller.drain();
        return { tab: entry.tab, ops: d.ops, why: d.why };
      }
      const ops = [...entry.buffer.submit.flatMap(item => item.ops), ...entry.buffer.kept];
      const why = entry.snap?.kept?.why ?? null;
      for (const item of entry.buffer.submit) item.resolve();
      for (const item of entry.buffer.ask) item.reject(new Error(COEDIT_LOAD_FAILED_TEXT));
      for (const item of entry.buffer.once) item.reject(new Error(COEDIT_LOAD_FAILED_TEXT));
      entry.buffer = emptyBuffer();
      return { tab: entry.tab, ops, why };
    });
    drained.push(...(await Promise.all(pending)));
    // Drain answered what did not land; a write that landed meanwhile is taken out again
    // and the rest is handed to the one-editor list below.
    this.dropFromOneEditor(movedBy, movedKeys);
    // Unmounted tabs first write into the workbook's one-editor list; mounted panes then compose their own list beside it.
    for (const d of drained) {
      const entry = this.entries.get(d.tab);
      if (entry?.handback?.({ ops: d.ops, why: d.why }) !== true) this.handbackToStore(d.tab, d.ops, d.why);
    }
    for (const entry of this.entries.values()) {
      const key = this.storeKey(entry);
      if (key !== null) saveCoeditUnsent(key.user, key.wb, entry.tab, null);
      const o = entry.optionsRef?.current;
      if (entry.mounted && o?.source?.replacePending !== undefined) o.source.replacePending([]);
    }
    this.ownOverlays.clear();
    this.otherOverlays.clear();
    this.dispose();
  }

  private holding(entry: TabCoeditEntry): void {
    this.storeHeld(entry, true);
    this.showHeld(entry);
    entry.snap = this.heldSnapshot(entry);
    this.changed(entry);
  }

  private showHeld(entry: TabCoeditEntry): void {
    const options = entry.optionsRef?.current;
    if (!entry.mounted || options === undefined) return;
    options.source?.setPending(entry.buffer.submit.flatMap(item => item.ops.flatMap(cellsOf)));
  }

  private storeKey(entry: TabCoeditEntry): { user: string; wb: string } | null {
    const options = entry.optionsRef?.current;
    const user = options?.user ?? this.user;
    const wb = options?.workbookId ?? this.workbookId;
    return user == null || user === "" || wb == null || wb === "" ? null : { user, wb };
  }

  /** Writes the held text beside what the tab's copy already has, or (`include: false`) takes it out again. */
  private storeHeld(entry: TabCoeditEntry, include: boolean): void {
    // Nothing of this buffer's to take out: the stored copy is the controller's to read, not to rewrite.
    if (!include && entry.buffer.submit.length === 0 && entry.buffer.kept.length === 0) return;
    const key = this.storeKey(entry);
    if (key === null || isSignedOut()) {
      entry.unstored = entry.buffer.submit.length + entry.buffer.kept.length > 0;
      return;
    }
    const saved = loadCoeditUnsent(key.user, key.wb, entry.tab);
    const held = new Set(entry.buffer.submit.map(item => item.writeId));
    const writes = (saved?.writes ?? []).filter(write => write.writeId === null || !held.has(write.writeId));
    const before = saved?.kept?.ops ?? [];
    const kept = before.slice(0, Math.max(0, before.length - entry.storedKept));
    if (include) {
      writes.push(...entry.buffer.submit.map(({ ops, baseRev, writeId }) => ({ ops, baseRev, writeId })));
      kept.push(...entry.buffer.kept);
    }
    entry.storedKept = include ? entry.buffer.kept.length : 0;
    const name = this.nameFor(entry.tab) ?? saved?.name;
    const result = saveCoeditUnsent(key.user, key.wb, entry.tab, {
      writes,
      ...(kept.length === 0 ? {} : { kept: { ops: kept, why: saved?.kept?.why ?? null } }),
      ...(name === undefined ? {} : { name }),
    });
    entry.unstored = include && result !== "saved";
  }

  /** What the screen shows while there is no controller: nothing that waits may look saved. */
  private heldSnapshot(entry: TabCoeditEntry): CoeditSnapshot {
    const { submit, ask, once, kept } = entry.buffer;
    const held = new Set(submit.map(item => item.writeId));
    const key = this.storeKey(entry);
    const saved = key === null ? null : loadCoeditUnsent(key.user, key.wb, entry.tab);
    const stored = (saved?.writes ?? []).filter(write => write.writeId === null || !held.has(write.writeId));
    const waiting = [...stored.map(write => write.ops), ...submit.map(item => item.ops)];
    const pending = waiting.length + ask.length + once.length;
    const snap: CoeditSnapshot = { ...EMPTY, pending, unsent: pending + kept.length > 0, storeTrimmed: entry.unstored };
    const listed = entry.failed ? [...waiting.flat(), ...kept] : [...kept];
    const rows = describeOps(listed).map(row => ({ ...row, now: "" }));
    if (rows.length > 0) snap.kept = { rows, total: rows.length, copyText: rows.map(r => `${r.cell}\t${r.text}`).join("\n"), canReapply: false, why: entry.failed ? COEDIT_LOAD_FAILED_TEXT : null };
    if (entry.failed) snap.problem = { kind: "error", message: COEDIT_LOAD_FAILED_TEXT, unsent: waiting, uncertain: false };
    return snap;
  }

  private start(entry: TabCoeditEntry): void {
    entry.creating = true;
    if (!entry.failed) {
      entry.snap = this.heldSnapshot(entry);
      this.changed(entry);
    }
    void this.load().then(({ CoeditController: Controller }) => {
      entry.creating = false;
      if (this.disposed || entry.disposed || entry.controller !== null || !this.canStart(entry)) return;
      entry.failed = false;
      try {
        window.sessionStorage.removeItem(RELOADED_KEY);
      } catch {
        // Storage that cannot be written holds no mark.
      }
      // Out of the stored copy first: the controller sends what it finds there, and these are handed to it below.
      this.storeHeld(entry, false);
      const ctl = new Controller(this.hostFor(entry));
      entry.controller = ctl;
      entry.unsubscribeSnap = ctl.subscribe(() => {
        entry.snap = ctl.getSnapshot();
        this.changed(entry);
      });
      entry.unsubscribeBus = this.bus.subscribe(message => {
        const current = entry.controller;
        if (current === null) return;
        if (message.kind === "edits") current.applyEdits(message.event);
        else if (message.kind === "resync") current.applyResync(message.event);
        else if (message.kind === "reconnect") current.onReconnect();
        else current.setRefreshMinMs(message.ms);
      });
      this.bus.attach(ctl.currentRev);
      entry.snap = ctl.getSnapshot();
      this.flushTab(entry.tab);
      const held = entry.buffer;
      entry.buffer = emptyBuffer();
      entry.unstored = false;
      ctl.setAside(held.kept);
      for (const item of held.submit) void ctl.submit(item.ops, item.writeId, item.baseRev).then(item.resolve, item.reject);
      for (const item of held.ask) void ctl.ask(item.make).then(item.resolve, item.reject);
      for (const item of held.once) void ctl.once(item.ops).then(item.resolve, item.reject);
      this.changed(entry);
    }, () => {
      entry.creating = false;
      if (this.disposed || entry.disposed) return;
      const again = entry.failed;
      entry.failed = true;
      // Text stays held; only the calls with someone waiting on an answer are refused.
      for (const item of entry.buffer.submit) item.resolve();
      for (const item of [...entry.buffer.ask, ...entry.buffer.once]) item.reject(new Error(COEDIT_LOAD_FAILED_TEXT));
      entry.buffer.ask = [];
      entry.buffer.once = [];
      entry.snap = this.heldSnapshot(entry);
      this.changed(entry);
      if (!this.listensOnline) {
        this.listensOnline = true;
        window.addEventListener("online", this.retryFailed);
      }
      if (again) this.reloadOnce();
    });
  }

  private retryFailed = (): void => {
    for (const entry of this.entries.values()) if (entry.failed && !entry.creating && !entry.disposed) this.start(entry);
  };

  /** A browser may remember a failed import for the page's life: only a new page asks for the module again. */
  private reloadOnce(): void {
    if (navigator.onLine === false) return;
    for (const entry of this.entries.values()) if (entry.unstored) return;
    try {
      if (window.sessionStorage.getItem(RELOADED_KEY) !== null) return;
      window.sessionStorage.setItem(RELOADED_KEY, "1");
    } catch {
      return;
    }
    // Everything held is stored and goes after the reload: nothing to warn about.
    this.attachWarning(false);
    this.reloadPage();
  }

  private hostFor(entry: TabCoeditEntry): CoeditHost {
    const options = () => entry.optionsRef?.current ?? null;
    const wsOf = () => options()?.ws ?? this.ws ?? "";
    const workbookOf = () => options()?.workbookId ?? this.workbookId ?? "";
    const fallbackUser = this.user;
    return {
      get tab() {
        return options()?.tab ?? entry.tab;
      },
      client: this.client,
      get user() {
        return options()?.user ?? fallbackUser;
      },
      get workbookId() {
        return workbookOf();
      },
      tabName: () => this.nameFor(entry.tab) ?? undefined,
      get session() {
        return options()?.session ?? null;
      },
      get initialRev() {
        const o = options();
        return o?.rev ?? o?.currentRev?.() ?? 0;
      },
      refreshMinMs: this.bus.minMs(),
      get steps() {
        return options()?.steps;
      },
      send: async (body, headers, tab) => {
        const o = options();
        const targetTab = tab ?? o?.tab ?? entry.tab;
        const path = `/v1/ws/${encodeURIComponent(wsOf())}/sheets/${encodeURIComponent(workbookOf())}/tabs/${encodeURIComponent(targetTab)}/cells`;
        const res = await apiFetch(path, { method: "POST", headers: { "Content-Type": "application/json", ...headers }, body: JSON.stringify(body) });
        if (res.ok) {
          const user = o?.user ?? fallbackUser;
          const wb = o?.workbookId ?? this.workbookId;
          if (user != null && user !== "" && wb != null && wb !== "") dropOffUnsent(user, wb);
        }
        return (await res.json()) as ApplyOpsResponse;
      },
      read: async () => {
        const o = options();
        if (!entry.mounted || o === null) return undefined;
        const next = await o.source.refreshVisible();
        if (next) void o.onReload();
        return undefined;
      },
      setOverlay: cells => {
        this.ownOverlays.set(entry.tab, cells);
        this.flushTab(entry.tab);
      },
      setOverlays: others => {
        const prev = this.otherOverlays.get(entry.tab);
        const next = new Map(Object.entries(others));
        this.otherOverlays.set(entry.tab, next);
        const touched = new Set<string>([entry.tab, ...(prev?.keys() ?? []), ...next.keys()]);
        for (const tab of touched) this.flushTab(tab);
      },
      applySteps: steps => {
        const o = options();
        if (entry.mounted && o !== null) o.source.applySteps(steps);
      },
      readWindow: () => {
        const o = options();
        return entry.mounted && o !== null ? o.source.visibleRows() : null;
      },
      invalidate: (rows, covered) => {
        const o = options();
        if (entry.mounted && o !== null) o.source.invalidateRows(rows, covered);
      },
      // The cells are read, so only what a reply says beside them is taken.
      applyShape: (reply, ops) => {
        const o = options();
        if (!entry.mounted || o === null) return;
        const { source } = o;
        source.merge({ ...reply, changed: [], reload: false });
        // Inserted and deleted lines are the event steps' work.
        source.applyLayout(ops.filter(op => op.op === "resize" || op.op === "freeze"));
      },
      onLayoutRev: rev => this.bus.setRev(rev),
      onRev: rev => options()?.onRev?.(rev),
      onReply: reply => {
        const o = options();
        if (entry.mounted && o !== null) o.onReply?.(reply);
      },
      onObjects: (rev, changed) => options()?.onObjects?.(rev, changed),
      onExtracts: reply => {
        const o = options();
        if (entry.mounted && o !== null) o.onExtracts?.(reply.extracts ?? []);
      },
      onReload: async () => {
        const o = options();
        if (!entry.mounted || o === null) return undefined;
        // The rev first: the sheet opened after it is at least as new, and later events are applied again. Only the
        // number is taken; the document editor keeps its own token.
        const rev = await sheetsGetWorkbook(o.ws, o.workbookId).then(got => (got.data as Workbook).version, () => null);
        if (entry.mounted) await options()?.onReload();
        return rev;
      },
      onWorkbookReload: () => options()?.reloadWorkbook?.(),
    };
  }
}

const EMPTY_WORKBOOK: CoeditWorkbookSnapshot = { kept: [], problems: [], trimmed: [] };

/** What the workbook's other sheet tabs hold that the open pane's banner does not show. */
export function useCoeditWorkbook(registry: CoeditRegistry | null): CoeditWorkbookSnapshot {
  const [snap, setSnap] = useState<CoeditWorkbookSnapshot>(EMPTY_WORKBOOK);
  useEffect(() => {
    if (registry === null) {
      setSnap(EMPTY_WORKBOOK);
      return;
    }
    setSnap(registry.workbookSnapshot());
    return registry.subscribeWorkbook(() => setSnap(registry.workbookSnapshot()));
  }, [registry]);
  return snap;
}

/**
 * The co-edit `SheetOps` for this sheet tab, or null when the workbook is not edited together.
 * With the mode off this does nothing at all: no module is loaded, no timer, no request.
 */
export function useCoedit(options: UseSheetOpsOptions, handback?: { current: (drained: { ops: CellOp[]; why: string | null }) => boolean }): SheetOps | null {
  const mode = options.coedit;
  const enabled = mode?.enabled === true;
  const enabledRef = useRef(enabled);
  enabledRef.current = enabled;
  const client = mode?.client ?? "";
  const bus = mode?.bus ?? null;
  const optionsRef = useRef(options);
  useEffect(() => {
    optionsRef.current = options;
  });
  // A registry of its own for a tab that stands alone (a test, a screen that gives none): it lives with this hook.
  const ownRef = useRef<CoeditRegistry | null>(null);
  const fallback = mode?.registry === undefined;
  useEffect(() => {
    if (!enabled || bus === null || !fallback) return;
    const initial = optionsRef.current;
    const owned = new CoeditRegistry({ client, bus, ws: initial.ws, workbookId: initial.workbookId, user: initial.user ?? null });
    owned.restore();
    ownRef.current = owned;
    return () => {
      if (enabledRef.current) owned.dispose();
      else void owned.turnOff();
      if (ownRef.current === owned) ownRef.current = null;
    };
  }, [enabled, client, bus, fallback]);
  const tab = options.tab;
  const entryRef = useRef<TabCoeditEntry | null>(null);
  const registryRef = useRef<CoeditRegistry | null>(null);
  const [snap, setSnap] = useState<CoeditSnapshot | null>(null);

  useEffect(() => {
    if (!enabled || bus === null) return;
    const registry = mode?.registry ?? ownRef.current;
    if (registry === null) return;
    const entry = registry.attach(tab, optionsRef);
    if (handback !== undefined) {
      const ref = handback;
      registry.setHandback(tab, drained => ref.current(drained));
    }
    entryRef.current = entry;
    registryRef.current = registry;
    const unsubscribe = registry.subscribe(tab, () => setSnap(entry.snap));
    setSnap(entry.snap);
    return () => {
      unsubscribe();
      registry.detach(entry, optionsRef);
      if (entryRef.current === entry && entry.optionsRef === optionsRef) entryRef.current = null;
      setSnap(null);
    };
  }, [enabled, tab, client, bus, mode?.registry]);

  const currentController = useCallback((): CoeditController | null => entryRef.current?.controller ?? null, []);

  const submit = useCallback((ops: CellOp[], writeId?: string, typedRev?: number): Promise<void> => {
    const entry = entryRef.current;
    const current = entry?.controller ?? null;
    if (current !== null) return current.submit(ops, writeId, typedRev);
    const registry = registryRef.current;
    if (entry === null || registry === null) return Promise.reject(new Error(COEDIT_LOAD_FAILED_TEXT));
    return registry.hold(entry, ops, writeId, typedRev);
  }, []);
  const ask = useCallback((make: () => CellOp[]): Promise<void> => {
    const entry = entryRef.current;
    const current = entry?.controller ?? null;
    if (current !== null) return current.ask(make);
    if (entry === null || entry.failed) return Promise.reject(new Error(COEDIT_LOAD_FAILED_TEXT));
    return new Promise<void>((resolve, reject) => entry.buffer.ask.push({ make, resolve, reject }));
  }, []);
  const once = useCallback((op: unknown): Promise<ApplyOpsResponse> => {
    const entry = entryRef.current;
    const ops = [op as CellOp];
    const current = entry?.controller ?? null;
    if (current !== null) return current.once(ops);
    if (entry === null || entry.failed) return Promise.reject(new Error(COEDIT_LOAD_FAILED_TEXT));
    return new Promise<ApplyOpsResponse>((resolve, reject) => entry.buffer.once.push({ ops, resolve, reject }));
  }, []);
  const change = useCallback((ops: CellOp[]): Promise<ApplyOpsResponse> => {
    const entry = entryRef.current;
    const current = entry?.controller ?? null;
    if (current !== null) return current.change(ops);
    if (entry === null || entry.failed) return Promise.reject(new Error(COEDIT_LOAD_FAILED_TEXT));
    return new Promise<ApplyOpsResponse>((resolve, reject) => entry.buffer.once.push({ ops, resolve, reject }));
  }, []);
  const undo = useCallback(() => {
    const current = currentController();
    return current === null ? Promise.resolve() : current.undo();
  }, [currentController]);
  const redo = useCallback(() => {
    const current = currentController();
    return current === null ? Promise.resolve() : current.redo();
  }, [currentController]);
  const undoTop = useCallback(() => currentController()?.undoTop(), [currentController]);
  const reapplyKept = useCallback(() => Promise.resolve(), []);
  const discardKept = useCallback(() => currentController()?.discardKept(), [currentController]);
  const reload = useCallback(() => currentController()?.reload(), [currentController]);
  const reopen = useCallback(async () => {
    await optionsRef.current.onReload?.();
  }, []);
  const layoutMoved = useCallback(() => false, []);
  const noteSave = useCallback(() => undefined, []);
  const layoutEpoch = useCallback(() => 0, []);
  const setAside = useCallback((ops: CellOp[]) => {
    const entry = entryRef.current;
    if (entry === null) return;
    if (entry.controller !== null) entry.controller.setAside(ops);
    else registryRef.current?.holdAside(entry, ops);
  }, []);
  const redraw = useCallback(() => {
    const entry = entryRef.current;
    if (entry !== null) registryRef.current?.redraw(entry);
  }, []);
  const idle = useCallback(() => {
    const current = currentController();
    return current === null ? Promise.resolve() : current.idle();
  }, [currentController]);
  const settled = useCallback(() => {
    const current = currentController();
    return current === null ? entryRef.current?.snap?.unsent !== true : current.settled();
  }, [currentController]);
  const recordDocStep = useCallback(() => undefined, []);
  const dismissProblem = useCallback(() => currentController()?.dismissProblem(), [currentController]);
  const dismissRefusal = useCallback(() => currentController()?.dismissRefusal(), [currentController]);
  const dismissNotice = useCallback(() => currentController()?.dismissNotice(), [currentController]);

  if (!enabled) return null;
  const s = snap ?? EMPTY;
  return {
    tab: options.tab,
    submit,
    once,
    change,
    ask,
    undo,
    redo,
    canUndo: s.canUndo,
    canRedo: s.canRedo,
    undoTop,
    pending: s.pending,
    problem: s.problem,
    kept: s.kept,
    keepFailed: s.storeTrimmed,
    reapplyKept,
    discardKept,
    reload,
    reopen,
    layoutMoved,
    noteSave,
    layoutEpoch,
    setAside,
    redraw,
    idle,
    settled,
    recordDocStep,
    dismissProblem,
    refusal: s.refusal,
    dismissRefusal,
    notice: s.notice,
    flash: s.flash,
    dismissNotice,
    coedit: true,
    readOnly: s.readOnly,
  };
}
