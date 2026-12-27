import { act, renderHook, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ApiError } from "@/api/client";
import type { LeaseGate } from "../../collab/gate";
import { OPEN_GATE } from "../../collab/gate";
import { announceSignOut, noteSignedIn } from "../../collab/signOutSync";
import { loadUnsent, saveUnsent } from "../../collab/unsentStore";
import { SheetCellSource } from "./SheetCellSource";
import type { ApplyOpsResponse, CellOp, SheetSnapshot } from "./types";

const apiFetch = vi.fn();
vi.mock("@/api/client", async importOriginal => ({ ...(await importOriginal<typeof import("@/api/client")>()), apiFetch: (...args: unknown[]) => apiFetch(...args) }));

import { useSheetOps } from "./useSheetOps";

const snap = (): SheetSnapshot => ({ rows: 100, cols: 26, cells: [], styles: [{ id: 0, num_fmt: null, b: false, i: false, u: false, h: null }], col_widths: {}, row_heights: {}, frozen: { rows: 0, columns: 0 }, merges: [], truncated: false });
const set = (r: number, c: number, input: string): CellOp => ({ op: "set", r, c, input });
const stamped = (r: number, c: number, input: string): CellOp => ({ op: "set", tab: "Sheet 1", r, c, input });
const reply = (over: Partial<ApplyOpsResponse> = {}): Response =>
  new Response(JSON.stringify({ rev: 1, version: 1, changed: [], styles: [], inverse: [], rows: 100, cols: 26, reload: false, ...over }), { status: 200, headers: { "content-type": "application/json" } });

interface Deferred { resolve: (r: Response) => void; reject: (e: unknown) => void; init: RequestInit }
let calls: Deferred[];

beforeEach(() => {
  sessionStorage.clear();
  noteSignedIn();
  apiFetch.mockReset();
  calls = [];
  apiFetch.mockImplementation((_path: string, init: RequestInit) => new Promise<Response>((resolve, reject) => calls.push({ resolve, reject, init })));
});
afterEach(() => {
  noteSignedIn();
  vi.restoreAllMocks();
});

const landedAlready = (current_version = 8) => new ApiError(409, "changed", "version_conflict", { details: { applied: true, current_version } });
const ifMatch = (i: number) => new Headers(calls[i]!.init.headers).get("If-Match");
const opsSent = (i: number) => (JSON.parse(calls[i]!.init.body as string) as { ops: CellOp[] }).ops;

interface Over { user?: string | null; rev?: number; layoutRev?: number; gate?: LeaseGate; tabNames?: string[]; tabKeys?: string[] }
function setup(over: Over = {}) {
  const source = new SheetCellSource(snap(), { tab: "Sheet 1" });
  const onReload = vi.fn();
  const layout = { n: over.layoutRev ?? 0 };
  const hook = renderHook(
    (p: { user: string | null }) =>
      useSheetOps({ ws: "w", workbookId: "wb1", tab: "Sheet 1", session: "s", rev: over.rev ?? 5, source, onReload, user: p.user, layoutRev: () => layout.n, gate: over.gate, tabNames: () => over.tabNames ?? ["Sheet 1"], tabKeys: over.tabKeys === undefined ? undefined : () => over.tabKeys! }),
    { initialProps: { user: over.user === undefined ? "u1" : over.user } },
  );
  return { source, onReload, hook, layout };
}
const gate = (blocked: boolean): LeaseGate => ({ ...OPEN_GATE, blocked: () => blocked, refusal: () => (blocked ? "Lan is editing." : null) });
const conflict = () => new ApiError(409, "changed", "version_conflict");

describe("keeping unsent ops (S5 §5.1)", () => {
  it("keeps queued ops for this user and workbook, on the revision they were made on, and drops them when answered", async () => {
    const { hook } = setup();
    act(() => void hook.result.current.submit([set(0, 0, "a")]));
    await waitFor(() => expect(calls).toHaveLength(1));
    expect(loadUnsent("u1", "wb1")).toEqual({ baseRev: 5, ops: [stamped(0, 0, "a")], tabNames: ["Sheet 1"], sent: [0], by: [expect.any(String)] });
    await act(async () => calls[0]!.resolve(reply({ rev: 6 })));
    expect(loadUnsent("u1", "wb1")).toBeNull();
  });

  it("after a reply the ops still waiting are kept on the revision that reply gave", async () => {
    const { hook } = setup();
    act(() => {
      void hook.result.current.submit([set(0, 0, "a")]);
      void hook.result.current.submit([set(1, 0, "b")]);
    });
    await waitFor(() => expect(calls).toHaveLength(1));
    await act(async () => calls[0]!.resolve(reply({ rev: 6 })));
    await waitFor(() => expect(calls).toHaveLength(2));
    expect(loadUnsent("u1", "wb1")).toEqual({ baseRev: 6, ops: [stamped(1, 0, "b")], tabNames: ["Sheet 1"], sent: [0], by: [expect.any(String)] });
  });

  it("keeps nothing without a signed-in user, and nothing for another user's key", async () => {
    const { hook } = setup({ user: null });
    act(() => void hook.result.current.submit([set(0, 0, "a")]));
    await waitFor(() => expect(calls).toHaveLength(1));
    expect(sessionStorage.length).toBe(0);
  });
});

