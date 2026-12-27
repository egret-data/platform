import { act, renderHook, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { ApiError } from "@/api/client";
import { OPEN_GATE, type LeaseGate } from "../../collab/gate";
import { StepStore } from "../../doc/stepStore";
import { SheetCellSource } from "./SheetCellSource";
import { LayoutMoved, NotSent } from "./sheetOpsErrors";
import type { ApplyOpsResponse, CellOp, SheetSnapshot } from "./types";

const apiFetch = vi.fn();
vi.mock("@/api/client", async importOriginal => ({ ...(await importOriginal<typeof import("@/api/client")>()), apiFetch: (...args: unknown[]) => apiFetch(...args) }));

import { useSheetOps, type UseSheetOpsOptions } from "./useSheetOps";

const snap = (): SheetSnapshot => ({ rows: 100, cols: 26, cells: [], styles: [{ id: 0, num_fmt: null, b: false, i: false, u: false, h: null }], col_widths: {}, row_heights: {}, frozen: { rows: 0, columns: 0 }, merges: [], truncated: false });
const set = (input: string): CellOp => ({ op: "set", r: 0, c: 0, input });
const reply = (over: Partial<ApplyOpsResponse> = {}): Response =>
  new Response(JSON.stringify({ rev: 6, version: 1, changed: [], styles: [], inverse: [set("")], rows: 100, cols: 26, reload: false, ...over }), { status: 200 });

interface Call { ops: CellOp[]; resolve: (r: Response) => void; reject: (e: unknown) => void }
let calls: Call[];
beforeEach(() => {
  sessionStorage.clear();
  calls = [];
  apiFetch.mockReset().mockImplementation((_p: string, init: { body: string }) => new Promise<Response>((resolve, reject) => calls.push({ ops: (JSON.parse(init.body) as { ops: CellOp[] }).ops, resolve, reject })));
});

function setup(over: Partial<UseSheetOpsOptions> = {}) {
  const source = new SheetCellSource(snap(), { tab: "s1" });
  return renderHook(() => useSheetOps({ ws: "w", workbookId: "wb1", tab: "s1", session: "sess", rev: 5, source, onReload: vi.fn(), user: "u1", ...over }));
}
/** What became of an ask, without waiting for it. */
function told(asked: Promise<void>) {
  const seen: { done: boolean; error: unknown } = { done: false, error: undefined };
  asked.then(() => { seen.done = true; }, (e: unknown) => { seen.error = e; });
  return seen;
}
const ask = (hook: ReturnType<typeof setup>, make: () => CellOp[], options?: { addressed?: boolean }) => {
  let seen!: ReturnType<typeof told>;
  act(() => { seen = told(hook.result.current.ask(make, options)); });
  return seen;
};
const sentCount = (n: number) => waitFor(() => expect(calls).toHaveLength(n));

describe("useSheetOps: a change whose asker waits for the answer", () => {
  it("is one undo step and resolves once it is applied, not before", async () => {
    const hook = setup();
    const seen = ask(hook, () => [set("a")]);
    await sentCount(1);
    expect(seen.done).toBe(false);
    await act(async () => calls[0]!.resolve(reply()));
    expect(seen.done).toBe(true);
    expect(hook.result.current.canUndo).toBe(true);
    act(() => void hook.result.current.undo());
    await sentCount(2);
    expect(calls[1]!.ops).toEqual([set("")]);
  });

  it("a refusal goes to the asker alone: no banner, nothing unsent, nothing kept, no undo step, and typing goes on", async () => {
    const hook = setup();
    const seen = ask(hook, () => [set("a")]);
    await sentCount(1);
    act(() => void hook.result.current.submit([set("typed behind it")]));
    await act(async () => calls[0]!.reject(new ApiError(409, "in the way", "object_overlap")));
    expect(seen.error).toMatchObject({ code: "object_overlap" });
    await sentCount(2);
    expect(calls[1]!.ops).toEqual([set("typed behind it")]);
    expect(hook.result.current.problem).toBeNull();
    await act(async () => calls[1]!.resolve(reply()));
    expect(hook.result.current.pending).toBe(0);
    expect(JSON.stringify({ ...sessionStorage })).not.toContain('"a"');
    act(() => void hook.result.current.undo());
    await sentCount(3);
    await act(async () => calls[2]!.resolve(reply()));
    expect(hook.result.current.canUndo).toBe(false);
  });

  it("a version conflict of an ask does not put the workbook in the conflict state", async () => {
    const onConflict = vi.fn();
    const hook = setup({ onConflict });
    const seen = ask(hook, () => [set("a")]);
    await sentCount(1);
    await act(async () => calls[0]!.reject(new ApiError(409, "changed", "version_conflict", { details: { current_version: 9 } })));
    expect(seen.error).toMatchObject({ code: "version_conflict" });
    expect(onConflict).not.toHaveBeenCalled();
  });

  it("two asks: the second is made after the first was answered, not when it was asked", async () => {
    const hook = setup();
    let now = "before";
    ask(hook, () => [set("first")]);
    ask(hook, () => [set(now)]);
    await sentCount(1);
    now = "after";
    await act(async () => calls[0]!.resolve(reply()));
    await sentCount(2);
    expect(calls[1]!.ops).toEqual([set("after")]);
  });

  it("is made after control was granted, on what the grant brought", async () => {
    let grant!: (ok: boolean) => void;
    const gate: LeaseGate = { ...OPEN_GATE, ensure: () => new Promise<boolean>(resolve => { grant = resolve; }) };
    let now = "seen before the grant";
    const hook = setup({ gate });
    ask(hook, () => [set(now)]);
    await waitFor(() => expect(grant).toBeDefined());
    now = "what the grant brought";
    await act(async () => grant(true));
    await act(async () => grant(true));
    await sentCount(1);
    expect(calls[0]!.ops).toEqual([set("what the grant brought")]);
  });

  it("somebody else has control: refused without a request, and the gate is told", async () => {
    const refused = vi.fn();
    const hook = setup({ gate: { ...OPEN_GATE, ensure: async () => false, refusal: () => "Lan is editing this workbook.", refused } });
    const make = vi.fn(() => [set("a")]);
    const seen = ask(hook, make);
    await waitFor(() => expect(seen.error).toMatchObject({ code: "edit_locked" }));
    expect(calls).toHaveLength(0);
    expect(make).not.toHaveBeenCalled();
    expect(refused).toHaveBeenCalledTimes(1);
  });

  it("nothing to do is done without a request; a builder that throws rejects and the queue goes on", async () => {
    const hook = setup();
    const none = ask(hook, () => []);
    const bad = ask(hook, () => { throw new Error("gone"); });
    ask(hook, () => [set("b")]);
    await sentCount(1);
    expect(none.done).toBe(true);
    expect(bad.error).toMatchObject({ message: "gone" });
    expect(calls[0]!.ops).toEqual([set("b")]);
  });

  it("while an earlier change is refused nothing is sent; an ask behind a change that fails is told so", async () => {
    const hook = setup();
    act(() => void hook.result.current.submit([set("typed")]));
    const behind = ask(hook, () => [set("a")]);
    await sentCount(1);
    await act(async () => calls[0]!.reject(new ApiError(400, "bad", "invalid_op")));
    expect(behind.error).toBeInstanceOf(NotSent);
    const later = ask(hook, () => [set("b")]);
    await waitFor(() => expect(later.error).toBeInstanceOf(NotSent));
    expect(calls).toHaveLength(1);
    expect(hook.result.current.problem?.unsent).toEqual([[set("typed")]]);
  });

  it.each([[true, 0], [false, 1]])("rows moved while it waited: refused when it names cells (%s), sent when it does not", async (addressed, sent) => {
    let layout = 0;
    let land!: () => void;
    const hook = setup({ layoutRev: () => layout, currentRev: () => 9, onReload: () => new Promise<void>(resolve => { land = resolve; }) });
    act(() => void hook.result.current.reopen());
    await waitFor(() => expect(land).toBeDefined());
    const seen = ask(hook, () => [set("a")], { addressed });
    layout = 8;
    await act(async () => land());
    if (sent === 0) await waitFor(() => expect(seen.error).toBeInstanceOf(LayoutMoved));
    else await sentCount(1);
    expect(calls).toHaveLength(sent);
  });

  it("the answer was lost and the same ops sent again had landed: done, after the workbook was read again", async () => {
    const reloadWorkbook = vi.fn(async () => undefined);
    const hook = setup({ reloadWorkbook });
    const ops = [set("a")];
    const first = ask(hook, () => ops);
    await sentCount(1);
    await act(async () => calls[0]!.reject(new TypeError("Failed to fetch")));
    expect(first.error).toBeInstanceOf(TypeError);
    const again = ask(hook, () => ops);
    await sentCount(2);
    await act(async () => calls[1]!.reject(new ApiError(409, "changed", "version_conflict", { details: { current_version: 6, applied: true } })));
    await waitFor(() => expect(again.done).toBe(true));
    expect(reloadWorkbook).toHaveBeenCalledTimes(1);
  });
});

describe("the undo stack held outside the grid", () => {
  it("a second grid of the same sheet goes on with it, also with an answer that arrives after the first grid closed", async () => {
    const steps = new StepStore();
    const first = setup({ steps });
    act(() => void first.result.current.submit([set("a")]));
    await sentCount(1);
    const second = setup({ steps });
    expect(second.result.current.canUndo).toBe(false);
    first.unmount();
    await act(async () => calls[0]!.resolve(reply()));
    expect(second.result.current.canUndo).toBe(true);
    act(() => void second.result.current.undo());
    await sentCount(2);
    expect(calls[1]!.ops).toEqual([set("")]);
  });
});
