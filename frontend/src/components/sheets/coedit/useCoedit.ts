// Co-editing T13: the React face of the co-edit queue. The queue and the overlay live in their
// own module, loaded only where the workbook is edited together (`EditState.mode = "coedit"`),
// so with the setting off none of it is loaded and nothing new is sent.
import { useCallback, useEffect, useRef, useState } from "react";
import { sheetsGetWorkbook } from "@/api/generated/sheets/sheets";
import type { Workbook } from "@/api/generated/model";
import { apiFetch } from "@/api/client";
import type { EditsEvent, ResyncEvent } from "@/api/generated/model";
import { describeOps } from "../collab/reapply";
import { onSignOut } from "../collab/signOutSync";
import { listCoeditUnsentTabs, loadCoeditUnsent } from "../collab/unsentStore";
import type { ApplyOpsResponse, CellOp } from "../grid/sheet/types";
import type { KeptView, SheetOps, UseSheetOpsOptions } from "../grid/sheet/useSheetOps";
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

export const COEDIT_LOAD_FAILED_TEXT = "Editing together could not load. Copy your text and reload the page.";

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

interface Buffered {
  submit: { ops: CellOp[]; resolve: () => void; reject: (error: unknown) => void }[];
  ask: { make: () => CellOp[]; resolve: () => void; reject: (error: unknown) => void }[];
  once: { ops: CellOp[]; resolve: (reply: ApplyOpsResponse) => void; reject: (error: unknown) => void }[];
}

function emptyBuffer(): Buffered {
  return { submit: [], ask: [], once: [] };
}

function failedSnapshot(held: Buffered): CoeditSnapshot {
  const rows = held.submit.flatMap(item => describeOps(item.ops)).map(row => ({ ...row, now: "" }));
  return {
    ...EMPTY,
    unsent: rows.length > 0,
    problem: { kind: "error", message: COEDIT_LOAD_FAILED_TEXT, unsent: held.submit.map(item => item.ops), uncertain: false },
    kept: rows.length === 0 ? null : { rows, total: rows.length, copyText: rows.map(r => `${r.cell}\t${r.text}`).join("\n"), canReapply: false, why: COEDIT_LOAD_FAILED_TEXT },
  };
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
}

export interface TabCoeditEntry {
  tab: string;
  optionsRef: { current: UseSheetOpsOptions } | null;
  controller: CoeditController | null;
  creating: boolean;
  failed: boolean;
  disposed: boolean;
  /** The tab's pane is on screen: calls that touch its source do nothing while it is not. */
  mounted: boolean;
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
  private restored = false;
  private disposed = false;
  private warningAttached = false;
  private readonly unsubscribeSignOut: () => void;

  constructor(options: { client: string; bus: CoeditBus; ws?: string | null; workbookId?: string | null; user?: string | null }) {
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
    for (const tab of listCoeditUnsentTabs(user, workbookId)) {
      const entry = this.entry(tab);
      if (entry.controller === null && !entry.creating && !entry.disposed) this.start(entry);
    }
  }

  /** Signing out drops the kept text of every tab, as with one editor at a time. */
  private onSignOut(): void {
    for (const entry of this.entries.values()) entry.controller?.clearKeptOnSignOut();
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
    for (const entry of this.entries.values()) {
      const snap = entry.snap;
      if (snap === null) continue;
      const name = this.nameFor(entry.tab);
      if (snap.kept !== null) kept.push({ tab: entry.tab, name, kept: snap.kept });
      const message = snap.readOnly ?? snap.problem?.message ?? null;
      if (message !== null) problems.push({ tab: entry.tab, name, message, readOnly: snap.readOnly });
      if (snap.storeTrimmed) trimmed.push({ tab: entry.tab, name });
    }
    return { kept, problems, trimmed };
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

  /** A pane mounted for `optionsRef`: reuse its tab's controller or make one, and show what waits on the new source. */
  attach(tab: string, optionsRef: { current: UseSheetOpsOptions }): TabCoeditEntry {
    const entry = this.entry(tab);
    entry.optionsRef = optionsRef;
    entry.mounted = true;
    if (entry.controller !== null) {
      const options = optionsRef.current;
      entry.controller.rebind(options.rev ?? options.currentRev?.() ?? 0);
      this.changed(entry);
    } else if (!entry.creating && !entry.failed && !entry.disposed) {
      this.start(entry);
    }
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

  private start(entry: TabCoeditEntry): void {
    entry.creating = true;
    void import("./coeditQueue").then(({ CoeditController: Controller }) => {
      entry.creating = false;
      if (this.disposed || entry.disposed || entry.controller !== null || !this.canStart(entry)) return;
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
      const held = entry.buffer;
      entry.buffer = emptyBuffer();
      for (const item of held.submit) void ctl.submit(item.ops).then(item.resolve, item.reject);
      for (const item of held.ask) void ctl.ask(item.make).then(item.resolve, item.reject);
      for (const item of held.once) void ctl.once(item.ops).then(item.resolve, item.reject);
      this.changed(entry);
    }, () => {
      entry.creating = false;
      if (this.disposed || entry.disposed) return;
      entry.failed = true;
      const held = entry.buffer;
      entry.buffer = emptyBuffer();
      entry.snap = failedSnapshot(held);
      for (const item of held.submit) item.resolve();
      for (const item of [...held.ask, ...held.once]) item.reject(new Error(COEDIT_LOAD_FAILED_TEXT));
      this.changed(entry);
    });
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
        const o = options();
        if (entry.mounted && o !== null) o.source.replacePending(cells);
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
export function useCoedit(options: UseSheetOpsOptions): SheetOps | null {
  const mode = options.coedit;
  const enabled = mode?.enabled === true;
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
      owned.dispose();
      if (ownRef.current === owned) ownRef.current = null;
    };
  }, [enabled, client, bus, fallback]);
  const tab = options.tab;
  const entryRef = useRef<TabCoeditEntry | null>(null);
  const [snap, setSnap] = useState<CoeditSnapshot | null>(null);

  useEffect(() => {
    if (!enabled || bus === null) return;
    const registry = mode?.registry ?? ownRef.current;
    if (registry === null) return;
    const entry = registry.attach(tab, optionsRef);
    entryRef.current = entry;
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

  const submit = useCallback((ops: CellOp[]): Promise<void> => {
    const entry = entryRef.current;
    const current = entry?.controller ?? null;
    if (current !== null) return current.submit(ops);
    if (entry === null || entry.failed) return Promise.reject(new Error(COEDIT_LOAD_FAILED_TEXT));
    return new Promise<void>((resolve, reject) => entry.buffer.submit.push({ ops, resolve, reject }));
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
  const setAside = useCallback((ops: CellOp[]) => currentController()?.setAside(ops), [currentController]);
  const idle = useCallback(() => {
    const current = currentController();
    return current === null ? Promise.resolve() : current.idle();
  }, [currentController]);
  const settled = useCallback(() => {
    const current = currentController();
    return current === null ? true : current.settled();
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
