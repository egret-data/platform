import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { SheetObject, SheetTab, WorkbookDoc } from "@/api/generated/model";
import type { ChartObjectDoc } from "@/components/sheets/objects/chart/chartOps";
import { editState } from "@/components/sheets/collab/__tests__/fixtures";
import { readViewedTab } from "@/components/sheets/doc/viewedTab";
import { FakeObjectsServer, table } from "@/components/sheets/grid/__tests__/fakeObjectsServer";
import { WB_URL, WORKBOOK } from "@/components/sheets/grid/__tests__/fakeSheetsServer";
import { pass, renderWorkbook, stubLayout, unstubLayout, user } from "./objectsHarness";

/** Charts that change sheets, for people who each have a sheet of their own open: going there is no edit, and Undo survives the live view. */
vi.mock("@/hooks/useWorkspaceFeatures", () => ({ useWorkspacePermission: () => () => true, useWorkspaceFeatures: () => ["sheets"] }));
vi.mock("@/components/chart/ChartRenderer", () => ({ ChartRenderer: () => <div data-testid="drawing" /> }));

const ORDERS = table({ anchor: { r: 0, c: 1 }, size: { rows: 5, cols: 3 } });
const chart = (id: string, over: Partial<ChartObjectDoc> = {}): ChartObjectDoc =>
  ({ type: "chart", id, name: `Chart ${id}`, anchor: { r: 9, c: 5 }, px: { w: 360, h: 200 }, viz: { source: { tab: "o1" }, viz_type: "bar", filters: [], params: { version: 2, spec: { metrics: ["sum:order_id"], dimensions: ["status"], columns: [], filters: [], orderby: [], row_limit: 10000, rollup_groups: [], temporal_units: {} }, settings: { "cartesian.xAxis": "status", "cartesian.yMetrics": ["sum:order_id"] } } }, ...over }) as unknown as ChartObjectDoc;
const sheet = (key: string, name: string, objects?: SheetObject[]): SheetTab => ({ key, name, kind: "sheet", ...(objects === undefined ? {} : { objects }) });
const doc = (active_tab: string, ...tabs: SheetTab[]): WorkbookDoc => ({ schema: 2, active_tab, tabs });
const OWN = sheet("t9", "Chart a", [chart("a", { anchor: { r: 0, c: 0 }, fill_sheet: true, home: { tab: "s2", anchor: { r: 9, c: 5 } } })]);
const onNotes = () => doc("s1", sheet("s1", "Plan", [ORDERS]), sheet("s2", "Notes", [chart("a")]));
const onItsOwn = () => doc("s1", sheet("s1", "Plan", [ORDERS]), sheet("s2", "Notes"), OWN);

let server: FakeObjectsServer;
/** How often control of the workbook was asked for. */
let starts: number;
let push: (event: string, data: unknown) => void;
beforeEach(() => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  sessionStorage.clear();
  localStorage.clear();
  stubLayout();
  starts = 0;
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.useRealTimers();
  vi.unstubAllGlobals();
  unstubLayout();
});

