import { act, render, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { FUNCTIONS } from "../../formula/fixtures";
import { PresenceStore } from "../../coedit/presenceStore";
import { SheetCellSource } from "./SheetCellSource";
import { SheetTabGrid, type SheetPresence } from "./SheetTabGrid";
import type { SheetOps } from "./useSheetOps";
import type { SheetSnapshot } from "./types";

vi.mock("@glide-grid", async importOriginal => {
  const real = await importOriginal<typeof import("@glide-grid")>();
  return {
    ...real,
    DataEditor: () => <div className="dvn-scroller" data-testid="fake-grid" />,
  };
});

const snapshot: SheetSnapshot = {
  rows: 100,
  cols: 4,
  cells: [],
  styles: [{ id: 0, num_fmt: null, b: false, i: false, u: false, h: null }],
  col_widths: {},
  row_heights: {},
  frozen: { rows: 0, columns: 0 },
  truncated: false,
  merges: [],
};

const ops = { problem: null, unsavedCopy: null, pending: 0, canUndo: false, canRedo: false, submit: vi.fn() } as unknown as SheetOps;
const stores: PresenceStore[] = [];

beforeEach(() => {
  vi.stubGlobal("ResizeObserver", class {
    constructor(private readonly cb: ResizeObserverCallback) {}
    observe(target: Element) {
      this.cb([{ target, contentRect: { width: 900, height: 400 } } as ResizeObserverEntry], this as unknown as ResizeObserver);
    }
    unobserve() {}
    disconnect() {}
  });
  vi.stubGlobal("requestAnimationFrame", (fn: FrameRequestCallback) => {
    fn(0);
    return 1;
  });
  vi.stubGlobal("cancelAnimationFrame", () => undefined);
  Object.defineProperties(HTMLElement.prototype, {
    clientWidth: { configurable: true, value: 900 },
    clientHeight: { configurable: true, value: 400 },
  });
});
afterEach(() => {
  for (const store of stores.splice(0)) store.dispose();
  Reflect.deleteProperty(HTMLElement.prototype, "clientWidth");
  Reflect.deleteProperty(HTMLElement.prototype, "clientHeight");
  vi.unstubAllGlobals();
});

function renderGrid(presence?: SheetPresence) {
  const source = new SheetCellSource(snapshot, { tab: "s1" });
  return render(<SheetTabGrid ws="ws" workbookId="wb1" source={source} ops={ops} tab="s1" mode="light" canWrite functions={FUNCTIONS} presence={presence} />);
}

function presenceStore(): PresenceStore {
  const store = new PresenceStore({ ownClient: "c1", ownUserId: "u1" });
  store.setEnabled(true);
  stores.push(store);
  return store;
}

function event(sel = { r0: 1, c0: 1, r1: 1, c1: 1 }, over: Record<string, unknown> = {}) {
  return { client: "c2", user: { id: "u2", name: "Lan" }, color: 3, tab: "s1", sel, object: null, editing: false, left: false, ...over };
}

describe("SheetTabGrid presence layer", () => {
  it("with co-editing off (no presence prop) it adds no layer and changes nothing", () => {
    const { container } = renderGrid();
    expect(container.querySelector('[data-name="presence-layer"]')).toBeNull();
  });

  it("draws another tab's cursor at the grid's own geometry, above the cells and hidden from assistive tech", async () => {
    const store = presenceStore();
    const { container } = renderGrid({ store, ownClient: "c1", tabKey: "s1", objectRange: () => null });
    const layer = container.querySelector<HTMLElement>('[data-name="presence-layer"]')!;
    expect(layer).not.toBeNull();
    expect(layer.getAttribute("aria-hidden")).toBe("true");
    await waitFor(() => expect(container.querySelector("[data-presence-pane]")).not.toBeNull());
    act(() => {
      store.apply(event({ r0: 1, c0: 1, r1: 1, c1: 1 }));
    });
    const outline = container.querySelector<HTMLElement>('[data-presence-client="c2"]')!;
    expect(outline).not.toBeNull();
    expect(outline.style.display).toBe("block");
    const pane = outline.closest<HTMLElement>("[data-presence-pane]")!;
    expect(parseFloat(pane.style.left) + parseFloat(outline.style.left)).toBe(166);
    expect(parseFloat(pane.style.top) + parseFloat(outline.style.top)).toBe(45);
    expect(outline.style.width).toBe("120px");
    expect(outline.style.height).toBe("21px");
    expect(outline.style.borderWidth).toBe("2px");
    expect(outline.style.borderColor).toBe("var(--presence-3)");
  });

  it("outlines an object through the objectRange lookup and clears when the presence prop goes", async () => {
    const store = presenceStore();
    const presence: SheetPresence = {
      store,
      ownClient: "c1",
      tabKey: "s1",
      objectRange: id => (id === "o1" ? { r0: 2, c0: 0, r1: 3, c1: 2 } : null),
    };
    const { container, rerender } = renderGrid(presence);
    await waitFor(() => expect(container.querySelector("[data-presence-pane]")).not.toBeNull());
    act(() => {
      store.apply(event(null as never, { sel: null, object: "o1" }));
    });
    const outline = container.querySelector<HTMLElement>('[data-presence-client="c2"]')!;
    expect(outline.getAttribute("data-presence-kind")).toBe("object");
    expect(outline.getAttribute("data-presence-object")).toBe("o1");
    const pane = outline.closest<HTMLElement>("[data-presence-pane]")!;
    expect(parseFloat(pane.style.left) + parseFloat(outline.style.left)).toBe(46);
    expect(parseFloat(pane.style.top) + parseFloat(outline.style.top)).toBe(66);
    expect(outline.style.width).toBe("360px");
    expect(outline.style.height).toBe("42px");

    const source = new SheetCellSource(snapshot, { tab: "s1" });
    rerender(<SheetTabGrid ws="ws" workbookId="wb1" source={source} ops={ops} tab="s1" mode="light" canWrite functions={FUNCTIONS} />);
    expect(container.querySelector('[data-name="presence-layer"]')).toBeNull();
    expect(container.querySelector('[data-presence-client="c2"]')).toBeNull();
  });
});
