import { act, fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { FUNCTIONS } from "../../formula/fixtures";
import { SheetCellSource } from "./SheetCellSource";
import { ApiError } from "@/api/client";
import { SheetTabGrid } from "./SheetTabGrid";
import type { SheetGridApi } from "../../shell/gridApi";
import type { CellOp, CellRange, SheetSnapshot } from "./types";
import type { SheetOps } from "./useSheetOps";

const snapshot: SheetSnapshot = {
  rows: 100,
  cols: 26,
  cells: [],
  styles: [{ id: 0, num_fmt: null, b: false, i: false, u: false, h: null }],
  col_widths: {},
  row_heights: {},
  frozen: { rows: 0, columns: 0 },
  truncated: false, merges: [],
};

function fakeOps(): SheetOps & { submit: ReturnType<typeof vi.fn> } {
  return {
    submit: vi.fn(async (_ops: CellOp[]) => {}),
    undo: vi.fn(async () => {}),
    redo: vi.fn(async () => {}),
    canUndo: false,
    canRedo: false,
    pending: 0,
    problem: null,
    unsavedCopy: null,
    reload: vi.fn(),
    dismissProblem: vi.fn(),
    dismissUnsavedCopy: vi.fn(),
  } as unknown as SheetOps & { submit: ReturnType<typeof vi.fn> };
}

let restore: (() => void) | undefined;
let gridApi: SheetGridApi | null = null;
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
  const original = HTMLElement.prototype.getBoundingClientRect;
  HTMLElement.prototype.getBoundingClientRect = function rect() {
    return { x: 0, y: 0, left: 0, top: 0, right: 900, bottom: 400, width: 900, height: 400, toJSON: () => ({}) } as DOMRect;
  };
  Element.prototype.scrollTo = vi.fn() as unknown as typeof Element.prototype.scrollTo;
  restore = () => {
    HTMLElement.prototype.getBoundingClientRect = original;
  };
});
afterEach(async () => {
  // glide debounces its focus state by 5 ms; let that timer fire while the environment still exists.
  await act(async () => void (await new Promise(resolve => setTimeout(resolve, 20))));
  restore?.();
  vi.unstubAllGlobals();
  delete (Element.prototype as { scrollTo?: unknown }).scrollTo;
});

async function mount(snap: SheetSnapshot = snapshot, opsOver: Partial<SheetOps> = {}, readCells?: ConstructorParameters<typeof SheetCellSource>[1]["readCells"], onRange?: (r: CellRange | null) => void, initialCell = { row: 4, col: 2 }) {
  const source = new SheetCellSource(snap, { tab: "Sheet 1", readCells });
  const ops = { ...fakeOps(), ...opsOver } as ReturnType<typeof fakeOps>;
  const utils = render(<SheetTabGrid ws="ws" workbookId="wb1" source={source} ops={ops} tab="Sheet 1" mode="light" canWrite functions={FUNCTIONS} initialCell={initialCell} onRange={onRange} onApi={api => (gridApi = api)} />);
  const canvas = await vi.waitFor(() => {
    const el = utils.container.querySelector<HTMLCanvasElement>("canvas[data-testid='data-grid-canvas']");
    expect(el).not.toBeNull();
    return el!;
  });
  return { source, ops, canvas };
}

const press = (canvas: HTMLElement, key: string) => fireEvent.keyDown(canvas, { key, keyCode: key.length === 1 ? key.toUpperCase().charCodeAt(0) : undefined });

describe("SheetTabGrid: typing runs through the real handlers", () => {
  it("Tab-Tab-Enter returns to the column the run began in (start at row 4, column 2)", async () => {
    const { ops, canvas } = await mount();
    const u = userEvent.setup();
    const typeAndCommit = async (text: string, key: "Tab" | "Enter") => {
      press(canvas, text);
      const box = await screen.findByRole("textbox", { name: "Formula" });
      await act(async () => {
        await u.keyboard(`{${key}}`);
      });
      void box;
    };
    await typeAndCommit("a", "Tab");
    await typeAndCommit("b", "Tab");
    await typeAndCommit("c", "Enter");
    await typeAndCommit("z", "Enter");
    const sent = ops.submit.mock.calls.map(call => (call[0] as CellOp[])[0]);
    expect(sent).toEqual([
      { op: "set", r: 4, c: 2, input: "a" },
      { op: "set", r: 4, c: 3, input: "b" },
      { op: "set", r: 4, c: 4, input: "c" },
      { op: "set", r: 5, c: 2, input: "z" },
    ]);
  });
});

describe("SheetTabGrid: the cell editor keeps focus", () => {
  it("takes focus back when the grid grabs it late, however late, and lets a press on the grid take it", async () => {
    const { canvas } = await mount();
    press(canvas, "a");
    const box = await screen.findByRole("textbox", { name: "Formula" });
    await vi.waitFor(() => expect(box).toHaveFocus());
    // The grid's own delayed focus call, long after the editor opened.
    await act(async () => void (await new Promise(resolve => setTimeout(resolve, 600))));
    act(() => canvas.focus());
    expect(box).toHaveFocus();
    // A press on the grid is the user leaving the editor: focus is not pulled back.
    fireEvent.pointerDown(canvas);
    act(() => canvas.focus());
    expect(box).not.toHaveFocus();
  });
});

