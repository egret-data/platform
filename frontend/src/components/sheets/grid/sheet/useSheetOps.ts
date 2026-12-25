import { useCallback, useEffect, useRef, useState } from "react";
import { ApiError, apiFetch } from "@/api/client";
import { pasteProblemText } from "../clipboard/pasteParse";
import { canRedoStep, canUndoStep, createSteps, popRedoStep, popUndoStep, pushStep, type Step, type StepHistory } from "../../doc/docHistory";
import type { SheetCellSource } from "./SheetCellSource";
import { sheetOpsErrorText } from "./sheetOpsErrors";
import { OPEN_GATE, type LeaseGate } from "../../collab/gate";
import { TEXT } from "../../collab/leaseController";
import { appliedOf, leaseCode } from "../../collab/leaseErrors";
import type { ApplyOpsResponse, CellOp } from "./types";

/** `POST …/cells` takes at most 500 ops. */
const MAX_OPS_PER_REQUEST = 500;

/** `set_all` and `set_range` show their typed text at once only up to this many cells; larger ones wait for the reply. */
const OPTIMISTIC_MAX_CELLS = 10_000;

export interface SheetOpsProblem {
  /** `conflict`: another save got there first (409); `error`: anything else. */
  kind: "conflict" | "error";
  message: string;
  code?: string;
  /** Every batch not applied, in order: the failed one and the ones queued behind it. */
  unsent: CellOp[][];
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
  /** A request lost a version conflict (with the revision the server reports, when it does): the document must not take that revision, only a Reload may. */
  onConflict?: (currentVersion?: number) => void;
  /** Re-reads the workbook, document and token together, for Reload after a conflict; runs before the tab is re-opened. */
  reloadWorkbook?: () => Promise<void>;
  /** Re-reads the workbook's revision from the server; used when none is known and before a Reload re-opens the tab. */
  refreshRev?: () => Promise<number | null>;
  /** Runs one workbook write at a time, shared with the document's autosave: both move the same `If-Match`. */
  exclusive?: <T>(write: () => Promise<T>) => Promise<T>;
  /** The server asked for a re-open (`reload: true`, or the user chose Reload after a conflict). */
  onReload: () => void;
  /** The edit lease (spec §4): asked before a batch is sent, and its headers go with the request. Without one nothing changes. */
  gate?: LeaseGate;
  /** The top of the mixed undo stack is a doc change: the workbook editor applies it. */
  onDocStep?: (direction: "undo" | "redo", step: Extract<Step<unknown, CellOp>, { kind: "doc" }>) => void;
}

type Batch = { kind: "edit"; ops: CellOp[] } | { kind: "undo" } | { kind: "redo" };

export interface SheetOps {
  /** Sends one batch as one request and one undo step (a paste or fill is one batch). Refused while a problem stands. */
  submit: (ops: CellOp[]) => Promise<void>;
  undo: () => Promise<void>;
  redo: () => Promise<void>;
  canUndo: boolean;
  canRedo: boolean;
  /** Batches typed but not yet answered. */
  pending: number;
  problem: SheetOpsProblem | null;
  /** After Reload: what the user typed that never reached the server, kept for them to bring back. */
  unsavedCopy: CellOp[][] | null;
  reload: () => void;
  /** Resolves once every queued batch has been answered (or the queue stopped on a problem): what must wait for the server's latest state. */
  idle: () => Promise<void>;
  /** Nothing is waiting, in flight or refused: every batch the user made has been answered. Reads the live state, not the last render's. */
  settled: () => boolean;
  /** Puts a document change (a tab added, renamed, moved…) on the same undo stack as the cell batches. */
  recordDocStep: (before: unknown, after: unknown) => void;
  dismissProblem: () => void;
  dismissUnsavedCopy: () => void;
}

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

function cellsOf(op: CellOp): { r: number; c: number; input: string }[] {
  if (op.op === "set") return [{ r: op.r, c: op.c, input: op.input }];
  if (op.op === "set_range") return op.inputs.flatMap((row, i) => row.map((input, j) => ({ r: op.r + i, c: op.c + j, input })));
  if (op.op === "set_all") {
    const { r0, c0, r1, c1 } = op.range;
    if ((r1 - r0 + 1) * (c1 - c0 + 1) > OPTIMISTIC_MAX_CELLS) return [];
    const out: { r: number; c: number; input: string }[] = [];
    for (let r = r0; r <= r1; r++) for (let c = c0; c <= c1; c++) out.push({ r, c, input: op.input });
    return out;
  }
  return [];
}