describe("a reload with unsent edits (S5 §5.3)", () => {
  it("shows the kept list at once, sends nothing, and offers Reapply when nothing moved and control is free", () => {
    saveUnsent("u1", "wb1", { baseRev: 5, ops: [stamped(0, 0, "hello"), stamped(2, 1, "=1+1")] });
    const { hook } = setup({ layoutRev: 5 });
    const kept = hook.result.current.kept;
    expect(kept?.rows.map(r => `${r.cell}:${r.text}`)).toEqual(["A1:hello", "B3:=1+1"]);
    expect(kept?.canReapply).toBe(true);
    expect(calls).toHaveLength(0);
  });

  it("lists the value now beside each typed value", () => {
    saveUnsent("u1", "wb1", { baseRev: 5, ops: [stamped(0, 0, "mine")] });
    const { hook, source } = setup({ layoutRev: 5 });
    expect(hook.result.current.kept?.rows[0]).toMatchObject({ cell: "A1", text: "mine", now: source.input(0, 0) });
  });

  it("Reapply sends the kept ops once and clears the list", async () => {
    saveUnsent("u1", "wb1", { baseRev: 5, ops: [stamped(0, 0, "hello")] });
    const { hook } = setup({ layoutRev: 5 });
    act(() => void hook.result.current.reapplyKept());
    await waitFor(() => expect(calls).toHaveLength(1));
    expect(JSON.parse(calls[0]!.init.body as string).ops).toEqual([stamped(0, 0, "hello")]);
    expect(hook.result.current.kept).toBeNull();
    await act(async () => calls[0]!.resolve(reply({ rev: 6 })));
    expect(loadUnsent("u1", "wb1")).toBeNull();
    expect(calls).toHaveLength(1);
  });

  it("reapply is refused after a row insert by someone else: the list stays, Reapply is off, nothing is sent", async () => {
    saveUnsent("u1", "wb1", { baseRev: 5, ops: [stamped(6, 1, "B7 text")] });
    const { hook } = setup({ layoutRev: 7 });
    expect(hook.result.current.kept?.rows).toHaveLength(1);
    expect(hook.result.current.kept?.canReapply).toBe(false);
    expect(hook.result.current.kept?.why).toMatch(/rows|columns|tabs/i);
    await act(async () => hook.result.current.reapplyKept());
    expect(calls).toHaveLength(0);
    expect(hook.result.current.kept).not.toBeNull();
  });

  it("an insert of mine that landed (its layout revision is past my base) is not offered again", () => {
    saveUnsent("u1", "wb1", { baseRev: 5, ops: [{ op: "insert_rows", tab: "Sheet 1", at: 3, count: 2 } as CellOp] });
    const { hook } = setup({ layoutRev: 6 });
    expect(hook.result.current.kept?.canReapply).toBe(false);
  });

  it("without control there is no Reapply, even when nothing moved", async () => {
    saveUnsent("u1", "wb1", { baseRev: 5, ops: [stamped(0, 0, "x")] });
    const { hook } = setup({ layoutRev: 5, gate: gate(true) });
    expect(hook.result.current.kept?.canReapply).toBe(false);
    expect(hook.result.current.kept?.why).toMatch(/Lan is editing/);
    await act(async () => hook.result.current.reapplyKept());
    expect(calls).toHaveLength(0);
  });

  it("a kept formula naming a tab that is gone (renamed meanwhile) is listed and never reapplied", async () => {
    saveUnsent("u1", "wb1", { baseRev: 5, ops: [stamped(0, 0, "='Old name'!A1+1")], tabNames: ["Sheet 1", "Old name"] });
    // layout_rev did not move (an older server), but the tab's name is not there any more.
    const { hook } = setup({ layoutRev: 5, tabNames: ["Sheet 1", "New name"] });
    expect(hook.result.current.kept?.canReapply).toBe(false);
    expect(hook.result.current.kept?.why).toMatch(/renamed|tab/i);
    await act(async () => hook.result.current.reapplyKept());
    expect(calls).toHaveLength(0);
  });

  it("a kept formula naming a tab whose name now belongs to another tab is listed, not reapplied", async () => {
    // Same name, same position, but another tab (a same-key clash gave mine a new key): 'Notes' is not the tab I typed against.
    saveUnsent("u1", "wb1", { baseRev: 5, ops: [stamped(0, 0, "=Notes!A1")], tabNames: ["Sheet 1", "Notes"], tabKeys: ["Sheet 1", "t2"] });
    const { hook } = setup({ layoutRev: 5, tabNames: ["Sheet 1", "Notes"], tabKeys: ["Sheet 1", "t3"] });
    expect(hook.result.current.kept?.canReapply).toBe(false);
    expect(hook.result.current.kept?.why).toMatch(/tab/i);
    await act(async () => hook.result.current.reapplyKept());
    expect(calls).toHaveLength(0);
  });

  it("a formula that may name a tab by text (INDIRECT) is listed once any tab name changed", async () => {
    saveUnsent("u1", "wb1", { baseRev: 5, ops: [stamped(0, 0, '=INDIRECT("A"&B1)')], tabNames: ["Sheet 1", "Notes"], tabKeys: ["Sheet 1", "t2"] });
    const { hook } = setup({ layoutRev: 5, tabNames: ["Sheet 1", "Other"], tabKeys: ["Sheet 1", "t2"] });
    expect(hook.result.current.kept?.canReapply).toBe(false);
  });

  it("the same tabs under the same keys leave a kept formula reapplicable", () => {
    saveUnsent("u1", "wb1", { baseRev: 5, ops: [stamped(0, 0, "=Notes!A1")], tabNames: ["Sheet 1", "Notes"], tabKeys: ["Sheet 1", "t2"] });
    const { hook } = setup({ layoutRev: 5, tabNames: ["Sheet 1", "Notes"], tabKeys: ["Sheet 1", "t2"] });
    expect(hook.result.current.kept?.canReapply).toBe(true);
  });

  it("another user on the same browser sees nothing", () => {
    saveUnsent("u1", "wb1", { baseRev: 5, ops: [stamped(0, 0, "private")] });
    const { hook } = setup({ user: "u2", layoutRev: 5 });
    expect(hook.result.current.kept).toBeNull();
  });

  it("Discard drops the list and the kept copy", () => {
    saveUnsent("u1", "wb1", { baseRev: 5, ops: [stamped(0, 0, "x")] });
    const { hook } = setup({ layoutRev: 5 });
    act(() => hook.result.current.discardKept());
    expect(hook.result.current.kept).toBeNull();
    expect(loadUnsent("u1", "wb1")).toBeNull();
  });

  it("after a 409 and Reload the list is the one that was kept, with its revision", async () => {
    const { hook } = setup({ layoutRev: 5 });
    act(() => void hook.result.current.submit([set(0, 0, "a")]));
    await waitFor(() => expect(calls).toHaveLength(1));
    await act(async () => calls[0]!.reject(conflict()));
    expect(loadUnsent("u1", "wb1")?.ops).toEqual([stamped(0, 0, "a")]);
    act(() => hook.result.current.reload());
    expect(hook.result.current.kept?.rows.map(r => r.text)).toEqual(["a"]);
    expect(hook.result.current.kept?.canReapply).toBe(true);
  });
});