describe("SheetTabGrid: a press on another cell while a cell is being edited", () => {
  const clickCell = async (canvas: HTMLElement, row: number, col: number) => {
    const at = { clientX: 46 + col * 100 + 30, clientY: 24 + row * 21 + 10, button: 0, bubbles: true };
    await act(async () => {
      // As mouse events: jsdom has no PointerEvent that carries a position.
      for (const type of ["pointerdown", "mousedown", "pointerup", "mouseup", "click"]) fireEvent(canvas, new MouseEvent(type, at));
      await new Promise(resolve => setTimeout(resolve, 60));
    });
  };
  const draft = async (canvas: HTMLElement, text: string) => {
    press(canvas, text[0]!);
    const box = await screen.findByRole("textbox", { name: "Formula" });
    await userEvent.type(box, text.slice(1));
    expect(box).toHaveValue(text);
    return box;
  };

  it("saves the draft in its own cell, selects the pressed cell, and the next key starts there", async () => {
    const { ops, canvas } = await mount();
    await draft(canvas, "note");
    await clickCell(canvas, 9, 6);
    expect(screen.queryByRole("textbox", { name: "Formula" })).toBeNull();
    expect(ops.submit.mock.calls.map(c => c[0])).toEqual([[{ op: "set", r: 4, c: 2, input: "note" }]]);
    // jsdom lays out no columns, so every press lands on A1; the e2e test presses a distant cell.
    expect(screen.getByRole("textbox", { name: "Name box" })).toHaveValue("A1");
    const next = await draft(canvas, "nx");
    fireEvent.keyDown(next, { key: "Enter" });
    expect(ops.submit.mock.calls.at(-1)![0]).toEqual([{ op: "set", r: 0, c: 0, input: "nx" }]);
  });

  it("a finished formula is saved the same way", async () => {
    const { ops, canvas } = await mount();
    await draft(canvas, "=1+2");
    await clickCell(canvas, 9, 6);
    expect(ops.submit.mock.calls.map(c => c[0])).toEqual([[{ op: "set", r: 4, c: 2, input: "=1+2" }]]);
  });

  it("a formula that still waits for a reference stays open, keeps the focus and its cell, and sends nothing", async () => {
    const { ops, canvas } = await mount();
    const box = await draft(canvas, "=1+");
    await clickCell(canvas, 9, 6);
    expect(screen.getByRole("textbox", { name: "Name box" })).toHaveValue("C5");
    expect(box).toHaveFocus();
    await userEvent.keyboard("2");
    expect(box).toHaveValue("=1+2");
    expect(ops.submit).not.toHaveBeenCalled();
  });
});

describe("SheetTabGrid: Ctrl+Enter and Alt+Enter in the cell editor", () => {
  it("Ctrl+Enter fills the selection with the typed input as one set_all and closes the editor", async () => {
    const { ops, canvas } = await mount();
    press(canvas, "a");
    const box = await screen.findByRole("textbox", { name: "Formula" });
    fireEvent.keyDown(box, { key: "Enter", ctrlKey: true });
    expect(ops.submit).toHaveBeenCalledWith([{ op: "set_all", range: { r0: 4, c0: 2, r1: 4, c1: 2 }, input: "a" }]);
    expect(screen.queryByRole("textbox", { name: "Formula" })).toBeNull();
  });
});

describe("SheetTabGrid: states the user must see", () => {
  it("shows the ops problem with Reload", async () => {
    await mount(snapshot, { problem: { kind: "conflict", message: "changed", unsent: [] } });
    expect(screen.getByRole("alert")).toHaveTextContent(/changed by someone else/i);
    expect(screen.getByRole("button", { name: "Reload" })).toBeVisible();
  });

  it("does not swallow a failed read: it says so and offers Retry", async () => {
    const readCells = vi.fn().mockRejectedValueOnce(new ApiError(503, "raw", "sheet_eval_timeout")).mockResolvedValue([]);
    await mount({ ...snapshot, rows: 100_000, truncated: true, cells: [{ r: 0, c: 0, i: "a", v: { t: "s", v: "a" }, f: null, s: 0 }] }, {}, readCells);
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent(/took too long/i);
    await userEvent.click(screen.getByRole("button", { name: "Retry" }));
    await vi.waitFor(() => expect(readCells.mock.calls.length).toBeGreaterThan(1));
  });

  it("draws a divider under the frozen rows", async () => {
    await mount({ ...snapshot, frozen: { rows: 2, columns: 0 } });
    const line = document.querySelector<HTMLElement>('[data-name="frozen-rows-divider"]');
    expect(line).not.toBeNull();
    expect(line!.style.top).toBe(`${24 + 2 * 21 - 1}px`);
  });

  it("shows the message of the active error cell", async () => {
    await mount({ ...snapshot, cells: [{ r: 4, c: 2, i: "=1/0", v: { t: "e", v: "#DIV/0!", m: "Division by zero" }, f: null, s: 0 }] });
    expect(screen.getByRole("status")).toHaveTextContent("#DIV/0! Division by zero");
  });

  it("passes a server sentence through as-is: #REF! from a masked source reads \"You do not have access to …\"", async () => {
    const sentence = "You do not have access to ice.sales.orders. Ask a workspace admin for access.";
    await mount({ ...snapshot, cells: [{ r: 4, c: 2, i: "=Orders!A1", v: { t: "e", v: "#REF!", m: sentence }, f: null, s: 0 }] });
    expect(screen.getByRole("status")).toHaveTextContent(`#REF! ${sentence}`);
  });
});

describe("SheetTabGrid: formula bar and format handle", () => {
  const withCell: SheetSnapshot = { ...snapshot, cells: [{ r: 4, c: 2, i: "=1+2", v: 3, f: "=1+2", s: 0, t: "n" } as unknown as SheetSnapshot["cells"][number]] };

  it("shows the active cell's address and input, and Enter on a changed input sets that cell", async () => {
    const { ops } = await mount(withCell);
    expect(screen.getByRole("textbox", { name: "Name box" })).toHaveValue("C5");
    const bar = screen.getByRole("textbox", { name: "Formula bar" }) as HTMLTextAreaElement;
    expect(bar.value).toBe("=1+2");
    fireEvent.change(bar, { target: { value: "=1+3" } });
    fireEvent.keyDown(bar, { key: "Enter" });
    expect(ops.submit).toHaveBeenCalledWith([{ op: "set", r: 4, c: 2, input: "=1+3" }]);
  });

  it("Enter on an unchanged input sends nothing", async () => {
    const { ops } = await mount(withCell);
    fireEvent.keyDown(screen.getByRole("textbox", { name: "Formula bar" }), { key: "Enter" });
    expect(ops.submit).not.toHaveBeenCalled();
  });

  it("the grid's format handle (the shell's menu and toolbar use it) formats the selection and sends clear ops", async () => {
    const { ops } = await mount();
    const at = { r0: 4, c0: 2, r1: 4, c1: 2 };
    await act(async () => gridApi!.format({ b: true }));
    expect(ops.submit).toHaveBeenLastCalledWith([{ op: "format", range: at, style: { b: true } }]);
    await act(async () => gridApi!.clear("formats"));
    expect(ops.submit).toHaveBeenLastCalledWith([{ op: "clear", range: at, what: "formats" }]);
    await act(async () => gridApi!.clear("all"));
    expect(ops.submit).toHaveBeenLastCalledWith([{ op: "clear", range: at, what: "all" }]);
  });

  it("the handle reports the active cell's style and that the grid can write", async () => {
    await mount();
    expect(gridApi).toMatchObject({ canWrite: true, style: { b: false, i: false, u: false, h: null, num_fmt: null } });
  });
});

