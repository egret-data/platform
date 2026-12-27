import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AuthContext } from "@/auth/useAuth";
import { ThemeProvider } from "@/components/theme-provider";
import { TooltipProvider } from "@/components/ui/tooltip";
import { FakeSheetsServer, TAB, WB_URL, WORKBOOK, WS } from "@/components/sheets/grid/__tests__/fakeSheetsServer";
import type { SheetTab, SheetViz } from "@/api/generated/model";
import SheetView from "../SheetView";

const h = vi.hoisted(() => ({ perms: new Set<string>() }));
vi.mock("@/hooks/useWorkspaceFeatures", () => ({
  useWorkspacePermission: () => (p: string | readonly string[] | undefined) =>
    p === undefined || (typeof p === "string" ? h.perms.has(p) : p.some((x) => h.perms.has(x))),
  useWorkspaceFeatures: () => ["sheets"],
}));

let server: FakeSheetsServer;
/** Requests to the viz routes, which the shared fake does not serve. */
const viz = { runs: [] as { tab: string; body: { session: string } }[], drills: [] as { tab: string; body: { session: string; cell: object } }[], drillReply: null as null | { status: number; body: unknown }, dashboards: [] as { dashboard_id: string; name: string; tab_keys: string[] }[] };

const RESULT = {
  columns: [{ name: "status", type: "varchar" }, { name: "count:*", type: "bigint" }, { name: "__grp_0", type: "integer" }],
  rows: [["open", 7, 0], ["done", 3, 0], [null, 10, 1]],
  truncated: false, warnings: [], masked_fields: [], data_as_of: "2026-12-22T07:45:00Z",
};
const json = (status: number, body: unknown) => new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });

function renderScreen() {
  server.installFetch(vi.stubGlobal);
  const base = globalThis.fetch;
  vi.stubGlobal("fetch", async (input: string, init?: RequestInit) => {
    const url = String(input);
    const m = /\/tabs\/([^/]+)\/viz\/(run|drill)$/.exec(url);
    if (m && init?.method === "POST") {
      const body = JSON.parse(String(init.body));
      if (m[2] === "run") { viz.runs.push({ tab: m[1]!, body }); return json(200, RESULT); }
      viz.drills.push({ tab: m[1]!, body });
      return viz.drillReply ? json(viz.drillReply.status, viz.drillReply.body)
        : json(200, { tab: { key: "", name: "Orders – open", kind: "data", source: server.workbook.doc.tabs![0]!.source, filters: [{ column: "status", op: "eq", values: ["open"] }] } });
    }
    if (url === `${WB_URL}/dashboards`) return json(200, { items: viz.dashboards });
    return base(input, init);
  });
  return render(
    <AuthContext.Provider value={{ me: { user_id: "u1", email: "me@example.com", platform_roles: [], permissions: [] }, isLoading: false }}>
      <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
        <ThemeProvider defaultTheme="light">
          <TooltipProvider>
            <MemoryRouter initialEntries={[`/explore/${WS}/sheets/${WORKBOOK}`]}>
              <Routes>
                <Route path="/explore/:workspace/sheets/:id" element={<SheetView />} />
              </Routes>
            </MemoryRouter>
          </TooltipProvider>
        </ThemeProvider>
      </QueryClientProvider>
    </AuthContext.Provider>,
  );
}

const user = () => userEvent.setup({ advanceTimers: vi.advanceTimersByTime });
const lastPut = () => server.puts[server.puts.length - 1]!;
const pastDebounce = () => act(async () => { await vi.advanceTimersByTimeAsync(1600); });

const pivotViz = (source: object, viz_type = "pivot_table"): SheetViz => ({
  source, viz_type, filters: [],
  params: { version: 2, spec: {}, settings: { "pivot.rows": ["status"], "pivot.cols": [], "pivot.metrics": ["count:*"] } },
}) as SheetViz;

function seedDoc(active: string, withCostsTab = true) {
  const tabs: SheetTab[] = [
    server.workbook.doc.tabs![0]!,
    { key: "p1", name: "Revenue by region", kind: "pivot", viz: pivotViz({ tab: TAB }) },
    { key: "c1", name: "Revenue chart", kind: "chart", viz: pivotViz({ pivot: "p1" }, "bar") },
  ];
  if (withCostsTab) tabs.push({ key: "t2", name: "Costs", kind: "data", source: server.workbook.doc.tabs![0]!.source });
  server.workbook.doc = { ...server.workbook.doc, tabs, active_tab: active };
}

