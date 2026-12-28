import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useLayoutEffect, useMemo, useState } from "react";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { SheetObject, WorkbookDoc } from "@/api/generated/model";
import { withObjects } from "../../../doc/objects";
import { FUNCTIONS } from "../../../formula/fixtures";
import { FakeSheetsServer, WORKBOOK, WS, type Reply } from "../../../grid/__tests__/fakeSheetsServer";
import { SheetTabPane, type SheetTabPaneProps } from "../../../grid/sheet/SheetTabPane";
import type { CellOp } from "../../../grid/sheet/types";
import type { SheetOps } from "../../../grid/sheet/useSheetOps";
import { createRunQueue } from "../../../viz/runQueue";
import type { ChartObjectDoc } from "../chartOps";
import type { ChartScreen } from "../useChartHost";

/** Charts on a real sheet: columns are 120 wide, rows 21 high, the view is 900 × 400. */
const h = vi.hoisted(() => ({ draws: new Map<string, number>() }));
vi.mock("@/components/chart/ChartRenderer", () => ({
  ChartRenderer: ({ rows }: { rows: unknown[][] }) => {
    const text = JSON.stringify(rows);
    h.draws.set(text, (h.draws.get(text) ?? 0) + 1);
    return <div data-testid="drawing">{text}</div>;
  },
}));

const source = { type: "table" as const, database_id: "db1", catalog: "iceberg", schema: "sales", table: "orders" };
const DATA = { key: "t1", name: "Orders data", kind: "data" as const, source };
const DATA2 = { ...DATA, key: "t2", name: "Items data" };
const chart = (id: string, more: Partial<ChartObjectDoc> = {}): ChartObjectDoc => ({ type: "chart", id, name: `Chart ${id}`, anchor: { r: 1, c: 1 }, px: { w: 360, h: 200 }, viz: { source: { tab: "t1" }, viz_type: "bar", params: { version: 2, settings: {}, spec: { dimensions: ["region"] } }, filters: [] } as never, ...more });
const A = chart("a");
const B = chart("b", { anchor: { r: 4, c: 3 } });

let server: FakeSheetsServer;
let ops: SheetOps | null;
let client: QueryClient;
/** Opens of the data tab asked for, and what each but the first waits for. */
let openAsked = 0;
let openHold: Promise<void> | null = null;
let runs: { id: string; session: string }[];
let answer: (id: string, n: number) => Reply | Promise<Reply>;
/** Answers of `POST …/cells`, in order; then the change is made as the server makes it. */
let replies: ({ status: number; body: object } | Promise<void>)[];
const live: { now: WorkbookDoc; set: (d: WorkbookDoc) => void } = { now: null as never, set: () => {} };
const rowsOf = (id: string, n = 1): Reply => ({ status: 200, body: { columns: [{ name: "region", type: "varchar" }, { name: "n", type: "double" }], rows: [[id, n]], truncated: false, warnings: [], masked_fields: [], data_as_of: "2026-12-27T00:00:00Z" } });
const forbidden: Reply = { status: 403, body: { error: "no", code: "source_forbidden", object: "iceberg.sales.orders" } };

function make(objects: readonly SheetObject[], list: readonly CellOp[]): SheetObject[] {
  let out = [...objects];
  for (const op of list) {
    if (op.op === "object_insert") out.push(op.object);
    if (op.op === "object_delete") out = out.filter(o => o.id !== op.id);
    if (op.op === "object_move") out = out.map(o => (o.id === op.id ? { ...o, anchor: op.anchor } : o));
    if (op.op === "object_resize") out = out.map(o => (o.id === op.id ? ({ ...o, px: op.px } as SheetObject) : o));
    if (op.op === "object_order") {
      const o = out.find(x => x.id === op.id)!;
      out = out.filter(x => x !== o);
      out.splice(op.index, 0, o);
    }
  }
  return out;
}