describe("SheetTabGrid: the active cell is announced", () => {
  const live = () => document.querySelector("[data-name='active-cell-live']")!;

  it("says the address and the value, politely, and not through a status role", async () => {
    await mount({ ...snapshot, cells: [{ r: 4, c: 2, i: "1200", v: { t: "n", v: "1200" }, f: null, s: 0 }] });
    await vi.waitFor(() => expect(live()).toHaveTextContent("C5, 1200"));
    expect(live()).toHaveAttribute("aria-live", "polite");
    expect(live()).not.toHaveAttribute("role");
  });

  it("waits for the cursor to rest: a quick run of jumps is announced once, at the last cell", async () => {
    await mount();
    await vi.waitFor(() => expect(live()).toHaveTextContent("C5,"));
    const heard: string[] = [];
    const observer = new MutationObserver(() => heard.push(live().textContent ?? ""));
    observer.observe(live(), { childList: true, characterData: true, subtree: true });
    const box = screen.getByRole("textbox", { name: "Name box" });
    // Three jumps 30 ms apart, each inside the 150 ms rest of the one before.
    for (const target of ["A1", "B2", "D9"]) {
      await act(async () => {
        fireEvent.focus(box);
        fireEvent.change(box, { target: { value: target } });
        fireEvent.keyDown(box, { key: "Enter" });
        await new Promise(resolve => setTimeout(resolve, 30));
      });
    }
    await vi.waitFor(() => expect(live()).toHaveTextContent("D9,"));
    observer.disconnect();
    expect(heard).toEqual(["D9, "]);
  });
});

describe("SheetTabGrid: the name box", () => {
  async function typeInBox(text: string) {
    const u = userEvent.setup();
    const box = screen.getByRole("textbox", { name: "Name box" });
    await u.click(box);
    await u.keyboard("{Control>}a{/Control}");
    await u.keyboard(`${text}{Enter}`);
    return box;
  }

  it("a typed cell selects it, shows it, and puts focus back on the grid", async () => {
    const seen: (CellRange | null)[] = [];
    const { canvas } = await mount(snapshot, {}, undefined, r => seen.push(r));
    const box = await typeInBox("C9");
    await vi.waitFor(() => expect(seen.at(-1)).toEqual({ r0: 8, c0: 2, r1: 8, c1: 2 }));
    expect(box).toHaveValue("C9");
    expect(canvas.ownerDocument.activeElement).not.toBe(box);
  });

  it("a typed range selects all of it and shows it top-left first", async () => {
    const seen: (CellRange | null)[] = [];
    await mount(snapshot, {}, undefined, r => seen.push(r));
    const box = await typeInBox("D4:B2");
    await vi.waitFor(() => expect(seen.at(-1)).toEqual({ r0: 1, c0: 1, r1: 3, c1: 3 }));
    expect(box).toHaveValue("B2:D4");
  });

  it("an address past the sheet's last column is refused and nothing moves", async () => {
    const seen: (CellRange | null)[] = [];
    await mount(snapshot, {}, undefined, r => seen.push(r));
    const box = await typeInBox("AB1");
    expect(box).toHaveAttribute("aria-invalid", "true");
    expect(seen.at(-1)).toEqual({ r0: 4, c0: 2, r1: 4, c1: 2 });
  });

  it("a read-only grid still navigates", async () => {
    const seen: (CellRange | null)[] = [];
    const source = new SheetCellSource(snapshot, { tab: "Sheet 1" });
    render(<SheetTabGrid ws="ws" workbookId="wb1" source={source} ops={fakeOps()} tab="Sheet 1" mode="light" canWrite={false} functions={FUNCTIONS} initialCell={{ row: 4, col: 2 }} onRange={r => seen.push(r)} />);
    await typeInBox("A2");
    await vi.waitFor(() => expect(seen.at(-1)).toEqual({ r0: 1, c0: 0, r1: 1, c1: 0 }));
  });

  it("another tab's name or address goes to the workbook, not to this grid", async () => {
    const jumps: unknown[] = [];
    const source = new SheetCellSource(snapshot, { tab: "Sheet 1" });
    render(<SheetTabGrid ws="ws" workbookId="wb1" source={source} ops={fakeOps()} tab="Sheet 1" mode="light" canWrite functions={FUNCTIONS} initialCell={{ row: 4, col: 2 }} tabNames={["Sheet 1", "Orders"]} onJumpTab={j => jumps.push(j)} />);
    await typeInBox("Orders");
    await typeInBox("Orders!B3");
    expect(jumps).toEqual([{ kind: "tab", tab: "Orders" }, { kind: "cell", tab: "Orders", r: 2, c: 1 }]);
  });

  it("a jump that arrived with the tab is applied once", async () => {
    const seen: (CellRange | null)[] = [];
    const source = new SheetCellSource(snapshot, { tab: "Sheet 1" });
    render(<SheetTabGrid ws="ws" workbookId="wb1" source={source} ops={fakeOps()} tab="Sheet 1" mode="light" canWrite functions={FUNCTIONS} onRange={r => seen.push(r)} jumpRequest={{ seq: 1, r0: 6, c0: 3, r1: 6, c1: 3 }} />);
    await vi.waitFor(() => expect(seen.at(-1)).toEqual({ r0: 6, c0: 3, r1: 6, c1: 3 }));
  });
});