describe("a write that landed (S5 §5.2)", () => {
  it("applied: true reloads with no banner, sends nothing twice and keeps nothing", async () => {
    const { hook, onReload } = setup();
    act(() => void hook.result.current.submit([{ op: "insert_rows", at: 3, count: 1 } as CellOp]));
    await waitFor(() => expect(calls).toHaveLength(1));
    await act(async () => calls[0]!.reject(new ApiError(409, "changed", "version_conflict", { details: { applied: true, current_version: 8 } })));
    expect(onReload).toHaveBeenCalledTimes(1);
    expect(hook.result.current.problem).toBeNull();
    expect(hook.result.current.kept).toBeNull();
    expect(loadUnsent("u1", "wb1")).toBeNull();
    expect(calls).toHaveLength(1);
  });
});

describe("a write that landed: what comes after it (QA S3)", () => {
  /** As the app wires it: the workbook read brings the revision, `source` and `layoutRev` follow. */
  function wired(layoutAfter = 0) {
    const source = new SheetCellSource(snap(), { tab: "Sheet 1" });
    const server = { rev: 5, layout: 0 };
    const reloadWorkbook = vi.fn(async () => {
      server.rev = 8;
      server.layout = layoutAfter;
    });
    const onReload = vi.fn(async () => undefined);
    const hook = renderHook(() =>
      useSheetOps({ ws: "w", workbookId: "wb1", tab: "Sheet 1", session: "s", rev: server.rev, source, onReload, user: "u1", currentRev: () => server.rev, onRev: r => { server.rev = r; }, layoutRev: () => server.layout, tabNames: () => ["Sheet 1"], reloadWorkbook }),
    );
    return { hook, onReload, reloadWorkbook };
  }

  it("the revision is read again, so the next write does not show a false conflict", async () => {
    const { hook, onReload, reloadWorkbook } = wired();
    act(() => void hook.result.current.submit([set(0, 0, "a")]));
    await waitFor(() => expect(calls).toHaveLength(1));
    await act(async () => calls[0]!.reject(landedAlready()));
    expect(reloadWorkbook).toHaveBeenCalledTimes(1);
    expect(onReload).toHaveBeenCalledTimes(1);
    act(() => void hook.result.current.submit([set(1, 0, "b")]));
    await waitFor(() => expect(calls).toHaveLength(2));
    expect(ifMatch(1)).toBe("8");
  });

  it("the cells typed behind it are sent after the re-read, in order, not dropped", async () => {
    const { hook } = wired();
    act(() => {
      void hook.result.current.submit([set(0, 0, "a")]);
      void hook.result.current.submit([set(1, 0, "b")]);
      void hook.result.current.submit([set(2, 0, "c")]);
    });
    await waitFor(() => expect(calls).toHaveLength(1));
    await act(async () => calls[0]!.reject(landedAlready()));
    await waitFor(() => expect(calls).toHaveLength(2));
    expect(opsSent(1)).toEqual([set(1, 0, "b")]);
    expect(ifMatch(1)).toBe("8");
    await act(async () => calls[1]!.resolve(reply({ rev: 9 })));
    await waitFor(() => expect(calls).toHaveLength(3));
    expect(opsSent(2)).toEqual([set(2, 0, "c")]);
    await act(async () => calls[2]!.resolve(reply({ rev: 10 })));
    expect(hook.result.current.pending).toBe(0);
    expect(hook.result.current.settled()).toBe(true);
    expect(loadUnsent("u1", "wb1")).toBeNull();
  });

  it("the cells typed behind an insert that landed are listed: their rows moved", async () => {
    const { hook } = wired(8);
    act(() => {
      void hook.result.current.submit([{ op: "insert_rows", at: 0, count: 1 } as CellOp]);
      void hook.result.current.submit([set(1, 0, "b")]);
    });
    await waitFor(() => expect(calls).toHaveLength(1));
    await act(async () => calls[0]!.reject(landedAlready()));
    await waitFor(() => expect(hook.result.current.kept?.rows.map(r => r.text)).toEqual(["b"]));
    expect(hook.result.current.kept?.canReapply).toBe(false);
    expect(calls).toHaveLength(1);
  });

  it("the second request of a large paste landed: its third is still sent", async () => {
    const { hook } = wired();
    const big = Array.from({ length: 1100 }, (_, i) => set(i, 0, `v${i}`));
    act(() => void hook.result.current.submit(big));
    await waitFor(() => expect(calls).toHaveLength(1));
    await act(async () => calls[0]!.resolve(reply({ rev: 6 })));
    await waitFor(() => expect(calls).toHaveLength(2));
    await act(async () => calls[1]!.reject(landedAlready()));
    await waitFor(() => expect(calls).toHaveLength(3));
    expect(opsSent(2)).toEqual(big.slice(1000));
  });

  it("an undo that landed is off the stack: Undo again does not send it twice", async () => {
    const { hook } = wired();
    act(() => void hook.result.current.submit([{ op: "insert_rows", at: 0, count: 1 } as CellOp]));
    await waitFor(() => expect(calls).toHaveLength(1));
    await act(async () => calls[0]!.resolve(reply({ rev: 6, inverse: [{ op: "delete_rows", at: 0, count: 1 } as CellOp] })));
    act(() => void hook.result.current.undo());
    await waitFor(() => expect(calls).toHaveLength(2));
    await act(async () => calls[1]!.reject(landedAlready()));
    expect(hook.result.current.canUndo).toBe(false);
  });

  const big = (text: string, n = 1100) => Array.from({ length: n }, (_, i) => set(i, 0, `${text}${i}`));
  /** One edit whose undo is `back`, answered. */
  async function edited(hook: ReturnType<typeof wired>["hook"], ops: CellOp[], back: CellOp[]) {
    act(() => void hook.result.current.submit(ops));
    await waitFor(() => expect(calls).toHaveLength(1));
    await act(async () => calls[0]!.resolve(reply({ rev: 6, inverse: back })));
  }

  it("an undo of more than 500 cells whose second request landed can be redone, and undone again whole", async () => {
    const { hook } = wired();
    const back = big("old", 1100);
    await edited(hook, [set(0, 0, "x")], back);
    act(() => void hook.result.current.undo());
    await waitFor(() => expect(calls).toHaveLength(2));
    await act(async () => calls[1]!.resolve(reply({ rev: 7, inverse: [set(0, 0, "r1")] })));
    await waitFor(() => expect(calls).toHaveLength(3));
    await act(async () => calls[2]!.reject(landedAlready()));
    // The rest of the undo, and only the rest.
    await waitFor(() => expect(calls).toHaveLength(4));
    expect(opsSent(3)).toEqual(back.slice(1000));
    await act(async () => calls[3]!.resolve(reply({ rev: 9, inverse: [set(1000, 0, "r3")] })));
    expect(hook.result.current.canUndo).toBe(false);
    expect(hook.result.current.canRedo).toBe(true);
    act(() => void hook.result.current.redo());
    await waitFor(() => expect(calls).toHaveLength(5));
    // The lost answer held part of the inverse, so the redo is what was typed, not the two parts that are known.
    expect(opsSent(4)).toEqual([set(0, 0, "x")]);
    await act(async () => calls[4]!.reject(landedAlready(10)));
    // That redo landed too: it is off the redo list, and the undo it leaves is the whole one.
    expect(hook.result.current.canRedo).toBe(false);
    expect(hook.result.current.canUndo).toBe(true);
    act(() => void hook.result.current.undo());
    await waitFor(() => expect(calls).toHaveLength(6));
    expect(opsSent(5)).toEqual(back.slice(0, 500));
  });

  it("an undo of more than 500 cells whose last request landed leaves the redo", async () => {
    const { hook } = wired();
    await edited(hook, [set(0, 0, "x")], big("old", 700));
    act(() => void hook.result.current.undo());
    await waitFor(() => expect(calls).toHaveLength(2));
    await act(async () => calls[1]!.resolve(reply({ rev: 7, inverse: [set(0, 0, "r1")] })));
    await waitFor(() => expect(calls).toHaveLength(3));
    await act(async () => calls[2]!.reject(landedAlready()));
    expect(hook.result.current.canUndo).toBe(false);
    expect(hook.result.current.canRedo).toBe(true);
    act(() => void hook.result.current.redo());
    await waitFor(() => expect(calls).toHaveLength(4));
    expect(opsSent(3)).toEqual([set(0, 0, "x")]);
  });

  it("a redo that landed leaves the redo list and can be undone: Redo again sends nothing", async () => {
    const { hook } = wired();
    await edited(hook, [set(0, 0, "new")], [set(0, 0, "old")]);
    act(() => void hook.result.current.undo());
    await waitFor(() => expect(calls).toHaveLength(2));
    await act(async () => calls[1]!.resolve(reply({ rev: 7, inverse: [set(0, 0, "new")] })));
    act(() => void hook.result.current.redo());
    await waitFor(() => expect(calls).toHaveLength(3));
    await act(async () => calls[2]!.reject(landedAlready()));
    expect(hook.result.current.canRedo).toBe(false);
    act(() => void hook.result.current.redo());
    expect(calls).toHaveLength(3);
    act(() => void hook.result.current.undo());
    await waitFor(() => expect(calls).toHaveLength(4));
    expect(opsSent(3)).toEqual([set(0, 0, "old")]);
  });

  it("the rest of a big undo or redo whose first request landed is sent, not the whole again", async () => {
    const { hook } = wired();
    const typed = big("new", 700);
    act(() => void hook.result.current.submit(typed));
    await waitFor(() => expect(calls).toHaveLength(1));
    await act(async () => calls[0]!.resolve(reply({ rev: 6, inverse: [] })));
    await waitFor(() => expect(calls).toHaveLength(2));
    const back = big("old", 700);
    await act(async () => calls[1]!.resolve(reply({ rev: 7, inverse: back })));
    act(() => void hook.result.current.undo());
    await waitFor(() => expect(calls).toHaveLength(3));
    await act(async () => calls[2]!.reject(landedAlready()));
    await waitFor(() => expect(calls).toHaveLength(4));
    expect(opsSent(3)).toEqual(back.slice(500));
    await act(async () => calls[3]!.resolve(reply({ rev: 9, inverse: [] })));
    act(() => void hook.result.current.redo());
    await waitFor(() => expect(calls).toHaveLength(5));
    expect(opsSent(4)).toEqual(typed.slice(0, 500));
    await act(async () => calls[4]!.reject(landedAlready(10)));
    await waitFor(() => expect(calls).toHaveLength(6));
    expect(opsSent(5)).toEqual(typed.slice(500));
  });
});