beforeEach(() => {
  h.draws.clear();
  ops = null;
  openAsked = 0;
  openHold = null;
  runs = [];
  replies = [];
  answer = rowsOf;
  window.sessionStorage.clear();
  client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  server = new FakeSheetsServer();
  server.installFetch(vi.stubGlobal);
  const inner = globalThis.fetch;
  const json = (r: Reply) => new Response(JSON.stringify(r.body), { status: r.status, headers: { "content-type": "application/json" } });
  vi.stubGlobal("fetch", async (input: string, init?: RequestInit) => {
    const url = String(input);
    const run = /\/tabs\/([^/]+)\/viz\/run$/.exec(url);
    if (run !== null) {
      const id = run[1]!;
      runs.push({ id, session: (JSON.parse(init!.body as string) as { session: string }).session });
      const stopped = new Promise<never>((_, no) => init?.signal?.addEventListener("abort", () => no(new DOMException("aborted", "AbortError"))));
      return json(await Promise.race([Promise.resolve(answer(id, runs.filter(r => r.id === id).length)), stopped]));
    }
    if (url.endsWith("/tabs/t1/open") && ++openAsked > 1 && openHold !== null) await openHold;
    const reply = await inner(input, init);
    if (!url.endsWith("/tabs/s1/cells")) return reply;
    const own = replies.shift();
    if (own instanceof Promise) await own;
    else if (own !== undefined) return json(own);
    const { ops: sent } = JSON.parse(init!.body as string) as { ops: CellOp[] };
    const before = live.now.tabs![0]!.objects ?? [];
    return json({ status: 200, body: { ...((await reply.json()) as object), inverse: [{ op: "object_move", id: "a", anchor: A.anchor }], objects: [{ tab: "s1", objects: make(before, sent) }] } });
  });
  vi.stubGlobal("ResizeObserver", class {
    constructor(private readonly cb: ResizeObserverCallback) {}
    observe(target: Element) {
      this.cb([{ target, contentRect: { width: 900, height: 400 } } as ResizeObserverEntry], this as unknown as ResizeObserver);
    }
    unobserve() {}
    disconnect() {}
  });
  Element.prototype.scrollTo = vi.fn() as never;
  Element.prototype.scrollBy = vi.fn() as never;
  Object.defineProperties(HTMLElement.prototype, { clientWidth: { configurable: true, value: 900 }, clientHeight: { configurable: true, value: 400 } });
  vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(() => ({ x: 0, y: 0, left: 0, top: 0, right: 900, bottom: 400, width: 900, height: 400, toJSON: () => ({}) }) as DOMRect);
});
afterEach(async () => {
  await settle(20);
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  for (const side of ["clientWidth", "clientHeight"]) Reflect.deleteProperty(HTMLElement.prototype, side);
});

const settle = (ms = 30) => act(async () => void (await new Promise(r => setTimeout(r, ms))));
const box = (id: string) => document.querySelector<HTMLElement>(`[data-object-id='${id}']`)!;
const frame = (id: string) => box(id).querySelector<HTMLElement>("[data-name='chart-object']")!;
const drawing = (id: string) => box(id)?.querySelector("[data-testid='drawing']")?.textContent ?? null;
const sent = () => server.sheetOps.map(o => (o.body as { ops: CellOp[] }).ops);
const refusal = () => document.querySelector("[data-name='object-refusal']")?.textContent ?? null;
const ghost = () => document.querySelector("[data-name='object-ghost']")?.textContent ?? null;
const scroller = () => document.querySelector<HTMLElement>("[data-name='sheet-tab-grid'] .dvn-scroller")!;
const scrollTo = async (top: number) => {
  scroller().scrollTop = top;
  fireEvent.scroll(scroller());
  await settle(50);
};
const pointer = (type: string, el: Element | Window, x: number, y: number) =>
  act(() => void fireEvent(el, Object.assign(new MouseEvent(type, { clientX: x, clientY: y, button: 0, buttons: type === "pointerup" ? 0 : 1, bubbles: true, cancelable: true }), { pointerId: 1, pointerType: "mouse" })));
