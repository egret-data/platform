import { act, renderHook, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { SheetTab, WorkbookDoc } from "@/api/generated/model";
import { FakeSheetsServer, TAB, WS } from "@/components/sheets/grid/__tests__/fakeSheetsServer";
import { useWorkbookEditor } from "../doc/useWorkbookEditor";

let server: FakeSheetsServer;

const sheetTab = (key: string, name: string): SheetTab => ({ key, name, kind: "sheet" }) as SheetTab;
const withTabs = (doc: WorkbookDoc, f: (tabs: SheetTab[]) => SheetTab[]): WorkbookDoc => ({ ...doc, tabs: f([...(doc.tabs ?? [])]) });
const rename = (doc: WorkbookDoc, key: string, name: string): WorkbookDoc => withTabs(doc, tabs => tabs.map(t => (t.key === key ? { ...t, name } : t)));
const names = (doc: WorkbookDoc) => (doc.tabs ?? []).map(t => `${t.key}=${t.name}`);

function mount() {
  server.installFetch(vi.stubGlobal);
  return renderHook(() => useWorkbookEditor({ ws: WS, workbook: server.workbook, canWrite: true, etag: '"3"' }));
}

beforeEach(() => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  server = new FakeSheetsServer();
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

/** I add a tab; before it saves, someone else adds their own tab and renames the first. Reload, then Apply. */
async function loseAConflict(r: ReturnType<typeof mount>, mineDoc: (d: WorkbookDoc) => WorkbookDoc) {
  const theirs = rename(withTabs(server.workbook.doc, tabs => [...tabs, sheetTab("theirs", "Their tab")]), TAB, "Orders (renamed by Lan)");
  act(() => r.result.current.edit(c => ({ ...c, doc: mineDoc(c.doc) }), { now: true }));
  server.workbook = { ...server.workbook, doc: theirs, version: 4 };
  server.rev = 9;
  await act(async () => { await vi.advanceTimersByTimeAsync(10); });
  await waitFor(() => expect(r.result.current.status).toBe("conflict"));
  await act(async () => { await r.result.current.reload(); });
  await waitFor(() => expect(r.result.current.unsavedCopies).toHaveLength(1));
}

describe("applyCopy merges, it does not replay (S5 §5.4)", () => {
  it("keeps the other person's new tab and rename and adds mine", async () => {
    const r = mount();
    await loseAConflict(r, d => withTabs(d, tabs => [...tabs, sheetTab("mine", "My tab")]));
    expect(names(r.result.current.value.doc)).toEqual([`${TAB}=Orders (renamed by Lan)`, "theirs=Their tab"]);
    act(() => r.result.current.applyCopy(r.result.current.unsavedCopies[0]!.id));
    expect(names(r.result.current.value.doc).sort()).toEqual([`${TAB}=Orders (renamed by Lan)`, "mine=My tab", "theirs=Their tab"].sort());
  });

  it("a name only I changed is mine; one we both changed stays theirs", async () => {
    const r = mount();
    await loseAConflict(r, d => rename(d, TAB, "Orders (mine)"));
    act(() => r.result.current.applyCopy(r.result.current.unsavedCopies[0]!.id));
    expect(names(r.result.current.value.doc)).toContain(`${TAB}=Orders (renamed by Lan)`);
    expect(names(r.result.current.value.doc)).toContain("theirs=Their tab");
  });

  it("a title only I changed is kept", async () => {
    const r = mount();
    const theirs = withTabs(server.workbook.doc, tabs => [...tabs, sheetTab("theirs", "Their tab")]);
    act(() => r.result.current.edit(c => ({ ...c, name: "My title" }), { now: true }));
    server.workbook = { ...server.workbook, doc: theirs, version: 4 };
    server.rev = 9;
    await act(async () => { await vi.advanceTimersByTimeAsync(10); });
    await waitFor(() => expect(r.result.current.status).toBe("conflict"));
    await act(async () => { await r.result.current.reload(); });
    act(() => r.result.current.applyCopy(r.result.current.unsavedCopies[0]!.id));
    expect(r.result.current.value.name).toBe("My title");
    expect(names(r.result.current.value.doc)).toContain("theirs=Their tab");
  });

  it("tells what could not be merged, in the banner's words, and nothing when all merged", async () => {
    const r = mount();
    await loseAConflict(r, d => withTabs(d, tabs => [...tabs, sheetTab("theirs", "Mine, same key")]));
    expect(r.result.current.mergeNotice).toEqual([]);
    act(() => r.result.current.applyCopy(r.result.current.unsavedCopies[0]!.id));
    const lines = r.result.current.mergeNotice;
    expect(lines.length).toBeGreaterThan(0);
    expect(lines.join(" ")).toContain("Mine, same key");
    expect(names(r.result.current.value.doc).some(n => n.endsWith("=Mine, same key"))).toBe(true);
    act(() => r.result.current.dismissMergeNotice());
    expect(r.result.current.mergeNotice).toEqual([]);
  });

  it("a merge with no conflict leaves the notice empty", async () => {
    const r = mount();
    await loseAConflict(r, d => withTabs(d, tabs => [...tabs, sheetTab("mine", "My tab")]));
    act(() => r.result.current.applyCopy(r.result.current.unsavedCopies[0]!.id));
    expect(r.result.current.mergeNotice).toEqual([]);
  });
});