describe("SheetTabGrid: the selected range is reported for Insert > Chart", () => {
  it("reports the selection on mount and again when it grows with Shift+Arrow", async () => {
    const seen: (CellRange | null)[] = [];
    const { canvas } = await mount(snapshot, {}, undefined, r => seen.push(r));
    expect(seen.at(-1)).toEqual({ r0: 4, c0: 2, r1: 4, c1: 2 });
    fireEvent.keyDown(canvas, { key: "ArrowDown", shiftKey: true });
    await vi.waitFor(() => expect(seen.at(-1)).toEqual({ r0: 4, c0: 2, r1: 5, c1: 2 }));
  });
});

describe("SheetTabGrid: merged cells", () => {
  const merged: SheetSnapshot = { ...snapshot, merges: [{ r0: 1, c0: 1, r1: 3, c1: 3 }] };

  it("ArrowRight from A3 selects B2:D4, and the next ArrowRight leaves it for E2", async () => {
    const seen: (CellRange | null)[] = [];
    const { canvas } = await mount(merged, {}, undefined, r => seen.push(r), { row: 2, col: 0 });
    press(canvas, "ArrowRight");
    await vi.waitFor(() => expect(seen.at(-1)).toEqual({ r0: 1, c0: 1, r1: 3, c1: 3 }));
    press(canvas, "ArrowRight");
    await vi.waitFor(() => expect(seen.at(-1)).toEqual({ r0: 1, c0: 4, r1: 1, c1: 4 }));
  });

  it.each([1, 3])("ArrowUp from row 2, column %i selects the whole banner A1:F1, not just column A", async col => {
    const banner: SheetSnapshot = { ...snapshot, merges: [{ r0: 0, c0: 0, r1: 0, c1: 5 }] };
    const seen: (CellRange | null)[] = [];
    const { canvas } = await mount(banner, {}, undefined, r => seen.push(r), { row: 1, col });
    press(canvas, "ArrowUp");
    await vi.waitFor(() => expect(seen.at(-1)).toEqual({ r0: 0, c0: 0, r1: 0, c1: 5 }));
  });

  it("Shift+ArrowUp from B2 extends to include the whole banner A1:F1", async () => {
    const banner: SheetSnapshot = { ...snapshot, merges: [{ r0: 0, c0: 0, r1: 0, c1: 5 }] };
    const seen: (CellRange | null)[] = [];
    const { canvas } = await mount(banner, {}, undefined, r => seen.push(r), { row: 1, col: 1 });
    fireEvent.keyDown(canvas, { key: "ArrowUp", shiftKey: true });
    await vi.waitFor(() => expect(seen.at(-1)).toEqual({ r0: 0, c0: 0, r1: 1, c1: 5 }));
  });

  it("Shift+ArrowRight from A3 into B2:D4 grows to hold the whole merge", async () => {
    const seen: (CellRange | null)[] = [];
    const { canvas } = await mount(merged, {}, undefined, r => seen.push(r), { row: 2, col: 0 });
    fireEvent.keyDown(canvas, { key: "ArrowRight", shiftKey: true });
    await vi.waitFor(() => expect(seen.at(-1)).toEqual({ r0: 1, c0: 0, r1: 3, c1: 3 }));
  });

  it("shows the merge's top-left in the name box when a hidden cell is active", async () => {
    const seen: (CellRange | null)[] = [];
    await mount(merged, {}, undefined, r => seen.push(r), { row: 2, col: 2 });
    await vi.waitFor(() => expect(seen.at(-1)).toEqual({ r0: 1, c0: 1, r1: 3, c1: 3 }));
    expect(screen.getByRole("textbox", { name: "Name box" })).toHaveValue("B2");
  });
});

describe("SheetTabGrid: a viewer's handle changes nothing", () => {
  it("format, clear, borders, merge, unmerge and paint format are no-ops when the grid is not writable", async () => {
    const source = new SheetCellSource(snapshot, { tab: "Sheet 1" });
    const ops = fakeOps();
    let api: SheetGridApi | null = null;
    render(<SheetTabGrid ws="ws" workbookId="wb1" source={source} ops={ops} tab="Sheet 1" mode="light" canWrite={false} functions={FUNCTIONS} initialCell={{ row: 4, col: 2 }} onApi={a => (api = a)} />);
    await vi.waitFor(() => expect(api).not.toBeNull());
    const handle = api as unknown as SheetGridApi;
    expect(handle.canWrite).toBe(false);
    act(() => {
      handle.format({ b: true, fill: "#ff0000" });
      handle.clear("all");
      handle.borders("outer", { style: "thin", color: "#000000" });
      handle.borders("none");
      handle.merge("all");
      handle.unmerge();
      handle.armPaint(true);
    });
    expect(ops.submit).not.toHaveBeenCalled();
    expect((api as unknown as SheetGridApi).paint).toBe("off");
  });
});

