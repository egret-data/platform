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
import { LayoutMoved } from "./sheetOpsErrors";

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
    expect(hook.result.current).toMatchObject({ problem: null, refusal: 'That would overlap the table "Items" (A1:F17).' });
  });

  describe("refused for where it is (409 object_overlap)", () => {
    const overlap = () => new ApiError(409, 'That would overlap the table "Orders" (B3:D9). Move the table or pick another place.', "object_overlap", { details: { index: 0, object: "Orders", reason: "x" } });
    const sent = (i: number) => (JSON.parse(String(calls[i]!.init.body)) as { ops: CellOp[] }).ops;

    it("it is no version conflict: the reason is said, the text is listed, and what was typed after it is saved", async () => {
      const { hook, source } = setup();
      act(() => {
        void hook.result.current.submit([set(5, 2, "x")]);
        void hook.result.current.submit([set(19, 0, "later")]);
      });
      await waitFor(() => expect(calls).toHaveLength(1));
      await act(async () => calls[0]!.reject(overlap()));
      await waitFor(() => expect(calls).toHaveLength(2));
      expect(sent(1)).toEqual([set(19, 0, "later")]);
      expect((calls[1]!.init.headers as Record<string, string>)["If-Match"]).toBe("5");
      expect([source.input(5, 2), source.input(19, 0)]).toEqual(["", "later"]);
      await act(async () => calls[1]!.resolve(reply({ rev: 6, changed: [{ r: 19, c: 0, i: "later", v: { t: "s", v: "later" }, f: "later", s: 0 }] })));
      const { problem, refusal, kept, pending } = hook.result.current;
      expect([problem, pending]).toEqual([null, 0]);
      expect(refusal).toMatch(/^That would overlap the table "Orders"/);
      expect(kept?.rows).toMatchObject([{ cell: "C6", text: "x" }]);
      expect(hook.result.current.settled()).toBe(true);
      // A new edit is a new matter.
      act(() => void hook.result.current.submit([set(20, 0, "y")]));
      expect(hook.result.current.refusal).toBeNull();
    });

    it("rows through a table: said in the server's words, nothing is listed, later edits go", async () => {
      const { hook } = setup();
      act(() => void hook.result.current.submit([{ op: "insert_rows", at: 4, count: 1 }]));
      await waitFor(() => expect(calls).toHaveLength(1));
      await act(async () => calls[0]!.reject(new ApiError(409, 'That would split the table "Orders" (B3:D9). Move the table or pick another place.', "object_overlap")));
      expect(hook.result.current).toMatchObject({ problem: null, kept: null, refusal: expect.stringMatching(/^That would split/) });
      act(() => void hook.result.current.submit([{ op: "delete_cols", at: 1, count: 1 }]));
      await waitFor(() => expect(calls).toHaveLength(2));
      act(() => hook.result.current.dismissRefusal!());
      expect(hook.result.current.refusal).toBeNull();
    });

    it("Undo pressed right after it takes back nothing older; one pressed later does", async () => {
      const { hook } = setup();
      act(() => void hook.result.current.submit([set(0, 0, "a")]));
      await waitFor(() => expect(calls).toHaveLength(1));
      await act(async () => calls[0]!.resolve(reply({ rev: 6, inverse: [set(0, 0, "")] })));
      act(() => {
        void hook.result.current.submit([set(5, 2, "x")]);
        void hook.result.current.undo();
      });
      await waitFor(() => expect(calls).toHaveLength(2));
      await act(async () => calls[1]!.reject(overlap()));
      expect(calls).toHaveLength(2);
      act(() => void hook.result.current.undo());
      await waitFor(() => expect(calls).toHaveLength(3));
      expect(sent(2)).toEqual([set(0, 0, "")]);
    });

    it("an undo that has no room now stays to be undone once there is", async () => {
      const { hook } = setup();
      act(() => void hook.result.current.submit([{ op: "clear", range: { r0: 5, c0: 2, r1: 5, c1: 2 }, what: "contents" }]));
      await waitFor(() => expect(calls).toHaveLength(1));
      await act(async () => calls[0]!.resolve(reply({ rev: 6, inverse: [set(5, 2, "old")] })));
      act(() => void hook.result.current.undo());
      await waitFor(() => expect(calls).toHaveLength(2));
      await act(async () => calls[1]!.reject(overlap()));
      expect(hook.result.current).toMatchObject({ problem: null, canUndo: true, canRedo: false });
    });

    it("a big batch: the parts before the refused one are made and undone as one step, only the rest is listed", async () => {
      const { hook } = setup();
      act(() => void hook.result.current.submit(Array.from({ length: 501 }, (_, i) => set(i % 90, 1, `v${i}`))));
      await waitFor(() => expect(calls).toHaveLength(1));
      await act(async () => calls[0]!.resolve(reply({ rev: 6, inverse: [set(0, 1, "")] })));
      await waitFor(() => expect(calls).toHaveLength(2));
      await act(async () => calls[1]!.reject(overlap()));
      expect(hook.result.current).toMatchObject({ problem: null, canUndo: true });
      expect(hook.result.current.kept?.rows).toHaveLength(1);
    });

    it("objects switched off on the server is no version conflict either", async () => {
      const { hook } = setup();
      act(() => void hook.result.current.submit([insert]));
      await waitFor(() => expect(calls).toHaveLength(1));
      await act(async () => calls[0]!.reject(new ApiError(409, "Objects are not enabled on this server yet", "doc_schema")));
      expect(hook.result.current.problem?.kind).toBe("error");
    });
  });

  it("a move asked for before rows moved is not sent: it names cells that are others now", async () => {
    let layout = 1;
    let rev = 5;
    const source = new SheetCellSource(snap(), { tab: "Sheet 1" });
    let landed!: () => void;
    const hook = renderHook(() => useSheetOps({ ws: "w", workbookId: "wb1", tab: "Sheet 1", session: "sess", rev: 5, source, layoutRev: () => layout, currentRev: () => rev, onRev: r => { rev = r; }, onReload: () => new Promise<void>(r => (landed = r)) }));
    const refusedMove = vi.fn();
    act(() => {
      void hook.result.current.submit([set(0, 0, "a")]);
      void hook.result.current.submit([set(1, 0, "b")]);
      // It waits for both edits, and the sheet is opened again under them.
      void hook.result.current.change([{ op: "object_move", id: "o1", anchor: { r: 9, c: 0 } }]).catch(refusedMove);
    });
    await waitFor(() => expect(calls).toHaveLength(1));
    act(() => void hook.result.current.reopen());
    await act(async () => calls[0]!.resolve(reply({ rev: 6 })));
    await waitFor(() => expect(landed).toBeDefined());
    // Somebody put a row in: the workbook is read again before the sheet is.
    layout = rev = 9;
    await act(async () => landed());
    await waitFor(() => expect(refusedMove).toHaveBeenCalledWith(expect.any(LayoutMoved)));
    expect(calls).toHaveLength(1);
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
