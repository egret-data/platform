import { act, renderHook, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { FakeSheetsServer, WB_URL, WS } from "@/components/sheets/grid/__tests__/fakeSheetsServer";
import { addTab, newSheetTab, setColumnProp } from "../doc/docOps";
import { useWorkbookEditor, type WorkbookEditorCoedit } from "../doc/useWorkbookEditor";
import { UnmappedDocEdit } from "../coedit/docOps";
import type { WorkbookDoc } from "@/api/generated/model";

let server: FakeSheetsServer;

const twoSheets = (): WorkbookDoc => ({
  schema: 2,
  active_tab: "s1",
  tabs: [
    { key: "s1", name: "Plan", kind: "sheet" },
    { key: "s2", name: "Notes", kind: "sheet" },
  ],
});

const emptyReply = (over: Record<string, unknown> = {}) => ({
  rev: 11,
  version: 4,
  changed: [],
  styles: [],
  inverse: [],
  rows: 0,
  cols: 0,
  reload: false,
  ...over,
});

function mount(options: { onDocOps?: WorkbookEditorCoedit["onDocOps"]; coedit?: boolean } = {}) {
  server = new FakeSheetsServer();
  server.workbook = { ...server.workbook, doc: twoSheets() };
  server.installFetch(vi.stubGlobal);
  const onDocOps = vi.fn(options.onDocOps ?? (async () => emptyReply()));
  const coedit: WorkbookEditorCoedit | undefined =
    options.coedit === false ? undefined : { active: () => true, onDocOps };
  const hook = renderHook(() =>
    useWorkbookEditor({ ws: WS, workbook: server.workbook, canWrite: true, etag: '"3"', coedit }),
  );
  return { hook, onDocOps };
}

const advance = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
const gets = () => server.requests.filter(q => q.method === "GET" && q.path === WB_URL).length;

beforeEach(() => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
});

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe("useWorkbookEditor edited together: document changes are ops, never a silent PUT", () => {
  it("adding a sheet sends tab_insert, shows it at once and never PUTs", async () => {
    const { hook, onDocOps } = mount();
    const before = hook.result.current.value.doc;
    const made = newSheetTab(before);
    act(() => {
      hook.result.current.edit(c => ({ ...c, doc: addTab(c.doc, made) }));
    });
    expect(onDocOps).toHaveBeenCalledWith([{ op: "tab_insert", key: made.key, name: made.name, index: 2 }]);
    expect(hook.result.current.value.doc.tabs).toHaveLength(3);
    expect(hook.result.current.value.doc.active_tab).toBe(made.key);
    expect(hook.result.current.canUndo).toBe(false);
    await advance(3000);
    expect(server.puts).toEqual([]);
  });

  it("renaming a sheet, moving one, deleting one and chart own/move back map to their ops", async () => {
    const { hook, onDocOps } = mount();
    act(() => {
      hook.result.current.edit(c => ({
        ...c,
        doc: { ...c.doc, tabs: c.doc.tabs!.map(t => (t.key === "s1" ? { ...t, name: "Sales" } : t)) },
      }));
    });
    expect(onDocOps).toHaveBeenLastCalledWith([{ op: "tab_rename", key: "s1", name: "Sales" }]);
    act(() => {
      hook.result.current.edit(c => ({ ...c, doc: { ...c.doc, tabs: [c.doc.tabs![1]!, c.doc.tabs![0]!] } }));
    });
    expect(onDocOps).toHaveBeenLastCalledWith([{ op: "tab_move", key: "s1", index: 1 }]);
    await advance(3000);
    expect(server.puts).toEqual([]);
  });

  it("an unmapped document change throws in tests and becomes no PUT", async () => {
    const { hook, onDocOps } = mount();
    expect(() =>
      act(() => {
        hook.result.current.edit(c => ({
          ...c,
          doc: { ...c.doc, tabs: c.doc.tabs!.map(t => (t.key === "s1" ? setColumnProp(t, "x", { hidden: true }) : t)) },
        }));
      }),
    ).toThrow(UnmappedDocEdit);
    expect(onDocOps).not.toHaveBeenCalled();
    await advance(3000);
    expect(server.puts).toEqual([]);
    expect(hook.result.current.value.doc.tabs).toEqual(twoSheets().tabs);
  });

  it("a workbook name still saves with PUT, and keeps no document undo step", async () => {
    const { hook, onDocOps } = mount();
    act(() => {
      hook.result.current.edit(c => ({ ...c, name: "Revenue 2027" }), { now: true });
    });
    await advance(100);
    await waitFor(() => expect(server.puts).toHaveLength(1));
    expect(server.puts[0]!.name).toBe("Revenue 2027");
    expect(server.puts[0]!.ifMatch).toBe('"3"');
    expect(onDocOps).not.toHaveBeenCalled();
    expect(hook.result.current.canUndo).toBe(false);
    expect(hook.result.current.tops().undo).toBeUndefined();
    await waitFor(() => expect(hook.result.current.status).toBe("saved"));
  });

  it("a document op answered with reload reads the server's document again, with no unsaved copy", async () => {
    let next: WorkbookDoc | null = null;
    const { hook } = mount({
      onDocOps: async () => {
        server.rev += 1;
        server.workbook = { ...server.workbook, version: 4, doc: next! };
        return emptyReply({ reload: true, rev: server.rev, version: 4 });
      },
    });
    const before = hook.result.current.value.doc;
    const made = newSheetTab(before);
    next = addTab(before, made);
    act(() => {
      hook.result.current.edit(c => ({ ...c, doc: addTab(c.doc, made) }));
    });
    await waitFor(() => expect(gets()).toBe(1));
    await waitFor(() => expect(hook.result.current.value.doc.tabs).toHaveLength(3));
    expect(hook.result.current.unsavedCopies).toEqual([]);
    expect(hook.result.current.status).toBe("saved");
  });

  it("a refused document op reads the server's document back, undoing the optimistic change", async () => {
    const { hook } = mount({
      onDocOps: async () => {
        throw new Error("refused");
      },
    });
    const before = hook.result.current.value.doc;
    const made = newSheetTab(before);
    act(() => {
      hook.result.current.edit(c => ({ ...c, doc: addTab(c.doc, made) }));
    });
    expect(hook.result.current.value.doc.tabs).toHaveLength(3);
    await waitFor(() => expect(gets()).toBe(1));
    await waitFor(() => expect(hook.result.current.value.doc.tabs).toHaveLength(2));
    expect(hook.result.current.unsavedCopies).toEqual([]);
  });

  it("with co-editing off the document history is unchanged: one edit is one step", async () => {
    const { hook } = mount({ coedit: false });
    const before = hook.result.current.value.doc;
    const made = newSheetTab(before);
    act(() => {
      hook.result.current.edit(c => ({ ...c, doc: addTab(c.doc, made) }));
    });
    expect(hook.result.current.canUndo).toBe(true);
    act(() => {
      hook.result.current.undo();
    });
    expect(hook.result.current.value.doc.tabs).toHaveLength(2);
  });
});