describe("SheetTabGrid: formatting through the handle", () => {
  const side = { style: "thin", color: "#000000" } as const;
  const sent = (ops: ReturnType<typeof fakeOps>) => ops.submit.mock.calls.map(call => call[0] as CellOp[]);

  it("Borders > Outer is one borders op for the selection", async () => {
    const { ops } = await mount();
    act(() => gridApi!.borders("outer", side));
    expect(sent(ops)).toEqual([[{ op: "borders", range: { r0: 4, c0: 2, r1: 4, c1: 2 }, preset: "outer", side }]]);
  });

  it("Borders > None sends no side, merge and unmerge send their ops", async () => {
    const { ops } = await mount();
    act(() => gridApi!.borders("none"));
    act(() => gridApi!.merge("all"));
    act(() => gridApi!.unmerge());
    const range = { r0: 4, c0: 2, r1: 4, c1: 2 };
    expect(sent(ops)).toEqual([[{ op: "borders", range, preset: "none" }], [{ op: "merge", range, mode: "all" }], [{ op: "unmerge", range }]]);
  });

  it("reports one cell, a merged selection, and whether merging would drop a value", async () => {
    const withValues: SheetSnapshot = {
      ...snapshot,
      merges: [{ r0: 8, c0: 0, r1: 9, c1: 0 }],
      cells: [{ r: 0, c: 0, i: "keep", v: { t: "s", v: "keep" }, f: null, s: 0 }, { r: 1, c: 1, i: "gone", v: { t: "s", v: "gone" }, f: null, s: 0 }],
    };
    await mount(withValues, {}, undefined, undefined, { row: 0, col: 0 });
    expect(gridApi!.selection).toMatchObject({ single: true, merged: false });
    const u = userEvent.setup();
    await u.click(screen.getByRole("textbox", { name: "Name box" }));
    await u.keyboard("{Control>}a{/Control}A1:B2{Enter}");
    await vi.waitFor(() => expect(gridApi!.selection.single).toBe(false));
    expect(gridApi!.selection.hiddenValues("all")).toBe(true);
    expect(gridApi!.selection.hiddenValues("vertical")).toBe(true);
    await u.click(screen.getByRole("textbox", { name: "Name box" }));
    await u.keyboard("{Control>}a{/Control}A9{Enter}");
    await vi.waitFor(() => expect(gridApi!.selection).toMatchObject({ single: true, merged: true }));
  });

  it("asks before merging when part of the range is not loaded (a truncated snapshot), but not for loaded empty cells", async () => {
    const cut: SheetSnapshot = { ...snapshot, truncated: true, cells: [{ r: 3, c: 0, i: "top", v: { t: "s", v: "top" }, f: null, s: 0 }] };
    await mount(cut, {}, undefined, undefined, { row: 0, col: 0 });
    const u = userEvent.setup();
    const select = async (address: string) => {
      await u.click(screen.getByRole("textbox", { name: "Name box" }));
      await u.keyboard("{Control>}a{/Control}");
      await u.keyboard(`${address}{Enter}`);
    };
    await select("A1:B3");
    await vi.waitFor(() => expect(gridApi!.selection.single).toBe(false));
    expect(gridApi!.selection.hiddenValues("all")).toBe(false);
    await select("A1:B60");
    await vi.waitFor(() => expect(gridApi!.selection.hiddenValues("all")).toBe(true));
    expect(gridApi!.selection.hiddenValues("horizontal")).toBe(true);
    expect(gridApi!.selection.hiddenValues("vertical")).toBe(true);
  });

  it("paint format armed sticky paints two selections with copy formats, and Esc disarms it", async () => {
    const { ops, canvas } = await mount();
    act(() => gridApi!.armPaint(true));
    await vi.waitFor(() => expect(gridApi!.paint).toBe("sticky"));
    const u = userEvent.setup();
    const jump = async (address: string) => {
      const box = screen.getByRole("textbox", { name: "Name box" });
      await u.click(box);
      await u.keyboard("{Control>}a{/Control}");
      await u.keyboard(`${address}{Enter}`);
      fireEvent.mouseUp(canvas);
    };
    await jump("C9");
    await jump("D9");
    const copies = sent(ops).flat().filter(op => op.op === "copy");
    expect(copies).toEqual([
      { op: "copy", src: { tab: "Sheet 1", range: { r0: 4, c0: 2, r1: 4, c1: 2 } }, dst: { r0: 8, c0: 2, r1: 8, c1: 2 }, mode: "formats" },
      { op: "copy", src: { tab: "Sheet 1", range: { r0: 4, c0: 2, r1: 4, c1: 2 } }, dst: { r0: 8, c0: 3, r1: 8, c1: 3 }, mode: "formats" },
    ]);
    press(canvas, "Escape");
    await vi.waitFor(() => expect(gridApi!.paint).toBe("off"));
    await jump("E9");
    expect(sent(ops).flat().filter(op => op.op === "copy")).toHaveLength(2);
  });

  it("paint format armed once disarms after one paint", async () => {
    const { ops, canvas } = await mount();
    act(() => gridApi!.armPaint(false));
    await vi.waitFor(() => expect(gridApi!.paint).toBe("once"));
    const u = userEvent.setup();
    await u.click(screen.getByRole("textbox", { name: "Name box" }));
    await u.keyboard("{Control>}a{/Control}");
    await u.keyboard("C9{Enter}");
    fireEvent.mouseUp(canvas);
    await vi.waitFor(() => expect(gridApi!.paint).toBe("off"));
    expect(sent(ops).flat().filter(op => op.op === "copy")).toHaveLength(1);
  });
});