const dragBy = async (el: Element, dx: number, dy: number, drop = true) => {
  pointer("pointerdown", el, 300, 200);
  for (let i = 1; i <= 6; i++) pointer("pointermove", window, 300 + (dx * i) / 6, 200 + (dy * i) / 6);
  if (!drop) return;
  pointer("pointerup", window, 300 + dx, 200 + dy);
  await settle();
};
const menu = async (id: string) => {
  await userEvent.click(within(box(id)).getByRole("button", { name: /^Actions for/ }));
  return screen.findByRole("menu");
};
const names = (el: HTMLElement) => within(el).getAllByRole("menuitem").map(i => i.textContent);

function Screen({ first, more, own }: { first: WorkbookDoc; more: Partial<SheetTabPaneProps>; own: Partial<ChartScreen> }) {
  const [doc, setDoc] = useState(first);
  const [queue] = useState(() => createRunQueue({ max: 3 }));
  useLayoutEffect(() => {
    live.now = doc;
    live.set = setDoc;
  });
  const charts = useMemo(() => ({ doc, queue, savedRev: 1, canSave: false, ...own }), [doc, queue, own]);
  return <SheetTabPane ws={WS} workbookId={WORKBOOK} tab="s1" mode="light" canWrite functions={FUNCTIONS} user="u1" initialCell={{ row: 0, col: 0 }} objects={doc.tabs![0]!.objects} currentRev={() => server.rev} onRev={() => {}} onObjects={(_rev, changed) => setDoc(d => withObjects(d, changed))} onOps={o => { ops = o; }} charts={charts} {...more} />;
}
const NONE = {};
async function mount(objects: SheetObject[] = [A], more: Partial<SheetTabPaneProps> = {}, own: Partial<ChartScreen> = NONE, tabs: object[] = [DATA, DATA2]) {
  const doc = { schema: 2, active_tab: "s1", tabs: [{ key: "s1", name: "Plan", kind: "sheet", objects }, ...tabs] } as WorkbookDoc;
  server.workbook = { ...server.workbook, doc };
  const view = render(
    <QueryClientProvider client={client}>
      <MemoryRouter initialEntries={[`/explore/${WS}/sheets/${WORKBOOK}`]}>
        <Routes>
          <Route path="/explore/:workspace/sheets/:id" element={<Screen first={doc} more={more} own={own} />} />
        </Routes>
      </MemoryRouter>
    </QueryClientProvider>,
  );
  await waitFor(() => expect(scroller()).not.toBeNull());
  return view;
}
const drawn = (id = "a") => waitFor(() => expect(drawing(id)).toContain(id));

