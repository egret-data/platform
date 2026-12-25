import { act, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { FUNCTIONS } from "../../formula/fixtures";
import { OPEN_GATE, type LeaseGate } from "../../collab/gate";
import type { SheetGridApi } from "../../shell/gridApi";
import { SheetCellSource } from "./SheetCellSource";
import type { CellOp, SheetSnapshot } from "./types";
import type { SheetOps } from "./useSheetOps";

vi.mock("@glide-grid", async importOriginal => {
  const real = await importOriginal<typeof import("@glide-grid")>();
  return { ...real, DataEditor: () => null };
});

import { SheetTabGrid } from "./SheetTabGrid";

const snapshot: SheetSnapshot = {
  rows: 10,
  cols: 5,
  cells: [],
  styles: [{ id: 0, num_fmt: null, b: false, i: false, u: false, h: null }],
  col_widths: {},
  row_heights: {},
  frozen: { rows: 0, columns: 0 },
  merges: [],
  truncated: false,
};

beforeEach(() => {
  vi.stubGlobal(
    "ResizeObserver",
    class {
      constructor(private readonly cb: ResizeObserverCallback) {}
      observe(target: Element) {
        this.cb([{ target, contentRect: { width: 900, height: 400 } } as ResizeObserverEntry], this as unknown as ResizeObserver);
      }
      unobserve() {}
      disconnect() {}
    },
  );
});
afterEach(() => vi.unstubAllGlobals());

function mount(gate: LeaseGate, canWrite = true) {
  const submit = vi.fn(async (_ops: CellOp[]) => {});
  const ops = { submit, problem: null, unsavedCopy: null, pending: 0, canUndo: false, canRedo: false } as unknown as SheetOps;
  const apis: SheetGridApi[] = [];
  const source = new SheetCellSource(snapshot, { tab: "Sheet 1" });
  render(<SheetTabGrid ws="ws" workbookId="wb1" source={source} ops={ops} tab="Sheet 1" mode="light" canWrite={canWrite} gate={gate} functions={FUNCTIONS} onApi={api => api && apis.push(api)} />);
  return { submit, api: () => apis[apis.length - 1]! };
}

/** Every write the grid hands to the toolbar, the menus and the keys. */
function writeAll(api: SheetGridApi) {
  api.format({ b: true });
  api.format({ fill: "#ffff00" });
  api.clear("formats");
  api.borders("all", { color: "#000000", style: "thin" });
  api.merge("all");
  api.unmerge();
  api.armPaint(false);
}

describe("SheetTabGrid: every write of the grid (format, clear format, borders, merge, unmerge, paint format) needs the lease", () => {
  it("sends each of them while this tab may write, and arms the paint format", () => {
    const { submit, api } = mount(OPEN_GATE);
    act(() => writeAll(api()));
    expect(submit.mock.calls.map(c => c[0]![0]!.op)).toEqual(["format", "format", "clear", "borders", "merge", "unmerge"]);
    expect(api().paint).toBe("once");
  });

  it("sends nothing and arms nothing for a reader", () => {
    const { submit, api } = mount(OPEN_GATE, false);
    act(() => writeAll(api()));
    expect(submit).not.toHaveBeenCalled();
    expect(api().paint).toBe("off");
  });

  it("sends nothing and arms nothing while someone else holds the lease, even when the toolbar was rendered before that", () => {
    let blocked = false;
    const gate: LeaseGate = { ...OPEN_GATE, blocked: () => blocked, refusal: () => "Someone else is editing this workbook." };
    const { submit, api } = mount(gate);
    const stale = api();
    blocked = true;
    act(() => writeAll(stale));
    expect(submit).not.toHaveBeenCalled();
    expect(api().paint).toBe("off");
  });
});

describe("SheetTabGrid: the clipboard while an object over the cells has the focus", () => {
  it("a paste or cut in a table does not touch the cells selected under it; one on the grid does", async () => {
    const submit = vi.fn(async (_ops: CellOp[]) => {});
    const ops = { submit, problem: null, unsavedCopy: null, pending: 0, canUndo: false, canRedo: false } as unknown as SheetOps;
    const source = new SheetCellSource(snapshot, { tab: "Sheet 1" });
    render(
      <SheetTabGrid ws="ws" workbookId="wb1" source={source} ops={ops} tab="Sheet 1" mode="light" canWrite functions={FUNCTIONS} initialCell={{ row: 1, col: 1 }}
        objectLayer={() => <><div data-object-id="o1"><button type="button">in the table</button></div><button type="button">on the grid</button></>} />,
    );
    const paste = async (name: string) => {
      screen.getByRole("button", { name }).focus();
      const event = new Event("paste", { bubbles: true, cancelable: true });
      Object.assign(event, { clipboardData: { getData: (t: string) => (t === "text/plain" ? "a\tb" : "") } });
      await act(async () => void window.dispatchEvent(event));
    };
    await paste("in the table");
    expect(submit).not.toHaveBeenCalled();
    await paste("on the grid");
    expect(submit).toHaveBeenCalledTimes(1);
  });
});