async function open(from: WorkbookDoc, search = "") {
  server = new FakeObjectsServer(from);
  const install = server.installFetch.bind(server);
  server.installFetch = stub => {
    install(stub);
    const base = globalThis.fetch;
    const enc = new TextEncoder();
    stub("fetch", async (input: string, init?: RequestInit) => {
      const path = String(input).split("?")[0]!;
      if (path === `${WB_URL}/stream`) return new Response(new ReadableStream<Uint8Array>({ start: c => { push = (event, data) => c.enqueue(enc.encode(`event: ${event}\ndata: ${JSON.stringify(data)}\n\n`)); } }), { status: 200, headers: { "content-type": "text/event-stream" } });
      const answer = path === `${WB_URL}/dashboards` ? { items: [] } : path.endsWith("/viz/run") ? { columns: [{ name: "status", type: "varchar" }, { name: "sum:order_id", type: "double" }], rows: [["done", 1]], truncated: false, warnings: [], masked_fields: [], data_as_of: "2026-12-28T00:00:00Z" } : null;
      return answer === null ? base(input, init) : new Response(JSON.stringify(answer), { status: 200, headers: { "content-type": "application/json" } });
    });
  };
  renderWorkbook(server, { who: "free" }, search);
  const base = globalThis.fetch;
  vi.stubGlobal("fetch", (input: string, init?: RequestInit) => {
    if (String(input).startsWith(`${WB_URL}/edit/start`)) starts += 1;
    return base(input, init);
  });
  await screen.findAllByRole("tab");
  await waitFor(() => expect(document.querySelector("[data-name='sheet-tab-grid'] canvas, [data-name='chart-sheet']")).not.toBeNull());
  await pass(600);
}
const ids = () => server.workbook.doc.tabs!.map(t => (t.objects ?? []).map(o => o.id));
const frame = (id: string) => document.querySelector<HTMLElement>(`[data-object-id='${id}'] [data-name='chart-object']`);
const activeTab = () => screen.getAllByRole("tab").find(t => t.getAttribute("aria-selected") === "true")!.textContent;
const goTo = async (u: ReturnType<typeof user>, name: string) => {
  await u.click(screen.getByRole("tab", { name }));
  await waitFor(() => expect(activeTab()).toContain(name));
  await pass(600);
};
const choose = async (u: ReturnType<typeof user>, id: string, item: string) => {
  await u.click(await screen.findByRole("button", { name: `Actions for Chart ${id}` }));
  await u.click(within(await screen.findByRole("menu")).getByRole("menuitem", { name: item }));
  await pass(300);
};
const button = (name: "Undo" | "Redo") => screen.getByRole("button", { name });
const press = async (u: ReturnType<typeof user>, name: "Undo" | "Redo") => {
  await u.click(button(name));
  await pass(1700);
};
const reads = () => server.requests.filter(r => r.method === "GET" && r.path.split("?")[0] === WB_URL).length;
const event = (rev: number, doc_rev: number) => push("rev", { rev, version: server.workbook.version, layout_rev: server.workbook.layout_rev ?? 0, doc_rev, refresh_min_ms: 1000 });

describe("a chart's own sheet, and the sheet each person has open", () => {
  it("looking at it and away again saves nothing, takes no control and is no undo step", async () => {
    const u = user();
    await open(onItsOwn());
    await goTo(u, "Chart a");
    expect(document.querySelector("[data-name='chart-sheet']")).not.toBeNull();
    await goTo(u, "Notes");
    await goTo(u, "Chart a");
    await pass(3000);
    expect(server.puts).toHaveLength(0);
    expect(starts).toBe(0);
    expect(button("Undo")).toHaveAttribute("aria-disabled", "true");
  });

  it("moving a chart there from a sheet the workbook does not start on is one save and one undo step, which leads back to that sheet", async () => {
    const u = user();
    await open(onNotes());
    await goTo(u, "Notes");
    expect(starts).toBe(0);
    await choose(u, "a", "Move to own sheet");
    await waitFor(() => expect(ids()).toEqual([["o1"], [], ["a"]]));
    expect(activeTab()).toContain("Chart a");
    await pass(3000);
    // Going to the sheet it made is part of the move, not a save after it.
    expect(server.puts).toHaveLength(1);
    // Looking around in between is nothing to undo.
    await goTo(u, "Plan");
    await goTo(u, "Chart a");
    await press(u, "Undo");
    await waitFor(() => expect(ids()).toEqual([["o1"], ["a"]]));
    expect(activeTab()).toContain("Notes");
    expect(server.workbook.doc.active_tab).toBe("s1");
    expect(server.puts).toHaveLength(2);
    expect(button("Undo")).toHaveAttribute("aria-disabled", "true");
    await press(u, "Redo");
    await waitFor(() => expect(ids()).toEqual([["o1"], [], ["a"]]));
    expect(activeTab()).toContain("Chart a");
  });

  it("moving it back goes to its old sheet with it: one save, and one Undo brings its own sheet back on screen", async () => {
    const u = user();
    await open(onItsOwn());
    await goTo(u, "Chart a");
    await choose(u, "a", "Move back to Notes");
    await waitFor(() => expect(ids()).toEqual([["o1"], ["a"]]));
    expect(activeTab()).toContain("Notes");
    await waitFor(() => expect(frame("a")?.dataset.selected).toBe("true"));
    await pass(3000);
    expect(server.puts).toHaveLength(1);
    // Never a sheet that went with the move.
    expect(server.workbook.doc.tabs!.map(t => t.key)).toContain(server.workbook.doc.active_tab);
    expect(screen.queryByText(/was deleted by another editor/)).toBeNull();
    await press(u, "Undo");
    await waitFor(() => expect(ids()).toEqual([["o1"], [], ["a"]]));
    expect(activeTab()).toContain("Chart a");
    expect(server.workbook.doc.active_tab).toBe("s1");
    expect(button("Undo")).toHaveAttribute("aria-disabled", "true");
  });
});