describe("moving, sizing and stacking a chart", () => {
  it("a drag anywhere on it snaps the corner to a cell and sends one op, on release; it is one undo step", async () => {
    await mount();
    await drawn();
    await dragBy(frame("a"), 250, 45, false);
    expect(ghost()).toBe("D4 · 360 × 200");
    expect(sent()).toEqual([]);
    pointer("pointerup", window, 550, 245);
    await settle();
    expect(sent()).toEqual([[{ op: "object_move", id: "a", anchor: { r: 3, c: 3 } }]]);
    expect(box("a").style.transform).toBe("translate3d(360px, 63px, 0)");
    expect(ghost()).toBeNull();
    // Moving asks the engine for nothing.
    expect(runs).toHaveLength(1);
    await act(async () => ops!.undo());
    expect(sent()).toHaveLength(2);
    expect(ops!.canUndo).toBe(false);
  });

  it.each([
    ["se", 37, 21, [{ op: "object_resize", id: "a", px: { w: 397, h: 221 } }]],
    ["w", -118, 0, [{ op: "object_resize", id: "a", px: { w: 480, h: 200 } }, { op: "object_move", id: "a", anchor: { r: 1, c: 0 } }]],
  ])("the %s grip: one request, one undo step", async (grip, dx, dy, want) => {
    await mount();
    await drawn();
    await dragBy(box("a").querySelector(`[data-grip='${grip}']`)!, dx, dy);
    expect(sent()).toEqual([want]);
    await act(async () => ops!.undo());
    expect(ops!.canUndo).toBe(false);
    // A new size redraws; it does not calculate.
    expect(runs).toHaveLength(1);
  });

  it("two dropped one after the other each stay where they were dropped until their own answer", async () => {
    let first!: () => void;
    let second!: () => void;
    replies = [new Promise<void>(r => (first = r)), new Promise<void>(r => (second = r))];
    await mount([A, B]);
    await drawn();
    await drawn("b");
    await dragBy(frame("a"), 250, 45);
    await dragBy(frame("b"), 120, 21);
    const at = () => [box("a").style.transform, box("b").style.transform];
    const dropped = ["translate3d(360px, 63px, 0)", "translate3d(480px, 105px, 0)"];
    expect(at()).toEqual(dropped);
    await act(async () => first());
    await settle();
    expect(at()).toEqual(dropped);
    await act(async () => second());
    await settle();
    expect(at()).toEqual(dropped);
    expect(sent()).toHaveLength(2);
  });

  it("Escape during the drag, a click, and a drag back to where it began send nothing", async () => {
    await mount();
    await drawn();
    await dragBy(frame("a"), 250, 45, false);
    act(() => void fireEvent.keyDown(window, { key: "Escape" }));
    expect(ghost()).toBeNull();
    pointer("pointerup", window, 550, 245);
    pointer("pointerdown", frame("a"), 300, 200);
    pointer("pointerup", window, 301, 201);
    await dragBy(frame("a"), 20, 5);
    expect(sent()).toEqual([]);
  });

  it("it stays where it was dropped while the change is on its way, and goes back with the server's sentence when that is refused", async () => {
    await mount();
    await drawn();
    let refuse!: () => void;
    replies.push(new Promise<void>((_, no) => (refuse = () => no(new Error("x")))).catch(() => undefined) as Promise<void>);
    replies.push({ status: 409, body: { error: "x", code: "object_overlap", details: { index: 0, object: "Big", reason: 'The chart "Big" fills this sheet' } } });
    // The first drop is made after a while …
    await dragBy(frame("a"), 250, 45);
    expect(box("a").style.transform).toBe("translate3d(360px, 63px, 0)");
    expect(live.now.tabs![0]!.objects![0]!.anchor).toEqual({ r: 1, c: 1 });
    await act(async () => refuse());
    await settle();
    expect(live.now.tabs![0]!.objects![0]!.anchor).toEqual({ r: 3, c: 3 });
    // … the second is refused.
    await dragBy(frame("a"), -250, 0);
    expect(box("a").style.transform).toBe("translate3d(360px, 63px, 0)");
    expect(refusal()).toContain('The chart "Big" fills this sheet.');
  });

  it("a refusal without words of its own speaks of a chart", async () => {
    await mount();
    await drawn();
    replies.push({ status: 501, body: { error: "", code: "not_implemented" } });
    await dragBy(frame("a"), 250, 45);
    expect(refusal()).not.toContain("table");
  });

  it("the menu restacks with one op, and says why it cannot", async () => {
    await mount([A, B]);
    await drawn("b");
    let m = await menu("a");
    expect(within(m).getByRole("menuitem", { name: "Send to back" })).toHaveAttribute("aria-disabled", "true");
    expect(within(m).getByRole("menuitem", { name: "Send to back" })).toHaveAttribute("title", "This chart is at the back already");
    await userEvent.click(within(m).getByRole("menuitem", { name: "Bring to front" }));
    await settle();
    expect(sent()).toEqual([[{ op: "object_order", id: "a", index: 1 }]]);
    const order = [...document.querySelectorAll("[data-object-id]")].map(e => e.getAttribute("data-object-id"));
    expect(order).toEqual(["b", "a"]);
    m = await menu("a");
    expect(within(m).getByRole("menuitem", { name: "Bring forward" })).toHaveAttribute("aria-disabled", "true");
  });
});