/**
 * Sends cell ops to `POST …/tabs/{tab}/cells`: one request in flight at a time with `If-Match: rev`, later batches
 * queued in order, the typed text shown at once and the server's value merged on reply. A 409 or any error stops the queue and
 * keeps the unsent ops. Undo and redo send the `inverse` the server returned, through the same queue.
 */
export function useSheetOps(options: UseSheetOpsOptions): SheetOps {
  const optionsRef = useRef(options);
  useEffect(() => {
    optionsRef.current = options;
  });
  const revRef = useRef(options.rev);
  const queue = useRef<Batch[]>([]);
  const busy = useRef(false);
  const steps = useRef<StepHistory<unknown, CellOp>>(createSteps());
  const problemRef = useRef<SheetOpsProblem | null>(null);
  const idleWaiters = useRef<(() => void)[]>([]);
  /** Inverse of the chunks of an undo/redo that already went through before a later chunk failed; added to the step's other side once the rest lands. */
  const carry = useRef<{ kind: "undo" | "redo"; inverse: CellOp[] } | null>(null);
  const [pending, setPending] = useState(0);
  const [problem, setProblem] = useState<SheetOpsProblem | null>(null);
  const [unsavedCopy, setUnsavedCopy] = useState<CellOp[][] | null>(null);
  const [stepState, setStepState] = useState<StepHistory<unknown, CellOp>>(() => createSteps());

  useEffect(
    () => () => {
      const waiters = idleWaiters.current;
      idleWaiters.current = [];
      for (const resolve of waiters) resolve();
    },
    [],
  );

  useEffect(() => {
    if (!busy.current) revRef.current = options.rev;
  }, [options.rev]);

  const setSteps = (next: StepHistory<unknown, CellOp>) => {
    steps.current = next;
    setStepState(next);
  };

  const fail = useCallback((error: unknown) => {
    const { source } = optionsRef.current;
    const unsent: CellOp[][] = [];
    for (const batch of queue.current) {
      if (batch.kind === "edit") unsent.push(batch.ops);
      else {
        const step = batch.kind === "undo" ? steps.current.undo.at(-1) : steps.current.redo[0];
        if (step?.kind === "cells") unsent.push(batch.kind === "undo" ? step.undo : step.redo);
      }
    }
    queue.current = [];
    source.clearPending();
    // `edit_locked` and `edit_lost` are about control, not the version: the document is not stale, nothing to reload.
    const lease = leaseCode(error);
    if (lease !== null && error instanceof ApiError) optionsRef.current.gate?.refused(lease, error.body);
    // `details.applied`: the answer to this write was lost and its retry found it already landed. Nothing is unsent; the screen reads the workbook again.
    if (error instanceof ApiError && error.status === 409 && lease === null && appliedOf(error.body)) {
      setPending(0);
      optionsRef.current.onReload();
      return;
    }
    const conflict = error instanceof ApiError && error.status === 409 && lease === null;
    if (conflict) {
      // The write that beat ours moved the workbook on, and its document may be newer than ours: nothing sends its revision before a Reload has read both.
      const current = (error.body as { details?: { current_version?: unknown } } | undefined)?.details?.current_version;
      const rev = typeof current === "number" ? current : typeof current === "string" ? Number.parseInt(current.replace(/[^0-9]/g, ""), 10) : Number.NaN;
      optionsRef.current.onConflict?.(Number.isFinite(rev) ? rev : undefined);
    }
    const next: SheetOpsProblem = {
      kind: conflict ? "conflict" : "error",
      message: lease !== null ? (lease === "edit_lost" ? TEXT.lost : ((optionsRef.current.gate ?? OPEN_GATE).refusal() ?? "Someone else is editing this workbook.")) : (pasteProblemText(error instanceof ApiError ? error.code : undefined) ?? sheetOpsErrorText(error, "The change did not save.")),
      code: error instanceof ApiError ? error.code : undefined,
      unsent,
    };
    problemRef.current = next;
    setProblem(next);
    setPending(0);
  }, []);

  const postOne = useCallback(async (ops: CellOp[]): Promise<ApplyOpsResponse> => {
    const { ws, workbookId, tab, session, exclusive } = optionsRef.current;
    const path = `/v1/ws/${encodeURIComponent(ws)}/sheets/${encodeURIComponent(workbookId)}/tabs/${encodeURIComponent(tab)}/cells`;
    const gate = optionsRef.current.gate ?? OPEN_GATE;
    // Control first, outside the write queue: getting it may load the latest revision, which needs a turn of that queue.
    if (!(await gate.ensure())) throw new ApiError(409, gate.refusal() ?? "Someone else is editing this workbook.", "edit_locked");
    const send = async (): Promise<ApplyOpsResponse> => {
      const { currentRev, refreshRev } = optionsRef.current;
      let rev = currentRev?.() ?? revRef.current;
      if (rev === null && refreshRev !== undefined) rev = await refreshRev();
      const res = await apiFetch(path, {
        method: "POST",
        headers: { "Content-Type": "application/json", "If-Match": String(rev), ...gate.headers(ops) },
        body: JSON.stringify({ session, ops }),
      });
      gate.settle(ops);
      const body = (await res.json()) as ApplyOpsResponse;
      revRef.current = body.rev;
      optionsRef.current.onRev?.(body.rev);
      return body;
    };
    try {
      return await (exclusive === undefined ? send() : exclusive(send));
    } catch (error) {
      // A reply that says no ends this write; a lost connection leaves its id for the same write sent again.
      if (error instanceof ApiError && error.status < 500) gate.settle(ops);
      throw error;
    }
  }, []);

  /** One batch as one undo step, sent in requests of at most 500 ops; the inverse of the whole is the chunks' inverses, last chunk first. */
  const post = useCallback(
    async (ops: CellOp[]): Promise<ApplyOpsResponse> => {
      if (ops.length <= MAX_OPS_PER_REQUEST) return postOne(ops);
      const replies: ApplyOpsResponse[] = [];
      try {
        for (let i = 0; i < ops.length; i += MAX_OPS_PER_REQUEST) replies.push(await postOne(ops.slice(i, i + MAX_OPS_PER_REQUEST)));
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
    if (combined.reload && source.canRead) void source.reloadVisible().catch(() => undefined);
    if (batch.kind !== "edit") {
      const earlier = carry.current?.kind === batch.kind ? carry.current.inverse : [];
      carry.current = { kind: batch.kind, inverse: [...combined.inverse, ...earlier] };
    }
    if (batch.kind === "edit") {
      setSteps(pushStep(steps.current, { kind: "cells", undo: combined.inverse, redo: appliedOps }));
      queue.current[0] = { kind: "edit", ops: rest };
    } else if (batch.kind === "undo") {
      const top = steps.current.undo.at(-1);
      if (top?.kind === "cells") setSteps({ ...steps.current, undo: [...steps.current.undo.slice(0, -1), { ...top, undo: rest }] });
    } else {
      const top = steps.current.redo[0];
      if (top?.kind === "cells") setSteps({ ...steps.current, redo: [{ ...top, redo: rest }, ...steps.current.redo.slice(1)] });
    }
  }, []);

  const pump = useCallback(async (): Promise<void> => {
    if (busy.current) return;
    busy.current = true;
    try {
      while (queue.current.length > 0 && problemRef.current === null) {
        const batch = queue.current[0]!;
        let ops: CellOp[];
        if (batch.kind === "edit") ops = batch.ops;
        else {
          const step = batch.kind === "undo" ? steps.current.undo.at(-1) : steps.current.redo[0];
          if (step === undefined) {
            queue.current.shift();
            setPending(queue.current.length);
            continue;
          }
          if (step.kind === "doc") {
            queue.current.shift();
            setPending(queue.current.length);
            const popped = batch.kind === "undo" ? popUndoStep(steps.current) : popRedoStep(steps.current);
            if (popped !== null) setSteps(popped.history);
            optionsRef.current.onDocStep?.(batch.kind, step);
            continue;
          }
          ops = batch.kind === "undo" ? step.undo : step.redo;
        }
        let response: ApplyOpsResponse;
        try {
          response = await post(ops);
        } catch (error) {
          if (error instanceof ChunkFailure) {
            keepApplied(batch, ops, error.replies);
            fail(error.cause);
          } else fail(error);
          return;
        }
        queue.current.shift();
        revRef.current = response.rev;
        const { source, onReload } = optionsRef.current;
        const merged = source.merge(response);
        const carried = batch.kind !== "edit" && carry.current?.kind === batch.kind ? carry.current.inverse : [];
        if (batch.kind !== "edit") carry.current = null;
        const inverse = carried.length > 0 ? [...response.inverse, ...carried] : response.inverse;
        if (batch.kind === "edit") setSteps(pushStep(steps.current, { kind: "cells", undo: response.inverse, redo: ops }));
        else if (batch.kind === "undo") {
          const popped = popUndoStep(steps.current, { kind: "cells", undo: ops, redo: inverse });
          if (popped !== null) setSteps(popped.history);
        } else {
          const popped = popRedoStep(steps.current, { kind: "cells", undo: inverse, redo: ops });
          if (popped !== null) setSteps(popped.history);
        }
        if (merged.reload) {
          source.clearPending();
          if (source.canRead) {
            try {
              await source.reloadVisible();
            } catch (error) {
              fail(error);
              return;
            }
          } else onReload();
        } else {
          source.applyLayout(ops);
          if (queue.current.length === 0) source.clearPending();
        }
        setPending(queue.current.length);
      }
    } finally {
      busy.current = false;
      if (queue.current.length === 0 || problemRef.current !== null) {
        const waiters = idleWaiters.current;
        idleWaiters.current = [];
        for (const resolve of waiters) resolve();
      }
    }
  }, [fail, keepApplied, post]);

  // A refused paste (`paste_blocked`, an admin's rule) applied nothing and is not waiting to be sent: it has its own notice and
  // must not keep the sheet "unsent", or Done editing, a hand-over and the idle release would fail with nothing to say why.
  const settled = useCallback(() => !busy.current && queue.current.length === 0 && (problemRef.current === null || problemRef.current.code === "paste_blocked"), []);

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
      if (problemRef.current !== null || ops.length === 0) return;
      optionsRef.current.source.setPending(ops.flatMap(cellsOf));
      carry.current = null;
      queue.current.push({ kind: "edit", ops });
      setPending(queue.current.length);
      await pump();
    },
    [pump],
  );

  const enqueueHistory = useCallback(
    async (kind: "undo" | "redo") => {
      if (problemRef.current !== null) return;
      if (kind === "undo" ? !canUndoStep(steps.current) : !canRedoStep(steps.current)) return;
      queue.current.push({ kind });
      setPending(queue.current.length);
      await pump();
    },
    [pump],
  );

  const recordDocStep = useCallback((before: unknown, after: unknown) => {
    steps.current = pushStep(steps.current, { kind: "doc", before, after });
    setStepState(steps.current);
  }, []);

  const undo = useCallback(() => enqueueHistory("undo"), [enqueueHistory]);
  const redo = useCallback(() => enqueueHistory("redo"), [enqueueHistory]);

  const reload = useCallback(() => {
    const kept = problemRef.current?.unsent ?? [];
    carry.current = null;
    problemRef.current = null;
    setProblem(null);
    if (kept.length > 0) setUnsavedCopy(kept);
    // Read the revision again first, so the ops after the re-open send the token the server holds now.
    const { refreshRev, reloadWorkbook, onReload } = optionsRef.current;
    const read = reloadWorkbook ?? refreshRev;
    if (read === undefined) onReload();
    else void read().then(onReload, onReload);
  }, []);

  const dismissProblem = useCallback(() => {
    problemRef.current = null;
    setProblem(null);
  }, []);

  const dismissUnsavedCopy = useCallback(() => setUnsavedCopy(null), []);

  return {
    submit,
    undo,
    redo,
    canUndo: canUndoStep(stepState),
    canRedo: canRedoStep(stepState),
    pending,
    problem,
    unsavedCopy,
    reload,
    idle,
    settled,
    recordDocStep,
    dismissProblem,
    dismissUnsavedCopy,
  };
}