describe("the panel of the conditional formats", () => {
  const rulesPanel = () => document.querySelector<HTMLElement>("[data-name='side-panel']");
  const openRules = async (u: ReturnType<typeof user>) => {
    await u.click(screen.getByRole("menuitem", { name: "Format" }));
    await u.click(await screen.findByRole("menuitemcheckbox", { name: "Conditional formatting" }).catch(() => screen.getByRole("menuitem", { name: "Conditional formatting" })));
    await waitFor(() => expect(document.querySelector("[data-name='cond-host'] [data-name='cond-panel']")).not.toBeNull());
  };
  const goToChart = async (u: ReturnType<typeof user>, name: string) => {
    await u.click(screen.getByRole("textbox", { name: "Name box" }));
    await u.keyboard("{Control>}a{/Control}");
    await u.keyboard(`${name}{Enter}`);
  };

  it("a chart reached from the Name box keeps the keys while the rules panel is open", async () => {
    const u = user();
    await open(doc("s1", sheet("s1", "Plan", [ORDERS, chart("a"), chart("b", { anchor: { r: 10, c: 1 } })])));
    await openRules(u);
    expect(rulesPanel()).toBeInTheDocument();
    expect(rulesPanel()!.querySelector("[data-name='cond-panel']")).not.toBeNull();
    await goToChart(u, "chart a");
    await waitFor(() => expect(document.activeElement).toBe(frame("a")));
    expect(frame("a")!.dataset.selected).toBe("true");
    expect(rulesPanel()!.querySelector("[data-name='cond-panel']")).not.toBeNull();
    fireEvent.keyDown(frame("a")!, { key: "ArrowRight" });
    await waitFor(() => expect(document.querySelector("[data-name='chart-live']")?.textContent).toBe("Moved to G10"));
    // Tab goes on to the next chart, the rules panel still open.
    fireEvent.keyDown(frame("a")!, { key: "Tab" });
    expect(document.activeElement).toBe(frame("b"));
    expect(frame("b")!.dataset.selected).toBe("true");
    expect(rulesPanel()!.querySelector("[data-name='cond-panel']")).not.toBeNull();
    expect(document.querySelector("[data-name='cond-host']")?.childElementCount ?? 0).toBeGreaterThan(0);
  });

  it("Escape closes one thing at a time while the rules panel is open", async () => {
    const u = user();
    await open(doc("s1", sheet("s1", "Plan", [ORDERS, chart("a")])));
    await openRules(u);
    await goToChart(u, "chart a");
    await waitFor(() => expect(document.activeElement).toBe(frame("a")));
    // The chart's menu closes first; the chart keeps the keys and the panel stays.
    fireEvent.keyDown(frame("a")!, { key: "F10", shiftKey: true });
    expect(await screen.findByRole("menu")).toBeInTheDocument();
    await u.keyboard("{Escape}");
    await waitFor(() => expect(screen.queryByRole("menu")).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(frame("a")));
    expect(rulesPanel()).toBeInTheDocument();
    // Then the chart gives the keys to the cell under its corner; the panel still stays.
    await u.keyboard("{Escape}");
    await waitFor(() => expect(document.activeElement).not.toBe(frame("a")));
    await waitFor(() => expect(screen.getByRole<HTMLInputElement>("textbox", { name: "Name box" }).value).toBe("F10"));
    expect(rulesPanel()!.querySelector("[data-name='cond-panel']")).not.toBeNull();
    // Inside the panel, a list closes before the panel does.
    await u.click(within(rulesPanel()!).getByRole("combobox", { name: "Rules for" }));
    expect(await screen.findByRole("listbox")).toBeInTheDocument();
    await u.keyboard("{Escape}");
    await waitFor(() => expect(screen.queryByRole("listbox")).toBeNull());
    expect(rulesPanel()).toBeInTheDocument();
    act(() => within(rulesPanel()!).getByRole("button", { name: "Close panel" }).focus());
    await u.keyboard("{Escape}");
    await waitFor(() => expect(rulesPanel()).toBeNull());
  });

  it("says that a chart's own sheet has no rules, and has them again once the chart is back", async () => {
    const u = user();
    await open(doc("s1", sheet("s1", "Plan", [ORDERS, chart("a")])));
    await u.click(screen.getByRole("menuitem", { name: "Format" }));
    await u.click(await screen.findByRole("menuitemcheckbox", { name: "Conditional formatting" }).catch(() => screen.getByRole("menuitem", { name: "Conditional formatting" })));
    await waitFor(() => expect(document.querySelector("[data-name='cond-host']")?.childElementCount).toBeGreaterThan(0));
    await choose(u, "a", "Move to own sheet");
    await waitFor(() => expect(document.querySelector("[data-name='chart-sheet']")).not.toBeNull());
    expect(screen.getByText("Open a sheet with cells to see its rules.")).toBeInTheDocument();
    expect(document.querySelector("[data-name='cond-host']")).toBeNull();
    await pass(1700);
    await press(u, "Undo");
    await waitFor(() => expect(document.querySelector("[data-name='cond-host']")?.childElementCount).toBeGreaterThan(0));
    // The chart is drawn over the cells beside it.
    expect(frame("a")).not.toBeNull();
  });
});