describe("the menu of a chart", () => {
  const all = ["Edit chart", "Bring to front", "Send to back", "Bring forward", "Send backward", "Move to own sheet", "Save to dashboard", "Duplicate", "Delete"];

  it("has everything for a person who may do everything", async () => {
    const own = { canSave: true, onEdit: vi.fn(), onOwnSheet: vi.fn() };
    await mount([A], {}, own);
    await drawn();
    expect(names(await menu("a"))).toEqual(all);
    await userEvent.click(screen.getByRole("menuitem", { name: "Edit chart" }));
    expect(own.onEdit).toHaveBeenCalledWith("a");
    await menu("a");
    await userEvent.click(screen.getByRole("menuitem", { name: "Move to own sheet" }));
    expect(own.onOwnSheet).toHaveBeenCalledWith("a");
    await menu("a");
    await userEvent.click(screen.getByRole("menuitem", { name: "Save to dashboard" }));
    expect(await screen.findByRole("dialog", { name: "Save to dashboard" })).toHaveTextContent("Adds Chart a as a tile.");
  });

  it("a reader sees only what works for them: Save to dashboard, or no menu at all, and has no grips", async () => {
    const view = await mount([A], { canWrite: false }, { canSave: true, onEdit: vi.fn(), onOwnSheet: vi.fn() });
    await drawn();
    expect(names(await menu("a"))).toEqual(["Save to dashboard"]);
    expect(box("a").querySelector("[data-grip]")).toBeNull();
    view.unmount();
    await mount([A], { canWrite: false });
    await drawn();
    expect(within(box("a")).queryByRole("button")).toBeNull();
    await dragBy(frame("a"), 250, 45);
    fireEvent.keyDown(frame("a"), { key: "Delete" });
    await settle();
    expect(sent()).toEqual([]);
  });

  it("on a phone a writer reads too: no stacking, copy or delete, by menu or by key", async () => {
    await mount([A], { viewOnly: true }, { canSave: true });
    await drawn();
    expect(names(await menu("a"))).toEqual(["Save to dashboard"]);
    fireEvent.keyDown(document.body, { key: "Escape" });
    fireEvent.keyDown(frame("a"), { key: "Delete" });
    await settle();
    expect(sent()).toEqual([]);
  });

  it("Duplicate and Delete; Delete by key too, which never reaches the cell selected before", async () => {
    await mount();
    await drawn();
    await menu("a");
    await userEvent.click(screen.getByRole("menuitem", { name: "Duplicate" }));
    await settle();
    expect(sent()).toMatchObject([[{ op: "object_insert", object: { id: "o1", name: "Chart a (2)", anchor: { r: 2, c: 2 } } }]]);
    pointer("pointerdown", frame("a"), 300, 200);
    expect(document.activeElement).toBe(frame("a"));
    // The sheet and the screen listen for keys too: of a chart's they hear only undo and redo.
    const heard: string[] = [];
    const listen = (e: KeyboardEvent) => heard.push(e.key);
    window.addEventListener("keydown", listen);
    for (const key of ["x", "ArrowDown", "F2"]) fireEvent.keyDown(frame("a"), { key });
    fireEvent.keyDown(frame("a"), { key: "z", ctrlKey: true });
    window.removeEventListener("keydown", listen);
    expect(heard).toEqual(["z"]);
    await settle();
    server.sheetOps.splice(1);
    fireEvent.keyDown(frame("a"), { key: "Delete" });
    await waitFor(() => expect(box("a")).toBeNull());
    expect(sent()[1]).toEqual([{ op: "object_delete", id: "a" }]);
    expect(document.activeElement?.tagName).toBe("CANVAS");
  });
});

