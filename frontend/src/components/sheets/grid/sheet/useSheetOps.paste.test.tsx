import { act, renderHook, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { ApiError } from "@/api/client";
import { SheetCellSource } from "./SheetCellSource";
import type { CellOp, SheetSnapshot } from "./types";

const apiFetch = vi.fn();
vi.mock("@/api/client", async importOriginal => ({ ...(await importOriginal<typeof import("@/api/client")>()), apiFetch: (...args: unknown[]) => apiFetch(...args) }));

import { useSheetOps } from "./useSheetOps";

const snap = (): SheetSnapshot => ({ rows: 100, cols: 26, cells: [], styles: [], col_widths: {}, row_heights: {}, frozen: { rows: 0, columns: 0 }, truncated: false, merges: [] });

let rejects: ((e: unknown) => void)[];
beforeEach(() => {
  apiFetch.mockReset();
  rejects = [];
  apiFetch.mockImplementation(() => new Promise<Response>((_resolve, reject) => rejects.push(reject)));
});

describe("useSheetOps: paste from a data tab refused (decision O2)", () => {
  it("403 paste_blocked says why in plain words instead of the server's sentence", async () => {
    const source = new SheetCellSource(snap(), { tab: "plan" });
    const hook = renderHook(() => useSheetOps({ ws: "acme", workbookId: "wb1", tab: "plan", session: "s", rev: 1, source, onReload: vi.fn() }));
    const paste: CellOp = { op: "set_range", r: 0, c: 0, inputs: [["12"]], from_data_tab: "orders" };
    act(() => void hook.result.current.submit([paste]));
    await waitFor(() => expect(rejects).toHaveLength(1));
    await act(async () => rejects[0]!(new ApiError(403, "forbidden", "paste_blocked")));
    expect(hook.result.current.problem).toMatchObject({ kind: "error", code: "paste_blocked" });
    expect(hook.result.current.problem?.message).toMatch(/admin has turned off pasting values from data tabs/);
    expect(source.isPending(0, 0)).toBe(false);
  });

  it("a refused paste leaves nothing unsent: the sheet counts as settled, so Done editing, a hand-over and the idle release still work", async () => {
    const source = new SheetCellSource(snap(), { tab: "plan" });
    const hook = renderHook(() => useSheetOps({ ws: "acme", workbookId: "wb1", tab: "plan", session: "s", rev: 1, source, onReload: vi.fn() }));
    const paste: CellOp = { op: "set_range", r: 0, c: 0, inputs: [["12"]], from_data_tab: "orders" };
    act(() => void hook.result.current.submit([paste]));
    await waitFor(() => expect(rejects).toHaveLength(1));
    expect(hook.result.current.settled()).toBe(false);
    await act(async () => rejects[0]!(new ApiError(403, "forbidden", "paste_blocked")));
    expect(hook.result.current.problem).toMatchObject({ code: "paste_blocked" });
    expect(hook.result.current.settled()).toBe(true);
  });

  it("any other failed save is still unsettled: what did not save must not be given away as saved", async () => {
    const source = new SheetCellSource(snap(), { tab: "plan" });
    const hook = renderHook(() => useSheetOps({ ws: "acme", workbookId: "wb1", tab: "plan", session: "s", rev: 1, source, onReload: vi.fn() }));
    act(() => void hook.result.current.submit([{ op: "set", r: 0, c: 0, input: "x" }]));
    await waitFor(() => expect(rejects).toHaveLength(1));
    await act(async () => rejects[0]!(new ApiError(500, "boom", "internal")));
    expect(hook.result.current.problem).toMatchObject({ kind: "error" });
    expect(hook.result.current.settled()).toBe(false);
  });
});
