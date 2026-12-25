import { act, renderHook, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { ApiError } from "@/api/client";
import { LeaseController } from "../../collab/leaseController";
import type { LeaseClient } from "../../collab/client";
import { editState } from "../../collab/__tests__/fixtures";
import { SheetCellSource } from "./SheetCellSource";
import type { ApplyOpsResponse, CellOp, SheetSnapshot } from "./types";

const apiFetch = vi.fn();
vi.mock("@/api/client", async importOriginal => ({ ...(await importOriginal<typeof import("@/api/client")>()), apiFetch: (...args: unknown[]) => apiFetch(...args) }));

import { useSheetOps } from "./useSheetOps";

const snap = (): SheetSnapshot => ({ rows: 100, cols: 26, cells: [], styles: [{ id: 0, num_fmt: null, b: false, i: false, u: false, h: null }], col_widths: {}, row_heights: {}, frozen: { rows: 0, columns: 0 }, merges: [], truncated: false });
const set = (r: number, c: number, input: string): CellOp => ({ op: "set", r, c, input });
const reply = (over: Partial<ApplyOpsResponse> = {}): Response =>
  new Response(JSON.stringify({ rev: 1, version: 1, changed: [], styles: [], inverse: [], rows: 100, cols: 26, reload: false, ...over }), { status: 200, headers: { "content-type": "application/json" } });
const me = { id: "u1", name: "Ada" };
const lan = { id: "u2", name: "Lan" };
const grant = { lease_id: "lease-1", renew_every_ms: 15_000, state: editState({ status: "held", holder: { user: me, you: true, this_client: true } }) };
const heldByLan = editState({ status: "held", holder: { user: lan, you: false, this_client: false } });

interface Call { resolve: (r: Response) => void; reject: (e: unknown) => void; init: RequestInit }
let calls: Call[];
beforeEach(() => {
  apiFetch.mockReset();
  calls = [];
  apiFetch.mockImplementation((_p: string, init: RequestInit) => new Promise<Response>((resolve, reject) => calls.push({ resolve, reject, init })));
});

function setup(client: Partial<LeaseClient> = {}) {
  const lease = new LeaseController({
    client: { start: vi.fn(async () => grant), release: vi.fn(), renew: vi.fn(async () => grant.state), get: vi.fn(async () => editState()), releaseOnLeave: vi.fn(), ...client } as unknown as LeaseClient,
    flushAll: async () => true,
    syncTo: async () => undefined,
    isQuiet: () => true,
  });
  const source = new SheetCellSource(snap(), { tab: "Sheet 1" });
  const onConflict = vi.fn();
  const onReload = vi.fn();
  const hook = renderHook(() => useSheetOps({ ws: "w", workbookId: "wb1", tab: "Sheet 1", session: "sess", rev: 5, source, onReload: onReload, onConflict, gate: lease }));
  return { lease, hook, onConflict, onReload };
}
const header = (i: number, n: string) => new Headers(calls[i]!.init.headers).get(n);

describe("useSheetOps with the edit lease", () => {
  it("sends the lease and a write id on each batch; a new batch gets a new id", async () => {
    const { hook } = setup();
    act(() => void hook.result.current.submit([set(0, 0, "a")]));
    await waitFor(() => expect(calls).toHaveLength(1));
    expect(header(0, "X-Egret-Sheet-Lease")).toBe("lease-1");
    const first = header(0, "X-Egret-Sheet-Write");
    expect(first).toMatch(/\S/);
    await act(async () => calls[0]!.resolve(reply({ rev: 6 })));
    act(() => void hook.result.current.submit([set(1, 0, "b")]));
    await waitFor(() => expect(calls).toHaveLength(2));
    expect(header(1, "X-Egret-Sheet-Write")).not.toBe(first);
  });

  it("two edits typed before the start answers make exactly one start", async () => {
    const { hook, lease } = setup();
    act(() => void hook.result.current.submit([set(0, 0, "a")]));
    act(() => void hook.result.current.submit([set(1, 0, "b")]));
    await waitFor(() => expect(calls).toHaveLength(1));
    expect(lease.getSnapshot().status).toBe("holder");
  });

  it("a refused start posts nothing, keeps the typed ops as unsent and shows the server's sentence", async () => {
    const start = vi.fn(async () => Promise.reject(new ApiError(409, "Lan is editing this workbook.", "edit_locked", { details: { state: heldByLan } })));
    const { hook, onConflict } = setup({ start });
    act(() => void hook.result.current.submit([set(0, 0, "a")]));
    await waitFor(() => expect(hook.result.current.problem).not.toBeNull());
    expect(calls).toHaveLength(0);
    expect(hook.result.current.problem).toMatchObject({ kind: "error", message: "Lan is editing this workbook." });
    expect(hook.result.current.problem?.unsent).toEqual([[set(0, 0, "a")]]);
    expect(onConflict).not.toHaveBeenCalled();
  });

  it("edit_lost from the server is an error, not a conflict, and blocks the next typing", async () => {
    const { hook, lease, onConflict } = setup();
    act(() => void hook.result.current.submit([set(0, 0, "a")]));
    await waitFor(() => expect(calls).toHaveLength(1));
    await act(async () => calls[0]!.reject(new ApiError(409, "Your editing session ended.", "edit_lost", { details: { state: heldByLan } })));
    expect(onConflict).not.toHaveBeenCalled();
    expect(lease.getSnapshot()).toMatchObject({ status: "lost", canEdit: false });
  });

  it("edit_lost puts what was not answered in the unsent list at once, without a Reload and without an error banner", async () => {
    const { hook, onReload } = setup();
    act(() => void hook.result.current.submit([set(0, 0, "a")]));
    await waitFor(() => expect(calls).toHaveLength(1));
    await act(async () => calls[0]!.reject(new ApiError(409, "Your editing session ended.", "edit_lost", { details: { state: heldByLan } })));
    expect(hook.result.current.problem).toBeNull();
    expect(hook.result.current.kept?.rows.map(r => r.text)).toEqual(["a"]);
    expect(onReload).not.toHaveBeenCalled();
  });

  it("a network error leaves a banner; when control is lost after it, the typed values move to the unsent list", async () => {
    const { hook, lease } = setup();
    act(() => void hook.result.current.submit([set(0, 0, "a"), set(1, 0, "b")]));
    await waitFor(() => expect(calls).toHaveLength(1));
    await act(async () => calls[0]!.reject(new TypeError("Failed to fetch")));
    expect(hook.result.current.problem?.unsent).toHaveLength(1);
    expect(hook.result.current.kept).toBeNull();
    act(() => lease.refused("edit_lost", { details: { state: heldByLan } }));
    hook.rerender();
    await waitFor(() => expect(hook.result.current.kept?.rows.map(r => r.text)).toEqual(["a", "b"]));
    expect(hook.result.current.problem).toBeNull();
  });

  it("a refused start keeps its banner: the list is for control that was lost", async () => {
    const start = vi.fn(async () => Promise.reject(new ApiError(409, "Lan is editing this workbook.", "edit_locked", { details: { state: heldByLan } })));
    const { hook } = setup({ start });
    act(() => void hook.result.current.submit([set(0, 0, "a")]));
    await waitFor(() => expect(hook.result.current.problem).not.toBeNull());
    hook.rerender();
    expect(hook.result.current.problem).not.toBeNull();
    expect(hook.result.current.kept).toBeNull();
  });

  it("a version_conflict keeps meaning conflict", async () => {
    const { hook } = setup();
    act(() => void hook.result.current.submit([set(0, 0, "a")]));
    await waitFor(() => expect(calls).toHaveLength(1));
    await act(async () => calls[0]!.reject(new ApiError(409, "changed", "version_conflict")));
    expect(hook.result.current.problem?.kind).toBe("conflict");
  });

  it("a version_conflict with details.applied is a write that landed: no problem, the workbook is read again", async () => {
    const { hook, onConflict, onReload } = setup();
    act(() => void hook.result.current.submit([set(0, 0, "a")]));
    await waitFor(() => expect(calls).toHaveLength(1));
    await act(async () => calls[0]!.reject(new ApiError(409, "changed", "version_conflict", { details: { current_version: 6, applied: true } })));
    expect(hook.result.current.problem).toBeNull();
    expect(onConflict).not.toHaveBeenCalled();
    expect(onReload).toHaveBeenCalledTimes(1);
  });

  it("without a gate nothing about the lease is sent", async () => {
    const source = new SheetCellSource(snap(), { tab: "Sheet 1" });
    const hook = renderHook(() => useSheetOps({ ws: "w", workbookId: "wb1", tab: "Sheet 1", session: "sess", rev: 5, source, onReload: vi.fn() }));
    act(() => void hook.result.current.submit([set(0, 0, "a")]));
    await waitFor(() => expect(calls).toHaveLength(1));
    expect(header(0, "X-Egret-Sheet-Lease")).toBeNull();
    expect(header(0, "X-Egret-Sheet-Write")).toBeNull();
  });

  it("control lost while a re-open is on its way: what waited is asked for again, refused and listed, never sent without control", async () => {
    const { hook, lease, onReload } = setup({ get: vi.fn(async () => heldByLan) });
    act(() => void hook.result.current.submit([set(0, 0, "a")]));
    await waitFor(() => expect(calls).toHaveLength(1));
    await act(async () => calls[0]!.resolve(reply({ rev: 6 })));
    let land!: () => void;
    onReload.mockReturnValue(new Promise<void>(res => (land = res)));
    act(() => void hook.result.current.reopen());
    act(() => void hook.result.current.submit([set(1, 0, "b")]));
    act(() => lease.refused("edit_lost", { details: { state: heldByLan } }));
    hook.rerender();
    await act(async () => land());
    hook.rerender();
    await waitFor(() => expect(hook.result.current.kept?.rows.map(r => r.text)).toEqual(["b"]));
    expect(calls).toHaveLength(1);
  });

  it("a re-open that fails does not let what waited go out on the old grid", async () => {
    const { hook, onReload } = setup();
    let refuse!: (e: unknown) => void;
    onReload.mockReturnValue(new Promise<void>((_res, rej) => (refuse = rej)));
    act(() => void hook.result.current.reopen());
    act(() => void hook.result.current.submit([set(1, 0, "b")]));
    await act(async () => refuse(new Error("no snapshot")));
    await waitFor(() => expect(hook.result.current.kept?.rows.map(r => r.text)).toEqual(["b"]));
    expect(calls).toHaveLength(0);
  });
});