describe("what a chart says in place of its drawing", () => {
  const says = (id = "a") => box(id).textContent;

  it("loading, with Cancel after a second; stopped, it says so and Retry runs it", async () => {
    let go!: (r: Reply) => void;
    answer = () => new Promise<Reply>(r => (go = r));
    await mount();
    await waitFor(() => expect(says()).toContain("Calculating…"));
    await waitFor(() => expect(within(box("a")).getByRole("button", { name: "Cancel" })).toBeVisible(), { timeout: 2_000 });
    await userEvent.click(within(box("a")).getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(says()).toContain("The calculation was stopped."));
    await userEvent.click(within(box("a")).getByRole("button", { name: "Retry" }));
    await waitFor(() => expect(runs).toHaveLength(2));
    await act(async () => go(rowsOf("a")));
    await drawn();
  });

  it("no rows", async () => {
    answer = () => ({ ...rowsOf("a"), body: { ...(rowsOf("a").body as object), rows: [] } });
    await mount();
    await waitFor(() => expect(says()).toContain("No data for this chart."));
  });

  it("a source that was deleted: nothing is asked", async () => {
    await mount([chart("a", { viz: { ...A.viz, source: { tab: "gone" } } })]);
    await waitFor(() => expect(says()).toContain("The source of this chart was deleted. Pick another source."));
    await settle(100);
    expect(runs).toEqual([]);
  });

  it("an engine error in the server's words, and Retry", async () => {
    answer = (id, n) => (n === 1 ? { status: 400, body: { error: "Column region has no numbers.", code: "viz_aggregate_not_allowed" } } : rowsOf(id));
    await mount();
    await waitFor(() => expect(says()).toContain("Column region has no numbers."));
    await userEvent.click(within(box("a")).getByRole("button", { name: "Retry" }));
    await drawn();
  });

  it("still busy after every retry", async () => {
    const queue = createRunQueue({ max: 3, jitter: () => 0 });
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      answer = () => ({ status: 429, body: { error: "busy", code: "too_many_runs" } });
      await mount([A], {}, { queue });
      for (let i = 0; i < 12; i++) await act(async () => void (await vi.advanceTimersByTimeAsync(1_000)));
      expect(says()).toContain("Too many charts are loading. Try again.");
      expect(runs).toHaveLength(4);
    } finally {
      vi.useRealTimers();
    }
  });

  it("an expired session opens the source again, once for each session", async () => {
    // One is told while the source is already being opened again for the other.
    let tell!: () => void;
    const told = new Promise<void>(r => (tell = r));
    let opened!: () => void;
    answer = (id, n) => (n === 1 ? (id === "a" ? Promise.resolve() : told).then(() => ({ status: 410, body: { error: "gone", code: "session_expired" } })) : rowsOf(id));
    await mount([A, chart("c", { anchor: { r: 3, c: 3 } })]);
    openHold = new Promise<void>(r => (opened = r));
    await waitFor(() => expect(openAsked).toBe(2));
    await act(async () => tell());
    await settle();
    await act(async () => opened());
    await drawn();
    await drawn("c");
    // Both met it; the source they share was opened again once.
    expect(openAsked).toBe(2);
    const before = runs.length;
    answer = () => ({ status: 410, body: { error: "This session expired.", code: "session_expired" } });
    await act(async () => void client.invalidateQueries({ queryKey: ["sheetsRunViz"] }));
    for (let i = 0; i < 6; i++) await settle(50);
    // Asked, opened again, asked once more: then it is said, with Retry.
    expect(runs.length - before).toBeLessThanOrEqual(6);
    expect(within(box("a")).getByRole("button", { name: "Retry" })).toBeVisible();
  });

  it("no_access_drops_the_old_rows: the drawing and the kept rows go, frame, name and place stay, neighbours do not render again", async () => {
    await mount([A, chart("b", { anchor: B.anchor, viz: { ...A.viz, source: { tab: "t2" } } })]);
    await drawn("a");
    await drawn("b");
    const place = box("a").style.transform;
    const before = h.draws.get(drawing("b")!);
    answer = id => (id === "a" ? forbidden : rowsOf(id));
    const { refreshSource } = await import("../../../viz/linking");
    await act(async () => refreshSource(client, WS, WORKBOOK, "t1"));
    await waitFor(() => expect(says("a")).toContain("You don't have access to the data behind this chart."));
    expect(drawing("a")).toBeNull();
    expect(says("a")).toContain("Chart a");
    expect(box("a").style.transform).toBe(place);
    const kept = client.getQueryCache().findAll({ queryKey: ["sheetsRunViz", WS, WORKBOOK, "a"] });
    expect(kept.map(q => q.state.data)).toEqual(kept.map(() => undefined));
    expect(h.draws.get(drawing("b")!)).toBe(before);
    const asked = runs.length;
    await settle(100);
    expect(runs).toHaveLength(asked);
  });

  it("a source that may not even be opened again takes the rows too", async () => {
    await mount();
    await drawn();
    server.onOpen = () => forbidden;
    const { refreshSource } = await import("../../../viz/linking");
    await act(async () => refreshSource(client, WS, WORKBOOK, "t1").catch(() => undefined));
    await waitFor(() => expect(says()).toContain("You don't have access"));
    expect(client.getQueryCache().findAll({ queryKey: ["sheetsRunViz"] }).every(q => q.state.data === undefined)).toBe(true);
  });
});

