// Co-editing T13: the React face of the co-edit queue. The queue and the overlay live in their
// own module, loaded only where the workbook is edited together (`EditState.mode = "coedit"`),
// so with the setting off none of it is loaded and nothing new is sent.
import { useCallback, useEffect, useRef, useState } from "react";
import { sheetsGetWorkbook } from "@/api/generated/sheets/sheets";
import type { Workbook } from "@/api/generated/model";
import { apiFetch } from "@/api/client";
import type { EditsEvent, ResyncEvent } from "@/api/generated/model";
import { describeOps } from "../collab/reapply";
import type { ApplyOpsResponse, CellOp } from "../grid/sheet/types";
import type { SheetOps, UseSheetOpsOptions } from "../grid/sheet/useSheetOps";
import type { CoeditController, CoeditSnapshot } from "./coeditQueue";

export interface CoeditMode {
  enabled: boolean;
  client: string;
  bus: CoeditBus;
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
      rev = Math.max(0, next);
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
  canUndo: false,
  canRedo: false,
};

interface Buffered {
  submit: { ops: CellOp[]; resolve: () => void; reject: (error: unknown) => void }[];
  ask: { make: () => CellOp[]; resolve: () => void; reject: (error: unknown) => void }[];
  once: { ops: CellOp[]; resolve: (reply: ApplyOpsResponse) => void; reject: (error: unknown) => void }[];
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
  const controllerRef = useRef<CoeditController | null>(null);
  const [snap, setSnap] = useState<CoeditSnapshot | null>(null);
  const buffer = useRef<Buffered>({ submit: [], ask: [], once: [] });
  const failed = useRef(false);

  useEffect(() => {
    if (!enabled || bus === null) return;
    let cancelled = false;
    let ctl: CoeditController | null = null;
    let unsubscribeSnap: (() => void) | null = null;
    let unsubscribeBus: (() => void) | null = null;
    void import("./coeditQueue").then(({ CoeditController: Controller }) => {
      if (cancelled) return;
      const o = optionsRef.current;
      const initialRev = o.rev ?? o.currentRev?.() ?? 0;
      ctl = new Controller({
        get tab() {
          return optionsRef.current.tab;
        },
        client,
        get session() {
          return optionsRef.current.session;
        },
        initialRev,
        refreshMinMs: bus.minMs(),
        steps: optionsRef.current.steps,
        send: async (body, headers, tab) => {
          const o = optionsRef.current;
          const path = `/v1/ws/${encodeURIComponent(o.ws)}/sheets/${encodeURIComponent(o.workbookId)}/tabs/${encodeURIComponent(tab ?? o.tab)}/cells`;
          const res = await apiFetch(path, { method: "POST", headers: { "Content-Type": "application/json", ...headers }, body: JSON.stringify(body) });
          return (await res.json()) as ApplyOpsResponse;
        },
        read: async () => {
          const next = await optionsRef.current.source.refreshVisible();
          if (next) void optionsRef.current.onReload();
          return undefined;
        },
        setOverlay: cells => optionsRef.current.source.replacePending(cells),
        applySteps: steps => optionsRef.current.source.applySteps(steps),
        readWindow: () => optionsRef.current.source.visibleRows(),
        invalidate: (rows, covered) => optionsRef.current.source.invalidateRows(rows, covered),
        // The cells are read, so only what a reply says beside them is taken.
        applyShape: (reply, ops) => {
          const { source } = optionsRef.current;
          source.merge({ ...reply, changed: [], reload: false });
          // Inserted and deleted lines are the event steps' work.
          source.applyLayout(ops.filter(op => op.op === "resize" || op.op === "freeze"));
        },
        onLayoutRev: rev => bus.setRev(rev),
        onRev: rev => optionsRef.current.onRev?.(rev),
        onReply: reply => optionsRef.current.onReply?.(reply),
        onObjects: (rev, changed) => optionsRef.current.onObjects?.(rev, changed),
        onExtracts: reply => optionsRef.current.onExtracts?.(reply.extracts ?? []),
        onReload: async () => {
          const o = optionsRef.current;
          // The rev first: the sheet opened after it is at least as new, and later events are applied again. Only the
          // number is taken; the document editor keeps its own token.
          const rev = await sheetsGetWorkbook(o.ws, o.workbookId).then(got => (got.data as Workbook).version, () => null);
          await optionsRef.current.onReload();
          return rev;
        },
        onWorkbookReload: () => optionsRef.current.reloadWorkbook?.(),
      });
      controllerRef.current = ctl;
      bus.attach(initialRev);
      unsubscribeBus = bus.subscribe(message => {
        if (ctl === null) return;
        if (message.kind === "edits") ctl.applyEdits(message.event);
        else if (message.kind === "resync") ctl.applyResync(message.event);
        else if (message.kind === "reconnect") ctl.onReconnect();
        else ctl.setRefreshMinMs(message.ms);
      });
      unsubscribeSnap = ctl.subscribe(() => setSnap(ctl!.getSnapshot()));
      setSnap(ctl.getSnapshot());
      const held = buffer.current;
      buffer.current = { submit: [], ask: [], once: [] };
      for (const item of held.submit) void ctl.submit(item.ops).then(item.resolve, item.reject);
      for (const item of held.ask) void ctl.ask(item.make).then(item.resolve, item.reject);
      for (const item of held.once) void ctl.once(item.ops).then(item.resolve, item.reject);
    }, () => {
      if (cancelled) return;
      failed.current = true;
      const held = buffer.current;
      buffer.current = { submit: [], ask: [], once: [] };
      const rows = held.submit.flatMap(item => describeOps(item.ops)).map(row => ({ ...row, now: "" }));
      setSnap({
        ...EMPTY,
        unsent: rows.length > 0,
        problem: { kind: "error", message: COEDIT_LOAD_FAILED_TEXT, unsent: held.submit.map(item => item.ops), uncertain: false },
        kept: rows.length === 0 ? null : { rows, total: rows.length, copyText: rows.map(r => `${r.cell}\t${r.text}`).join("\n"), canReapply: false, why: COEDIT_LOAD_FAILED_TEXT },
      });
      for (const item of held.submit) item.resolve();
      for (const item of [...held.ask, ...held.once]) item.reject(new Error(COEDIT_LOAD_FAILED_TEXT));
    });
    return () => {
      cancelled = true;
      unsubscribeBus?.();
      unsubscribeSnap?.();
      if (ctl !== null) {
        ctl.dispose();
        if (controllerRef.current === ctl) controllerRef.current = null;
      }
      bus.detach();
      setSnap(null);
    };
  }, [enabled, client, bus]);

