import { useMemo } from "react";
import { act, renderHook, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { FakeSheetsServer, WS } from "@/components/sheets/grid/__tests__/fakeSheetsServer";
import { SheetCellSource } from "../grid/sheet/SheetCellSource";
import { useSheetOps } from "../grid/sheet/useSheetOps";
import { useWorkbookEditor } from "../doc/useWorkbookEditor";
import type { CellOp, SheetSnapshot } from "../grid/sheet/types";

const snap = (): SheetSnapshot => ({ rows: 100, cols: 26, cells: [], styles: [{ id: 0, num_fmt: null, b: false, i: false, u: false, h: null }], col_widths: {}, row_heights: {}, frozen: { rows: 0, columns: 0 }, truncated: false, merges: [] });
const set = (r: number, c: number, input: string): CellOp => ({ op: "set", r, c, input });

let server: FakeSheetsServer;
beforeEach(() => {
  server = new FakeSheetsServer();
  server.strictCellRev = true;
  server.installFetch(vi.stubGlobal);
});
afterEach(() => vi.unstubAllGlobals());

function mount(onReload = vi.fn()) {
  return renderHook(() => {
    const editor = useWorkbookEditor({ ws: WS, workbook: server.workbook, canWrite: true, etag: '"3"' });
    const source = useMemo(() => new SheetCellSource(snap(), { tab: "Sheet 1" }), []);
    const ops = useSheetOps({
      ws: WS,
      workbookId: server.workbook.id,
      tab: "Sheet 1",
      session: "s1",
      rev: editor.currentRev(),
      source,
      currentRev: editor.currentRev,
      onRev: editor.adoptRev,
      onConflict: editor.noteConflict,
      reloadWorkbook: editor.reload,
      refreshRev: editor.refreshRev,
      exclusive: editor.exclusive,
      onReload,
    });
    return { editor, ops };
  });
}
describe("a cell-ops 409 and Reload", () => {
  it("a 409 does not move the token a document save sends: the workbook is in conflict, and Reload adopts the new revision with the document", async () => {
    const onReload = vi.fn();
    const r = mount(onReload);
    server.rev = 9; // written from elsewhere (their document change)
    await act(async () => { await r.result.current.ops.submit([set(0, 0, "a")]); });
    expect(r.result.current.ops.problem?.kind).toBe("conflict");
    expect(server.sheetOps.map(o => o.ifMatch)).toEqual(["3"]);
    expect(r.result.current.editor.currentRev()).toBe(3);
    expect(r.result.current.editor.status).toBe("conflict");

    // QA's scenario: my stale local document must not overwrite theirs.
    act(() => r.result.current.editor.edit(c => ({ ...c, name: "mine" }), { now: true }));
    await new Promise(res => setTimeout(res, 100));
    expect(server.puts).toHaveLength(0);
    expect(r.result.current.editor.status).toBe("conflict");

    await act(async () => { r.result.current.ops.reload(); });
    await waitFor(() => expect(onReload).toHaveBeenCalledTimes(1));
    expect(r.result.current.ops.problem).toBeNull();
    expect(r.result.current.editor.currentRev()).toBe(9);
    expect(r.result.current.editor.status).toBe("saved");
    expect(r.result.current.editor.unsavedCopies).toHaveLength(1);

    await act(async () => { await r.result.current.ops.submit([set(0, 0, "b")]); });
    expect(server.sheetOps.map(o => o.ifMatch)).toEqual(["3", "9"]);
    expect(r.result.current.ops.problem).toBeNull();
    expect(server.rev).toBe(10);
  });

  it("Reload re-reads the ETag from the server even when the 409 body carried no revision", async () => {
    const r = mount();
    server.rev = 12;
    server.sheetOpsOverride409WithoutVersion = true;
    await act(async () => { await r.result.current.ops.submit([set(0, 0, "a")]); });
    expect(r.result.current.editor.currentRev()).toBe(3);
    await act(async () => { r.result.current.ops.reload(); });
    await waitFor(() => expect(r.result.current.editor.currentRev()).toBe(12));
    server.sheetOpsOverride409WithoutVersion = false;
    await act(async () => { await r.result.current.ops.submit([set(0, 0, "b")]); });
    expect(server.sheetOps.at(-1)!.ifMatch).toBe("12");
  });
});

describe("autosave and cell ops take turns", () => {
  it("a cell op sent while the autosave PUT is in flight waits for it and sends the revision the save left", async () => {
    const r = mount();
    let release!: () => void;
    const held = new Promise<void>(res => { release = res; });
    server.delay = method => (method === "PUT" ? held : null);
    act(() => r.result.current.editor.edit(c => ({ ...c, name: "A" }), { now: true }));
    await waitFor(() => expect(server.puts).toHaveLength(1));
    let submitted!: Promise<void>;
    act(() => { submitted = r.result.current.ops.submit([set(0, 0, "x")]); });
    await new Promise(res => setTimeout(res, 50));
    expect(server.sheetOps).toHaveLength(0);
    release();
    await act(async () => { await submitted; });
    expect(server.sheetOps.map(o => o.ifMatch)).toEqual(["4"]);
    expect(r.result.current.ops.problem).toBeNull();
  });
});
