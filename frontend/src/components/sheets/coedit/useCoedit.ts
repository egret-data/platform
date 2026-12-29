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
import type { ApplyOpsResponse, CellOp } from "../grid/sheet/types";
import type { SheetOps, UseSheetOpsOptions } from "../grid/sheet/useSheetOps";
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
  private disposed = false;
  private warningAttached = false;
  private readonly unsubscribeSignOut: () => void;

  constructor(options: { client: string; bus: CoeditBus }) {
    this.client = options.client;
    this.bus = options.bus;
    this.unsubscribeSignOut = onSignOut(() => this.onSignOut());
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
  }

  private changed(entry: TabCoeditEntry): void {
    this.syncWarning();
    for (const listener of [...entry.listeners]) listener();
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

  private start(entry: TabCoeditEntry): void {
    entry.creating = true;
    void import("./coeditQueue").then(({ CoeditController: Controller }) => {
      entry.creating = false;
      if (this.disposed || entry.disposed || entry.controller !== null || entry.optionsRef === null) return;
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
    const options = () => entry.optionsRef!.current;
    return {
      get tab() {
        return options().tab;
      },
      client: this.client,
      get user() {
        return options().user ?? null;
      },
      get workbookId() {
        return options().workbookId;
      },
      get session() {
        return options().session;
      },
      get initialRev() {
        const o = options();
        return o.rev ?? o.currentRev?.() ?? 0;
      },
      refreshMinMs: this.bus.minMs(),
      get steps() {
        return options().steps;
      },
      send: async (body, headers, tab) => {
        const o = options();
        const path = `/v1/ws/${encodeURIComponent(o.ws)}/sheets/${encodeURIComponent(o.workbookId)}/tabs/${encodeURIComponent(tab ?? o.tab)}/cells`;
        const res = await apiFetch(path, { method: "POST", headers: { "Content-Type": "application/json", ...headers }, body: JSON.stringify(body) });
        return (await res.json()) as ApplyOpsResponse;
      },
      read: async () => {
        if (!entry.mounted) return undefined;
        const o = options();
        const next = await o.source.refreshVisible();
        if (next) void o.onReload();
        return undefined;
      },
      setOverlay: cells => {
        if (entry.mounted) options().source.replacePending(cells);
      },
      applySteps: steps => {
        if (entry.mounted) options().source.applySteps(steps);
      },
      readWindow: () => (entry.mounted ? options().source.visibleRows() : null),
      invalidate: (rows, covered) => {
        if (entry.mounted) options().source.invalidateRows(rows, covered);
      },
      // The cells are read, so only what a reply says beside them is taken.
      applyShape: (reply, ops) => {
        if (!entry.mounted) return;
        const { source } = options();
        source.merge({ ...reply, changed: [], reload: false });
        // Inserted and deleted lines are the event steps' work.
        source.applyLayout(ops.filter(op => op.op === "resize" || op.op === "freeze"));
      },
      onLayoutRev: rev => this.bus.setRev(rev),
      onRev: rev => options().onRev?.(rev),
      onReply: reply => {
        if (entry.mounted) options().onReply?.(reply);
      },
      onObjects: (rev, changed) => options().onObjects?.(rev, changed),
      onExtracts: reply => {
        if (entry.mounted) options().onExtracts?.(reply.extracts ?? []);
      },
      onReload: async () => {
        if (!entry.mounted) return undefined;
        const o = options();
        // The rev first: the sheet opened after it is at least as new, and later events are applied again. Only the
        // number is taken; the document editor keeps its own token.
        const rev = await sheetsGetWorkbook(o.ws, o.workbookId).then(got => (got.data as Workbook).version, () => null);
        if (entry.mounted) await options().onReload();
        return rev;
      },
      onWorkbookReload: () => options().reloadWorkbook?.(),
    };
  }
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
    const owned = new CoeditRegistry({ client, bus });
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
    keepFailed: false,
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
