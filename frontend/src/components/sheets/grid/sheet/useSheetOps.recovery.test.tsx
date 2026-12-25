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

const snap = (): SheetSnapshot => ({ rows: 100, cols: 26, cells: [], styles: [{ id: 0, num_fmt: null, b: false, i: false, u: false, h: null }], col_widths: {}, row_heights: {}, frozen: { rows: 0, columns: 0 }, truncated: false });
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

interface Over { user?: string | null; rev?: number; layoutRev?: number; gate?: LeaseGate; tabNames?: string[] }
function setup(over: Over = {}) {
  const source = new SheetCellSource(snap(), { tab: "Sheet 1" });
  const onReload = vi.fn();
  const layout = { n: over.layoutRev ?? 0 };
  const hook = renderHook(
    (p: { user: string | null }) =>
      useSheetOps({ ws: "w", workbookId: "wb1", tab: "Sheet 1", session: "s", rev: over.rev ?? 5, source, onReload, user: p.user, layoutRev: () => layout.n, gate: over.gate, tabNames: () => over.tabNames ?? ["Sheet 1"] }),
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
    expect(loadUnsent("u1", "wb1")).toEqual({ baseRev: 5, ops: [stamped(0, 0, "a")], tabNames: ["Sheet 1"] });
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
    expect(loadUnsent("u1", "wb1")).toEqual({ baseRev: 6, ops: [stamped(1, 0, "b")], tabNames: ["Sheet 1"] });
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
