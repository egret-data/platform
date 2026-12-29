import { act, render } from "@testing-library/react";
import { useEffect, useRef } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { CellRange, PresenceEvent } from "@/api/generated/model";
import { PresenceStore, usePresenceRoster, type PresenceEntry, type PresencePlace } from "./presenceStore";
import { mountPresencePaint, type PresenceGeometry, type PresencePaintHandle } from "./presencePaint";

const lan = { id: "u2", name: "Lan" };
const event = (over: Partial<PresenceEvent> = {}): PresenceEvent => ({
  client: "c2",
  user: lan,
  color: 3,
  tab: "s1",
  sel: { r0: 1, c0: 1, r1: 1, c1: 1 },
  object: null,
  editing: false,
  left: false,
  ...over,
});

function baseGeometry(over: Partial<PresenceGeometry> = {}): PresenceGeometry {
  return {
    columns: Array.from({ length: 10 }, () => ({ width: 100 })),
    rowCount: 200,
    defaultRowHeight: 21,
    sizedRows: {},
    rowHeight: () => 21,
    frozenRows: 0,
    frozenCols: 0,
    marker: 46,
    header: 24,
    zoom: 1,
    ...over,
  };
}

function zoomedGeometry(zoom: number): PresenceGeometry {
  const row = Math.round(21 * zoom);
  const col = Math.round(100 * zoom);
  return {
    columns: Array.from({ length: 10 }, () => ({ width: col })),
    rowCount: 200,
    defaultRowHeight: 21,
    sizedRows: {},
    rowHeight: () => row,
    frozenRows: 0,
    frozenCols: 0,
    marker: Math.round(46 * zoom),
    header: Math.round(24 * zoom),
    zoom,
  };
}

const handles: PresencePaintHandle[] = [];
const stores: PresenceStore[] = [];

function enabledStore(ownUserId: string | null = "u1"): PresenceStore {
  const store = new PresenceStore({ ownClient: "c1", ownUserId });
  store.setEnabled(true);
  stores.push(store);
  return store;
}

function setup(opts: {
  geometry?: PresenceGeometry;
  store?: PresenceStore;
  tab?: string;
  scrollLeft?: number;
  scrollTop?: number;
  clientWidth?: number;
  clientHeight?: number;
  objectRange?: (id: string) => CellRange | null;
  place?: (entry: PresenceEntry) => PresencePlace;
} = {}) {
  vi.stubGlobal("requestAnimationFrame", (fn: FrameRequestCallback) => {
    fn(0);
    return 1;
  });
  vi.stubGlobal("cancelAnimationFrame", () => undefined);
  const host = document.createElement("div");
  const scroller = document.createElement("div");
  Object.defineProperty(scroller, "clientWidth", { value: opts.clientWidth ?? 500, configurable: true });
  Object.defineProperty(scroller, "clientHeight", { value: opts.clientHeight ?? 300, configurable: true });
  scroller.scrollLeft = opts.scrollLeft ?? 0;
  scroller.scrollTop = opts.scrollTop ?? 0;
  const layer = document.createElement("div");
  host.appendChild(scroller);
  host.appendChild(layer);
  document.body.appendChild(host);
  const store = opts.store ?? enabledStore();
  const handle = mountPresencePaint({
    layer,
    scroller,
    store,
    tab: opts.tab ?? "s1",
    geometry: opts.geometry ?? baseGeometry(),
    objectRange: opts.objectRange,
    place: opts.place,
  });
  handles.push(handle);
  return { layer, scroller, store, handle, host };
}

function visibleOutlines(layer: HTMLElement, client = "c2"): HTMLElement[] {
  return [...layer.querySelectorAll<HTMLElement>(`[data-presence-client="${client}"]`)].filter(el => el.style.display !== "none");
}

function part(layer: HTMLElement, client: string, quadrant: string): HTMLElement | null {
  const el = layer.querySelector<HTMLElement>(`[data-presence-client="${client}"][data-presence-part="${quadrant}"]`);
  return el !== null && el.style.display !== "none" ? el : null;
}

function viewBox(layer: HTMLElement, el: HTMLElement): { left: number; top: number; width: number; height: number } {
  const pane = el.closest<HTMLElement>("[data-presence-pane]")!;
  return {
    left: parseFloat(pane.style.left) + parseFloat(el.style.left),
    top: parseFloat(pane.style.top) + parseFloat(el.style.top),
    width: parseFloat(el.style.width),
    height: parseFloat(el.style.height),
  };
}

function tagOf(layer: HTMLElement, client = "c2"): HTMLElement | null {
  const el = layer.querySelector<HTMLElement>(`[data-presence-tag="${client}"]`);
  return el !== null && el.style.display !== "none" ? el : null;
}