describe("a chart whose source was refused starts empty", () => {
  const again = () => act(async () => void client.invalidateQueries({ queryKey: ["sheetsRunViz", WS, WORKBOOK, "a"] }));
  const refresh = async () => {
    const { refreshSource } = await import("../../../viz/linking");
    await act(async () => refreshSource(client, WS, WORKBOOK, "t1").catch(() => undefined));
  };
  const change = () => act(async () => live.set({ ...live.now, tabs: live.now.tabs!.map(t => (t.key === "s1" ? { ...t, objects: [{ ...A, viz: { ...A.viz, viz_type: "line" } }] } : t)) }));
  const says = () => box("a").textContent;

  it.each([["its source is refreshed", refresh], ["someone changes it", change], ["it is run again", again]])("when %s", async (_, next) => {
    await mount();
    await drawn();
    answer = () => forbidden;
    await again();
    await waitFor(() => expect(says()).toContain("You don't have access"));
    let go!: (r: Reply) => void;
    answer = () => new Promise<Reply>(r => (go = r));
    const before = runs.length;
    await next();
    await waitFor(() => expect(runs.length).toBeGreaterThan(before));
    expect(drawing("a")).toBeNull();
    await act(async () => go(rowsOf("a", 2)));
    await waitFor(() => expect(drawing("a")).toBe('[["a",2]]'));
  });

  it("when its open was refused and is asked again", async () => {
    await mount();
    await drawn();
    const real = server.handle.bind(server);
    server.handle = (m, u, b, hd) => (u.endsWith("/tabs/t1/open") ? forbidden : real(m, u, b, hd));
    await refresh();
    await waitFor(() => expect(says()).toContain("You don't have access"));
    server.handle = real;
    answer = () => new Promise<Reply>(() => undefined);
    const before = runs.length;
    await refresh();
    await waitFor(() => expect(runs.length).toBeGreaterThan(before));
    expect(drawing("a")).toBeNull();
  });
});

