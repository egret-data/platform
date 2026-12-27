import { act, renderHook, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { SheetObject, WorkbookDoc } from "@/api/generated/model";
import { FakeSheetsServer, WS } from "@/components/sheets/grid/__tests__/fakeSheetsServer";
import { patchTab, removeTab } from "../doc/docOps";
import { findObject } from "../doc/objects";
import { useWorkbookEditor } from "../doc/useWorkbookEditor";

let server: FakeSheetsServer;
const SQL = { type: "sql" as const, database_id: "db1", sql: "SELECT 1" };
const table = (id: string, r: number): SheetObject => ({ type: "table", id, name: id, anchor: { r, c: 0 }, size: { rows: 5, cols: 2 }, source: SQL });
const doc2 = (): WorkbookDoc => ({ schema: 2, active_tab: "a", tabs: [{ key: "a", name: "A", kind: "sheet", objects: [table("o1", 0)] }, { key: "b", name: "B", kind: "sheet" }] });

function mount(doc: WorkbookDoc) {
  server.workbook = { ...server.workbook, doc };
  server.installFetch(vi.stubGlobal);
  return renderHook(() => useWorkbookEditor({ ws: WS, workbook: server.workbook, canWrite: true, etag: '"3"' }));
}
type Mounted = ReturnType<typeof mount>;
const advance = (ms: number) => act(async () => void (await vi.advanceTimersByTimeAsync(ms)));
const anchorOf = (doc: WorkbookDoc, id: string) => findObject(doc, id)?.object.anchor.r;
/** An object op's reply, as the cell-ops hook hands it on. */
const answer = (r: Mounted, rev: number, objects: SheetObject[], tab = "a") =>
  act(() => {
    server.rev = Math.max(server.rev, rev);
    r.result.current.adoptRev(rev);
    r.result.current.adoptObjects(rev, [{ tab, objects }]);
  });

beforeEach(() => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  server = new FakeSheetsServer();
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe("object ops and the document autosave", () => {
  it("a rename saved after an object op keeps the new objects", async () => {
    const r = mount(doc2());
    act(() => r.result.current.edit(c => ({ ...c, name: "Renamed" })));
    answer(r, 4, [table("o1", 7)]);
    await advance(1600);
    await waitFor(() => expect(server.puts).toHaveLength(1));
    expect(server.puts[0]!.name).toBe("Renamed");
    expect(server.puts[0]!.ifMatch).toBe('"4"');
    expect(anchorOf(server.puts[0]!.doc, "o1")).toBe(7);
  });

  it("the op is answered while the PUT waits its turn: the PUT still holds the new objects, and is sent once", async () => {
    const r = mount(doc2());
    let free!: () => void;
    const op = r.result.current.exclusive(() => new Promise<void>(res => { free = res; }));
    act(() => r.result.current.edit(c => ({ ...c, name: "Renamed" }), { now: true }));
    await advance(10);
    expect(r.result.current.status).toBe("saving");
    expect(server.puts).toHaveLength(0);
    answer(r, 4, [table("o1", 7)]);
    await act(async () => { free(); await op; });
    await waitFor(() => expect(r.result.current.status).toBe("saved"));
    expect(server.puts).toHaveLength(1);
    expect(anchorOf(server.puts[0]!.doc, "o1")).toBe(7);
    await advance(3000);
    expect(server.puts).toHaveLength(1);
  });

  it("an object op alone leaves nothing to save", async () => {
    const r = mount(doc2());
    answer(r, 4, [table("o1", 7)]);
    expect(anchorOf(r.result.current.value.doc, "o1")).toBe(7);
    expect(anchorOf(r.result.current.saved.doc, "o1")).toBe(7);
    expect(r.result.current.canUndo).toBe(false);
    await advance(3000);
    expect(server.puts).toHaveLength(0);
    expect(r.result.current.status).toBe("saved");
  });

  it("an older reply never replaces newer objects, and an answer from before a reload does not either", async () => {
    const r = mount(doc2());
    answer(r, 6, [table("o1", 7)]);
    answer(r, 5, [table("o1", 2)]);
    expect(anchorOf(r.result.current.value.doc, "o1")).toBe(7);
    // two chunks of one batch: the later one counts
    answer(r, 7, [table("o1", 8)]);
    answer(r, 8, [table("o1", 9)]);
    expect(anchorOf(r.result.current.value.doc, "o1")).toBe(9);
    server.workbook = { ...server.workbook, doc: { ...doc2(), tabs: [{ ...doc2().tabs![0]!, objects: [table("o1", 20)] }, doc2().tabs![1]!] } };
    server.rev = 12;
    await act(() => r.result.current.reload());
    answer(r, 9, [table("o1", 3)]);
    expect(anchorOf(r.result.current.value.doc, "o1")).toBe(20);
  });
});

describe("document undo keeps objects", () => {
  it("undo and redo of a tab rename leave the other sheet's objects as the op left them", () => {
    const r = mount(doc2());
    act(() => r.result.current.edit(c => ({ ...c, doc: patchTab(c.doc, "b", t => ({ ...t, name: "Renamed" })) })));
    answer(r, 4, [table("o1", 7)]);
    act(() => r.result.current.undo());
    expect(r.result.current.value.doc.tabs![1]!.name).toBe("B");
    expect(anchorOf(r.result.current.value.doc, "o1")).toBe(7);
    answer(r, 5, [table("o1", 8)]);
    act(() => r.result.current.redo());
    expect(r.result.current.value.doc.tabs![1]!.name).toBe("Renamed");
    expect(anchorOf(r.result.current.value.doc, "o1")).toBe(8);
  });

  it("undo of a tab delete brings its objects back as they last were", () => {
    const r = mount(doc2());
    answer(r, 4, [table("o1", 7)]);
    act(() => r.result.current.edit(c => ({ ...c, doc: removeTab(c.doc, "a") })));
    expect(findObject(r.result.current.value.doc, "o1")).toBeNull();
    act(() => r.result.current.undo());
    expect(anchorOf(r.result.current.value.doc, "o1")).toBe(7);
  });

  it("a step the sheet's own undo stack kept never brings an old object back, also for a sheet that is gone now", () => {
    const r = mount(doc2());
    const kept = r.result.current.value;
    const without = { ...kept, doc: removeTab(kept.doc, "a") };
    answer(r, 4, [table("o1", 7)]);
    expect(anchorOf(r.result.current.replay(kept, kept).doc, "o1")).toBe(7);
    act(() => r.result.current.edit(c => ({ ...c, doc: removeTab(c.doc, "a") })));
    expect(anchorOf(r.result.current.replay(without, kept).doc, "o1")).toBe(7);
  });

  it("a reply does not bring back what an unsaved change took out, and undo of that change still does", () => {
    const r = mount(doc2());
    act(() => r.result.current.edit(c => ({ ...c, doc: { ...c.doc, tabs: c.doc.tabs!.map(t => (t.key === "a" ? { ...t, objects: [] } : t)) } })));
    answer(r, 4, [table("o1", 7), table("o2", 9)]);
    expect(findObject(r.result.current.value.doc, "o1")).toBeNull();
    expect(anchorOf(r.result.current.value.doc, "o2")).toBe(9);
    act(() => r.result.current.undo());
    expect(anchorOf(r.result.current.value.doc, "o1")).toBe(7);
  });
});

describe("the server moves the workbook to schema 2", () => {
  const doc1 = (): WorkbookDoc => ({ schema: 1, active_tab: "p1", tabs: [{ key: "t1", name: "Orders", kind: "data", source: SQL }, { key: "p1", name: "Pivot", kind: "pivot", viz: { source: { tab: "t1" }, viz_type: "pivot_table", params: {}, filters: [] } as never }] });
  const upgraded = (): WorkbookDoc => ({
    schema: 2,
    active_tab: "s2",
    tabs: [
      { key: "s1", name: "Orders", kind: "sheet", objects: [{ type: "table", id: "t1", name: "Orders", anchor: { r: 0, c: 0 }, size: { rows: 15, cols: 1 }, fill_sheet: true, source: SQL }] },
      { key: "s2", name: "Pivot", kind: "sheet", objects: [{ type: "pivot", id: "p1", name: "Pivot", anchor: { r: 0, c: 0 }, viz: doc1().tabs![1]!.viz! }] },
    ],
  });

  it("a schema 2 reply to a schema 1 save is adopted: the active tab follows its data key to the host sheet, and one save is enough", async () => {
    const r = mount(doc1());
    server.upgradeOnPut = upgraded;
    act(() => r.result.current.edit(c => ({ ...c, name: "Renamed" }), { now: true }));
    await advance(50);
    await waitFor(() => expect(r.result.current.value.doc.schema).toBe(2));
    expect(r.result.current.value.doc).toEqual(upgraded());
    expect(r.result.current.saved.doc.active_tab).toBe("s2");
    await advance(3000);
    expect(server.puts).toHaveLength(1);
    expect(r.result.current.status).toBe("saved");
  });

  it("the name typed while that reply is on its way stays, and is saved on the new document", async () => {
    const r = mount(doc1());
    server.upgradeOnPut = upgraded;
    let free!: () => void;
    const held = new Promise<void>(res => { free = res; });
    server.delay = method => (method === "PUT" ? held : null);
    act(() => r.result.current.edit(c => ({ ...c, name: "Ren" }), { now: true }));
    await advance(10);
    await waitFor(() => expect(server.puts).toHaveLength(1));
    act(() => r.result.current.edit(c => ({ ...c, name: "Renamed by hand" })));
    server.delay = null;
    await act(async () => { free(); await held; });
    await waitFor(() => expect(r.result.current.value.doc.schema).toBe(2));
    expect(r.result.current.value.name).toBe("Renamed by hand");
    await advance(1600);
    await waitFor(() => expect(server.puts).toHaveLength(2));
    expect(server.puts[1]).toMatchObject({ name: "Renamed by hand", doc: { schema: 2, active_tab: "s2" } });
  });

  it("undo after the move sends a schema 2 document with the same hosts", async () => {
    const r = mount(doc1());
    server.upgradeOnPut = upgraded;
    act(() => r.result.current.edit(c => ({ ...c, doc: patchTab(c.doc, "t1", t => ({ ...t, sort: [{ column: "a", dir: "asc" }] })) }), { now: true }));
    await advance(50);
    await waitFor(() => expect(r.result.current.value.doc.schema).toBe(2));
    act(() => r.result.current.undo());
    expect(r.result.current.value.doc.schema).toBe(2);
    expect(r.result.current.value.doc.tabs!.map(t => t.key)).toEqual(["s1", "s2"]);
    expect(findObject(r.result.current.value.doc, "p1")?.host.key).toBe("s2");
  });

  it("a schema 1 server changes nothing", async () => {
    const r = mount(doc1());
    act(() => r.result.current.edit(c => ({ ...c, name: "Renamed" }), { now: true }));
    await advance(50);
    await waitFor(() => expect(r.result.current.status).toBe("saved"));
    expect(r.result.current.value.doc).toEqual(doc1());
  });
});