describe("a dashboard tile's link", () => {
  it.each(["?object=a", "?tab=s1&object=a"])("%s opens the sheet that holds the chart and no other, whatever was looked at or saved last; nothing is saved", async search => {
    localStorage.setItem("egret.sheets.viewed-tabs", JSON.stringify([[WORKBOOK, "s3"]]));
    const from = onNotes();
    const u = user();
    await open({ ...from, tabs: [...from.tabs!, sheet("s3", "Budget")] }, search);
    await waitFor(() => expect(frame("a")?.dataset.selected).toBe("true"));
    expect(activeTab()).toContain("Notes");
    // Every opened sheet is a line in the audit log; "o1" is what the chart reads.
    expect(server.openedTabs.filter(t => t !== "o1")).toEqual(["s2"]);
    expect(readViewedTab(WORKBOOK)).toBe("s2");
    // Used once: the person's own choice counts from here on.
    await goTo(u, "Plan");
    await pass(3000);
    expect(activeTab()).toContain("Plan");
    expect(server.puts).toHaveLength(0);
    expect(starts).toBe(0);
  });

  it("to a chart that is gone says so and opens the sheet this person looked at last", async () => {
    localStorage.setItem("egret.sheets.viewed-tabs", JSON.stringify([[WORKBOOK, "s2"]]));
    await open(onNotes(), "?object=zz");
    expect(await screen.findByText("That chart was deleted.")).toBeInTheDocument();
    expect(activeTab()).toContain("Notes");
  });
});

describe("the live event of an own save that comes before the save's answer", () => {
  /** Holds the answer to the next write that ends so; the server has already made it. */
  const holdAnswer = (method: string, end: string) => {
    const held: { go: (() => void) | null } = { go: null };
    server.delay = (m, path) => (held.go === null && m === method && path.split("?")[0]!.endsWith(end) ? new Promise<void>(resolve => (held.go = resolve)) : null);
    return held;
  };

  it("does not empty Undo of a chart that moved to its own sheet, nor load the workbook again", async () => {
    const u = user();
    await open(onNotes());
    await goTo(u, "Notes");
    push("hello", editState({ rev: server.rev }));
    await pass(100);
    const held = holdAnswer("PUT", WB_URL);
    await choose(u, "a", "Move to own sheet");
    await waitFor(() => expect(held.go).not.toBeNull());
    const before = reads();
    event(server.rev, 9);
    await pass(300);
    // The answer says the same as the event.
    await act(async () => held.go!());
    await pass(5000);
    expect(reads()).toBe(before);
    expect(activeTab()).toContain("Chart a");
    await press(u, "Undo");
    await waitFor(() => expect(ids()).toEqual([["o1"], ["a"]]));
    expect(activeTab()).toContain("Notes");
  });

  it("does not empty an Undo that was pressed before the answer: the copy of a chart is taken back", async () => {
    const u = user();
    await open(doc("s1", sheet("s1", "Plan", [ORDERS, chart("a")])));
    push("hello", editState({ rev: server.rev }));
    await pass(100);
    const held = holdAnswer("POST", "/cells");
    await choose(u, "a", "Duplicate");
    await waitFor(() => expect(held.go).not.toBeNull());
    expect(ids()[0]).toHaveLength(3);
    const before = reads();
    await u.click(button("Undo"));
    event(server.rev, 9);
    await pass(300);
    await act(async () => held.go!());
    await waitFor(() => expect(ids()).toEqual([["o1", "a"]]));
    await pass(5000);
    expect(reads()).toBe(before);
    expect(ids()).toEqual([["o1", "a"]]);
    expect(button("Redo")).not.toHaveAttribute("aria-disabled", "true");
  });
});