describe("which charts run", () => {
  it("a source without a session (not pinned to a moment) draws too, and again once it was refreshed", async () => {
    const real = server.handle.bind(server);
    server.handle = (m, u, b, hd) => {
      const r = real(m, u, b, hd);
      return u.endsWith("/tabs/t1/open") ? { ...r, body: { ...(r.body as object), session: null } } : r;
    };
    await mount();
    await drawn();
    expect(runs).toEqual([{ id: "a", session: "" }]);
    await settle(80);
    expect(runs).toHaveLength(1);
    answer = id => rowsOf(id, 2);
    const { refreshSource } = await import("../../../viz/linking");
    await act(async () => refreshSource(client, WS, WORKBOOK, "t1"));
    await waitFor(() => expect(drawing("a")).toBe('[["a",2]]'));
  });

  it("a source of an engine that draws no charts: the server's sentence, not a blank chart", async () => {
    const real = server.handle.bind(server);
    server.handle = (m, u, b, hd) => {
      const r = real(m, u, b, hd);
      return u.endsWith("/tabs/t1/open") ? { ...r, body: { ...(r.body as object), session: null } } : r;
    };
    answer = () => ({ status: 400, body: { error: "Pivots and charts need a Trino connection.", code: "unsupported_engine" } });
    await mount();
    await waitFor(() => expect(box("a").textContent).toContain("Pivots and charts need a Trino connection."));
    expect(runs).toEqual([{ id: "a", session: "" }]);
  });

  it("scrolling draws no chart again that stays on screen, also when another one comes in", async () => {
    await mount([A, chart("c", { anchor: { r: 21, c: 0 } })]);
    await drawn();
    await drawn("c");
    const before = h.draws.get(drawing("a")!);
    await scrollTo(60);
    await scrollTo(150);
    expect(box("c").style.transform).toBe("translate3d(0px, 291px, 0)");
    expect(h.draws.get(drawing("a")!)).toBe(before);
  });

  it("one more than a screen away is not mounted and asks nothing; it runs once when it comes near, and scrolling back uses the kept answer", async () => {
    await mount([chart("a", { anchor: { r: 60, c: 0 } })]);
    await settle(150);
    expect(box("a")).toBeNull();
    expect(runs).toEqual([]);
    expect(server.openedTabs).toEqual(["s1"]);
    await scrollTo(1_100);
    await drawn();
    await scrollTo(0);
    expect(box("a")).toBeNull();
    await scrollTo(1_100);
    await drawn();
    expect(runs).toHaveLength(1);
  });

  it("charts on one source share its session, and no more than three run at once, those on screen first", async () => {
    const held: (() => void)[] = [];
    let now = 0;
    let most = 0;
    answer = id => new Promise<Reply>(r => {
      most = Math.max(most, ++now);
      held.push(() => {
        now -= 1;
        r(rowsOf(id));
      });
    });
    const near = ["n1", "n2"].map((id, i) => chart(id, { anchor: { r: 25 + i, c: 0 } }));
    const on = ["v1", "v2", "v3", "v4"].map((id, i) => chart(id, { anchor: { r: i, c: i } }));
    await mount([...near, ...on]);
    while (runs.length < 6) {
      await waitFor(() => expect(held.length).toBeGreaterThan(0));
      await act(async () => held.shift()!());
      await settle(10);
    }
    expect(most).toBe(3);
    expect(new Set(runs.map(r => r.session)).size).toBe(1);
    expect(runs.slice(-2).map(r => r.id).sort()).toEqual(["n1", "n2"]);
  });

  it("one that comes on screen goes before one that waits just off it", async () => {
    const held: (() => void)[] = [];
    answer = id => new Promise<Reply>(r => held.push(() => r(rowsOf(id))));
    const on = ["v1", "v2", "v3"].map((id, i) => chart(id, { anchor: { r: i, c: i } }));
    await mount([...on, chart("n1", { anchor: { r: 26, c: 0 } })]);
    await waitFor(() => expect(runs).toHaveLength(3));
    await settle(350);
    await act(async () => live.set({ ...live.now, tabs: live.now.tabs!.map(t => (t.key === "s1" ? { ...t, objects: [...t.objects!, chart("v4", { anchor: { r: 3, c: 3 } })] } : t)) }));
    await settle(50);
    expect(runs).toHaveLength(3);
    await act(async () => held.shift()!());
    await waitFor(() => expect(runs).toHaveLength(4));
    expect(runs[3]!.id).toBe("v4");
    await act(async () => held.shift()!());
    await waitFor(() => expect(runs.at(-1)!.id).toBe("n1"));
  });

  it("a click on it selects the chart and not the cell under it; the toolbar says what is selected", async () => {
    let api: import("../../../shell/gridApi").SheetGridApi | null = null;
    await mount([A], { onApi: a => { api = a; } });
    await drawn();
    pointer("pointerdown", frame("a"), 300, 200);
    pointer("pointerup", window, 300, 200);
    await settle();
    expect(api!.object).toEqual({ type: "chart", id: "a", name: "Chart a" });
    expect(frame("a")).toHaveAttribute("data-selected", "true");
    fireEvent.keyDown(frame("a"), { key: "Escape" });
    await settle();
    expect(api!.object ?? null).toBeNull();
  });
});
