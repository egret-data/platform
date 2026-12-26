import { act, fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { FUNCTIONS } from "../../formula/fixtures";
import { SheetCellSource } from "./SheetCellSource";
import { ApiError } from "@/api/client";
import { SheetTabGrid } from "./SheetTabGrid";
import type { CellOp, CellRange, SheetSnapshot } from "./types";
import type { SheetOps } from "./useSheetOps";
import { LeaseController } from "../../collab/leaseController";
import { OPEN_GATE, type LeaseGate } from "../../collab/gate";
import type { SheetGridApi } from "../../shell/gridApi";
import type { LeaseClient } from "../../collab/client";
import { editState } from "../../collab/__tests__/fixtures";

const snapshot: SheetSnapshot = {
  rows: 100,
  cols: 26,
  cells: [],
  styles: [{ id: 0, num_fmt: null, b: false, i: false, u: false, h: null }],
  col_widths: {},
  row_heights: {},
  frozen: { rows: 0, columns: 0 },
  merges: [],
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

async function mount(gate?: LeaseController, snap: SheetSnapshot = snapshot, opsOver: Partial<SheetOps> = {}, readCells?: ConstructorParameters<typeof SheetCellSource>[1]["readCells"], onRange?: (r: CellRange | null) => void) {
  const source = new SheetCellSource(snap, { tab: "Sheet 1", readCells });
  const ops = { ...fakeOps(), ...opsOver } as ReturnType<typeof fakeOps>;
  const utils = render(<SheetTabGrid ws="ws" workbookId="wb1" source={source} ops={ops} tab="Sheet 1" mode="light" canWrite gate={gate} functions={FUNCTIONS} initialCell={{ row: 4, col: 2 }} onRange={onRange} />);
  const canvas = await vi.waitFor(() => {
    const el = utils.container.querySelector<HTMLCanvasElement>("canvas[data-testid='data-grid-canvas']");
    expect(el).not.toBeNull();
    return el!;
  });
  return { source, ops, canvas };
}

const press = (canvas: HTMLElement, key: string) => fireEvent.keyDown(canvas, { key, keyCode: key.length === 1 ? key.toUpperCase().charCodeAt(0) : undefined });

const me = { id: "u1", name: "Ada" };
const lan = { id: "u2", name: "Lan" };
const grant = { lease_id: "lease-1", renew_every_ms: 15_000, state: editState({ status: "held", holder: { user: me, you: true, this_client: true } }) };
function lease(start: () => Promise<unknown>) {
  const startFn = vi.fn(start);
  const client = { start: startFn, release: vi.fn(), renew: vi.fn(async () => grant.state), get: vi.fn(async () => editState()), releaseOnLeave: vi.fn() } as unknown as LeaseClient;
  return { startFn, controller: new LeaseController({ client, flushAll: async () => true, syncTo: async () => undefined, isQuiet: () => true }) };
}

describe("SheetTabGrid with the edit lease", () => {
  it("the first typed character starts the lease once; characters typed while it starts are kept", async () => {
    let grantIt!: () => void;
    const { startFn, controller } = lease(() => new Promise(resolve => (grantIt = () => resolve(grant))));
    const { ops, canvas } = await mount(controller);
    const u = userEvent.setup();
    press(canvas, "a");
    const box = await screen.findByRole("textbox", { name: "Formula" });
    await u.type(box, "bc");
    expect(startFn).toHaveBeenCalledTimes(1);
    expect(box).toHaveValue("abc");
    await act(async () => grantIt());
    await u.keyboard("d");
    expect(box).toHaveValue("abcd");
    await act(async () => void (await u.keyboard("{Enter}")));
    expect(ops.submit).toHaveBeenCalledTimes(1);
    expect((ops.submit.mock.calls[0]![0] as CellOp[])[0]).toEqual({ op: "set", r: 4, c: 2, input: "abcd" });
    expect(startFn).toHaveBeenCalledTimes(1);
  });

  it("a refused start keeps the editor open with the text, sends nothing, and names the editor", async () => {
    const { startFn, controller } = lease(async () => {
      throw new ApiError(409, "Lan is editing this workbook.", "edit_locked", { details: { state: editState({ status: "held", holder: { user: lan, you: false, this_client: false } }) } });
    });
    const { ops, canvas } = await mount(controller);
    const u = userEvent.setup();
    press(canvas, "h");
    const box = await screen.findByRole("textbox", { name: "Formula" });
    await u.type(box, "ello");
    await vi.waitFor(() => expect(controller.getSnapshot().status).toBe("other"));
    await act(async () => void (await u.keyboard("{Enter}")));
    expect(ops.submit).not.toHaveBeenCalled();
    expect(screen.getByRole("textbox", { name: "Formula" })).toHaveValue("hello");
    expect(controller.getSnapshot().who).toBe("Lan");
    expect(startFn).toHaveBeenCalledTimes(1);
  });

  it("while someone else has control, a press on another cell leaves the draft open with the focus, and sends nothing", async () => {
    const { controller } = lease(async () => {
      throw new ApiError(409, "Lan is editing this workbook.", "edit_locked", { details: { state: editState({ status: "held", holder: { user: lan, you: false, this_client: false } }) } });
    });
    const { ops, canvas } = await mount(controller);
    press(canvas, "h");
    const box = await screen.findByRole("textbox", { name: "Formula" });
    await vi.waitFor(() => expect(controller.getSnapshot().status).toBe("other"));
    await act(async () => {
      for (const type of ["pointerdown", "mousedown", "pointerup", "mouseup", "click"]) fireEvent(canvas, new MouseEvent(type, { clientX: 676, clientY: 223, button: 0, bubbles: true }));
      await new Promise(resolve => setTimeout(resolve, 60));
    });
    expect(box).toHaveFocus();
    expect(box).toHaveValue("h");
    expect(ops.submit).not.toHaveBeenCalled();
  });

  it("a server that answers 501: the cell commits like today and the lease is asked for once", async () => {
    const { startFn, controller } = lease(async () => {
      throw new ApiError(501, "not implemented", "not_implemented");
    });
    const { ops, canvas } = await mount(controller);
    const u = userEvent.setup();
    for (const text of ["a", "b"]) {
      press(canvas, text);
      await screen.findByRole("textbox", { name: "Formula" });
      await act(async () => void (await u.keyboard("{Enter}")));
    }
    expect(ops.submit).toHaveBeenCalledTimes(2);
    expect(startFn).toHaveBeenCalledTimes(1);
  });
});

describe("SheetTabGrid while control is being handed over", () => {
  // The hand-over (Give control, Done editing, a take-over) first saves what is typed: it asks the grid to commit the open editor.
  // That commit must go out although the gate is already closed for new typing (`blocked()` is true while handing over).
  async function open(handing: { on: boolean }) {
    const gate: LeaseGate = { ...OPEN_GATE, blocked: () => handing.on, refusal: () => (handing.on ? "Handing control over." : null) };
    const source = new SheetCellSource(snapshot, { tab: "Sheet 1" });
    const ops = fakeOps();
    let api: SheetGridApi | null = null;
    const utils = render(<SheetTabGrid ws="ws" workbookId="wb1" source={source} ops={ops} tab="Sheet 1" mode="light" canWrite gate={gate} functions={FUNCTIONS} initialCell={{ row: 4, col: 2 }} onApi={a => (api = a)} />);
    const canvas = await vi.waitFor(() => {
      const el = utils.container.querySelector<HTMLCanvasElement>("canvas[data-testid='data-grid-canvas']");
      expect(el).not.toBeNull();
      return el!;
    });
    return { ops, canvas, api: () => api! };
  }

  it("the commit the hand-over asks for saves the open editor's text", async () => {
    const handing = { on: false };
    const { ops, canvas, api } = await open(handing);
    const u = userEvent.setup();
    press(canvas, "a");
    const box = await screen.findByRole("textbox", { name: "Formula" });
    await u.type(box, "bc");
    handing.on = true;
    await act(async () => api().commitEditor());
    expect(ops.submit).toHaveBeenCalledTimes(1);
    expect((ops.submit.mock.calls[0]![0] as CellOp[])[0]).toEqual({ op: "set", r: 4, c: 2, input: "abc" });
  });

  it("but the person's own Enter while handing over is still refused and the text stays", async () => {
    const handing = { on: false };
    const { ops, canvas } = await open(handing);
    const u = userEvent.setup();
    press(canvas, "a");
    const box = await screen.findByRole("textbox", { name: "Formula" });
    await u.type(box, "bc");
    handing.on = true;
    await act(async () => void (await u.keyboard("{Enter}")));
    expect(ops.submit).not.toHaveBeenCalled();
    expect(screen.getByRole("textbox", { name: "Formula" })).toHaveValue("abc");
  });
});