describe("a re-open waits for the request already on its way", () => {
  it("the tab is not opened before that request is answered, so its cells are in the new snapshot", async () => {
    const { hook, onReload } = setup();
    act(() => void hook.result.current.submit([set(0, 0, "a")]));
    await waitFor(() => expect(calls).toHaveLength(1));
    act(() => void hook.result.current.reopen());
    await act(async () => void (await new Promise(r => setTimeout(r, 20))));
    expect(onReload).not.toHaveBeenCalled();
    await act(async () => calls[0]!.resolve(reply({ rev: 6 })));
    await waitFor(() => expect(onReload).toHaveBeenCalledTimes(1));
  });
});

describe("the list names the tab as the person sees it", () => {
  it("shows the tab's name, not its key", () => {
    saveUnsent("u1", "wb1", { baseRev: 5, ops: [{ op: "set", tab: "Sheet 1", r: 0, c: 0, input: "x" }] });
    const { hook } = setup({ layoutRev: 5, tabNames: ["Budget"], tabKeys: ["Sheet 1"] });
    expect(hook.result.current.kept?.rows[0]?.tab).toBe("Budget");
  });
});

describe("offline, typed, taken over, online (S5 §5.3)", () => {
  it("every typed value is in the list and in the kept copy, and Reapply is off while someone else holds control", async () => {
    const g = { blocked: false };
    const { hook } = setup({ layoutRev: 5, gate: { ...OPEN_GATE, blocked: () => g.blocked, refusal: () => (g.blocked ? "Minh is editing." : null) } });
    act(() => {
      for (let i = 0; i < 5; i++) void hook.result.current.submit([set(i, 0, `v${i}`)]);
    });
    await waitFor(() => expect(calls).toHaveLength(1));
    g.blocked = true;
    await act(async () => calls[0]!.reject(new TypeError("Failed to fetch")));
    expect(hook.result.current.problem?.unsent.flat().map(o => (o as { input: string }).input)).toEqual(["v0", "v1", "v2", "v3", "v4"]);
    expect(loadUnsent("u1", "wb1")?.ops).toHaveLength(5);
    act(() => hook.result.current.reload());
    expect(hook.result.current.kept?.rows.map(r => r.text)).toEqual(["v0", "v1", "v2", "v3", "v4"]);
    expect(hook.result.current.kept?.canReapply).toBe(false);
  });

  it("a value typed after the banner is up joins the list and the kept copy instead of being dropped", async () => {
    const { hook } = setup({ layoutRev: 5 });
    act(() => {
      void hook.result.current.submit([set(0, 0, "a1")]);
    });
    await waitFor(() => expect(calls).toHaveLength(1));
    await act(async () => calls[0]!.reject(new TypeError("Failed to fetch")));
    expect(hook.result.current.problem).not.toBeNull();
    await act(async () => {
      await hook.result.current.submit([set(1, 0, "b2")]);
      await hook.result.current.submit([set(2, 0, "c3")]);
    });
    expect(calls).toHaveLength(1);
    expect(hook.result.current.problem?.unsent.flat().map((o) => (o as { input: string }).input)).toEqual(["a1", "b2", "c3"]);
    expect(loadUnsent("u1", "wb1")?.ops.map((o) => (o as { input: string }).input)).toEqual(["a1", "b2", "c3"]);
    act(() => hook.result.current.reload());
    expect(hook.result.current.kept?.rows.map((r) => r.text)).toEqual(["a1", "b2", "c3"]);
  });

  it("a remount after the page reloaded shows the same five", async () => {
    const { hook } = setup();
    act(() => {
      for (let i = 0; i < 5; i++) void hook.result.current.submit([set(i, 0, `v${i}`)]);
    });
    await waitFor(() => expect(calls).toHaveLength(1));
    hook.unmount();
    const again = setup({ layoutRev: 5 });
    expect(again.hook.result.current.kept?.rows).toHaveLength(5);
  });
});

