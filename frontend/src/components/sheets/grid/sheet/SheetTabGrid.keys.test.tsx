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
  truncated: false,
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

async function mount(snap: SheetSnapshot = snapshot, opsOver: Partial<SheetOps> = {}, readCells?: ConstructorParameters<typeof SheetCellSource>[1]["readCells"], onRange?: (r: CellRange | null) => void) {
  const source = new SheetCellSource(snap, { tab: "Sheet 1", readCells });
  const ops = { ...fakeOps(), ...opsOver } as ReturnType<typeof fakeOps>;
  const utils = render(<SheetTabGrid ws="ws" workbookId="wb1" source={source} ops={ops} tab="Sheet 1" mode="light" canWrite functions={FUNCTIONS} initialCell={{ row: 4, col: 2 }} onRange={onRange} onApi={api => (gridApi = api)} />);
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
    expect(screen.getByLabelText("Active cell")).toHaveTextContent("C5");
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

describe("SheetTabGrid: the selected range is reported for Insert > Chart", () => {
  it("reports the selection on mount and again when it grows with Shift+Arrow", async () => {
    const seen: (CellRange | null)[] = [];
    const { canvas } = await mount(snapshot, {}, undefined, r => seen.push(r));
    expect(seen.at(-1)).toEqual({ r0: 4, c0: 2, r1: 4, c1: 2 });
    fireEvent.keyDown(canvas, { key: "ArrowDown", shiftKey: true });
    await vi.waitFor(() => expect(seen.at(-1)).toEqual({ r0: 4, c0: 2, r1: 5, c1: 2 }));
  });
});