describe("SheetTabGrid: Ctrl/Cmd+arrow goes to the edge of the data", () => {
  const cell = (r: number, c: number) => ({ r, c, i: "v", v: { t: "s" as const, v: "v" }, f: null, s: 0 });
  // Column C: rows 1-3 filled, 4-6 empty, 7-8 filled; nothing below. Row 2: C and D filled, then G.
  const data: SheetSnapshot = { ...snapshot, cells: [cell(1, 2), cell(2, 2), cell(3, 2), cell(7, 2), cell(8, 2), cell(2, 3), cell(2, 6)] };
  const ctrl = (canvas: HTMLElement, key: string, shiftKey = false) => fireEvent.keyDown(canvas, { key, ctrlKey: true, shiftKey });

  it("stops at the end of the block, then jumps the empty cells to the next block, then to the sheet's last row", async () => {
    const seen: (CellRange | null)[] = [];
    const { canvas } = await mount(data, {}, undefined, r => seen.push(r), { row: 1, col: 2 });
    ctrl(canvas, "ArrowDown");
    await vi.waitFor(() => expect(seen.at(-1)).toEqual({ r0: 3, c0: 2, r1: 3, c1: 2 }));
    ctrl(canvas, "ArrowDown");
    await vi.waitFor(() => expect(seen.at(-1)).toEqual({ r0: 7, c0: 2, r1: 7, c1: 2 }));
    ctrl(canvas, "ArrowDown");
    await vi.waitFor(() => expect(seen.at(-1)).toEqual({ r0: 8, c0: 2, r1: 8, c1: 2 }));
    ctrl(canvas, "ArrowDown");
    await vi.waitFor(() => expect(seen.at(-1)).toEqual({ r0: 99, c0: 2, r1: 99, c1: 2 }));
    ctrl(canvas, "ArrowUp");
    await vi.waitFor(() => expect(seen.at(-1)).toEqual({ r0: 8, c0: 2, r1: 8, c1: 2 }));
  });

  it("across a row: block end, next block, last column", async () => {
    const seen: (CellRange | null)[] = [];
    const { canvas } = await mount(data, {}, undefined, r => seen.push(r), { row: 2, col: 2 });
    ctrl(canvas, "ArrowRight");
    await vi.waitFor(() => expect(seen.at(-1)).toEqual({ r0: 2, c0: 3, r1: 2, c1: 3 }));
    ctrl(canvas, "ArrowRight");
    await vi.waitFor(() => expect(seen.at(-1)).toEqual({ r0: 2, c0: 6, r1: 2, c1: 6 }));
    ctrl(canvas, "ArrowRight");
    await vi.waitFor(() => expect(seen.at(-1)).toEqual({ r0: 2, c0: 25, r1: 2, c1: 25 }));
  });

  it("Shift extends the selection from where it started to the data's edge", async () => {
    const seen: (CellRange | null)[] = [];
    const { canvas } = await mount(data, {}, undefined, r => seen.push(r), { row: 1, col: 2 });
    ctrl(canvas, "ArrowDown", true);
    await vi.waitFor(() => expect(seen.at(-1)).toEqual({ r0: 1, c0: 2, r1: 3, c1: 2 }));
    ctrl(canvas, "ArrowDown", true);
    await vi.waitFor(() => expect(seen.at(-1)).toEqual({ r0: 1, c0: 2, r1: 7, c1: 2 }));
    // Sideways it reads the anchor's own row (row 1): nothing right of C there, so the last column.
    ctrl(canvas, "ArrowRight", true);
    await vi.waitFor(() => expect(seen.at(-1)).toEqual({ r0: 1, c0: 2, r1: 7, c1: 25 }));
    // Back left, the far side walks to the anchor row's next filled cell, C itself: the selection shrinks to column C.
    ctrl(canvas, "ArrowLeft", true);
    await vi.waitFor(() => expect(seen.at(-1)).toEqual({ r0: 1, c0: 2, r1: 7, c1: 2 }));
  });

  it("lands on a merge's top-left and Shift holds the whole merge", async () => {
    const merged: SheetSnapshot = { ...snapshot, cells: [cell(0, 1), cell(5, 1)], merges: [{ r0: 5, c0: 1, r1: 6, c1: 3 }] };
    const seen: (CellRange | null)[] = [];
    const { canvas } = await mount(merged, {}, undefined, r => seen.push(r), { row: 0, col: 1 });
    ctrl(canvas, "ArrowDown");
    await vi.waitFor(() => expect(seen.at(-1)).toEqual({ r0: 5, c0: 1, r1: 6, c1: 3 }));
    ctrl(canvas, "ArrowUp");
    await vi.waitFor(() => expect(seen.at(-1)).toEqual({ r0: 0, c0: 1, r1: 0, c1: 1 }));
    ctrl(canvas, "ArrowDown", true);
    await vi.waitFor(() => expect(seen.at(-1)).toEqual({ r0: 0, c0: 1, r1: 6, c1: 3 }));
  });

  it("is named for the data's edge in the keymap, and Mac uses Cmd", async () => {
    const { KEYMAP, shortcutText } = await import("../../shell/keymap");
    const labels = KEYMAP.filter(b => b.id.startsWith("grid.edge-")).map(b => b.label);
    expect(labels).toEqual(["Go to the data's up edge", "Go to the data's down edge", "Go to the data's left edge", "Go to the data's right edge"]);
    expect(shortcutText("grid.edge-down", false)).toBe("Ctrl+↓");
    expect(shortcutText("grid.edge-down", true)).toBe("⌘↓");
  });
});

describe("Add comment from the keyboard (S5 on the keymap)", () => {
  it("Shift+F10 opens the active cell's menu with Add comment, for that cell", async () => {
    const onAddComment = vi.fn();
    const source = new SheetCellSource(snapshot, { tab: "Sheet 1" });
    const { container } = render(<SheetTabGrid ws="ws" workbookId="wb1" source={source} ops={fakeOps()} tab="Sheet 1" mode="light" canWrite={false} functions={FUNCTIONS} initialCell={{ row: 4, col: 2 }} onAddComment={onAddComment} />);
    const canvas = await vi.waitFor(() => {
      const el = container.querySelector<HTMLCanvasElement>("canvas[data-testid='data-grid-canvas']");
      expect(el).not.toBeNull();
      return el!;
    });
    fireEvent.keyDown(canvas, { key: "F10", shiftKey: true });
    fireEvent.click(await screen.findByRole("menuitem", { name: "Add comment" }));
    expect(onAddComment).toHaveBeenCalledWith({ kind: "cell", r: 4, c: 2 });
  });
});