describe("storage that cannot keep (S5 §5.1)", () => {
  it("tells the person and typing goes on", async () => {
    vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => {
      throw new DOMException("full", "QuotaExceededError");
    });
    const { hook } = setup();
    act(() => void hook.result.current.submit([set(0, 0, "a")]));
    await waitFor(() => expect(calls).toHaveLength(1));
    expect(hook.result.current.keepFailed).toBe(true);
    act(() => void hook.result.current.submit([set(1, 0, "b")]));
    await act(async () => calls[0]!.resolve(reply({ rev: 6 })));
    await waitFor(() => expect(calls).toHaveLength(2));
    await act(async () => calls[1]!.resolve(reply({ rev: 7 })));
    expect(hook.result.current.pending).toBe(0);
    expect(hook.result.current.keepFailed).toBe(false);
  });

  it("forbidden storage is the same", async () => {
    vi.spyOn(window, "sessionStorage", "get").mockImplementation(() => {
      throw new DOMException("denied", "SecurityError");
    });
    const { hook } = setup();
    act(() => void hook.result.current.submit([set(0, 0, "a")]));
    await waitFor(() => expect(calls).toHaveLength(1));
    expect(hook.result.current.keepFailed).toBe(true);
  });
});

describe("sign-out (S5 §5.1)", () => {
  it("signing out clears the list and the copy, and a later failure keeps nothing", async () => {
    saveUnsent("u1", "wb1", { baseRev: 5, ops: [stamped(0, 0, "x")] });
    const { hook } = setup({ layoutRev: 5 });
    expect(hook.result.current.kept).not.toBeNull();
    act(() => announceSignOut());
    expect(hook.result.current.kept).toBeNull();
    expect(loadUnsent("u1", "wb1")).toBeNull();
    act(() => void hook.result.current.submit([set(0, 0, "after")]));
    await waitFor(() => expect(calls).toHaveLength(1));
    await act(async () => calls[0]!.reject(new ApiError(401, "expired", "session_expired")));
    expect(loadUnsent("u1", "wb1")).toBeNull();
  });

  it("signing out in a second tab does the same here", async () => {
    saveUnsent("u1", "wb1", { baseRev: 5, ops: [stamped(0, 0, "x")] });
    const { hook } = setup({ layoutRev: 5 });
    const other = new BroadcastChannel("egret:sheets:sign-out");
    other.postMessage({ type: "sign-out" });
    await waitFor(() => expect(hook.result.current.kept).toBeNull());
    other.close();
    expect(loadUnsent("u1", "wb1")).toBeNull();
  });

  it("session expiry keeps the edits for the same user, and a different user signing in does not see them", async () => {
    const { hook } = setup();
    act(() => void hook.result.current.submit([set(0, 0, "mine")]));
    await waitFor(() => expect(calls).toHaveLength(1));
    await act(async () => calls[0]!.reject(new ApiError(401, "expired", "session_expired")));
    expect(loadUnsent("u1", "wb1")?.ops).toHaveLength(1);
    hook.unmount();
    const other = setup({ user: "u2", layoutRev: 5 });
    expect(other.hook.result.current.kept).toBeNull();
    expect(loadUnsent("u2", "wb1")).toBeNull();
  });
});

