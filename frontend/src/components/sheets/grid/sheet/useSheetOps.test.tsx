import { act, renderHook, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { ApiError } from "@/api/client";
import { SheetCellSource } from "./SheetCellSource";
import type { ApplyOpsResponse, CellOp, SheetCell, SheetSnapshot } from "./types";

const apiFetch = vi.fn();
vi.mock("@/api/client", async importOriginal => ({ ...(await importOriginal<typeof import("@/api/client")>()), apiFetch: (...args: unknown[]) => apiFetch(...args) }));

import { useSheetOps } from "./useSheetOps";

const cell = (r: number, c: number, i: string, v: SheetCell["v"]): SheetCell => ({ r, c, i, v, f: null, s: 0 });
const snap = (): SheetSnapshot => ({ rows: 100, cols: 26, cells: [], styles: [{ id: 0, num_fmt: null, b: false, i: false, u: false, h: null }], col_widths: {}, row_heights: {}, frozen: { rows: 0, columns: 0 }, truncated: false, merges: [] });
const set = (r: number, c: number, input: string): CellOp => ({ op: "set", r, c, input });
const reply = (over: Partial<ApplyOpsResponse> = {}): Response =>
  new Response(JSON.stringify({ rev: 1, version: 1, changed: [], styles: [], inverse: [], rows: 100, cols: 26, reload: false, ...over }), { status: 200, headers: { "content-type": "application/json" } });

interface Deferred { resolve: (r: Response) => void; reject: (e: unknown) => void; init: RequestInit }
let calls: Deferred[];

beforeEach(() => {
  apiFetch.mockReset();
  calls = [];
  apiFetch.mockImplementation((_path: string, init: RequestInit) => new Promise<Response>((resolve, reject) => calls.push({ resolve, reject, init })));
});

function setup(rev = 5, readCells?: ConstructorParameters<typeof SheetCellSource>[1]["readCells"], session: string | null = "sess") {
  const source = new SheetCellSource(snap(), { tab: "Sheet 1", readCells });
  const onReload = vi.fn();
  const hook = renderHook(() => useSheetOps({ ws: "w s", workbookId: "wb1", tab: "Sheet 1", session, rev, source, onReload }));
  return { source, onReload, hook };
}

const bodyOf = (i: number) => JSON.parse(calls[i]!.init.body as string) as { session: string; ops: CellOp[] };
const headerOf = (i: number, name: string) => new Headers(calls[i]!.init.headers).get(name);

describe("useSheetOps: sending", () => {
  it("POSTs the ops to the tab's cells endpoint with If-Match set to the revision", async () => {
    const { hook } = setup(5);
    act(() => void hook.result.current.submit([set(0, 0, "hi")]));
    await waitFor(() => expect(calls).toHaveLength(1));
    expect(apiFetch.mock.calls[0]![0]).toBe("/v1/ws/w%20s/sheets/wb1/tabs/Sheet%201/cells");
    expect(calls[0]!.init.method).toBe("POST");
    expect(headerOf(0, "If-Match")).toBe("5");
    expect(headerOf(0, "Content-Type")).toBe("application/json");
    expect(bodyOf(0)).toEqual({ session: "sess", ops: [set(0, 0, "hi")] });
  });

  it("sends the revision the document editor holds when it owns one, and reports each reply's revision", async () => {
    const source = new SheetCellSource(snap(), { tab: "Sheet 1" });
    const onRev = vi.fn();
    // A document save moved the workbook to rev 9 after this hook last heard of rev 5.
    const hook = renderHook(() => useSheetOps({ ws: "w", workbookId: "wb1", tab: "Sheet 1", session: "sess", rev: 5, source, currentRev: () => 9, onRev, onReload: vi.fn() }));
    act(() => void hook.result.current.submit([set(0, 0, "x")]));
    await waitFor(() => expect(calls).toHaveLength(1));
    expect(headerOf(0, "If-Match")).toBe("9");
    await act(async () => calls[0]!.resolve(reply({ rev: 10 })));
    expect(onRev).toHaveBeenCalledWith(10);
  });

  it("shows the typed text at once and the server's value when the response lands", async () => {
    const { hook, source } = setup();
    act(() => void hook.result.current.submit([set(0, 0, "=1+1")]));
    expect(source.peek(0, 0)).toEqual({ t: "s", v: "=1+1" });
    expect(hook.result.current.pending).toBe(1);
    await waitFor(() => expect(calls).toHaveLength(1));
    await act(async () => calls[0]!.resolve(reply({ rev: 6, changed: [cell(0, 0, "=1+1", { t: "n", v: "2" })] })));
    expect(source.peek(0, 0)).toEqual({ t: "n", v: "2" });
    expect(source.isPending(0, 0)).toBe(false);
    expect(hook.result.current.pending).toBe(0);
  });

  it("queues ops while one is in flight and sends them in order, each with the rev the last reply returned", async () => {
    const { hook } = setup(5);
    act(() => {
      void hook.result.current.submit([set(0, 0, "one")]);
      void hook.result.current.submit([set(1, 0, "two")]);
      void hook.result.current.submit([set(2, 0, "three")]);
    });
    await waitFor(() => expect(calls).toHaveLength(1));
    expect(hook.result.current.pending).toBe(3);
    await act(async () => calls[0]!.resolve(reply({ rev: 6 })));
    await waitFor(() => expect(calls).toHaveLength(2));
    expect(calls).toHaveLength(2);
    expect(headerOf(1, "If-Match")).toBe("6");
    expect(bodyOf(1).ops).toEqual([set(1, 0, "two")]);
    await act(async () => calls[1]!.resolve(reply({ rev: 7 })));
    await waitFor(() => expect(calls).toHaveLength(3));
    expect(headerOf(2, "If-Match")).toBe("7");
    expect(bodyOf(2).ops).toEqual([set(2, 0, "three")]);
    await act(async () => calls[2]!.resolve(reply({ rev: 8 })));
    expect(hook.result.current.pending).toBe(0);
  });

  it("a reload: true reply asks the host to re-open and drops the optimistic text", async () => {
    const { hook, onReload, source } = setup();
    act(() => void hook.result.current.submit([set(0, 0, "x")]));
    await waitFor(() => expect(calls).toHaveLength(1));
    await act(async () => calls[0]!.resolve(reply({ reload: true, rev: 9 })));
    expect(onReload).toHaveBeenCalledTimes(1);
    expect(source.isPending(0, 0)).toBe(false);
  });
});

describe("useSheetOps: conflicts and errors", () => {
  it("409 stops the queue, keeps every unsent op as an unsaved copy and sends nothing more", async () => {
    const { hook, source, onReload } = setup();
    act(() => {
      void hook.result.current.submit([set(0, 0, "a")]);
      void hook.result.current.submit([set(1, 0, "b")]);
      void hook.result.current.submit([set(2, 0, "c")]);
    });
    await waitFor(() => expect(calls).toHaveLength(1));
    await act(async () => calls[0]!.reject(new ApiError(409, "This workbook changed", "version_conflict")));
    expect(calls).toHaveLength(1);
    const problem = hook.result.current.problem;
    expect(problem?.kind).toBe("conflict");
    expect(problem?.unsent).toEqual([[set(0, 0, "a")], [set(1, 0, "b")], [set(2, 0, "c")]]);
    expect(hook.result.current.pending).toBe(0);
    expect(source.isPending(0, 0)).toBe(false);
    expect(onReload).not.toHaveBeenCalled();
    // new edits are refused while the conflict stands
    act(() => void hook.result.current.submit([set(5, 5, "late")]));
    expect(calls).toHaveLength(1);
  });

  it("reload() after a 409 re-opens the tab and clears the prompt; the unsaved copy stays reachable once", async () => {
    const { hook, onReload } = setup();
    act(() => void hook.result.current.submit([set(0, 0, "a")]));
    await waitFor(() => expect(calls).toHaveLength(1));
    await act(async () => calls[0]!.reject(new ApiError(409, "changed", "version_conflict")));
    const copy = hook.result.current.problem!.unsent;
    act(() => hook.result.current.reload());
    expect(onReload).toHaveBeenCalledTimes(1);
    expect(hook.result.current.problem).toBeNull();
    expect(hook.result.current.kept?.rows.map(r => r.text)).toEqual(copy.flat().map(o => (o as { input: string }).input));
    act(() => hook.result.current.discardKept());
    expect(hook.result.current.kept).toBeNull();
  });

  it("another failure keeps the plain message and the unsent ops, and stops the queue", async () => {
    const { hook } = setup();
    act(() => {
      void hook.result.current.submit([set(0, 0, "a")]);
      void hook.result.current.submit([set(1, 0, "b")]);
    });
    await waitFor(() => expect(calls).toHaveLength(1));
    await act(async () => calls[0]!.reject(new ApiError(413, "This workbook can hold 200,000 filled cells; this change would make 213,400", "sheet_too_large")));
    expect(hook.result.current.problem).toMatchObject({ kind: "error", message: expect.stringContaining("too large"), code: "sheet_too_large" });
    expect(hook.result.current.problem?.unsent).toHaveLength(2);
    expect(calls).toHaveLength(1);
  });

  it("a failed undo leaves the step where it was", async () => {
    const { hook } = setup();
    act(() => void hook.result.current.submit([set(0, 0, "a")]));
    await waitFor(() => expect(calls).toHaveLength(1));
    await act(async () => calls[0]!.resolve(reply({ rev: 6, inverse: [set(0, 0, "")] })));
    act(() => void hook.result.current.undo());
    await waitFor(() => expect(calls).toHaveLength(2));
    await act(async () => calls[1]!.reject(new ApiError(500, "boom")));
    expect(hook.result.current.canUndo).toBe(true);
    expect(hook.result.current.canRedo).toBe(false);
  });
});

describe("useSheetOps: undo and redo through inverse ops", () => {
  async function typed(hook: ReturnType<typeof setup>["hook"], index: number, input: string, rev: number, inverse: CellOp[]) {
    const before = calls.length;
    await act(async () => void hook.result.current.submit([set(index, 0, input)]));
    expect(calls).toHaveLength(before + 1);
    await act(async () => calls[before]!.resolve(reply({ rev, inverse })));
  }

  it("undo sends the stored inverse; the reply's inverse becomes the redo", async () => {
    const { hook } = setup(5);
    await typed(hook, 0, "a", 6, [set(0, 0, "")]);
    expect(hook.result.current.canUndo).toBe(true);
    expect(hook.result.current.canRedo).toBe(false);
    act(() => void hook.result.current.undo());
    await waitFor(() => expect(calls).toHaveLength(2));
    expect(bodyOf(1).ops).toEqual([set(0, 0, "")]);
    expect(headerOf(1, "If-Match")).toBe("6");
    await act(async () => calls[1]!.resolve(reply({ rev: 7, inverse: [set(0, 0, "a")] })));
    expect(hook.result.current.canUndo).toBe(false);
    expect(hook.result.current.canRedo).toBe(true);
    act(() => void hook.result.current.redo());
    await waitFor(() => expect(calls).toHaveLength(3));
    expect(bodyOf(2).ops).toEqual([set(0, 0, "a")]);
    await act(async () => calls[2]!.resolve(reply({ rev: 8, inverse: [set(0, 0, "")] })));
    expect(hook.result.current.canUndo).toBe(true);
    expect(hook.result.current.canRedo).toBe(false);
  });

  it("a new edit ends the redo branch", async () => {
    const { hook } = setup();
    await typed(hook, 0, "a", 6, [set(0, 0, "")]);
    act(() => void hook.result.current.undo());
    await waitFor(() => expect(calls).toHaveLength(2));
    await act(async () => calls[1]!.resolve(reply({ rev: 7, inverse: [set(0, 0, "a")] })));
    expect(hook.result.current.canRedo).toBe(true);
    await typed(hook, 1, "b", 8, [set(1, 0, "")]);
    expect(hook.result.current.canRedo).toBe(false);
  });

  it("one paste or fill, however many ops, is one undo step with one request back", async () => {
    const { hook } = setup();
    const paste: CellOp[] = [{ op: "set_range", r: 0, c: 0, inputs: [["1", "2"], ["3", "4"]] }, { op: "format", range: { r0: 0, c0: 0, r1: 1, c1: 1 }, style: { b: true } }];
    const inverse: CellOp[] = [{ op: "set_range", r: 0, c: 0, inputs: [["", ""], ["", ""]] }, { op: "format", range: { r0: 0, c0: 0, r1: 1, c1: 1 }, style: { b: false } }];
    act(() => void hook.result.current.submit(paste));
    await waitFor(() => expect(calls).toHaveLength(1));
    expect(bodyOf(0).ops).toEqual(paste);
    await act(async () => calls[0]!.resolve(reply({ rev: 6, inverse })));
    act(() => void hook.result.current.undo());
    await waitFor(() => expect(calls).toHaveLength(2));
    expect(bodyOf(1).ops).toEqual(inverse);
    await act(async () => calls[1]!.resolve(reply({ rev: 7, inverse: paste })));
    expect(hook.result.current.canUndo).toBe(false);
  });

  it("keeps 100 steps and forgets the oldest", async () => {
    const { hook } = setup();
    for (let i = 0; i < 105; i++) await typed(hook, i, `v${i}`, 6 + i, [set(i, 0, "")]);
    let undone = 0;
    while (hook.result.current.canUndo) {
      const before = calls.length;
      // Awaited `act`, not `waitFor`: a hook renders nothing, so `waitFor` would sit out its 50 ms poll a hundred times.
      await act(async () => void hook.result.current.undo());
      expect(calls).toHaveLength(before + 1);
      await act(async () => calls.at(-1)!.resolve(reply({ rev: 500 + undone, inverse: [set(0, 0, "x")] })));
      undone++;
      if (undone > 200) break;
    }
    expect(undone).toBe(100);
    // the oldest five were dropped: the last inverse sent is for row 5, not row 0
    expect(bodyOf(calls.length - 1).ops).toEqual([set(5, 0, "")]);
  });

  it("undo and redo with nothing to do send nothing", async () => {
    const { hook } = setup();
    await act(async () => void hook.result.current.undo());
    await act(async () => void hook.result.current.redo());
    expect(calls).toHaveLength(0);
  });
});

describe("useSheetOps: B6 contract", () => {
  it("sends session null for a live view", async () => {
    const { hook } = setup(5, undefined, null);
    act(() => void hook.result.current.submit([set(0, 0, "x")]));
    await waitFor(() => expect(calls).toHaveLength(1));
    expect(bodyOf(0).session).toBeNull();
  });

  it("undo sends the inverse as given, explicit tab included", async () => {
    const { hook } = setup();
    const inverse: CellOp[] = [{ op: "set", r: 0, c: 0, input: "", tab: "Sheet 2" }];
    act(() => void hook.result.current.submit([set(0, 0, "x")]));
    await waitFor(() => expect(calls).toHaveLength(1));
    await act(async () => calls[0]!.resolve(reply({ inverse })));
    act(() => void hook.result.current.undo());
    await waitFor(() => expect(calls).toHaveLength(2));
    expect(bodyOf(1).ops).toEqual(inverse);
  });

  it("reload: true re-reads the visible range instead of re-opening when the source can read", async () => {
    const readCells = vi.fn(async () => [cell(0, 0, "fresh", { t: "s", v: "fresh" })]);
    const { hook, source, onReload } = setup(5, readCells);
    await source.ensure(0, 10);
    act(() => void hook.result.current.submit([set(0, 0, "x")]));
    await waitFor(() => expect(calls).toHaveLength(1));
    await act(async () => calls[0]!.resolve(reply({ reload: true, rev: 9 })));
    await waitFor(() => expect(readCells).toHaveBeenCalled());
    expect(onReload).not.toHaveBeenCalled();
  });

  it("maps 413 sheet_too_large, 503 sheet_eval_timeout, 400 invalid_op and 410 to plain messages", async () => {
    const cases: [ApiError, RegExp][] = [
      [new ApiError(413, "raw", "sheet_too_large"), /too large/i],
      [new ApiError(503, "raw", "sheet_eval_timeout"), /took too long/i],
      [new ApiError(400, "raw", "invalid_op", { details: { index: 0, reason: "bad range" } }), /Change 1 could not be applied: bad range/],
      [new ApiError(410, "raw", "session_expired"), /expired/i],
    ];
    for (const [error, text] of cases) {
      calls.length = 0;
      const { hook } = setup();
      act(() => void hook.result.current.submit([set(0, 0, "a")]));
      await waitFor(() => expect(calls).toHaveLength(1));
      await act(async () => calls[0]!.reject(error));
      expect(hook.result.current.problem?.message).toMatch(text);
      expect(hook.result.current.problem?.message).not.toBe("raw");
    }
  });

  it("an inverse over 500 ops is sent in chunks of 500, in order, and redoes in reverse chunk order", async () => {
    const { hook } = setup();
    const inverse: CellOp[] = Array.from({ length: 1201 }, (_, i) => set(i, 0, `v${i}`));
    act(() => void hook.result.current.submit([set(0, 0, "x")]));
    await waitFor(() => expect(calls).toHaveLength(1));
    await act(async () => calls[0]!.resolve(reply({ rev: 6, inverse })));
    act(() => void hook.result.current.undo());
    await waitFor(() => expect(calls).toHaveLength(2));
    expect(bodyOf(1).ops).toHaveLength(500);
    await act(async () => calls[1]!.resolve(reply({ rev: 7, inverse: [set(900, 0, "r1")] })));
    await waitFor(() => expect(calls).toHaveLength(3));
    expect(bodyOf(2).ops).toEqual(inverse.slice(500, 1000));
    expect(headerOf(2, "If-Match")).toBe("7");
    await act(async () => calls[2]!.resolve(reply({ rev: 8, inverse: [set(901, 0, "r2")] })));
    await waitFor(() => expect(calls).toHaveLength(4));
    expect(bodyOf(3).ops).toEqual(inverse.slice(1000));
    await act(async () => calls[3]!.resolve(reply({ rev: 9, inverse: [set(902, 0, "r3")] })));
    act(() => void hook.result.current.redo());
    await waitFor(() => expect(calls).toHaveLength(5));
    expect(bodyOf(4).ops).toEqual([set(902, 0, "r3"), set(901, 0, "r2"), set(900, 0, "r1")]);
  });
  it("a chunked edit whose second chunk fails keeps the applied chunk as an undo step and lists only the unapplied ops as unsaved", async () => {
    const { hook } = setup();
    const ops: CellOp[] = Array.from({ length: 1200 }, (_, i) => set(i, 0, `v${i}`));
    act(() => void hook.result.current.submit(ops));
    await waitFor(() => expect(calls).toHaveLength(1));
    await act(async () => calls[0]!.resolve(reply({ rev: 6, inverse: [set(0, 0, "old0")] })));
    await waitFor(() => expect(calls).toHaveLength(2));
    await act(async () => calls[1]!.reject(new ApiError(413, "too big", "sheet_too_large")));
    expect(hook.result.current.canUndo).toBe(true);
    expect(hook.result.current.problem?.unsent).toEqual([ops.slice(500)]);
    hook.result.current.dismissProblem();
    act(() => void hook.result.current.undo());
    await waitFor(() => expect(calls).toHaveLength(3));
    expect(bodyOf(2).ops).toEqual([set(0, 0, "old0")]);
  });

  it("a chunked undo that fails at its second chunk keeps only the unapplied inverse for the next try", async () => {
    const { hook } = setup();
    const inverse: CellOp[] = Array.from({ length: 700 }, (_, i) => set(i, 0, `v${i}`));
    act(() => void hook.result.current.submit([set(0, 0, "x")]));
    await waitFor(() => expect(calls).toHaveLength(1));
    await act(async () => calls[0]!.resolve(reply({ rev: 6, inverse })));
    act(() => void hook.result.current.undo());
    await waitFor(() => expect(calls).toHaveLength(2));
    await act(async () => calls[1]!.resolve(reply({ rev: 7, inverse: [set(0, 0, "r")] })));
    await waitFor(() => expect(calls).toHaveLength(3));
    await act(async () => calls[2]!.reject(new ApiError(500, "boom")));
    expect(hook.result.current.problem?.unsent).toEqual([inverse.slice(500)]);
    hook.result.current.dismissProblem();
    act(() => void hook.result.current.undo());
    await waitFor(() => expect(calls).toHaveLength(4));
    expect(bodyOf(3).ops).toEqual(inverse.slice(500));
  });
});

describe("useSheetOps: idle", () => {
  it("resolves once the queued batches are answered, and at once when nothing is queued", async () => {
    const { hook } = setup();
    await hook.result.current.idle();
    act(() => void hook.result.current.submit([set(0, 0, "a")]));
    await waitFor(() => expect(calls).toHaveLength(1));
    let done = false;
    const waiting = hook.result.current.idle().then(() => (done = true));
    await Promise.resolve();
    expect(done).toBe(false);
    await act(async () => calls[0]!.resolve(reply({ rev: 6 })));
    await waiting;
    expect(done).toBe(true);
  });
});

describe("useSheetOps: one stack for doc and cell steps", () => {
  it("undoes a doc step handed to onDocStep, then the cell batch under it, in stack order", async () => {
    const source = new SheetCellSource(snap(), { tab: "Sheet 1" });
    const onDocStep = vi.fn();
    const hook = renderHook(() => useSheetOps({ ws: "w", workbookId: "wb1", tab: "Sheet 1", session: "sess", rev: 5, source, onReload: vi.fn(), onDocStep }));
    act(() => void hook.result.current.submit([set(0, 0, "a")]));
    await waitFor(() => expect(calls).toHaveLength(1));
    await act(async () => calls[0]!.resolve(reply({ rev: 6, inverse: [set(0, 0, "")] })));
    act(() => hook.result.current.recordDocStep({ doc: "before" }, { doc: "after" }));
    expect(hook.result.current.canUndo).toBe(true);

    await act(async () => void hook.result.current.undo());
    expect(onDocStep).toHaveBeenCalledWith("undo", expect.objectContaining({ kind: "doc", before: { doc: "before" }, after: { doc: "after" } }));
    expect(calls).toHaveLength(1); // the doc step needs no request

    act(() => void hook.result.current.undo());
    await waitFor(() => expect(calls).toHaveLength(2));
    expect(bodyOf(1).ops).toEqual([set(0, 0, "")]);
    await act(async () => calls[1]!.resolve(reply({ rev: 7 })));

    await act(async () => void hook.result.current.redo());
    await act(async () => void hook.result.current.redo());
    await waitFor(() => expect(calls).toHaveLength(3));
    await act(async () => calls[2]!.resolve(reply({ rev: 8 })));
    await waitFor(() => expect(onDocStep).toHaveBeenCalledWith("redo", expect.objectContaining({ kind: "doc", after: { doc: "after" } })));
  });
});

describe("useSheetOps: the workbook revision", () => {
  it("with no revision known, reads it from the server before the first write instead of guessing", async () => {
    const source = new SheetCellSource(snap(), { tab: "Sheet 1" });
    const refreshRev = vi.fn().mockResolvedValue(8);
    const hook = renderHook(() => useSheetOps({ ws: "w", workbookId: "wb1", tab: "Sheet 1", session: "s", rev: null, source, refreshRev, onReload: vi.fn() }));
    act(() => void hook.result.current.submit([set(0, 0, "x")]));
    await waitFor(() => expect(calls).toHaveLength(1));
    expect(refreshRev).toHaveBeenCalledTimes(1);
    expect(headerOf(0, "If-Match")).toBe("8");
  });

  it("a 409 reports the conflict and never hands the server's revision to the document's token", async () => {
    const source = new SheetCellSource(snap(), { tab: "Sheet 1" });
    const onRev = vi.fn();
    const onConflict = vi.fn();
    const hook = renderHook(() => useSheetOps({ ws: "w", workbookId: "wb1", tab: "Sheet 1", session: "s", rev: 5, source, onRev, onConflict, onReload: vi.fn() }));
    act(() => void hook.result.current.submit([set(0, 0, "a")]));
    await waitFor(() => expect(calls).toHaveLength(1));
    await act(async () => calls[0]!.reject(new ApiError(409, "changed", "version_conflict", { details: { current_version: 9 } })));
    expect(onConflict).toHaveBeenCalledWith(9);
    expect(onRev).not.toHaveBeenCalled();
    act(() => hook.result.current.dismissProblem());
    act(() => void hook.result.current.submit([set(0, 0, "b")]));
    await waitFor(() => expect(calls).toHaveLength(2));
    expect(headerOf(1, "If-Match")).toBe("5");
  });

  it("Reload re-reads the workbook (document and token together) before re-opening the tab", async () => {
    const source = new SheetCellSource(snap(), { tab: "Sheet 1" });
    const order: string[] = [];
    const reloadWorkbook = vi.fn(async () => { order.push("workbook"); });
    const onReload = vi.fn(() => { order.push("reopen"); });
    const hook = renderHook(() => useSheetOps({ ws: "w", workbookId: "wb1", tab: "Sheet 1", session: "s", rev: 5, source, reloadWorkbook, onReload }));
    act(() => hook.result.current.reload());
    await waitFor(() => expect(onReload).toHaveBeenCalledTimes(1));
    expect(order).toEqual(["workbook", "reopen"]);
  });

  it("Reload re-reads the revision first and re-opens the tab after", async () => {
    const source = new SheetCellSource(snap(), { tab: "Sheet 1" });
    const order: string[] = [];
    const refreshRev = vi.fn(async () => { order.push("refresh"); return 9; });
    const onReload = vi.fn(() => { order.push("reload"); });
    const hook = renderHook(() => useSheetOps({ ws: "w", workbookId: "wb1", tab: "Sheet 1", session: "s", rev: 5, source, refreshRev, onReload }));
    act(() => hook.result.current.reload());
    await waitFor(() => expect(onReload).toHaveBeenCalledTimes(1));
    expect(order).toEqual(["refresh", "reload"]);
  });
});

describe("useSheetOps: S4 edges", () => {
  it("an idle() waiter resolves when the hook unmounts while a request is still out", async () => {
    const { hook } = setup();
    act(() => void hook.result.current.submit([set(0, 0, "a")]));
    await waitFor(() => expect(calls).toHaveLength(1));
    let done = false;
    void hook.result.current.idle().then(() => (done = true));
    hook.unmount();
    await waitFor(() => expect(done).toBe(true));
  });

  it("an applied chunk whose reply says reload: true re-reads the visible cells even though a later chunk failed", async () => {
    const readCells = vi.fn(async () => [cell(0, 0, "fresh", { t: "s", v: "fresh" })]);
    const { hook, source } = setup(5, readCells);
    await source.ensure(0, 10);
    const ops: CellOp[] = Array.from({ length: 700 }, (_, i) => set(i, 0, `v${i}`));
    act(() => void hook.result.current.submit(ops));
    await waitFor(() => expect(calls).toHaveLength(1));
    await act(async () => calls[0]!.resolve(reply({ rev: 6, reload: true, inverse: [set(0, 0, "old0")] })));
    await waitFor(() => expect(calls).toHaveLength(2));
    await act(async () => calls[1]!.reject(new ApiError(500, "boom")));
    await waitFor(() => expect(readCells).toHaveBeenCalled());
  });

  it("a chunked undo that fails midway and is retried still redoes every chunk, last chunk first", async () => {
    const { hook } = setup();
    const inverse: CellOp[] = Array.from({ length: 700 }, (_, i) => set(i, 0, `v${i}`));
    act(() => void hook.result.current.submit([set(0, 0, "x")]));
    await waitFor(() => expect(calls).toHaveLength(1));
    await act(async () => calls[0]!.resolve(reply({ rev: 6, inverse })));
    act(() => void hook.result.current.undo());
    await waitFor(() => expect(calls).toHaveLength(2));
    await act(async () => calls[1]!.resolve(reply({ rev: 7, inverse: [set(0, 0, "r1")] })));
    await waitFor(() => expect(calls).toHaveLength(3));
    await act(async () => calls[2]!.reject(new ApiError(500, "boom")));
    hook.result.current.dismissProblem();
    act(() => void hook.result.current.undo());
    await waitFor(() => expect(calls).toHaveLength(4));
    await act(async () => calls[3]!.resolve(reply({ rev: 8, inverse: [set(600, 0, "r2")] })));
    expect(hook.result.current.canRedo).toBe(true);
    act(() => void hook.result.current.redo());
    await waitFor(() => expect(calls).toHaveLength(5));
    expect(bodyOf(4).ops).toEqual([set(600, 0, "r2"), set(0, 0, "r1")]);
  });

  it("the same for a redo that fails midway and is retried", async () => {
    const { hook } = setup();
    const redoOps: CellOp[] = Array.from({ length: 700 }, (_, i) => set(i, 0, `n${i}`));
    act(() => void hook.result.current.submit(redoOps));
    await waitFor(() => expect(calls).toHaveLength(1));
    await act(async () => calls[0]!.resolve(reply({ rev: 6, inverse: [set(0, 0, "o")] })));
    await waitFor(() => expect(calls).toHaveLength(2));
    await act(async () => calls[1]!.resolve(reply({ rev: 7, inverse: [set(500, 0, "o2")] })));
    act(() => void hook.result.current.undo());
    await waitFor(() => expect(calls).toHaveLength(3));
    await act(async () => calls[2]!.resolve(reply({ rev: 8, inverse: redoOps })));
    expect(hook.result.current.canRedo).toBe(true);
  });
});

describe("useSheetOps: Undo before the server has answered", () => {
  it("of the very first change waits for the answer and then takes it back", async () => {
    const { hook } = setup();
    act(() => void hook.result.current.submit([set(0, 0, "x")]));
    expect(hook.result.current.canUndo).toBe(true);
    act(() => void hook.result.current.undo());
    // One change, one undo: there is nothing more to take back.
    expect(hook.result.current.canUndo).toBe(false);
    act(() => void hook.result.current.undo());
    await waitFor(() => expect(calls).toHaveLength(1));
    await act(async () => calls[0]!.resolve(reply({ rev: 6, inverse: [set(0, 0, "")] })));
    await waitFor(() => expect(calls).toHaveLength(2));
    expect(bodyOf(1).ops).toEqual([set(0, 0, "")]);
    await act(async () => calls[1]!.resolve(reply({ rev: 7, inverse: [set(0, 0, "x")] })));
    expect(calls).toHaveLength(2);
    expect(hook.result.current).toMatchObject({ canUndo: false, canRedo: true, pending: 0 });
  });

  it("of a change that is refused goes with it: the change before stays, and is not listed as unsent", async () => {
    const { hook } = setup();
    act(() => void hook.result.current.submit([set(0, 0, "first")]));
    await waitFor(() => expect(calls).toHaveLength(1));
    await act(async () => calls[0]!.resolve(reply({ rev: 6, inverse: [set(0, 0, "")] })));
    act(() => void hook.result.current.submit([set(1, 0, "second")]));
    act(() => void hook.result.current.undo());
    await waitFor(() => expect(calls).toHaveLength(2));
    await act(async () => calls[1]!.reject(new ApiError(400, "no", "invalid_input")));
    await waitFor(() => expect(hook.result.current.problem).not.toBeNull());
    expect(hook.result.current.problem!.unsent).toEqual([[set(1, 0, "second")]]);
    act(() => hook.result.current.dismissProblem());
    expect(hook.result.current.canUndo).toBe(true);
    expect(calls).toHaveLength(2);
  });

  it("of an asked change that is refused does not take back the one before it", async () => {
    const { hook } = setup();
    act(() => void hook.result.current.submit([set(0, 0, "first")]));
    await waitFor(() => expect(calls).toHaveLength(1));
    await act(async () => calls[0]!.resolve(reply({ rev: 6, inverse: [set(0, 0, "")] })));
    let refused = false;
    act(() => void hook.result.current.ask(() => [set(1, 0, "asked")]).catch(() => (refused = true)));
    act(() => void hook.result.current.undo());
    await waitFor(() => expect(calls).toHaveLength(2));
    await act(async () => calls[1]!.reject(new ApiError(400, "no", "invalid_input")));
    await waitFor(() => expect(refused).toBe(true));
    await act(async () => undefined);
    expect(calls).toHaveLength(2);
    expect(hook.result.current).toMatchObject({ canUndo: true, pending: 0 });
  });

  it("of a table that is being moved waits for that answer too, and goes when it is refused", async () => {
    const { hook } = setup();
    const move = [set(4, 4, "moved")];
    act(() => void hook.result.current.change(move).catch(() => undefined));
    expect(hook.result.current.canUndo).toBe(true);
    act(() => void hook.result.current.undo());
    await waitFor(() => expect(calls).toHaveLength(1));
    await act(async () => calls[0]!.resolve(reply({ rev: 6, inverse: [set(4, 4, "")] })));
    await waitFor(() => expect(calls).toHaveLength(2));
    expect(bodyOf(1).ops).toEqual([set(4, 4, "")]);
    await act(async () => calls[1]!.resolve(reply({ rev: 7, inverse: move })));
    act(() => void hook.result.current.change(move).catch(() => undefined));
    act(() => void hook.result.current.undo());
    await waitFor(() => expect(calls).toHaveLength(3));
    await act(async () => calls[2]!.reject(new ApiError(400, "no", "invalid_input")));
    await act(async () => undefined);
    expect(calls).toHaveLength(3);
    expect(hook.result.current).toMatchObject({ canUndo: false, pending: 0 });
  });
});