describe("SheetTabGrid: an open cell draft and what takes over from it (#1355)", () => {
  const draft = async (canvas: HTMLElement, text: string) => {
    press(canvas, text[0]!);
    const box = await screen.findByRole("textbox", { name: "Formula" });
    await userEvent.type(box, text.slice(1));
    return box;
  };
  const bar = () => screen.getByRole("textbox", { name: "Formula bar" });
  const sentOps = (ops: Awaited<ReturnType<typeof mount>>["ops"]) => ops.submit.mock.calls.map(c => c[0]);

  it("the formula bar takes the draft: the cell editor closes, typing goes on in the bar and is sent once, whole", async () => {
    const { ops, canvas } = await mount();
    await draft(canvas, "four");
    await userEvent.click(bar());
    expect(screen.queryByRole("textbox", { name: "Formula" })).toBeNull();
    expect(bar()).toHaveValue("four");
    expect(bar()).toHaveFocus();
    await userEvent.type(bar(), "X{Enter}");
    expect(sentOps(ops)).toEqual([[{ op: "set", r: 4, c: 2, input: "fourX" }]]);
  });

  it("Esc in the bar then leaves the cell as it was; a draft without a change is no change in the bar", async () => {
    const { ops, canvas } = await mount({ ...snapshot, cells: [{ r: 4, c: 2, i: "old", v: { t: "s", v: "old" }, f: null, s: 0 }] });
    await draft(canvas, "four");
    await userEvent.click(bar());
    await userEvent.keyboard("{Escape}");
    expect(bar()).toHaveValue("old");
    press(canvas, "F2");
    await screen.findByRole("textbox", { name: "Formula" });
    await userEvent.click(bar());
    await userEvent.keyboard("{Enter}");
    expect(sentOps(ops)).toEqual([]);
  });

  it("the draft in the bar is saved when another cell is chosen", async () => {
    const { ops, canvas } = await mount();
    await draft(canvas, "four");
    await userEvent.click(bar());
    await userEvent.type(screen.getByRole("textbox", { name: "Name box" }), "{Control>}a{/Control}H9{Enter}");
    expect(sentOps(ops)).toEqual([[{ op: "set", r: 4, c: 2, input: "four" }]]);
  });

  it("a cell entered in the name box ends the draft: it is saved, and the next key starts in the new cell", async () => {
    const { ops, canvas } = await mount();
    await draft(canvas, "four");
    await userEvent.type(screen.getByRole("textbox", { name: "Name box" }), "{Control>}a{/Control}H9{Enter}");
    expect(sentOps(ops)).toEqual([[{ op: "set", r: 4, c: 2, input: "four" }]]);
    expect(screen.getByRole("textbox", { name: "Name box" })).toHaveValue("H9");
    const next = await draft(canvas, "nx");
    expect(next).toHaveValue("nx");
  });

  it("a formula in the bar that waits for a reference stays when another cell is pressed; a finished one is saved", async () => {
    const { ops, canvas } = await mount();
    const pressCell = () =>
      act(async () => {
        for (const type of ["pointerdown", "mousedown", "pointerup", "mouseup", "click"]) fireEvent(canvas, new MouseEvent(type, { clientX: 676, clientY: 223, button: 0, bubbles: true }));
        await new Promise(resolve => setTimeout(resolve, 60));
      });
    await userEvent.click(bar());
    await userEvent.type(bar(), "=1+");
    await pressCell();
    expect(sentOps(ops)).toEqual([]);
    expect(bar()).toHaveValue("=1+");
    expect(screen.getByRole("textbox", { name: "Name box" })).toHaveValue("C5");
    await userEvent.type(bar(), "2");
    await pressCell();
    expect(sentOps(ops)).toEqual([[{ op: "set", r: 4, c: 2, input: "=1+2" }]]);
    expect(screen.getByRole("textbox", { name: "Name box" })).toHaveValue("A1");
  });

  it("a press on a row number saves the draft, as one on a column letter does", async () => {
    for (const side of ["clientWidth", "clientHeight"]) Object.defineProperty(HTMLElement.prototype, side, { configurable: true, value: side === "clientWidth" ? 900 : 400 });
    try {
      const { ops, canvas } = await mount();
      await draft(canvas, "four");
      await act(async () => {
        for (const type of ["pointerdown", "mousedown", "pointerup", "mouseup", "click"]) fireEvent(canvas, new MouseEvent(type, { clientX: 20, clientY: 24 + 9 * 21 + 10, button: 0, bubbles: true }));
        await new Promise(resolve => setTimeout(resolve, 60));
      });
      expect(screen.queryByRole("textbox", { name: "Formula" })).toBeNull();
      expect(sentOps(ops)).toEqual([[{ op: "set", r: 4, c: 2, input: "four" }]]);
    } finally {
      for (const side of ["clientWidth", "clientHeight"]) Reflect.deleteProperty(HTMLElement.prototype, side);
    }
  });
});

describe("SheetTabGrid: what screen readers read of the cells", () => {
  // Only a grid that has a size writes them.
  beforeEach(() => void Object.defineProperties(HTMLElement.prototype, { clientWidth: { configurable: true, value: 900 }, clientHeight: { configurable: true, value: 400 } }));
  afterEach(() => ["clientWidth", "clientHeight"].forEach(side => Reflect.deleteProperty(HTMLElement.prototype, side)));

  const read = (canvas: HTMLElement, row: number, col: number) => canvas.querySelector(`[role="row"][aria-rowindex="${row + 2}"] [role="gridcell"][aria-colindex="${col + 1}"]`)?.textContent;
  const cells = (v: string): SheetSnapshot["cells"] => [
    { r: 0, c: 0, i: "=1+1", v: { t: "n", v }, f: null, s: 0 },
    { r: 1, c: 0, i: "'007", v: { t: "s", v: "007" }, f: null, s: 0 },
  ];

  it("a formula's value and a text as it shows, not what was typed", async () => {
    const { canvas } = await mount({ ...snapshot, cells: cells("2") });
    await vi.waitFor(() => expect(read(canvas, 0, 0)).toBe("2"));
    expect(read(canvas, 1, 0)).toBe("007");
  });

  it("follow a change that comes from somebody else", async () => {
    const { canvas, source } = await mount({ ...snapshot, cells: cells("2") });
    await vi.waitFor(() => expect(read(canvas, 0, 0)).toBe("2"));
    // As the live view and the answer to an edit bring it: into the cells there are, with no new opening of the sheet.
    act(() => void source.merge({ rev: 2, version: 1, changed: cells("3"), styles: [], inverse: [], rows: 100, cols: 26, reload: false } as never));
    await vi.waitFor(() => expect(read(canvas, 0, 0)).toBe("3"));
  });
});