const on2 = (r: number, c: number, input: string): CellOp => ({ op: "set", tab: "Sheet 2", r, c, input });

describe("kept edits belong to their tab (QA S3)", () => {
  it("Sheet 2's kept ops do not show on Sheet 1, and only Sheet 1's are reapplied and dropped", async () => {
    saveUnsent("u1", "wb1", { baseRev: 5, ops: [stamped(0, 0, "one"), on2(1, 1, "two")] });
    const { hook } = setup({ layoutRev: 5 });
    expect(hook.result.current.kept?.rows.map(r => r.text)).toEqual(["one"]);
    expect(hook.result.current.kept?.total).toBe(1);
    expect(hook.result.current.kept?.copyText).not.toContain("two");
    act(() => void hook.result.current.reapplyKept());
    await waitFor(() => expect(calls).toHaveLength(1));
    expect(JSON.parse(calls[0]!.init.body as string).ops).toEqual([stamped(0, 0, "one")]);
    await act(async () => calls[0]!.resolve(reply({ rev: 6 })));
    expect(loadUnsent("u1", "wb1")?.ops).toEqual([on2(1, 1, "two")]);
  });

  it("Discard on Sheet 1 keeps what Sheet 2 holds, and a tab with none shows no list", () => {
    saveUnsent("u1", "wb1", { baseRev: 5, ops: [stamped(0, 0, "one"), on2(1, 1, "two")] });
    const { hook } = setup({ layoutRev: 5 });
    act(() => hook.result.current.discardKept());
    expect(hook.result.current.kept).toBeNull();
    expect(loadUnsent("u1", "wb1")?.ops).toEqual([on2(1, 1, "two")]);
  });

  it("a workbook whose kept ops are all Sheet 2's shows nothing on Sheet 1", () => {
    saveUnsent("u1", "wb1", { baseRev: 5, ops: [on2(1, 1, "two")] });
    expect(setup({ layoutRev: 5 }).hook.result.current.kept).toBeNull();
  });
});

const move = (): CellOp => ({ op: "move", tab: "Sheet 1", src: { tab: "Sheet 1", range: { r0: 0, c0: 0, r1: 0, c1: 0 } }, dst: { r: 4, c: 4 } });

describe("ops that were in flight at the reload (QA S3)", () => {
  it("a move that may already be applied is listed with the reason and not offered again; a typed value in flight still is", async () => {
    const first = setup();
    act(() => void first.hook.result.current.submit([move()]));
    await waitFor(() => expect(calls).toHaveLength(1));
    first.hook.unmount(); // the page reloads with the request out
    const again = setup({ layoutRev: 5 });
    expect(again.hook.result.current.kept?.canReapply).toBe(false);
    expect(again.hook.result.current.kept?.why).toMatch(/may already/i);
    await act(async () => again.hook.result.current.reapplyKept());
    expect(calls).toHaveLength(1);
  });

  it("a typed value that was in flight is safe to send again", async () => {
    const first = setup();
    act(() => void first.hook.result.current.submit([set(0, 0, "a")]));
    await waitFor(() => expect(calls).toHaveLength(1));
    first.hook.unmount();
    expect(setup({ layoutRev: 5 }).hook.result.current.kept?.canReapply).toBe(true);
  });

  it("a move that was only queued behind the one in flight has not been sent: Reapply is still offered for it", async () => {
    const first = setup();
    act(() => {
      void first.hook.result.current.submit([set(0, 0, "a")]);
      void first.hook.result.current.submit([move()]);
    });
    await waitFor(() => expect(calls).toHaveLength(1));
    first.hook.unmount();
    expect(setup({ layoutRev: 5 }).hook.result.current.kept?.canReapply).toBe(true);
  });
});

const area = { r0: 1, c0: 1, r1: 2, c1: 2 };
/** Every op kind of the contract, with whether Reapply is safe when the op was in flight at the reload. */
const REPEATABLE: [string, CellOp, boolean][] = [
  ["set", set(0, 0, "a"), true],
  ["pivot_toggle", { op: "pivot_toggle", tab: "Sheet 1", id: "p1", at: { r: 1, c: 0 } }, false],
  ["set_range", { op: "set_range", tab: "Sheet 1", r: 0, c: 0, inputs: [["a", "b"]] }, true],
  ["set_all", { op: "set_all", tab: "Sheet 1", range: area, input: "x" }, true],
  ["fill", { op: "fill", tab: "Sheet 1", src: { r0: 0, c0: 0, r1: 0, c1: 0 }, dst: { r0: 2, c0: 2, r1: 3, c1: 2 }, series: false }, true],
  ["clear", { op: "clear", tab: "Sheet 1", range: area, what: "all" }, true],
  ["clear formats", { op: "clear", tab: "Sheet 1", range: area, what: "formats" }, true],
  ["format", { op: "format", tab: "Sheet 1", range: area, style: { b: true, fill: "#ffff00" } }, true],
  ["resize", { op: "resize", tab: "Sheet 1", cols: { "0": 120 } }, true],
  ["freeze", { op: "freeze", tab: "Sheet 1", rows: 1, columns: 0 }, true],
  ["borders", { op: "borders", tab: "Sheet 1", range: area, preset: "outer", side: { color: "#112233", style: "thick" } }, true],
  ["merge", { op: "merge", tab: "Sheet 1", range: area, mode: "all" }, true],
  ["unmerge", { op: "unmerge", tab: "Sheet 1", range: area }, true],
  ["copy", { op: "copy", tab: "Sheet 1", src: { tab: "Sheet 1", range: area }, dst: area, mode: "all" }, false],
  ["paint format (copy formats)", { op: "copy", tab: "Sheet 1", src: { tab: "Sheet 1", range: area }, dst: { r0: 2, c0: 2, r1: 3, c1: 3 }, mode: "formats" }, false],
  ["move", move(), false],
  ["insert_rows", { op: "insert_rows", tab: "Sheet 1", at: 1, count: 1 }, false],
  ["delete_rows", { op: "delete_rows", tab: "Sheet 1", at: 1, count: 1 }, false],
  ["insert_cols", { op: "insert_cols", tab: "Sheet 1", at: 1, count: 1 }, false],
  ["delete_cols", { op: "delete_cols", tab: "Sheet 1", at: 1, count: 1 }, false],
];

