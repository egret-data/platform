import { act, renderHook, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { ApiError } from "@/api/client";
import { loadUnsent } from "../../collab/unsentStore";
import { SheetCellSource } from "../../grid/sheet/SheetCellSource";
import type { ApplyOpsResponse, CellOp, ExtractOp, SheetSnapshot } from "../../grid/sheet/types";
import { EarlierChange } from "../extractErrors";
import { link, reply } from "./fixtures";

const apiFetch = vi.fn();
vi.mock("@/api/client", async importOriginal => ({ ...(await importOriginal<typeof import("@/api/client")>()), apiFetch: (...args: unknown[]) => apiFetch(...args) }));

import { useSheetOps } from "../../grid/sheet/useSheetOps";

const snap = (): SheetSnapshot => ({ rows: 100, cols: 26, cells: [], styles: [{ id: 0, num_fmt: null, b: false, i: false, u: false, h: null }], col_widths: {}, row_heights: {}, frozen: { rows: 0, columns: 0 }, merges: [], truncated: false });
const extract: ExtractOp = { op: "extract", object: "o1", source_session: "s", review: "rv1", at: { r: 0, c: 5 }, header: true, link: true, skip_columns: [], accept_unknown: [] };
const set = (input: string): CellOp => ({ op: "set", r: 0, c: 0, input });
const undoOps: CellOp[] = [{ op: "clear", range: { r0: 0, c0: 5, r1: 3, c1: 6 }, what: "all" }, { op: "extract_unlink", id: "x1" }];

interface Call { resolve: (r: Response) => void; reject: (e: unknown) => void; init: RequestInit }
let calls: Call[];
const bodyOf = (i: number) => (JSON.parse(calls[i]!.init.body as string) as { ops: { op: string }[] }).ops;
const answer = (i: number, r: ApplyOpsResponse) => act(async () => calls[i]!.resolve(new Response(JSON.stringify(r), { status: 200, headers: { "content-type": "application/json" } })));
beforeEach(() => {
  sessionStorage.clear();
  localStorage.clear();
  apiFetch.mockReset();
  calls = [];
  apiFetch.mockImplementation((_p: string, init: RequestInit) => new Promise<Response>((resolve, reject) => calls.push({ resolve, reject, init })));
});

function setup() {
  const source = new SheetCellSource(snap(), { tab: "s1" });
  const onReload = vi.fn();
  const onExtracts = vi.fn();
  const refreshRev = vi.fn(async () => 9);
  const hook = renderHook(() => useSheetOps({ ws: "w", workbookId: "wb1", tab: "s1", session: "sess", rev: 5, source, user: "u1", onReload, onExtracts, refreshRev }));
  /** Starts the op and keeps how it ended. */
  const start = (op: ExtractOp = extract) => {
    const end: { reply?: ApplyOpsResponse; error?: unknown } = {};
    act(() => void hook.result.current.once(op).then(r => (end.reply = r), (e: unknown) => (end.error = e)));
    return end;
  };
  return { hook, onReload, onExtracts, start };
}

describe("useSheetOps.once: an extract op", () => {
  it("goes alone with the revision, is one undo step, and hands over the links", async () => {
    const { hook, onExtracts, start } = setup();
    const end = start();
    await waitFor(() => expect(calls).toHaveLength(1));
    expect(bodyOf(0)).toEqual([extract]);
    expect((calls[0]!.init.headers as Record<string, string>)["If-Match"]).toBe("5");
    await answer(0, reply({}, { rev: 6, inverse: undoOps, extracts: [link()] }));
    expect(end.reply?.extract?.rows).toBe(1200);
    expect(onExtracts).toHaveBeenLastCalledWith([link()]);
    expect(hook.result.current.canUndo).toBe(true);
    act(() => void hook.result.current.undo());
    await waitFor(() => expect(calls).toHaveLength(2));
    expect(bodyOf(1)).toEqual(undoOps);
    const again: CellOp[] = [set("copied"), { op: "extract_relink", link: link(), seal: "sig" }];
    await answer(1, reply({}, { rev: 7, inverse: again }));
    expect(onExtracts).toHaveBeenLastCalledWith([]);
    // Redo writes the cells the server recorded; it never reads the table again.
    act(() => void hook.result.current.redo());
    await waitFor(() => expect(calls).toHaveLength(3));
    expect(bodyOf(2)).toEqual(again);
  });

  it("waits for the edits before it, and what is typed meanwhile goes after it", async () => {
    const { hook, start } = setup();
    act(() => void hook.result.current.submit([set("before")]));
    await waitFor(() => expect(calls).toHaveLength(1));
    start();
    act(() => void hook.result.current.submit([set("typed")]));
    await answer(0, reply({}, { rev: 6 }));
    await waitFor(() => expect(calls).toHaveLength(2));
    await answer(1, reply({}, { rev: 7 }));
    await waitFor(() => expect(calls).toHaveLength(3));
    await answer(2, reply({}, { rev: 8 }));
    expect([bodyOf(0), bodyOf(1), bodyOf(2)].map(o => o.length)).toEqual([1, 1, 1]);
    expect([bodyOf(0), bodyOf(1), bodyOf(2)].flat().filter(o => o.op === "extract")).toHaveLength(1);
    expect(calls.map(c => (c.init.headers as Record<string, string>)["If-Match"])).toEqual(["5", "6", "7"]);
    expect(hook.result.current.problem).toBeNull();
  });

  it("a refusal is thrown, not kept, not sent again, and does not stop typing", async () => {
    const { hook, start } = setup();
    const end = start();
    await waitFor(() => expect(calls).toHaveLength(1));
    await act(async () => calls[0]!.reject(new ApiError(409, "F1 is not empty.", "extract_target_not_empty")));
    expect((end.error as ApiError).code).toBe("extract_target_not_empty");
    expect(hook.result.current.problem).toBeNull();
    expect(hook.result.current.kept).toBeNull();
    expect(loadUnsent("u1", "wb1")).toBeNull();
    expect(hook.result.current.canUndo).toBe(false);
    act(() => void hook.result.current.submit([set("on")]));
    await waitFor(() => expect(calls).toHaveLength(2));
    expect(bodyOf(1)).toEqual([set("on")]);
  });

  it("the workbook moved on: the sheet's own Reload is offered and nothing is sent again", async () => {
    const { hook, start } = setup();
    const end = start();
    await waitFor(() => expect(calls).toHaveLength(1));
    await act(async () => calls[0]!.reject(new ApiError(409, "The workbook changed", "version_conflict", { details: { current_version: 8 } })));
    expect((end.error as ApiError).code).toBe("version_conflict");
    expect(hook.result.current.problem).toMatchObject({ kind: "conflict", unsent: [] });
    expect(calls).toHaveLength(1);
  });

  it("an answer that never came: the sheet is read again, so what may have landed shows", async () => {
    const { hook, onReload, start } = setup();
    const end = start();
    await waitFor(() => expect(calls).toHaveLength(1));
    await act(async () => calls[0]!.reject(new TypeError("Failed to fetch")));
    expect(end.error).toBeInstanceOf(TypeError);
    await waitFor(() => expect(onReload).toHaveBeenCalledTimes(1));
    expect(hook.result.current.problem).toBeNull();
    expect(calls).toHaveLength(1);
  });

  it("with an unsaved change standing, it is not sent", async () => {
    const { hook, start } = setup();
    act(() => void hook.result.current.submit([set("bad")]));
    await waitFor(() => expect(calls).toHaveLength(1));
    await act(async () => calls[0]!.reject(new ApiError(400, "bad", "invalid_op")));
    expect(hook.result.current.problem).not.toBeNull();
    const end = start();
    await waitFor(() => expect(end.error).toBeInstanceOf(EarlierChange));
    expect(calls).toHaveLength(1);
  });
});
