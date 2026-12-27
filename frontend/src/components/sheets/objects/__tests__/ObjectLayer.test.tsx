import { act, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { SheetObject } from "@/api/generated/model";
import { makeAxis } from "../geometry";
import { ObjectLayer, type ObjectLayerProps } from "../ObjectLayer";

const SQL = { type: "sql" as const, database_id: "db1", sql: "SELECT 1" };
const viz = {} as Extract<SheetObject, { type: "pivot" }>["viz"];
const table = (id: string, r: number, c: number, rows = 5, cols = 2): SheetObject => ({ type: "table", id, name: id, anchor: { r, c }, size: { rows, cols }, source: SQL });
const pivot = (id: string, r: number, c: number): SheetObject => ({ type: "pivot", id, name: id, anchor: { r, c }, viz });
/** Each viewer has a size of their own for a pivot; here every one is 4 x 2. */
const sizes = (objects: SheetObject[]) => new Map(objects.filter(o => o.type === "pivot").map(o => [o.id, { rows: 4, cols: 2 }] as const));
const chart = (id: string, r: number, c: number): SheetObject => ({ type: "chart", id, name: id, anchor: { r, c }, px: { w: 300, h: 200 }, viz });

/** A host scroller with a real scroll position (jsdom keeps none) and a view of 800 x 400. */
function makeScroller(): HTMLElement {
  const el = document.createElement("div");
  Object.defineProperties(el, { clientWidth: { value: 800 }, clientHeight: { value: 400 }, scrollLeft: { value: 0, writable: true }, scrollTop: { value: 0, writable: true } });
  el.scrollBy = vi.fn() as never;
  document.body.append(el);
  return el;
}

let frames: Map<number, FrameRequestCallback>;
let scroller: HTMLElement;
let nextFrame = 1;
beforeEach(() => {
  frames = new Map();
  scroller = makeScroller();
  vi.stubGlobal("requestAnimationFrame", (cb: FrameRequestCallback) => { frames.set(nextFrame, cb); return nextFrame++; });
  vi.stubGlobal("cancelAnimationFrame", (id: number) => void frames.delete(id));
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
});
afterEach(() => {
  scroller.remove();
  vi.unstubAllGlobals();
});
const frame = () => act(() => { const run = [...frames.values()]; frames.clear(); for (const cb of run) cb(0); });
const scrollTo = (left: number, top: number, el = scroller) => {
  Object.assign(el, { scrollLeft: left, scrollTop: top });
  act(() => void el.dispatchEvent(new Event("scroll")));
};

const seen = vi.fn();
function props(objects: SheetObject[], more: Partial<ObjectLayerProps> = {}): ObjectLayerProps {
  return {
    objects,
    extents: sizes(objects),
    rows: makeAxis(1000, 20, new Map()),
    cols: makeAxis(100, 100, new Map()),
    frozenCols: 0,
    marker: 46,
    header: 24,
    scroller,
    renderObject: (o, box, s) => {
      seen(o.id, box, s);
      return <button type="button" data-testid={`in-${o.id}`}>{s.selected ? "selected" : "plain"}{s.visible ? "" : " away"}</button>;
    },
    selectedId: null,
    onSelect: vi.fn(),
    ...more,
  };
}
const node = (id: string) => document.querySelector<HTMLElement>(`[data-object-id="${id}"]`);
const at = (id: string) => node(id)?.style.transform;

describe("ObjectLayer: placing", () => {
  it("a table or pivot takes its footprint, a chart its anchor and its pixels", () => {
    render(<ObjectLayer {...props([table("o1", 2, 1), pivot("p1", 12, 0), chart("c1", 3, 4)])} />);
    expect(at("o1")).toBe("translate3d(100px, 40px, 0)");
    expect([node("o1")!.style.width, node("o1")!.style.height]).toEqual(["200px", "140px"]);
    expect([at("p1"), node("p1")!.style.width, node("p1")!.style.height]).toEqual(["translate3d(0px, 240px, 0)", "200px", "80px"]);
    expect([at("c1"), node("c1")!.style.width, node("c1")!.style.height]).toEqual(["translate3d(400px, 60px, 0)", "300px", "200px"]);
    // the pane starts right of the row numbers and under the header, and cuts what slides past them
    const pane = node("o1")!.parentElement!;
    expect([pane.style.left, pane.style.top]).toEqual(["46px", "24px"]);
    // Cut, and never scrolled: a hidden pane moves when something in it takes the focus.
    expect(pane.className).toContain("overflow-clip");
  });

  it("scrolling moves the box once per frame and never renders", () => {
    render(<ObjectLayer {...props([table("o1", 2, 1)])} />);
    frame();
    seen.mockClear();
    const write = vi.spyOn(node("o1")!.style, "transform", "set");
    scrollTo(10, 5);
    scrollTo(20, 15);
    scrollTo(30, 25);
    expect(frames.size).toBe(1);
    frame();
    expect(at("o1")).toBe("translate3d(70px, 15px, 0)");
    expect(write).toHaveBeenCalledTimes(1);
    expect(seen).not.toHaveBeenCalled();
  });

  it("a resized row above moves the box in the same commit, before any frame", () => {
    const p = props([table("o1", 2, 1)]);
    const { rerender } = render(<ObjectLayer {...p} />);
    rerender(<ObjectLayer {...p} rows={makeAxis(1000, 20, new Map([[0, 70]]))} />);
    expect(at("o1")).toBe("translate3d(100px, 90px, 0)");
  });
});

describe("ObjectLayer: what is mounted", () => {
  it("an object more than one viewport away is not mounted; within one it is, marked not visible", () => {
    // view 800 x 400: rows 0..20. One viewport below ends at 800 px (row 40).
    render(<ObjectLayer {...props([table("near", 30, 0), table("far", 45, 0), table("right", 0, 30)])} />);
    expect(screen.getByTestId("in-near")).toHaveTextContent("plain away");
    expect(node("far")).toBeNull();
    expect(node("right")).toBeNull();
    scrollTo(0, 500);
    frame();
    expect(screen.getByTestId("in-near")).toHaveTextContent(/^plain$/);
    expect(screen.getByTestId("in-far")).toHaveTextContent("plain away");
    scrollTo(0, 5000);
    frame();
    expect(node("near")).toBeNull();
  });

  it("a mounted object is let go only past two viewports, so a small scroll back and forth keeps it", () => {
    // One view is 376 px (400 less the header). The object ends at 500 px: one view above ends at scroll 876, two at 1252.
    render(<ObjectLayer {...props([table("o1", 18, 0)])} />);
    const first = node("o1");
    for (const y of [900, 800, 1200, 900]) {
      scrollTo(0, y);
      frame();
      expect(node("o1")).toBe(first);
    }
    scrollTo(0, 1300);
    frame();
    expect(node("o1")).toBeNull();
    // and it comes back only within one
    scrollTo(0, 1000);
    frame();
    expect(node("o1")).toBeNull();
    scrollTo(0, 850);
    frame();
    expect(node("o1")).not.toBeNull();
  });

  it("an object with a focused child stays mounted off screen, and goes once focus leaves it", () => {
    render(<ObjectLayer {...props([table("o1", 0, 0)])} />);
    act(() => screen.getByTestId("in-o1").focus());
    scrollTo(0, 6000);
    frame();
    expect(document.activeElement).toBe(screen.getByTestId("in-o1"));
    expect(screen.getByTestId("in-o1")).toHaveTextContent("plain away");
    act(() => screen.getByTestId("in-o1").blur());
    frame();
    expect(node("o1")).toBeNull();
  });

  it("the scroller appearing late is picked up", () => {
    const p = props([table("o1", 0, 0)], { scroller: null });
    const { rerender } = render(<ObjectLayer {...p} />);
    expect(node("o1")).toBeNull();
    scroller.scrollTop = 20;
    rerender(<ObjectLayer {...p} scroller={scroller} />);
    expect(at("o1")).toBe("translate3d(0px, -20px, 0)");
    scrollTo(0, 60);
    frame();
    expect(at("o1")).toBe("translate3d(0px, -60px, 0)");
  });

  it("the listener is removed on unmount, and a frame asked for before does nothing", () => {
    const off = vi.spyOn(scroller, "removeEventListener");
    const { unmount } = render(<ObjectLayer {...props([table("o1", 0, 0)])} />);
    scrollTo(0, 10);
    expect(frames.size).toBe(1);
    unmount();
    expect(off.mock.calls.map(c => c[0])).toContain("scroll");
    expect(frames.size).toBe(0);
    scrollTo(0, 30);
    expect(frames.size).toBe(0);
  });

  it("the sheet changes while it scrolls: the new sheet's objects follow the new scroller only", () => {
    const other = makeScroller();
    const p = props([table("o1", 0, 0)]);
    const { rerender } = render(<ObjectLayer {...p} />);
    scrollTo(0, 200);
    rerender(<ObjectLayer {...p} objects={[table("o2", 1, 0)]} scroller={other} />);
    frame();
    expect(node("o1")).toBeNull();
    expect(at("o2")).toBe("translate3d(0px, 20px, 0)");
    scrollTo(0, 300);
    frame();
    expect(at("o2")).toBe("translate3d(0px, 20px, 0)");
    other.remove();
  });
});

describe("ObjectLayer: pointer", () => {
  it("the layer lets everything through; a table and a chart take every pointer event", () => {
    const p = props([table("o1", 0, 0), chart("c1", 0, 4)]);
    const { container } = render(<ObjectLayer {...p} />);
    expect((container.firstElementChild as HTMLElement).className).toContain("pointer-events-none");
    for (const id of ["o1", "c1"]) {
      expect(node(id)!.className).toContain("pointer-events-auto");
      fireEvent.pointerDown(screen.getByTestId(`in-${id}`));
      expect(p.onSelect).toHaveBeenLastCalledWith(id);
    }
  });

  it("a pivot's inside lets a click through to the grid while its border selects it", () => {
    const p = props([pivot("p1", 0, 0)]);
    render(<ObjectLayer {...p} />);
    expect(node("p1")!.className).not.toContain("pointer-events-auto");
    const strips = [...node("p1")!.querySelectorAll<HTMLElement>("[data-edge]")];
    expect(strips.map(s => s.dataset.edge)).toEqual(["top", "right", "bottom", "left"]);
    for (const s of strips) expect(s.className).toContain("pointer-events-auto");
    fireEvent.pointerDown(strips[1]!);
    expect(p.onSelect).toHaveBeenLastCalledWith("p1");
  });

  it("a press on the grid ends the selection", () => {
    const p = props([table("o1", 0, 0)], { selectedId: "o1" });
    render(<ObjectLayer {...p} />);
    expect(screen.getByTestId("in-o1")).toHaveTextContent("selected");
    fireEvent.pointerDown(scroller);
    expect(p.onSelect).toHaveBeenLastCalledWith(null);
  });

  it("the wheel over an object scrolls the sheet, unless the object used it", () => {
    render(<ObjectLayer {...props([table("o1", 0, 0)])} />);
    fireEvent.wheel(screen.getByTestId("in-o1"), { deltaX: 3, deltaY: 40 });
    expect(scroller.scrollBy).toHaveBeenCalledWith(3, 40);
    fireEvent.wheel(screen.getByTestId("in-o1"), { deltaY: 2, deltaMode: 1 });
    expect(scroller.scrollBy).toHaveBeenLastCalledWith(0, 40);
    screen.getByTestId("in-o1").addEventListener("wheel", e => e.preventDefault());
    fireEvent.wheel(screen.getByTestId("in-o1"), { deltaY: 7 });
    expect(scroller.scrollBy).toHaveBeenCalledTimes(2);
  });
});

describe("ObjectLayer: order and frozen columns", () => {
  it("charts draw above tables and pivots, each group in list order", () => {
    render(<ObjectLayer {...props([chart("c1", 0, 0), table("o1", 0, 0), chart("c2", 0, 1), pivot("p1", 10, 0)])} />);
    expect([...document.querySelectorAll<HTMLElement>("[data-object-id]")].map(e => e.dataset.objectId)).toEqual(["o1", "p1", "c1", "c2"]);
  });

  it("an anchor inside the frozen columns does not scroll sideways; one after them does, under them", () => {
    render(<ObjectLayer {...props([table("fixed", 0, 0, 5, 1), table("free", 0, 3)], { frozenCols: 2 })} />);
    scrollTo(150, 40);
    frame();
    expect(at("fixed")).toBe("translate3d(0px, -40px, 0)");
    // its pane starts at the end of the frozen columns (46 + 200), so 300 - 200 - 150
    expect(node("free")!.parentElement!.style.left).toBe("246px");
    expect(at("free")).toBe("translate3d(-50px, -40px, 0)");
  });

  it("a table half in the frozen columns stays put and is cut where its last cell now ends", () => {
    render(<ObjectLayer {...props([table("half", 0, 1, 5, 4)], { frozenCols: 2 })} />);
    expect(node("half")!.style.clipPath).toBe("");
    scrollTo(150, 0);
    frame();
    expect(at("half")).toBe("translate3d(100px, 0px, 0)");
    expect(node("half")!.style.clipPath).toBe("inset(0 150px 0 0)");
    // scrolled past its last column: only the frozen part (one column of 100 px) is left
    scrollTo(1000, 0);
    frame();
    expect(node("half")!.style.clipPath).toBe("inset(0 300px 0 0)");
    scrollTo(0, 0);
    frame();
    expect(node("half")!.style.clipPath).toBe("");
  });
});