beforeEach(() => {
  vi.useFakeTimers();
});
afterEach(() => {
  for (const handle of handles.splice(0)) handle.destroy();
  for (const store of stores.splice(0)) store.dispose();
  document.body.innerHTML = "";
  vi.unstubAllGlobals();
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe("painting other people's selections", () => {
  it("draws a 2 px outline in the person's colour and a name tag for 3 seconds", () => {
    const { layer, store } = setup();
    store.apply(event());
    const [outline] = visibleOutlines(layer);
    expect(outline).toBeDefined();
    expect(viewBox(layer, outline!)).toEqual({ left: 146, top: 45, width: 100, height: 21 });
    expect(outline!.style.borderWidth).toBe("2px");
    expect(outline!.style.borderStyle).toBe("solid");
    expect(outline!.style.borderColor).toBe("var(--presence-3)");
    const tag = tagOf(layer)!;
    expect(tag).not.toBeNull();
    expect(tag.textContent).toBe("Lan");
    expect(tag.style.backgroundColor).toBe("var(--presence-3)");
    expect(tag.style.color).toBe("var(--presence-ink)");
    vi.advanceTimersByTime(2_999);
    expect(tagOf(layer)).not.toBeNull();
    vi.advanceTimersByTime(1);
    expect(tagOf(layer)).toBeNull();
    // A move brings the tag back for another 3 seconds.
    store.apply(event({ sel: { r0: 2, c0: 1, r1: 2, c1: 1 } }));
    expect(tagOf(layer)?.textContent).toBe("Lan");
    vi.advanceTimersByTime(3_000);
    expect(tagOf(layer)).toBeNull();
  });

  it("draws a dashed outline while the person is editing a cell", () => {
    const { layer, store } = setup();
    store.apply(event({ editing: true }));
    expect(visibleOutlines(layer)[0]!.style.borderStyle).toBe("dashed");
    store.apply(event({ editing: false }));
    expect(visibleOutlines(layer)[0]!.style.borderStyle).toBe("solid");
  });

  it("never inserts a name as HTML", () => {
    const { layer, store } = setup();
    const hostile = '<img src=x onerror="window.__xss=1">';
    store.apply(event({ user: { id: "u2", name: hostile } }));
    const tag = tagOf(layer)!;
    expect(tag.textContent).toBe(hostile);
    expect(layer.querySelector("img")).toBeNull();
    expect((window as { __xss?: number }).__xss).toBeUndefined();
  });

  it("keeps two people in one cell apart, with both their tags", () => {
    const { layer, store } = setup();
    store.apply(event({ client: "c2", sel: { r0: 1, c0: 1, r1: 1, c1: 1 } }));
    store.apply(event({ client: "c3", user: { id: "u3", name: "Minh" }, color: 4, sel: { r0: 1, c0: 1, r1: 1, c1: 1 } }));
    const a = viewBox(layer, visibleOutlines(layer, "c2")[0]!);
    const b = viewBox(layer, visibleOutlines(layer, "c3")[0]!);
    expect(a).not.toEqual(b);
    expect(tagOf(layer, "c2")?.textContent).toBe("Lan");
    expect(tagOf(layer, "c3")?.textContent).toBe("Minh");
    expect(parseFloat(tagOf(layer, "c3")!.style.top)).not.toBe(parseFloat(tagOf(layer, "c2")!.style.top));
  });

  it("outlines the whole table or pivot an `object` event names", () => {
    const { layer, store } = setup({ objectRange: id => (id === "o1" ? { r0: 2, c0: 1, r1: 4, c1: 3 } : null) });
    store.apply(event({ sel: null, object: "o1" }));
    const outline = visibleOutlines(layer)[0]!;
    expect(outline.getAttribute("data-presence-kind")).toBe("object");
    expect(outline.getAttribute("data-presence-object")).toBe("o1");
    expect(viewBox(layer, outline)).toEqual({ left: 146, top: 66, width: 300, height: 63 });
    expect(tagOf(layer)?.textContent).toBe("Lan");
    store.apply(event({ sel: null, object: "missing" }));
    expect(visibleOutlines(layer)).toEqual([]);
    expect(tagOf(layer)).toBeNull();
  });

  it("draws nothing for a person on another sheet, this tab, or off screen; scrolling brings them in", () => {
    const { layer, scroller, store } = setup();
    store.apply(event({ tab: "s2" }));
    expect(visibleOutlines(layer)).toEqual([]);
    expect(tagOf(layer)).toBeNull();

    store.apply(event({ tab: "s1", sel: { r0: 150, c0: 1, r1: 150, c1: 1 } }));
    expect(visibleOutlines(layer)).toEqual([]);
    expect(tagOf(layer)).toBeNull();
    scroller.scrollTop = 150 * 21 - 10;
    scroller.dispatchEvent(new Event("scroll"));
    const outline = visibleOutlines(layer)[0]!;
    expect(outline).toBeDefined();
    expect(viewBox(layer, outline).top).toBe(34);
    expect(tagOf(layer)?.textContent).toBe("Lan");

    // This tab's own client never appears.
    store.apply(event({ client: "c1", user: { id: "u1", name: "Ada" } }));
    expect(visibleOutlines(layer, "c1")).toEqual([]);
    expect(tagOf(layer, "c1")).toBeNull();
  });

  it("draws a second tab of the same person as 'You, another tab'", () => {
    const { layer, store } = setup();
    store.apply(event({ client: "c9", user: { id: "u1", name: "Ada" } }));
    expect(tagOf(layer, "c9")?.textContent).toBe("You, another tab");
    expect(visibleOutlines(layer, "c9")).toHaveLength(1);
  });
});

describe("positions with frozen panes and zoom", () => {
  it("splits a selection across frozen rows and columns and keeps each part in its pane when scrolled", () => {
    const geometry = baseGeometry({ frozenRows: 2, frozenCols: 1 });
    const { layer, scroller, store } = setup({ geometry, clientWidth: 500, clientHeight: 300 });
    store.apply(event({ sel: { r0: 1, c0: 0, r1: 3, c1: 2 } }));
    const ff = viewBox(layer, part(layer, "c2", "frozen-rows:frozen-cols")!);
    const fs = viewBox(layer, part(layer, "c2", "frozen-rows:scroll-cols")!);
    const sf = viewBox(layer, part(layer, "c2", "scroll-rows:frozen-cols")!);
    const ss = viewBox(layer, part(layer, "c2", "scroll-rows:scroll-cols")!);
    expect(ff).toEqual({ left: 46, top: 45, width: 100, height: 21 });
    expect(fs).toEqual({ left: 146, top: 45, width: 200, height: 21 });
    expect(sf).toEqual({ left: 46, top: 66, width: 100, height: 42 });
    expect(ss).toEqual({ left: 146, top: 66, width: 200, height: 42 });

    scroller.scrollLeft = 30;
    scroller.scrollTop = 10;
    scroller.dispatchEvent(new Event("scroll"));
    expect(viewBox(layer, part(layer, "c2", "frozen-rows:frozen-cols")!)).toEqual({ left: 46, top: 45, width: 100, height: 21 });
    expect(viewBox(layer, part(layer, "c2", "frozen-rows:scroll-cols")!)).toEqual({ left: 116, top: 45, width: 200, height: 21 });
    expect(viewBox(layer, part(layer, "c2", "scroll-rows:frozen-cols")!)).toEqual({ left: 46, top: 56, width: 100, height: 42 });
    expect(viewBox(layer, part(layer, "c2", "scroll-rows:scroll-cols")!)).toEqual({ left: 116, top: 56, width: 200, height: 42 });
  });

  it.each([
    [0.75, { left: 110, top: 50, width: 75, height: 16 }],
    [1.5, { left: 219, top: 100, width: 150, height: 32 }],
  ] as const)("sits on the cell at %s zoom", (zoom, expected) => {
    const { layer, store } = setup({ geometry: zoomedGeometry(zoom) });
    store.apply(event({ sel: { r0: 2, c0: 1, r1: 2, c1: 1 } }));
    expect(viewBox(layer, visibleOutlines(layer)[0]!)).toEqual(expected);
  });

  it("takes the cursor's place through the one lookup T12 replaces (inserted rows move it)", () => {
    const place = (entry: PresenceEntry): PresencePlace => {
      const sel = entry.sel!;
      return { sel: { r0: sel.r0 + 2, c0: sel.c0, r1: sel.r1 + 2, c1: sel.c1 }, object: null };
    };
    const { layer, store } = setup({ place });
    store.apply(event({ sel: { r0: 1, c0: 1, r1: 1, c1: 1 } }));
    expect(viewBox(layer, visibleOutlines(layer)[0]!)).toEqual({ left: 146, top: 87, width: 100, height: 21 });
  });
});

describe("many people and people who leave", () => {
  it("draws 20 people on one sheet and keeps all 20", () => {
    const { layer, store } = setup({ clientWidth: 2000, clientHeight: 600 });
    for (let i = 0; i < 20; i++) {
      store.apply(
        event({
          client: `p${i}`,
          user: { id: `u${i}`, name: `Person ${i}` },
          color: i % 8,
          sel: { r0: Math.floor(i / 10), c0: i % 10, r1: Math.floor(i / 10), c1: i % 10 },
        }),
      );
    }
    expect(store.entries()).toHaveLength(20);
    const shown = Array.from({ length: 20 }, (_, i) => visibleOutlines(layer, `p${i}`).length);
    expect(shown.every(n => n === 1)).toBe(true);
  });

  it("removes a person on `left` and after 30 silent seconds, and keeps a person who is still there", () => {
    const { layer, store } = setup();
    store.apply(event({ client: "c2" }));
    store.apply(event({ client: "c3", user: { id: "u3", name: "Minh" }, color: 4, sel: { r0: 2, c0: 1, r1: 2, c1: 1 } }));
    store.apply(event({ client: "c2", left: true }));
    expect(visibleOutlines(layer, "c2")).toEqual([]);
    expect(tagOf(layer, "c2")).toBeNull();
    expect(visibleOutlines(layer, "c3")).toHaveLength(1);
    vi.advanceTimersByTime(29_999);
    expect(visibleOutlines(layer, "c3")).toHaveLength(1);
    vi.advanceTimersByTime(1);
    expect(visibleOutlines(layer, "c3")).toEqual([]);
    expect(tagOf(layer, "c3")).toBeNull();
  });
});

describe("drawing never renders React for somebody else's cursor move", () => {
  it("moves the outline imperatively while a roster subscriber renders once", () => {
    vi.useRealTimers();
    vi.stubGlobal("requestAnimationFrame", (fn: FrameRequestCallback) => {
      fn(0);
      return 1;
    });
    vi.stubGlobal("cancelAnimationFrame", () => undefined);
    const store = enabledStore();
    stores.push(store);
    let renders = 0;
    function Probe() {
      renders += 1;
      const roster = usePresenceRoster(store);
      return <span data-name="roster">{roster.length}</span>;
    }
    const view = render(<Probe />);
    expect(renders).toBe(1);

    const scroller = document.createElement("div");
    Object.defineProperty(scroller, "clientWidth", { value: 500, configurable: true });
    Object.defineProperty(scroller, "clientHeight", { value: 1000, configurable: true });
    const layer = document.createElement("div");
    scroller.appendChild(layer);
    document.body.appendChild(scroller);
    const geometry = baseGeometry();
    const handle = mountPresencePaint({ layer, scroller, store, tab: "s1", geometry });
    handles.push(handle);

    act(() => {
      store.apply(event({ sel: { r0: 0, c0: 0, r1: 0, c1: 0 } }));
    });
    // The join is roster news, so the React list renders once; the 1,000 cursor moves after it render nothing.
    const afterJoin = renders;
    act(() => {
      for (let i = 0; i < 1000; i++) {
        store.apply(event({ sel: { r0: i % 20, c0: 0, r1: i % 20, c1: 0 } }));
      }
    });
    expect(renders).toBe(afterJoin);
    expect(view.getByText("1")).toBeInTheDocument();
    const last = viewBox(layer, visibleOutlines(layer)[0]!);
    expect(last.top).toBe(24 + 19 * 21);
  });

  it("measures 20 peers and 1,000 cursor moves", () => {
    vi.useRealTimers();
    vi.stubGlobal("requestAnimationFrame", (fn: FrameRequestCallback) => {
      fn(0);
      return 1;
    });
    vi.stubGlobal("cancelAnimationFrame", () => undefined);
    const store = enabledStore();
    stores.push(store);
    const scroller = document.createElement("div");
    Object.defineProperty(scroller, "clientWidth", { value: 2000, configurable: true });
    Object.defineProperty(scroller, "clientHeight", { value: 600, configurable: true });
    const layer = document.createElement("div");
    scroller.appendChild(layer);
    document.body.appendChild(scroller);
    const handle = mountPresencePaint({ layer, scroller, store, tab: "s1", geometry: baseGeometry({ rowCount: 100 }) });
    handles.push(handle);
    for (let i = 0; i < 20; i++) {
      store.apply(event({ client: `p${i}`, user: { id: `u${i}`, name: `P${i}` }, color: i % 8, sel: { r0: i, c0: 0, r1: i, c1: 0 } }));
    }
    const t0 = performance.now();
    for (let i = 0; i < 1000; i++) {
      store.apply(event({ client: "p0", user: { id: "u0", name: "P0" }, color: 0, sel: { r0: i % 20, c0: 0, r1: i % 20, c1: 0 } }));
    }
    const elapsed = performance.now() - t0;
    console.log(`[presence-measure] 20 peers, 1000 cursor moves: ${elapsed.toFixed(1)} ms (${((elapsed / 1000) * 1000).toFixed(1)} µs/move)`);
    expect(elapsed).toBeLessThan(5_000);
  });
});