describe("SheetTabGrid: the focus after a header menu", () => {
  it.each(["Insert 1 column left", "Delete column C", "Hide column C"])("%s gives it back to the grid, so Ctrl+Z works at once", async item => {
    const { ops, canvas } = await mount();
    canvas.focus();
    fireEvent.keyDown(canvas, { key: "F10", shiftKey: true });
    const u = userEvent.setup();
    await screen.findByRole("menu");
    // The focus is in the menu, which is gone with the pick.
    act(() => screen.getByRole("menuitem", { name: item }).focus());
    await u.keyboard("{Enter}");
    expect(ops.submit).toHaveBeenCalledTimes(1);
    await vi.waitFor(() => expect(canvas).toContainElement(document.activeElement as HTMLElement));
    fireEvent.keyDown(document.activeElement!, { key: "z", ctrlKey: true });
    expect(ops.undo).toHaveBeenCalledTimes(1);
  });

  it("closing it with Escape does too", async () => {
    const { canvas } = await mount();
    canvas.focus();
    fireEvent.keyDown(canvas, { key: "F10", shiftKey: true });
    await screen.findByRole("menu");
    await userEvent.setup().keyboard("{Escape}");
    await vi.waitFor(() => expect(canvas).toContainElement(document.activeElement as HTMLElement));
  });
});

describe("SheetTabGrid: undo and redo from Glide's accessibility cell", () => {
  beforeEach(() => void Object.defineProperties(HTMLElement.prototype, { clientWidth: { configurable: true, value: 900 }, clientHeight: { configurable: true, value: 400 } }));
  afterEach(() => ["clientWidth", "clientHeight"].forEach(side => Reflect.deleteProperty(HTMLElement.prototype, side)));

  it("Ctrl+Z and Ctrl+Y on a cell's td run undo and redo once, and other keys stay with the cell", async () => {
    const { ops, canvas } = await mount();
    const cell = await vi.waitFor(() => {
      const td = canvas.querySelector<HTMLElement>('td[role="gridcell"]');
      expect(td).not.toBeNull();
      return td!;
    });
    cell.focus();
    const undoEvent = new KeyboardEvent("keydown", { key: "z", ctrlKey: true, bubbles: true, cancelable: true });
    cell.dispatchEvent(undoEvent);
    expect(ops.undo).toHaveBeenCalledTimes(1);
    expect(undoEvent.defaultPrevented).toBe(true);
    fireEvent.keyDown(cell, { key: "y", ctrlKey: true });
    expect(ops.redo).toHaveBeenCalledTimes(1);
    fireEvent.keyDown(cell, { key: "ArrowRight" });
    expect(ops.undo).toHaveBeenCalledTimes(1);
    expect(ops.redo).toHaveBeenCalledTimes(1);
  });
});

describe("SheetTabGrid: Enter in the Name box before the cells are drawn", () => {
  it("gives the keys to the grid once it is there", async () => {
    // A sheet that is still opening: its box has no size yet, so there is no grid to take the keys.
    const measure: (() => void)[] = [];
    vi.stubGlobal(
      "ResizeObserver",
      class {
        constructor(private readonly cb: ResizeObserverCallback) {}
        observe(target: Element) {
          measure.push(() => this.cb([{ target, contentRect: { width: 900, height: 400 } } as ResizeObserverEntry], this as unknown as ResizeObserver));
        }
        unobserve() {}
        disconnect() {}
      },
    );
    const source = new SheetCellSource(snapshot, { tab: "Sheet 1" });
    const utils = render(<SheetTabGrid ws="ws" workbookId="wb1" source={source} ops={fakeOps()} tab="Sheet 1" mode="light" canWrite functions={FUNCTIONS} />);
    const box = screen.getByRole("textbox", { name: "Name box" });
    const u = userEvent.setup();
    await u.click(box);
    await u.keyboard("B7{Enter}");
    const canvas = await vi.waitFor(async () => {
      // The grid's own parts measure themselves too, once they are mounted.
      await act(async () => [...measure].forEach(report => report()));
      const el = utils.container.querySelector<HTMLCanvasElement>("canvas[data-testid='data-grid-canvas']");
      expect(el).not.toBeNull();
      return el!;
    });
    await vi.waitFor(() => expect(canvas.contains(document.activeElement)).toBe(true));
  });
});

describe("SheetTabGrid: the grid's keys do nothing while an overlay is open", () => {
  it("a dialog or menu stops typing and Delete from reaching the cells", async () => {
    for (const role of ["dialog", "menu"] as const) {
      const over = document.createElement("div");
      over.setAttribute("role", role);
      document.body.append(over);
      try {
        const { ops, canvas } = await mount();
        fireEvent.keyDown(canvas, { key: "Delete", code: "Delete", keyCode: 46 });
        await act(async () => void (await new Promise(resolve => setTimeout(resolve, 30))));
        expect(ops.submit, role).not.toHaveBeenCalled();
        // A grid shortcut with an id (F2 opens the editor) is blocked as well.
        fireEvent.keyDown(canvas, { key: "F2", code: "F2", keyCode: 113 });
        expect(screen.queryByRole("textbox", { name: "Formula" })).toBeNull();
      } finally {
        over.remove();
      }
    }
  });

  it("an open menu stops Undo from a table that has the focus", async () => {
    const over = document.createElement("div");
    over.setAttribute("role", "menu");
    document.body.append(over);
    try {
      const source = new SheetCellSource(snapshot, { tab: "Sheet 1" });
      const ops = fakeOps();
      render(
        <SheetTabGrid
          ws="ws" workbookId="wb1" source={source} ops={ops} tab="Sheet 1" mode="light" canWrite
          functions={FUNCTIONS} initialCell={{ row: 4, col: 2 }}
          objectLayer={() => <button type="button" data-object-id="o1">in the table</button>}
        />,
      );
      const inTable = await screen.findByRole("button", { name: "in the table" });
      inTable.focus();
      fireEvent.keyDown(inTable, { key: "z", code: "KeyZ", keyCode: 90, ctrlKey: true });
      await act(async () => void (await new Promise(resolve => setTimeout(resolve, 20))));
      expect(ops.undo).not.toHaveBeenCalled();
      over.remove();
      fireEvent.keyDown(inTable, { key: "z", code: "KeyZ", keyCode: 90, ctrlKey: true });
      expect(ops.undo).toHaveBeenCalled();
    } finally {
      over.remove();
    }
  });
});

