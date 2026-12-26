import { act, renderHook, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { ApiError } from "@/api/client";
import { LeaseController } from "../../collab/leaseController";
import type { LeaseClient } from "../../collab/client";
import { editState } from "../../collab/__tests__/fixtures";
import { SheetCellSource } from "./SheetCellSource";
import type { SheetObject } from "@/api/generated/model";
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
  const onObjects = vi.fn();
  const hook = renderHook(() => useSheetOps({ ws: "w", workbookId: "wb1", tab: "Sheet 1", session: "sess", rev: 5, source, onReload: onReload, onConflict, onObjects, gate: lease }));
  return { lease, hook, source, onObjects };
}

const table = (r: number): SheetObject => ({ type: "table", id: "o1", name: "Orders", anchor: { r, c: 0 }, size: { rows: 5, cols: 2 }, source: { type: "sql", database_id: "db1", sql: "SELECT 1" } });
const insert: CellOp = { op: "object_insert", object: table(3) };

describe("useSheetOps: object ops", () => {
  it("a reply's objects go to the document with their revision; a plain reply says nothing", async () => {
    const { hook, onObjects } = setup();
    act(() => void hook.result.current.submit([insert]));
    await waitFor(() => expect(calls).toHaveLength(1));
    await act(async () => calls[0]!.resolve(reply({ rev: 6, objects: [{ tab: "s1", objects: [table(3)] }] })));
    expect(onObjects.mock.calls).toEqual([[6, [{ tab: "s1", objects: [table(3)] }]]]);
    act(() => void hook.result.current.submit([set(0, 0, "a")]));
    await waitFor(() => expect(calls).toHaveLength(2));
    await act(async () => calls[1]!.resolve(reply({ rev: 7 })));
    expect(onObjects).toHaveBeenCalledTimes(1);
  });

  it("a batch sent in chunks reports each chunk's objects at its own revision, also when a later chunk fails", async () => {
    const { hook, onObjects } = setup();
    act(() => void hook.result.current.submit([insert, ...Array.from({ length: 500 }, (_, i) => set(i % 90, 1, "x"))]));
    await waitFor(() => expect(calls).toHaveLength(1));
    await act(async () => calls[0]!.resolve(reply({ rev: 6, objects: [{ tab: "s1", objects: [table(3)] }] })));
    await waitFor(() => expect(calls).toHaveLength(2));
    await act(async () => calls[1]!.reject(new ApiError(400, "bad", "invalid_op")));
    expect(onObjects.mock.calls.map(c => c[0])).toEqual([6]);
  });

  it("an op that fails leaves the objects as they are and is listed with its name", async () => {
    const { hook, onObjects } = setup();
    act(() => void hook.result.current.submit([insert]));
    await waitFor(() => expect(calls).toHaveLength(1));
    await act(async () => calls[0]!.reject(new ApiError(409, "That would overlap the table \"Items\" (A1:F17).", "object_overlap")));
    expect(onObjects).not.toHaveBeenCalled();
    expect(hook.result.current.problem?.unsent).toEqual([[insert]]);
  });

  it("someone else is editing: the op is not sent, nothing is stored, and the lease's own sentence is shown", async () => {
    const start = vi.fn(async () => Promise.reject(new ApiError(409, "Lan is editing this workbook.", "edit_locked", { details: { state: heldByLan } })));
    const { hook, onObjects } = setup({ start });
    await act(async () => void (await hook.result.current.submit([insert])));
    expect(calls).toHaveLength(0);
    expect(onObjects).not.toHaveBeenCalled();
    expect(hook.result.current.problem).toMatchObject({ kind: "error", message: "Lan is editing this workbook.", unsent: [[insert]] });
  });

  it("control lost while the op was on its way: listed in words, not sent twice", async () => {
    const { hook, onObjects } = setup();
    act(() => void hook.result.current.submit([insert]));
    await waitFor(() => expect(calls).toHaveLength(1));
    await act(async () => calls[0]!.reject(new ApiError(409, "lost", "edit_lost", { details: { state: heldByLan } })));
    expect(hook.result.current.kept?.rows).toMatchObject([{ cell: "A4", text: 'Added the table "Orders"' }]);
    expect(calls).toHaveLength(1);
    expect(onObjects).not.toHaveBeenCalled();
  });
});