describe("op kind -> Reapply after the op was in flight at the reload", () => {
  it.each(REPEATABLE)("%s", async (_name, op, allowed) => {
    const first = setup();
    act(() => void first.hook.result.current.submit([op]));
    await waitFor(() => expect(calls).toHaveLength(1));
    first.hook.unmount();
    const kept = setup({ layoutRev: 5 }).hook.result.current.kept;
    expect(kept?.canReapply).toBe(allowed);
    expect(kept?.rows[0]?.text).not.toBe("Other change");
    if (!allowed) expect(kept?.why).toMatch(/may already/i);
  });
});

describe("G7a ops in the recovery list", () => {
  it("are described in words, and the now column says what the sheet holds", () => {
    saveUnsent("u1", "wb1", {
      baseRev: 5,
      ops: [
        { op: "borders", tab: "Sheet 1", range: area, preset: "outer", side: { color: "#112233", style: "thick" } },
        { op: "merge", tab: "Sheet 1", range: area, mode: "all" },
        { op: "unmerge", tab: "Sheet 1", range: { r0: 5, c0: 5, r1: 6, c1: 6 } },
        { op: "copy", tab: "Sheet 1", src: { tab: "Sheet 1", range: area }, dst: { r0: 4, c0: 0, r1: 4, c1: 0 }, mode: "formats" },
        { op: "format", tab: "Sheet 1", range: area, style: { fill: "#ffff00", wrap: "wrap" } },
      ],
    });
    const { hook, source } = setup({ layoutRev: 5 });
    const rows = hook.result.current.kept!.rows;
    expect(rows.map(r => r.text)).toEqual(["Set outer borders (thick #112233)", "Merged cells", "Unmerged cells", "Copied formats from B2:C3", "Wrap text, fill #ffff00"]);
    // Nothing is merged yet, and the unmerge has nothing to take apart.
    expect(rows.map(r => r.now)).toEqual(["", "Not merged", "Unmerged cells", "", ""]);
    expect(source.mergeAt(1, 1)).toBeUndefined();
  });
});

describe("the value now beside ops that are not a set (QA S4)", () => {
  it("a clear, a fill and a copy show what their first target cell holds now", () => {
    saveUnsent("u1", "wb1", {
      baseRev: 5,
      ops: [
        { op: "clear", tab: "Sheet 1", range: { r0: 0, c0: 0, r1: 1, c1: 1 }, what: "all" },
        { op: "fill", tab: "Sheet 1", src: { r0: 0, c0: 0, r1: 0, c1: 0 }, dst: { r0: 2, c0: 2, r1: 3, c1: 2 }, series: false },
      ],
    });
    const { hook, source } = setup({ layoutRev: 5 });
    const rows = hook.result.current.kept!.rows;
    expect(rows.map(r => r.now)).toEqual([source.input(0, 0), source.input(2, 2)]);
  });
});

describe("a request that got no answer (QA S3)", () => {
  it("a move whose request failed on the network may have landed: after Reload it is listed, not offered again", async () => {
    const first = setup();
    act(() => void first.hook.result.current.submit([move()]));
    await waitFor(() => expect(calls).toHaveLength(1));
    await act(async () => calls[0]!.reject(new TypeError("network down")));
    expect(first.hook.result.current.problem).not.toBeNull();
    first.hook.unmount();
    const again = setup({ layoutRev: 5 });
    expect(again.hook.result.current.kept?.canReapply).toBe(false);
    expect(again.hook.result.current.kept?.why).toMatch(/may already/i);
  });
  it("a move the server refused (409) did not land: it may be offered again", async () => {
    const first = setup();
    act(() => void first.hook.result.current.submit([move()]));
    await waitFor(() => expect(calls).toHaveLength(1));
    await act(async () => calls[0]!.reject(conflict()));
    first.hook.unmount();
    expect(setup({ layoutRev: 5 }).hook.result.current.kept?.canReapply).toBe(true);
  });
});