async function deleteTab(u: ReturnType<typeof user>, name: string) {
  await u.pointer({ keys: "[MouseRight]", target: screen.getByRole("tab", { name: new RegExp(name) }) });
  await u.click(await screen.findByRole("menuitem", { name: "Delete" }));
}

beforeEach(() => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  vi.stubGlobal("ResizeObserver", class {
    constructor(private readonly cb: ResizeObserverCallback) {}
    // The toolbar is given room for every group, so Refresh is on it and not in its More panel.
    observe(target: Element) { this.cb([{ target, contentRect: { width: target.getAttribute("role") === "toolbar" ? 2000 : 900, height: 400 } } as ResizeObserverEntry], this as unknown as ResizeObserver); }
    unobserve() {}
    disconnect() {}
  });
  HTMLElement.prototype.getBoundingClientRect = () => ({ x: 0, y: 0, left: 0, top: 0, right: 900, bottom: 400, width: 900, height: 400, toJSON: () => ({}) }) as DOMRect;
  h.perms = new Set(["sheet:read", "sheet:write", "sheet:manage"]);
  server = new FakeSheetsServer();
  viz.runs = []; viz.drills = []; viz.drillReply = null; viz.dashboards = [];
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe("workbook screen: the server moves the workbook to schema 2", () => {
  it("the save's reply is shown: the strip follows to the host sheet, and the open pivot editor keeps its object", async () => {
    seedDoc("p1");
    const { tabs } = server.workbook.doc;
    server.upgradeOnPut = (doc) => ({
      schema: 2, active_tab: "s2",
      tabs: [
        { key: "s1", name: "Orders", kind: "sheet", objects: [{ type: "table", id: TAB, name: "Orders", anchor: { r: 0, c: 0 }, size: { rows: 15, cols: 1 }, fill_sheet: true, source: tabs![0]!.source! }] },
        { key: "s2", name: doc.tabs![1]!.name, kind: "sheet", objects: [{ type: "pivot", id: "p1", name: "Revenue by region", anchor: { r: 0, c: 0 }, viz: tabs![1]!.viz! }] },
      ],
    });
    const u = user();
    const { container } = renderScreen();
    const panel = () => container.querySelector('[data-name="side-panel"]');
    await waitFor(() => expect(panel()).not.toBeNull());
    const before = panel();
    await u.type(screen.getByRole("textbox", { name: "Workbook name" }), "!");
    await pastDebounce();
    const active = () => within(screen.getByRole("tablist")).getByRole("tab", { selected: true });
    await waitFor(() => expect(active()).toHaveAttribute("data-tab-key", "s2"));
    expect(active()).toHaveAccessibleName("Revenue by region");
    expect(panel()).toBe(before);
    expect(within(panel() as HTMLElement).getByRole("group", { name: "Values" })).toBeInTheDocument();
    expect((screen.getByRole("textbox", { name: "Workbook name" }) as HTMLInputElement).value).toMatch(/!$/);
    expect(server.puts).toHaveLength(1);
  });
});

describe("workbook screen: drill-through", () => {
  it("double-click on a pivot value adds the returned data tab, switches to it and saves; one Undo removes it", async () => {
    seedDoc("p1");
    const u = user();
    renderScreen();
    const result = await screen.findByTestId("pivot-result");
    await u.dblClick(within(result).getByText("7"));
    const strip = screen.getByRole("tablist");
    await waitFor(() => expect(within(strip).getByRole("tab", { name: /Orders – open/ })).toHaveAttribute("aria-selected", "true"));
    expect(viz.drills).toHaveLength(1);
    expect(viz.drills[0]!.tab).toBe("p1");
    expect(viz.drills[0]!.body.cell).toEqual({ status: "open" });
    await pastDebounce();
    await waitFor(() => expect(server.puts.length).toBeGreaterThan(0));
    const added = lastPut().doc.tabs!.find(t => t.name === "Orders – open")!;
    expect(added).toMatchObject({ kind: "data", filters: [{ column: "status", op: "eq", values: ["open"] }] });
    expect(added.key).not.toBe("");
    expect(lastPut().doc.active_tab).toBe(added.key);

    await u.click(screen.getByRole("button", { name: "Undo" }));
    expect(within(screen.getByRole("tablist")).queryByRole("tab", { name: /Orders – open/ })).toBeNull();
    expect(within(screen.getByRole("tablist")).getByRole("tab", { name: /Revenue by region/ })).toHaveAttribute("aria-selected", "true");
  });

  it("410 shows the refresh prompt and adds no tab", async () => {
    seedDoc("p1");
    viz.drillReply = { status: 410, body: { error: "The data changed", code: "viz_source_changed" } };
    const u = user();
    renderScreen();
    await u.dblClick(within(await screen.findByTestId("pivot-result")).getByText("7"));
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("The data changed since this pivot was calculated.");
    expect(within(alert).getByRole("button", { name: "Refresh" })).toBeInTheDocument();
    expect(within(screen.getByRole("tablist")).queryByRole("tab", { name: /Orders – open/ })).toBeNull();
  });

  it("at the tab limit nothing is requested", async () => {
    seedDoc("p1");
    server.settingsOverride = { status: 200, body: { max_tabs: 4, window_max_rows: 500, copy_max_cells: 100000 } };
    const u = user();
    renderScreen();
    await u.dblClick(within(await screen.findByTestId("pivot-result")).getByText("7"));
    expect(await screen.findByRole("alert")).toHaveTextContent("at most 4 tabs");
    expect(viz.drills).toHaveLength(0);
  });
});

describe("workbook screen: deleting a tab that pivots and charts read", () => {
  it("asks 'Also delete …?' with the dashboards warning; confirming removes all in one change and one Undo brings all back", async () => {
    seedDoc("p1");
    viz.dashboards = [{ dashboard_id: "d1", name: "Board A", tab_keys: ["c1"] }, { dashboard_id: "d2", name: "Board B", tab_keys: ["c1"] }];
    const u = user();
    renderScreen();
    await screen.findByTestId("pivot-result");
    await deleteTab(u, "Orders");
    const dialog = await screen.findByRole("alertdialog");
    expect(dialog).toHaveTextContent("Also delete Revenue by region and Revenue chart?");
    await waitFor(() => expect(dialog).toHaveTextContent("Revenue chart is on 2 dashboards"));
    await u.click(within(dialog).getByRole("button", { name: "Delete 3 tabs" }));
    const strip = screen.getByRole("tablist");
    expect(within(strip).getAllByRole("tab").map(t => t.textContent)).toEqual([expect.stringContaining("Costs")]);
    await pastDebounce();
    await waitFor(() => expect(server.puts.length).toBeGreaterThan(0));
    expect(lastPut().doc.tabs!.map(t => t.key)).toEqual(["t2"]);

    await u.click(screen.getByRole("button", { name: "Undo" }));
    expect(within(screen.getByRole("tablist")).getAllByRole("tab")).toHaveLength(4);
  });

  it("a failed dashboards lookup still asks, without the dashboards line", async () => {
    seedDoc("p1");
    const u = user();
    renderScreen();
    await screen.findByTestId("pivot-result");
    const orig = globalThis.fetch;
    vi.stubGlobal("fetch", (input: string, init?: RequestInit) => (String(input).endsWith("/dashboards") ? Promise.resolve(json(500, { error: "x" })) : orig(input, init)));
    await deleteTab(u, "Orders");
    const dialog = await screen.findByRole("alertdialog");
    expect(dialog).toHaveTextContent("Also delete Revenue by region and Revenue chart?");
    expect(dialog).not.toHaveTextContent("dashboard");
  });

  it("deleting the only data tab with everything that reads it would empty the workbook: it says so and deletes nothing", async () => {
    seedDoc("p1", false);
    const u = user();
    renderScreen();
    await screen.findByTestId("pivot-result");
    await deleteTab(u, "Orders");
    await u.click(within(await screen.findByRole("alertdialog")).getByRole("button", { name: "Delete 3 tabs" }));
    expect(await screen.findByText(/A workbook needs at least one tab/)).toBeInTheDocument();
    expect(within(screen.getByRole("tablist")).getAllByRole("tab")).toHaveLength(3);
  });
});

describe("workbook screen: refresh linking", () => {
  it("Reload after a conflict opens the data tab again and the pivot re-runs on the new session only", async () => {
    seedDoc("p1");
    const u = user();
    renderScreen();
    await screen.findByTestId("pivot-result");
    await waitFor(() => expect(viz.runs).toHaveLength(1));
    const first = viz.runs[0]!.body.session;
    server.putOverride = () => ({ status: 409, body: { error: "The workbook changed", code: "version_conflict" } });
    const name = screen.getByRole("textbox", { name: "Workbook name" });
    await u.clear(name);
    await u.type(name, "Renamed");
    await pastDebounce();
    server.putOverride = null;
    await u.click(await screen.findByRole("button", { name: "Reload" }));
    await waitFor(() => expect(viz.runs.length).toBeGreaterThan(1));
    expect(viz.runs.at(-1)!.body.session).not.toBe(first);
    expect(server.openedTabs.filter(t => t === TAB).length).toBeGreaterThan(1);
  });

  it("Refresh on a data tab opens it again; its pivot and the chart on that pivot re-run on the new session, the other data tab is not opened", async () => {
    seedDoc("t2");
    const u = user();
    renderScreen();
    const strip = () => screen.getByRole("tablist");
    const go = async (name: RegExp) => { await u.click(within(strip()).getByRole("tab", { name })); };
    await waitFor(() => expect(server.openedTabs).toContain("t2"));
    await go(/Revenue by region/);
    await waitFor(() => expect(viz.runs.some(r => r.tab === "p1")).toBe(true));
    const opensBeforeGrid = server.openedTabs.filter(t => t === TAB).length;
    await go(/^Orders/);
    await waitFor(() => expect(server.openedTabs.filter(t => t === TAB)).toHaveLength(opensBeforeGrid + 1));
    const ordersOpens = opensBeforeGrid + 1;
    const before = server.sessions.at(-1)!;
    const costsOpens = server.openedTabs.filter(t => t === "t2").length;

    await u.click(await screen.findByRole("button", { name: "Refresh" }));
    await waitFor(() => expect(server.openedTabs.filter(t => t === TAB)).toHaveLength(ordersOpens + 1));
    const fresh = server.sessions.at(-1)!;
    expect(fresh).not.toBe(before);

    const runsBefore = viz.runs.length;
    await go(/Revenue by region/);
    await waitFor(() => expect(viz.runs.slice(runsBefore).some(r => r.tab === "p1" && r.body.session === fresh)).toBe(true));
    await go(/Revenue chart/);
    await waitFor(() => expect(viz.runs.slice(runsBefore).some(r => r.tab === "c1" && r.body.session === fresh)).toBe(true));
    // The refresh opened its own tab only: every open writes an audit row, and the Costs tab reads nothing that changed.
    expect(server.openedTabs.filter(t => t === "t2")).toHaveLength(costsOpens);
    expect(server.openedTabs.filter(t => t === TAB)).toHaveLength(ordersOpens + 1);
  });

  it("Refresh is a data tab's action: a pivot or chart tab has it disabled", async () => {
    seedDoc("p1");
    const u = user();
    renderScreen();
    await screen.findByTestId("pivot-result");
    expect(screen.getByRole("button", { name: "Refresh" })).toHaveAttribute("aria-disabled", "true");
    await u.click(within(screen.getByRole("tablist")).getByRole("tab", { name: /Revenue chart/ }));
    await waitFor(() => expect(within(screen.getByRole("tablist")).getByRole("tab", { name: /Revenue chart/ })).toHaveAttribute("aria-selected", "true"));
    expect(screen.getByRole("button", { name: "Refresh" })).toHaveAttribute("aria-disabled", "true");
    await u.click(within(screen.getByRole("tablist")).getByRole("tab", { name: /^Orders/ }));
    await waitFor(() => expect(screen.getByRole("button", { name: "Refresh" })).not.toHaveAttribute("aria-disabled", "true"));
  });

  it("a viewer who can only read can still refresh a data tab: it changes no workbook", async () => {
    seedDoc(TAB);
    h.perms = new Set(["sheet:read"]);
    const u = user();
    renderScreen();
    const refresh = await screen.findByRole("button", { name: "Refresh" });
    await waitFor(() => expect(refresh).not.toHaveAttribute("aria-disabled", "true"));
    const opens = server.openedTabs.filter(t => t === TAB).length;
    await u.click(refresh);
    await waitFor(() => expect(server.openedTabs.filter(t => t === TAB)).toHaveLength(opens + 1));
    expect(server.puts).toHaveLength(0);
  });

  it("the name box switches to a tab by name, whatever the case", async () => {
    seedDoc(TAB);
    const u = user();
    renderScreen();
    const box = await screen.findByRole("textbox", { name: "Name box" });
    await u.click(box);
    await u.keyboard("{Control>}a{/Control}revenue chart{Enter}");
    await waitFor(() => expect(within(screen.getByRole("tablist")).getByRole("tab", { name: /Revenue chart/ })).toHaveAttribute("aria-selected", "true"));
  });

  it("a pivot or chart tab shows what it is where the formula would be", async () => {
    seedDoc("p1");
    renderScreen();
    await screen.findByTestId("pivot-result");
    const bar = document.querySelector("[data-name='formula-bar']")!;
    expect(bar).toHaveTextContent("Pivot table");
    expect(within(bar as HTMLElement).queryByRole("textbox")).toBeNull();
  });
});

describe("workbook screen: pivot editor in the side panel", () => {
  it("a pivot tab opens its editor in the panel; closing keeps the result; the View menu opens it again", async () => {
    seedDoc("p1");
    const u = user();
    renderScreen();
    const panel = await screen.findByRole("complementary", { name: "Pivot table" });
    expect(await within(panel).findByRole("group", { name: "Rows" })).toBeInTheDocument();
    expect(within(await screen.findByTestId("pivot-pane")).queryByRole("group", { name: "Rows" })).toBeNull();
    await u.click(within(panel).getByRole("button", { name: "Close panel" }));
    expect(screen.queryByRole("complementary", { name: "Pivot table" })).toBeNull();
    expect(screen.getByTestId("pivot-result")).toBeInTheDocument();
    await u.click(screen.getByRole("menuitem", { name: "View" }));
    await u.click(await screen.findByRole("menuitemcheckbox", { name: "Pivot or chart editor" }));
    expect(await screen.findByRole("complementary", { name: "Pivot table" })).toBeInTheDocument();
  });

  it("Edit is offered only while the editor is closed, and brings it back", async () => {
    seedDoc("p1");
    const u = user();
    renderScreen();
    const panel = await screen.findByRole("complementary", { name: "Pivot table" });
    await screen.findByTestId("pivot-result");
    expect(screen.queryByRole("button", { name: "Edit pivot table" })).toBeNull();
    await u.click(within(panel).getByRole("button", { name: "Close panel" }));
    await u.click(await screen.findByRole("button", { name: "Edit pivot table" }));
    expect(await screen.findByRole("complementary", { name: "Pivot table" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Edit pivot table" })).toBeNull();
  });

  it("a viewer is never offered Edit on a pivot", async () => {
    h.perms = new Set(["sheet:read"]);
    seedDoc("p1");
    const u = user();
    renderScreen();
    const panel = await screen.findByRole("complementary", { name: "Pivot table" });
    await u.click(within(panel).getByRole("button", { name: "Close panel" }));
    await screen.findByTestId("pivot-result");
    expect(screen.queryByRole("button", { name: "Edit pivot table" })).toBeNull();
  });

  it("leaving for a data tab closes the editor, coming back opens it, and a closed editor stays closed on the same tab", async () => {
    seedDoc("p1");
    const u = user();
    renderScreen();
    await screen.findByRole("complementary", { name: "Pivot table" });
    await u.click(screen.getByRole("tab", { name: /Orders/ }));
    await waitFor(() => expect(screen.queryByRole("complementary", { name: "Pivot table" })).toBeNull());
    await u.click(screen.getByRole("tab", { name: /Revenue by region/ }));
    const panel = await screen.findByRole("complementary", { name: "Pivot table" });
    await u.click(within(panel).getByRole("button", { name: "Close panel" }));
    await u.click(screen.getByRole("tab", { name: /Revenue chart/ }));
    expect(await screen.findByRole("complementary", { name: "Chart" })).toBeInTheDocument();
  });

  it("Version history is not closed by staying on a data tab", async () => {
    seedDoc("p1");
    const u = user();
    renderScreen();
    await screen.findByRole("complementary", { name: "Pivot table" });
    await u.click(screen.getByRole("tab", { name: /Orders/ }));
    await u.click(screen.getByRole("menuitem", { name: "File" }));
    await u.click(await screen.findByRole("menuitem", { name: "Version history" }));
    expect(await screen.findByRole("complementary", { name: "Version history" })).toBeInTheDocument();
  });
});
