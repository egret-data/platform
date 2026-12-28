import { act, renderHook, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { FakeSheetsServer, WS, WB_URL } from "@/components/sheets/grid/__tests__/fakeSheetsServer";
import { useWorkbookEditor } from "../doc/useWorkbookEditor";

let server: FakeSheetsServer;

function mount(etag: string | null | undefined = '"3"') {
  server.installFetch(vi.stubGlobal);
  return renderHook(() => useWorkbookEditor({ ws: WS, workbook: server.workbook, canWrite: true, etag }));
}
const rename = (r: ReturnType<typeof mount>, name: string, now = false) =>
  act(() => r.result.current.edit(c => ({ ...c, name }), { now }));
const advance = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
const gets = () => server.requests.filter(q => q.method === "GET" && q.path === WB_URL).length;
const gate = () => {
  let release!: () => void;
  const wait = new Promise<void>(res => { release = res; });
  return { wait, release };
};

beforeEach(() => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  server = new FakeSheetsServer();
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe("useWorkbookEditor: If-Match is the ETag, not the version", () => {
  it("a coalesced save keeps version, rev changes, and the next save still gets 200", async () => {
    const r = mount();
    server.coalesceNextPut = true;
    rename(r, "A");
    await advance(1600);
    await waitFor(() => expect(r.result.current.status).toBe("saved"));
    expect(r.result.current.version).toBe(3);
    expect(server.rev).toBe(4);
    rename(r, "B");
    await advance(1600);
    await waitFor(() => expect(server.puts).toHaveLength(2));
    expect(server.puts.map(p => p.ifMatch)).toEqual(['"3"', '"4"']);
    await waitFor(() => expect(r.result.current.status).toBe("saved"));
  });

  it("after a restore, the next save sends the restore's ETag", async () => {
    const r = mount();
    await act(() => r.result.current.restoreVersion(2));
    expect(server.rev).toBe(4);
    server.rev = 10; // the server moved on in a way the version number does not show
    server.coalesceNextPut = false;
    await act(() => r.result.current.restoreVersion(1));
    expect(server.rev).toBe(11);
    rename(r, "after restore");
    await advance(1600);
    await waitFor(() => expect(server.puts).toHaveLength(1));
    expect(server.puts[0]!.ifMatch).toBe('"11"');
    await waitFor(() => expect(r.result.current.status).toBe("saved"));
  });

  it("a cell-ops revision adopted by the sheet tab is the one the next save sends, and currentRev reads it back", async () => {
    const r = mount();
    expect(r.result.current.currentRev()).toBe(3);
    server.rev = 12; // cell ops saved the workbook behind the editor's back
    act(() => r.result.current.adoptRev(12));
    expect(r.result.current.currentRev()).toBe(12);
    rename(r, "after ops");
    await advance(1600);
    await waitFor(() => expect(server.puts).toHaveLength(1));
    expect(server.puts[0]!.ifMatch).toBe('"12"');
  });

  it("a restore reply without an ETag makes the editor refetch the workbook to get one", async () => {
    const r = mount();
    server.restoreSendsEtag = false;
    const before = gets();
    await act(() => r.result.current.restoreVersion(2));
    expect(gets()).toBe(before + 1);
    rename(r, "after restore");
    await advance(1600);
    await waitFor(() => expect(server.puts).toHaveLength(1));
    expect(server.puts[0]!.ifMatch).toBe('"4"');
    await waitFor(() => expect(r.result.current.status).toBe("saved"));
  });

  it("with no ETag from the first load, the first save fetches one before sending", async () => {
    const r = mount(null);
    rename(r, "A");
    await advance(1600);
    await waitFor(() => expect(server.puts).toHaveLength(1));
    expect(gets()).toBe(1);
    expect(server.puts[0]!.ifMatch).toBe('"3"');
  });

  it.each(["number", "quoted", "bare"] as const)("on 409 it reads details.current_version sent as %s, and Reload keeps it when the GET has no ETag", async shape => {
    const r = mount();
    server.conflictVersionShape = shape;
    server.rev = 7;
    rename(r, "A");
    await advance(1600);
    await waitFor(() => expect(r.result.current.status).toBe("conflict"));
    server.getWorkbookOverride = { status: 200, body: server.workbook };
    await act(() => r.result.current.reload());
    server.getWorkbookOverride = null;
    rename(r, "B");
    await advance(1600);
    await waitFor(() => expect(server.puts).toHaveLength(2));
    expect(server.puts[1]!.ifMatch).toBe('"7"');
  });
});

describe("useWorkbookEditor: save-now survives an in-flight save", () => {
  it("a sort-style edit made while a PUT is in flight is saved at once when it lands, not 1.5 s later", async () => {
    const r = mount();
    const held = gate();
    server.delay = (method) => (method === "PUT" ? held.wait : null);
    rename(r, "A");
    await advance(1600);
    await waitFor(() => expect(server.puts).toHaveLength(1));
    rename(r, "B", true);
    await advance(10); // the save-now timer fires while the PUT is still out, and finds it busy
    expect(server.puts).toHaveLength(1);
    server.delay = null;
    held.release();
    await advance(100);
    expect(server.puts).toHaveLength(2);
  });
});

describe("useWorkbookEditor: restoreVersion", () => {
  it("does nothing while there are unsaved changes", async () => {
    const r = mount();
    rename(r, "typed, not yet saved");
    await act(() => r.result.current.restoreVersion(2));
    expect(server.requests.some(q => q.path.includes("/restore"))).toBe(false);
    expect(r.result.current.version).toBe(3);
  });

  it("keeps an edit typed while the restore was in flight as an Unsaved copy", async () => {
    const r = mount();
    const held = gate();
    server.delay = (method, path) => (method === "POST" && path.includes("/restore") ? held.wait : null);
    let done!: Promise<void>;
    act(() => { done = r.result.current.restoreVersion(2); });
    rename(r, "typed during restore");
    server.delay = null;
    held.release();
    await act(() => done);
    expect(r.result.current.unsavedCopies.map(c => c.value.name)).toEqual(["typed during restore"]);
  });
});

describe("useWorkbookEditor: adoptRev, refreshRev and exclusive", () => {
  it("adoptRev only moves the revision forward and ignores NaN and undefined", () => {
    const r = mount();
    act(() => r.result.current.adoptRev(9));
    expect(r.result.current.currentRev()).toBe(9);
    act(() => r.result.current.adoptRev(5));
    expect(r.result.current.currentRev()).toBe(9);
    act(() => r.result.current.adoptRev(Number.NaN));
    act(() => r.result.current.adoptRev(undefined as unknown as number));
    act(() => r.result.current.adoptRev(Number.POSITIVE_INFINITY));
    expect(r.result.current.currentRev()).toBe(9);
  });

  it("refreshRev reads the server's ETag, even a lower one, and the next save sends it", async () => {
    const r = mount();
    act(() => r.result.current.adoptRev(50));
    server.rev = 8;
    await act(async () => { expect(await r.result.current.refreshRev()).toBe(8); });
    expect(r.result.current.currentRev()).toBe(8);
  });

  it("a document save waits for a cell-ops write in flight and then sends the revision that write left", async () => {
    const r = mount();
    const held = gate();
    let cell!: Promise<void>;
    act(() => {
      cell = r.result.current.exclusive(async () => {
        await held.wait;
        r.result.current.adoptRev(4);
        server.rev = 4;
      });
    });
    rename(r, "A", true);
    await advance(50);
    expect(server.puts).toHaveLength(0);
    held.release();
    await act(async () => { await cell; });
    await waitFor(() => expect(server.puts).toHaveLength(1));
    expect(server.puts[0]!.ifMatch).toBe('"4"');
    await waitFor(() => expect(r.result.current.status).toBe("saved"));
  });

  it("a failed write does not block the next one in the queue", async () => {
    const r = mount();
    await act(async () => { await r.result.current.exclusive(async () => { throw new Error("x"); }).catch(() => undefined); });
    await act(async () => { expect(await r.result.current.exclusive(async () => 7)).toBe(7); });
  });
});

describe("useWorkbookEditor: refreshRev never overwrites a newer token", () => {
  it("a GET that answers after a save finished leaves the save's ETag in place", async () => {
    const r = mount();
    const real = globalThis.fetch;
    const hold = gate();
    let held = false;
    vi.stubGlobal("fetch", async (input: RequestInfo | URL, init?: RequestInit) => {
      const isGet = (init?.method ?? "GET") === "GET" && String(input).endsWith(WB_URL) && !held;
      if (!isGet) return real(input, init);
      held = true;
      const response = await real(input, init); // read now: the server holds rev 3
      await hold.wait;
      return response;
    });
    let refreshed!: Promise<number | null>;
    act(() => { refreshed = r.result.current.refreshRev(); });
    rename(r, "A", true);
    await waitFor(() => expect(server.puts).toHaveLength(1));
    await waitFor(() => expect(r.result.current.currentRev()).toBe(4));
    hold.release();
    await act(async () => { await refreshed; });
    expect(r.result.current.currentRev()).toBe(4);
  });
});

describe("useWorkbookEditor: a 400 on save keeps the server's field and sentence", () => {
  it("records details.field and the message, and clears it once a save works", async () => {
    const r = mount();
    server.putOverride = () => ({
      status: 400,
      body: { error: "The formula cannot be parsed.", code: "invalid_input", details: { field: "tabs[0].calculated[1].formula" } },
    });
    rename(r, "A");
    await advance(1600);
    await waitFor(() => expect(r.result.current.rejection).toMatchObject({ field: "tabs[0].calculated[1].formula", message: "The formula cannot be parsed." }));
    // It carries the document that was sent, so a column can be found by id after the document changed.
    expect(r.result.current.rejection?.sent.name).toBe("A");
    server.putOverride = null;
    rename(r, "B", true);
    await advance(100);
    await waitFor(() => expect(r.result.current.status).toBe("saved"));
    expect(r.result.current.rejection).toBeNull();
  });
});

describe("useWorkbookEditor: a reader", () => {
  const reader = () => {
    server.workbook = { ...server.workbook, doc: { schema: 2, active_tab: "s1", tabs: [{ key: "s1", name: "One", kind: "sheet" }, { key: "s2", name: "Two", kind: "sheet" }] } };
    server.installFetch(vi.stubGlobal);
    return renderHook(() => useWorkbookEditor({ ws: WS, workbook: server.workbook, canWrite: false, etag: '"3"' }));
  };
  const goTo = (r: ReturnType<typeof reader>, key: string) => act(() => r.result.current.look(key));

  it("goes to another tab, which is never sent and is no step to undo; a reload keeps them on it", async () => {
    const r = reader();
    goTo(r, "s2");
    expect(r.result.current.value.doc.active_tab).toBe("s2");
    expect(r.result.current).toMatchObject({ status: "readonly", canUndo: false });
    server.workbook = { ...server.workbook, name: "Renamed" };
    await act(() => r.result.current.reload());
    expect(r.result.current.value).toMatchObject({ name: "Renamed", doc: { active_tab: "s2" } });
    expect(r.result.current.unsavedCopies).toEqual([]);
    await advance(6000);
    expect(server.puts).toEqual([]);
  });

  it("a change made while the workbook is read again goes to the unsaved copies", async () => {
    reader();
    const inner = globalThis.fetch;
    let go: () => void = () => undefined;
    let held: Promise<void> | null = null;
    vi.stubGlobal("fetch", async (input: string, init?: RequestInit) => {
      const reply = await inner(input, init);
      if (init?.method === undefined || init.method === "GET") await held;
      return reply;
    });
    const r = renderHook(() => useWorkbookEditor({ ws: WS, workbook: server.workbook, canWrite: true, etag: '"3"' }));
    held = new Promise(resolve => (go = resolve));
    let done!: Promise<void>;
    act(() => void (done = r.result.current.reload()));
    await advance(10);
    act(() => r.result.current.edit(c => ({ ...c, name: "Mine" })));
    await act(async () => {
      go();
      await done;
    });
    expect(r.result.current.unsavedCopies.map(c => c.value.name)).toEqual(["Mine"]);
  });

  it("changes nothing else, also not together with the tab", () => {
    const r = reader();
    act(() => r.result.current.edit(c => ({ ...c, name: "Mine" })));
    act(() => r.result.current.edit(c => ({ name: "Mine", doc: { ...c.doc, active_tab: "s2" } })));
    act(() => r.result.current.edit(c => ({ ...c, doc: { ...c.doc, active_tab: "s2", tabs: [] } })));
    expect(r.result.current.value).toEqual({ name: server.workbook.name, doc: server.workbook.doc });
  });
});