describe("a tab left with a write on its way (QA S3)", () => {
  /** One opened tab of the workbook, as the screen mounts it: another tab is another hook on the same kept copy. */
  function open(tab: string, rev = 5) {
    const source = new SheetCellSource(snap(), { tab });
    return renderHook(() => useSheetOps({ ws: "w", workbookId: "wb1", tab, session: "s", rev, source, onReload: vi.fn(), user: "u1", layoutRev: () => 0, tabNames: () => ["Sheet 1", "Sheet 2"] }));
  }
  const kept = () => loadUnsent("u1", "wb1")?.ops ?? null;
  const on = (tab: string, r: number, c: number, input: string): CellOp => ({ op: "set", tab, r, c, input });

  it("its saved edit is gone from the copy although another tab wrote meanwhile, and the tab opened again lists nothing", async () => {
    const a = open("Sheet 1");
    act(() => void a.result.current.submit([set(0, 0, "a")]));
    await waitFor(() => expect(calls).toHaveLength(1));
    a.unmount();
    const b = open("Sheet 2");
    act(() => void b.result.current.submit([set(1, 1, "b")]));
    await waitFor(() => expect(calls).toHaveLength(2));
    await act(async () => calls[0]!.resolve(reply({ rev: 6 })));
    // B's edit, still on its way, is kept; A's is saved.
    expect(kept()).toEqual([on("Sheet 2", 1, 1, "b")]);
    await act(async () => calls[1]!.resolve(reply({ rev: 7 })));
    expect(kept()).toBeNull();
    b.unmount();
    const again = open("Sheet 1", 7);
    expect(again.result.current.kept).toBeNull();
  });

  it("the tab opened again before the answer drops the edit from its list when the answer comes, and keeps what was typed since", async () => {
    const a = open("Sheet 1");
    act(() => void a.result.current.submit([set(0, 0, "a")]));
    await waitFor(() => expect(calls).toHaveLength(1));
    a.unmount();
    const again = open("Sheet 1");
    expect(again.result.current.kept?.rows.map(r => r.text)).toEqual(["a"]);
    act(() => void again.result.current.submit([set(2, 0, "c")]));
    await waitFor(() => expect(calls).toHaveLength(2));
    await act(async () => calls[0]!.resolve(reply({ rev: 6 })));
    expect(again.result.current.kept).toBeNull();
    expect(kept()).toEqual([on("Sheet 1", 2, 0, "c")]);
    await act(async () => calls[1]!.resolve(reply({ rev: 7 })));
    expect(kept()).toBeNull();
  });

  it("a write that fails after its tab was left stays kept, beside the other tab's", async () => {
    const a = open("Sheet 1");
    act(() => void a.result.current.submit([set(0, 0, "a")]));
    await waitFor(() => expect(calls).toHaveLength(1));
    a.unmount();
    const b = open("Sheet 2");
    act(() => void b.result.current.submit([set(1, 1, "b")]));
    await waitFor(() => expect(calls).toHaveLength(2));
    await act(async () => calls[0]!.reject(new ApiError(500, "boom")));
    await act(async () => calls[1]!.resolve(reply({ rev: 6 })));
    expect(kept()).toEqual([on("Sheet 1", 0, 0, "a")]);
    b.unmount();
    expect(open("Sheet 1").result.current.kept?.rows.map(r => r.text)).toEqual(["a"]);
  });

  it("a write too large to keep does not take the other tab's kept edits with it, and is still listed after Reload", async () => {
    saveUnsent("u1", "wb1", { baseRev: 5, ops: [on("Sheet 1", 0, 0, "a")] });
    const b = open("Sheet 2");
    const huge = "x".repeat(1024 * 1024 + 1);
    act(() => void b.result.current.submit([set(1, 1, huge)]));
    await waitFor(() => expect(calls).toHaveLength(1));
    expect(b.result.current.keepFailed).toBe(true);
    expect(kept()).toEqual([on("Sheet 1", 0, 0, "a")]);
    await act(async () => calls[0]!.reject(conflict()));
    act(() => b.result.current.reload());
    expect(b.result.current.kept?.total).toBe(1);
  });

  it("what the left tab keeps only later is not dropped by a tab that opened before", async () => {
    const a = open("Sheet 1");
    act(() => void a.result.current.submit([set(0, 0, "x".repeat(1024 * 1024 + 1))]));
    act(() => void a.result.current.submit([set(1, 0, "small")]));
    await waitFor(() => expect(calls).toHaveLength(1));
    a.unmount();
    // Too large together: nothing is in the copy when the other tab opens.
    expect(kept()).toBeNull();
    const b = open("Sheet 2");
    await act(async () => calls[0]!.resolve(reply({ rev: 6 })));
    await waitFor(() => expect(calls).toHaveLength(2));
    act(() => void b.result.current.submit([set(1, 1, "b")]));
    await waitFor(() => expect(calls).toHaveLength(3));
    expect(kept()).toEqual([on("Sheet 1", 1, 0, "small"), on("Sheet 2", 1, 1, "b")]);
  });

  it("the only edit, saved after its tab was left, leaves no copy behind", async () => {
    const a = open("Sheet 1");
    act(() => void a.result.current.submit([set(0, 0, "a")]));
    await waitFor(() => expect(calls).toHaveLength(1));
    expect(kept()).toEqual([on("Sheet 1", 0, 0, "a")]);
    a.unmount();
    await act(async () => calls[0]!.resolve(reply({ rev: 6 })));
    expect(kept()).toBeNull();
  });

  it("an answer for what was typed after the list came up does not take the listed edits with it", async () => {
    const a = open("Sheet 1");
    act(() => void a.result.current.submit([set(0, 0, "a")]));
    await waitFor(() => expect(calls).toHaveLength(1));
    await act(async () => calls[0]!.reject(conflict()));
    act(() => a.result.current.reload());
    await waitFor(() => expect(a.result.current.kept?.rows.map(r => r.text)).toEqual(["a"]));
    act(() => void a.result.current.submit([set(2, 0, "c")]));
    await waitFor(() => expect(calls).toHaveLength(2));
    // The tab is left while "c" is on its way; "c" is saved, "a" never was.
    a.unmount();
    await act(async () => calls[1]!.resolve(reply({ rev: 7 })));
    expect(kept()).toEqual([on("Sheet 1", 0, 0, "a")]);
  });

  it("a left tab's failed write joins the other tab's kept edits on the older of the two revisions", async () => {
    const a = open("Sheet 1", 9);
    act(() => void a.result.current.submit([set(0, 0, "a")]));
    await waitFor(() => expect(calls).toHaveLength(1));
    a.unmount();
    // Another tab keeps an edit typed on an older revision meanwhile: whether rows moved since is judged from that one.
    saveUnsent("u1", "wb1", { baseRev: 5, ops: [on("Sheet 2", 1, 1, "b")] });
    await act(async () => calls[0]!.reject(new ApiError(500, "boom")));
    expect(loadUnsent("u1", "wb1")).toMatchObject({ baseRev: 5, ops: [on("Sheet 2", 1, 1, "b"), on("Sheet 1", 0, 0, "a")] });
  });

  it("Discard keeps the edit that is still being sent", async () => {
    saveUnsent("u1", "wb1", { baseRev: 5, ops: [on("Sheet 1", 0, 0, "old")] });
    const a = open("Sheet 1");
    act(() => void a.result.current.submit([set(2, 0, "c")]));
    await waitFor(() => expect(calls).toHaveLength(1));
    act(() => a.result.current.discardKept());
    expect(a.result.current.kept).toBeNull();
    expect(kept()).toEqual([on("Sheet 1", 2, 0, "c")]);
  });
});