  const unsent = enabled && snap?.unsent === true;
  useEffect(() => {
    if (!unsent) return;
    const warn = (event: BeforeUnloadEvent) => {
      event.preventDefault();
      event.returnValue = "";
    };
    window.addEventListener("beforeunload", warn);
    return () => window.removeEventListener("beforeunload", warn);
  }, [unsent]);

  const submit = useCallback((ops: CellOp[]): Promise<void> => {
    const current = controllerRef.current;
    if (current !== null) return current.submit(ops);
    if (failed.current) return Promise.reject(new Error(COEDIT_LOAD_FAILED_TEXT));
    return new Promise<void>((resolve, reject) => buffer.current.submit.push({ ops, resolve, reject }));
  }, []);
  const ask = useCallback((make: () => CellOp[]): Promise<void> => {
    const current = controllerRef.current;
    if (current !== null) return current.ask(make);
    return new Promise<void>((resolve, reject) => buffer.current.ask.push({ make, resolve, reject }));
  }, []);
  const once = useCallback((op: unknown): Promise<ApplyOpsResponse> => {
    const current = controllerRef.current;
    const ops = [op as CellOp];
    if (current !== null) return current.once(ops);
    return new Promise<ApplyOpsResponse>((resolve, reject) => buffer.current.once.push({ ops, resolve, reject }));
  }, []);
  const change = useCallback((ops: CellOp[]): Promise<ApplyOpsResponse> => {
    const current = controllerRef.current;
    if (current !== null) return current.change(ops);
    return new Promise<ApplyOpsResponse>((resolve, reject) => buffer.current.once.push({ ops, resolve, reject }));
  }, []);
  const undo = useCallback(() => {
    const current = controllerRef.current;
    return current === null ? Promise.resolve() : current.undo();
  }, []);
  const redo = useCallback(() => {
    const current = controllerRef.current;
    return current === null ? Promise.resolve() : current.redo();
  }, []);
  const undoTop = useCallback(() => controllerRef.current?.undoTop(), []);
  const reapplyKept = useCallback(() => Promise.resolve(), []);
  const discardKept = useCallback(() => controllerRef.current?.discardKept(), []);
  const reload = useCallback(() => controllerRef.current?.reload(), []);
  const reopen = useCallback(async () => {
    await optionsRef.current.onReload?.();
  }, []);
  const layoutMoved = useCallback(() => false, []);
  const noteSave = useCallback(() => undefined, []);
  const layoutEpoch = useCallback(() => 0, []);
  const setAside = useCallback((ops: CellOp[]) => controllerRef.current?.setAside(ops), []);
  const idle = useCallback(() => {
    const current = controllerRef.current;
    return current === null ? Promise.resolve() : current.idle();
  }, []);
  const settled = useCallback(() => {
    const current = controllerRef.current;
    return current === null ? true : current.settled();
  }, []);
  const recordDocStep = useCallback(() => undefined, []);
  const dismissProblem = useCallback(() => controllerRef.current?.dismissProblem(), []);
  const dismissRefusal = useCallback(() => controllerRef.current?.dismissRefusal(), []);
  const dismissNotice = useCallback(() => controllerRef.current?.dismissNotice(), []);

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
  };
}
