import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { RefreshPolicy, SheetViz } from "@/api/generated/model";
import { AuthContext } from "@/auth/useAuth";
import { ThemeProvider } from "@/components/theme-provider";
import { TooltipProvider } from "@/components/ui/tooltip";
import { FakeSheetsServer, TAB, WB_URL, WORKBOOK, WS } from "@/components/sheets/grid/__tests__/fakeSheetsServer";
import { menuItem } from "./shellMenu";
import SheetView from "../SheetView";

const h = vi.hoisted(() => ({ perms: new Set<string>() }));
vi.mock("@/hooks/useWorkspaceFeatures", () => ({
  useWorkspacePermission: () => (p: string | readonly string[] | undefined) =>
    p === undefined || (typeof p === "string" ? h.perms.has(p) : p.some((x) => h.perms.has(x))),
  useWorkspaceFeatures: () => ["sheets"],
}));

// The real renderer needs a canvas.
vi.mock("@/components/chart/ChartRenderer", () => ({ ChartRenderer: () => <div data-testid="chart" /> }));

let server: FakeSheetsServer;
let vizSessions: string[];

function renderScreen() {
  server.installFetch(vi.stubGlobal);
  const base = globalThis.fetch;
  vi.stubGlobal("fetch", async (input: string, init?: RequestInit) => {
    if (!String(input).endsWith("/viz/run")) return base(input, init);
    vizSessions.push(JSON.parse(String(init!.body)).session);
    const body = { columns: [{ name: "status", type: "varchar" }, { name: "count:*", type: "bigint" }, { name: "__grp_0", type: "integer" }], rows: [["open", 7, 0], [null, 7, 1]], truncated: false, warnings: [], masked_fields: [], data_as_of: server.dataAsOf };
    return new Response(JSON.stringify(body), { status: 200, headers: { "content-type": "application/json" } });
  });
  return render(
    <AuthContext.Provider value={{ me: { user_id: "u1", email: "me@example.com", platform_roles: [], permissions: [] }, isLoading: false }}>
      {/* The app's staleTime (api/queryClient.ts): with 0 every mount reads again, and the dialog's own refetchOnMount would prove nothing. */}
      <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false, staleTime: 30_000 } } })}>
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

type User = ReturnType<typeof userEvent.setup>;
const user = () => userEvent.setup({ advanceTimers: vi.advanceTimersByTime });

/** Opens Data > Refresh settings… and waits for the server's values. */
async function openSettings(u: User) {
  await screen.findByRole("textbox", { name: "Workbook name" });
  await menuItem(u, "Data", "Refresh settings…");
  const dialog = await screen.findByRole("dialog", { name: "Refresh settings" });
  await within(dialog).findByRole("radio", { name: "Manually" });
  return within(dialog);
}

async function pick(u: User, name: string, option: string) {
  await u.click(screen.getByRole("combobox", { name }));
  await u.click(await screen.findByRole("option", { name: option }));
}

const WEEKLY: Partial<RefreshPolicy> = {
  mode: "scheduled",
  schedule: { cadence: "weekly", minute: 30, hour: 7, weekday: "fri", timezone: "Asia/Bangkok" },
  point_at: "2026-12-25T00:30:00Z",
  next_run_at: "2027-01-01T00:30:00Z",
  status: { state: "ok", at: "2026-12-25T00:31:00Z", via: "schedule", tabs: [] },
};
const setPolicy = (over: Partial<RefreshPolicy>) => { server.refreshPolicy = { ...server.refreshPolicy, ...over }; };
const PIVOT = { source: { tab: TAB }, viz_type: "pivot_table", filters: [], params: { version: 2, spec: {}, settings: { "pivot.rows": ["status"], "pivot.cols": [], "pivot.metrics": ["count:*"] } } } as unknown as SheetViz;
const RANGE_CHART = { source: { range: { tab: "s1", range: { r0: 0, c0: 0, r1: 4, c1: 1 }, headers: true } }, viz_type: "bar", filters: [], params: { version: 2, spec: { dimensions: ["status"], metrics: ["count:*"] }, settings: {} } } as unknown as SheetViz;
/** A data tab, a sheet, a pivot on the data tab and a chart on a range of the sheet. */
function vizWorkbook(active: "p1" | "c1") {
  server.workbook.doc = {
    ...server.workbook.doc,
    active_tab: active,
    tabs: [server.workbook.doc.tabs![0]!, { key: "s1", name: "Plan", kind: "sheet" }, { key: "p1", name: "By status", kind: "pivot", viz: PIVOT }, { key: "c1", name: "Plan chart", kind: "chart", viz: RANGE_CHART }],
  };
}
/** Holds the replies of one route until the returned function is called. */
function hold(method: string, end: string) {
  let release = () => {};
  const held = new Promise<void>(resolve => { release = resolve; });
  server.delay = (m, path) => (m === method && path.endsWith(end) ? held : null);
  return () => release();
}
/** A press that ignores the DOM's own `disabled`, as a real browser does for a select inside a disabled <fieldset>. */
function expectSelectsClosed(boxes: HTMLElement[]) {
  expect(boxes.length).toBeGreaterThan(0);
  for (const box of boxes) {
    fireEvent.keyDown(box, { key: "ArrowDown" });
    expect(screen.queryByRole("listbox")).not.toBeInTheDocument();
    expect(box).toHaveAttribute("data-disabled");
  }
}
const manual = () => setPolicy({ mode: "manual", point_at: "2026-12-25T00:30:00Z" });

beforeEach(() => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  vi.stubGlobal("ResizeObserver", class {
    constructor(private readonly cb: ResizeObserverCallback) {}
    observe(target: Element) { this.cb([{ target, contentRect: { width: 900, height: 400 } } as ResizeObserverEntry], this as unknown as ResizeObserver); }
    unobserve() {}
    disconnect() {}
  });
  HTMLElement.prototype.getBoundingClientRect = () => ({ x: 0, y: 0, left: 0, top: 0, right: 900, bottom: 400, width: 900, height: 400, toJSON: () => ({}) }) as DOMRect;
  h.perms = new Set(["sheet:read", "sheet:write"]);
  server = new FakeSheetsServer();
  vizSessions = [];
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe("Refresh settings: values and saving", () => {
  it("shows the stored schedule, the refresh point, the next run and the last run", async () => {
    setPolicy(WEEKLY);
    const u = user();
    renderScreen();
    const d = await openSettings(u);
    expect(d.getByRole("radio", { name: "On a schedule" })).toBeChecked();
    expect(d.getByRole("combobox", { name: "Repeat" })).toHaveTextContent("Weekly");
    expect(d.getByRole("combobox", { name: "Day" })).toHaveTextContent("Friday");
    expect(d.getByRole("combobox", { name: "Hour" })).toHaveTextContent("07");
    expect(d.getByRole("combobox", { name: "Minute" })).toHaveTextContent("30");
    expect(d.getByRole("combobox", { name: "Time zone" })).toHaveTextContent("Asia/Bangkok");
    expect(d.getByText("2026-12-25 00:30 UTC")).toBeInTheDocument();
    expect(d.getByText("2027-01-01 00:30 UTC")).toBeInTheDocument();
    expect(d.getByText("Succeeded, 2026-12-25 00:31 UTC")).toBeInTheDocument();
    expect(d.getByRole("button", { name: "Save" })).toBeDisabled();
  });

  it("on open: no schedule fields, no Refresh now, and Cancel sends nothing", async () => {
    const u = user();
    renderScreen();
    const d = await openSettings(u);
    expect(d.getByRole("radio", { name: "Every time a tab opens" })).toBeChecked();
    expect(d.queryByRole("combobox")).not.toBeInTheDocument();
    expect(d.queryByRole("button", { name: "Refresh now" })).not.toBeInTheDocument();
    await u.click(d.getByRole("radio", { name: "Manually" }));
    await u.click(d.getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    expect(server.refreshPuts).toEqual([]);
    // The dropped choice is gone at the next opening.
    expect((await openSettings(u)).getByRole("radio", { name: "Every time a tab opens" })).toBeChecked();
  });

  it("saves manual without a schedule, then offers Refresh now", async () => {
    const u = user();
    renderScreen();
    const d = await openSettings(u);
    await u.click(d.getByRole("radio", { name: "Manually" }));
    expect(d.queryByRole("combobox")).not.toBeInTheDocument();
    await u.click(d.getByRole("button", { name: "Save" }));
    expect(await d.findByRole("button", { name: "Refresh now" })).toBeEnabled();
    expect(server.refreshPuts).toEqual([{ mode: "manual", schedule: null, enabled: true }]);
    expect(d.getByRole("status")).toHaveTextContent(/^Saved\./);
  });

  it("saves on open from a schedule without sending the schedule", async () => {
    setPolicy({ ...WEEKLY, enabled: false });
    const u = user();
    renderScreen();
    const d = await openSettings(u);
    await u.click(d.getByRole("radio", { name: "Every time a tab opens" }));
    expect(d.queryByRole("combobox")).not.toBeInTheDocument();
    await u.click(d.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(server.refreshPuts).toEqual([{ mode: "on_open", schedule: null, enabled: true }]));
  });

  it("saves a schedule with only the fields its cadence reads", async () => {
    const u = user();
    renderScreen();
    const d = await openSettings(u);
    await u.click(d.getByRole("radio", { name: "On a schedule" }));
    await pick(u, "Hour", "09");
    await pick(u, "Minute", "05");
    await pick(u, "Time zone", "Asia/Tokyo");
    await u.click(d.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(server.refreshPuts).toHaveLength(1));
    expect(server.refreshPuts[0]).toEqual({ mode: "scheduled", enabled: true, schedule: { cadence: "daily", minute: 5, hour: 9, weekday: null, timezone: "Asia/Tokyo" } });

    await waitFor(() => expect(d.getByRole("combobox", { name: "Repeat" })).toBeEnabled());
    await pick(u, "Repeat", "Weekly");
    await pick(u, "Day", "Sunday");
    await u.click(d.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(server.refreshPuts).toHaveLength(2));
    expect(server.refreshPuts[1]!.schedule).toMatchObject({ cadence: "weekly", hour: 9, weekday: "sun" });

    await waitFor(() => expect(d.getByRole("combobox", { name: "Repeat" })).toBeEnabled());
    await pick(u, "Repeat", "Hourly");
    expect(d.queryByRole("combobox", { name: "Hour" })).not.toBeInTheDocument();
    expect(d.queryByRole("combobox", { name: "Day" })).not.toBeInTheDocument();
    await u.click(d.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(server.refreshPuts).toHaveLength(3));
    expect(server.refreshPuts[2]!.schedule).toMatchObject({ cadence: "hourly", minute: 5, hour: null, weekday: null });
  });

  it("pauses a schedule and keeps its times", async () => {
    setPolicy(WEEKLY);
    const u = user();
    renderScreen();
    const d = await openSettings(u);
    await u.click(d.getByRole("switch", { name: "Run this schedule" }));
    expect(d.getByText("Paused")).toBeInTheDocument();
    await u.click(d.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(server.refreshPuts).toEqual([{ mode: "scheduled", schedule: WEEKLY.schedule, enabled: false }]));
  });

  it("says a 400 beside the field it names, and clears it on the next change", async () => {
    setPolicy(WEEKLY);
    server.refreshReply.put = { status: 400, body: { error: "invalid input: timezone must be an IANA name such as Asia/Ho_Chi_Minh", code: "invalid_input", details: { field: "schedule.timezone" } } };
    const u = user();
    renderScreen();
    const d = await openSettings(u);
    await pick(u, "Minute", "45");
    await u.click(d.getByRole("button", { name: "Save" }));
    const alert = await d.findByRole("alert");
    expect(alert).toHaveTextContent(/^timezone must be an IANA name/);
    const zone = d.getByRole("combobox", { name: "Time zone" });
    expect(alert.parentElement).toContainElement(zone);
    expect(zone).toBeInvalid();
    expect(zone).toHaveAccessibleDescription(/^timezone must be an IANA name/);
    expect(d.getByRole("combobox", { name: "Minute" })).not.toHaveAttribute("aria-invalid");
    // The refused choice is still there to correct.
    expect(d.getByRole("combobox", { name: "Minute" })).toHaveTextContent("45");
    await pick(u, "Minute", "50");
    expect(d.queryByRole("alert")).not.toBeInTheDocument();
    expect(d.getByRole("combobox", { name: "Time zone" })).not.toHaveAttribute("aria-invalid");
  });

  it.each([["cadence", "Repeat"], ["weekday", "Day"], ["hour", "Hour"], ["minute", "Minute"]])("a 400 on schedule.%s marks %s invalid and describes it", async (field, label) => {
    setPolicy(WEEKLY);
    server.refreshReply.put = { status: 400, body: { error: "invalid input: not that one", code: "invalid_input", details: { field: `schedule.${field}` } } };
    const u = user();
    renderScreen();
    const d = await openSettings(u);
    await u.click(d.getByRole("switch", { name: "Run this schedule" }));
    await u.click(d.getByRole("button", { name: "Save" }));
    await d.findByRole("alert");
    expect(d.getByRole("combobox", { name: label })).toHaveAccessibleDescription("not that one");
    expect(d.getAllByRole("combobox").filter(box => box.getAttribute("aria-invalid") === "true")).toEqual([d.getByRole("combobox", { name: label })]);
  });

  it("no select opens while Save is pending", async () => {
    setPolicy(WEEKLY);
    const release = hold("PUT", "/refresh");
    const u = user();
    renderScreen();
    const d = await openSettings(u);
    await u.click(d.getByRole("switch", { name: "Run this schedule" }));
    await u.click(d.getByRole("button", { name: "Save" }));
    await d.findByRole("button", { name: "Saving…" });
    expect(d.getAllByRole("combobox")).toHaveLength(5);
    expectSelectsClosed(d.getAllByRole("combobox"));
    release();
    await waitFor(() => expect(d.getByRole("status")).toHaveTextContent(/^Saved\./));
    expect(d.getByRole("combobox", { name: "Hour" })).toBeEnabled();
  });

  it("each opening reads the server again and shows what changed since", async () => {
    setPolicy(WEEKLY);
    const u = user();
    renderScreen();
    const d = await openSettings(u);
    expect(d.getByRole("combobox", { name: "Hour" })).toHaveTextContent("07");
    await u.keyboard("{Escape}");
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    setPolicy({ schedule: { ...WEEKLY.schedule!, hour: 21 } });
    const again = await openSettings(u);
    await waitFor(() => expect(again.getByRole("combobox", { name: "Hour" })).toHaveTextContent("21"));
  });
});

describe("Refresh settings: Refresh now", () => {
  it("shows the run, then opens the data tab again at the new point", async () => {
    manual();
    let finish = () => {};
    server.delay = (method, path) => (path.endsWith("/refresh/run") && method === "POST" ? new Promise<void>(resolve => { finish = resolve; }) : null);
    const u = user();
    renderScreen();
    const d = await openSettings(u);
    await waitFor(() => expect(server.opens).toBe(1));
    await u.click(d.getByRole("button", { name: "Refresh now" }));
    expect(await d.findByRole("button", { name: "Refreshing…" })).toBeDisabled();
    expect(server.opens).toBe(1);
    finish();
    await waitFor(() => expect(d.getByRole("status")).toHaveTextContent("Data refreshed."));
    await waitFor(() => expect(server.openedTabs).toEqual([TAB, TAB]));
    expect(server.refreshRuns).toBe(1);
    expect(await d.findByText("2026-12-26 02:30 UTC")).toBeInTheDocument();
    expect(await screen.findByText("Data as of 2026-12-26 02:30 UTC")).toBeInTheDocument();
  });

  it("opens the tab again when the dialog was closed during the run", async () => {
    manual();
    let finish = () => {};
    server.delay = (method, path) => (path.endsWith("/refresh/run") && method === "POST" ? new Promise<void>(resolve => { finish = resolve; }) : null);
    const u = user();
    renderScreen();
    const d = await openSettings(u);
    await waitFor(() => expect(server.opens).toBe(1));
    await u.click(d.getByRole("button", { name: "Refresh now" }));
    await u.keyboard("{Escape}");
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    finish();
    await waitFor(() => expect(server.opens).toBe(2));
  });

  it("from a pivot, opens the data tab it reads again and re-runs the pivot on it", async () => {
    manual();
    vizWorkbook("p1");
    const u = user();
    renderScreen();
    await waitFor(() => expect(vizSessions).toHaveLength(1));
    const opened = server.opens;
    const d = await openSettings(u);
    await u.click(d.getByRole("button", { name: "Refresh now" }));
    await waitFor(() => expect(server.opens).toBe(opened + 1));
    await waitFor(() => expect(vizSessions.at(-1)).toBe(`s${opened + 1}`));
  });

  it("from a chart on a sheet range, opens that sheet again and re-runs the chart on it", async () => {
    manual();
    vizWorkbook("c1");
    const u = user();
    renderScreen();
    await waitFor(() => expect(vizSessions).toEqual(["s1"]));
    expect(server.openedTabs).toEqual(["s1"]);
    const d = await openSettings(u);
    await u.click(d.getByRole("button", { name: "Refresh now" }));
    await waitFor(() => expect(d.getByRole("status")).toHaveTextContent("Data refreshed."));
    await waitFor(() => expect(vizSessions).toEqual(["s1", "s2"]));
    expect(server.openedTabs).toEqual(["s1", "s1"]);
  });

  it("forgets the sessions of tabs not on screen: they open at the new point when next shown, not before", async () => {
    manual();
    vizWorkbook("c1");
    const u = user();
    renderScreen();
    await waitFor(() => expect(vizSessions).toHaveLength(1));
    await u.click(screen.getByRole("tab", { name: /By status/ }));
    await waitFor(() => expect(server.openedTabs).toEqual(["s1", TAB]));
    const d = await openSettings(u);
    await u.click(d.getByRole("button", { name: "Refresh now" }));
    await waitFor(() => expect(server.openedTabs).toEqual(["s1", TAB, TAB]));
    await u.keyboard("{Escape}");
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    await u.click(screen.getByRole("tab", { name: /Plan chart/ }));
    await waitFor(() => expect(server.openedTabs).toEqual(["s1", TAB, TAB, "s1"]));
    await waitFor(() => expect(vizSessions.at(-1)).toBe("s4"));
  });

  it("a reload that fails after the run keeps the form, the notice and the draft, and says so", async () => {
    setPolicy(WEEKLY);
    const u = user();
    renderScreen();
    const d = await openSettings(u);
    await pick(u, "Hour", "11");
    server.refreshReply.get = { status: 500, body: { error: "boom" } };
    await u.click(d.getByRole("button", { name: "Refresh now" }));
    expect(await d.findByRole("alert")).toHaveTextContent(/^The settings shown may be out of date\. Something went wrong on the server/);
    expect(d.getByRole("status")).toHaveTextContent("Data refreshed.");
    expect(d.getByRole("combobox", { name: "Hour" })).toHaveTextContent("11");
    expect(d.getByText("Succeeded, 2026-12-26 02:30 UTC")).toBeInTheDocument();
    // The draft can still be saved, and the server's answer clears the error.
    await u.click(d.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(server.refreshPuts).toHaveLength(1));
    await waitFor(() => expect(d.queryByRole("alert")).not.toBeInTheDocument());
  });

  it("409: says a refresh is already running and opens nothing", async () => {
    manual();
    server.refreshReply.run = { status: 409, body: { error: "conflict", code: "refresh_running" } };
    const u = user();
    renderScreen();
    const d = await openSettings(u);
    await waitFor(() => expect(server.opens).toBe(1));
    await u.click(d.getByRole("button", { name: "Refresh now" }));
    expect(await d.findByRole("alert")).toHaveTextContent("A refresh is already running");
    expect(d.getByRole("button", { name: "Refresh now" })).toBeEnabled();
    expect(server.opens).toBe(1);
  });

  it("a failed run (200) names the tab and its reason, and opens nothing", async () => {
    manual();
    const status = { state: "failed" as const, at: "2026-12-26T02:30:00Z", via: "run_now" as const, tabs: [{ key: TAB, code: "source_forbidden", message: "You cannot read sales.orders." }] };
    server.refreshReply.run = { status: 200, body: status };
    const u = user();
    renderScreen();
    const d = await openSettings(u);
    await waitFor(() => expect(server.opens).toBe(1));
    setPolicy({ status });
    await u.click(d.getByRole("button", { name: "Refresh now" }));
    expect(await d.findByRole("alert")).toHaveTextContent("The refresh failed. The workbook keeps the data it had.");
    expect(d.getByRole("listitem")).toHaveTextContent("Orders: You cannot read sales.orders.");
    expect(d.queryByText("Data refreshed.")).not.toBeInTheDocument();
    expect(server.opens).toBe(1);
  });
});

describe("Reload after a version conflict", () => {
  it("on a chart of a sheet range, opens that sheet again once and re-runs the chart on it", async () => {
    vizWorkbook("c1");
    const u = user();
    renderScreen();
    await waitFor(() => expect(vizSessions).toEqual(["s1"]));
    expect(server.openedTabs).toEqual(["s1"]);
    server.putOverride = () => ({ status: 409, body: { error: "The workbook changed", code: "version_conflict" } });
    await u.type(screen.getByRole("textbox", { name: "Workbook name" }), " 2");
    const reload = await screen.findByRole("button", { name: "Reload" }, { timeout: 5000 });
    server.putOverride = null;
    await u.click(reload);
    await waitFor(() => expect(vizSessions).toEqual(["s1", "s2"]));
    await waitFor(() => expect(screen.queryByRole("button", { name: "Reload" })).not.toBeInTheDocument());
    await vi.advanceTimersByTimeAsync(500);
    expect(vizSessions).toEqual(["s1", "s2"]);
    expect(server.openedTabs).toEqual(["s1", "s1"]);
  });
});

describe("Refresh settings: who may change them", () => {
  it("a viewer opens it read-only", async () => {
    h.perms = new Set(["sheet:read"]);
    setPolicy({ ...WEEKLY, can_edit_schedule: false });
    const u = user();
    renderScreen();
    const d = await openSettings(u);
    for (const radio of d.getAllByRole("radio")) expect(radio).toBeDisabled();
    for (const box of d.getAllByRole("combobox")) expect(box).toBeDisabled();
    expectSelectsClosed(d.getAllByRole("combobox"));
    expect(d.queryByRole("button", { name: "Save" })).not.toBeInTheDocument();
    expect(d.queryByRole("button", { name: "Refresh now" })).not.toBeInTheDocument();
    expect(d.getByText("2026-12-25 00:30 UTC")).toBeInTheDocument();
  });

  it("a viewer sees which tab failed, without the reason the server leaves out", async () => {
    h.perms = new Set(["sheet:read"]);
    manual();
    setPolicy({ status: { state: "failed", at: "2026-12-26T02:30:00Z", via: "schedule", tabs: [{ key: TAB, code: "source_forbidden", message: "" }] } });
    const u = user();
    renderScreen();
    const d = await openSettings(u);
    expect(d.getByRole("listitem")).toHaveTextContent(/^Orders could not be refreshed$/);
  });

  it.each(["Refresh now", "Save"])("a 403 on %s says why and leaves the dialog read-only", async button => {
    manual();
    const refused = { status: 403, body: { error: "You can no longer edit this workbook.", code: "forbidden" } };
    server.refreshReply = { run: refused, put: refused };
    const u = user();
    renderScreen();
    const d = await openSettings(u);
    if (button === "Save") await u.click(d.getByRole("radio", { name: "Every time a tab opens" }));
    await u.click(d.getByRole("button", { name: button }));
    expect(await d.findByRole("alert")).toHaveTextContent("You can no longer edit this workbook.");
    expect(d.queryByRole("button", { name: "Save" })).not.toBeInTheDocument();
    expect(d.queryByRole("button", { name: "Refresh now" })).not.toBeInTheDocument();
    expect(d.getByRole("radio", { name: "Manually" })).toBeDisabled();
  });

  it("an editor who is not the owner cannot set a schedule, and may still choose the other modes", async () => {
    setPolicy({ can_edit_schedule: false });
    const u = user();
    renderScreen();
    const d = await openSettings(u);
    expect(d.getByRole("radio", { name: "On a schedule" })).toBeDisabled();
    expect(d.getByRole("radio", { name: "Manually" })).toBeEnabled();
    expect(d.getByText("Only the owner of this workbook can change its schedule.")).toBeInTheDocument();
  });

  it("an editor who is not the owner cannot leave a schedule, and may still refresh now", async () => {
    setPolicy({ ...WEEKLY, can_edit_schedule: false });
    const u = user();
    renderScreen();
    const d = await openSettings(u);
    for (const radio of d.getAllByRole("radio")) expect(radio).toBeDisabled();
    expectSelectsClosed(d.getAllByRole("combobox"));
    expect(d.queryByRole("button", { name: "Save" })).not.toBeInTheDocument();
    expect(d.getByRole("button", { name: "Refresh now" })).toBeEnabled();
  });

  it("blocked schedules (403 schedules_blocked) are said in the form, which stays editable", async () => {
    server.refreshReply.put = { status: 403, body: { error: "A workspace admin has turned off refresh schedules.", code: "schedules_blocked" } };
    const u = user();
    renderScreen();
    const d = await openSettings(u);
    await u.click(d.getByRole("radio", { name: "On a schedule" }));
    await u.click(d.getByRole("button", { name: "Save" }));
    expect(await d.findByRole("alert")).toHaveTextContent("A workspace admin has turned off refresh schedules.");
    expect(d.getByRole("radio", { name: "Manually" })).toBeEnabled();
  });
});

describe("Refresh settings: focus on close", () => {
  it.each(["p1", "c1"] as const)("from %s, which has no grid, focus goes back to the Data menu", async active => {
    vizWorkbook(active);
    const u = user();
    renderScreen();
    await openSettings(u);
    await u.keyboard("{Escape}");
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    await waitFor(() => expect(screen.getByRole("menuitem", { name: "Data" })).toHaveFocus());
  });
});

describe("Refresh settings: not available", () => {
  it.each([[501, "not_implemented"], [503, "sheets_not_enabled"]])("%i leaves the item out of the Data menu and asks once", async (status, code) => {
    server.refreshReply.get = { status, body: { error: "not available", code } };
    const u = user();
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    const asked = () => server.requests.filter(r => r.path === `${WB_URL}/refresh`).length;
    await waitFor(() => expect(asked()).toBe(1));
    await u.click(screen.getByRole("menuitem", { name: "Data" }));
    expect(await screen.findByRole("menuitem", { name: "Refresh" })).toBeInTheDocument();
    await waitFor(() => expect(screen.queryByRole("menuitem", { name: "Refresh settings…" })).not.toBeInTheDocument());
    await vi.advanceTimersByTimeAsync(10_000);
    expect(asked()).toBe(1);
  });

  it("another load error, with nothing loaded yet, is all the dialog shows", async () => {
    server.refreshReply.get = { status: 500, body: { error: "boom" } };
    const u = user();
    renderScreen();
    await screen.findByRole("textbox", { name: "Workbook name" });
    await menuItem(u, "Data", "Refresh settings…");
    expect(await screen.findByRole("alert")).toHaveTextContent(/^Something went wrong on the server/);
    expect(screen.queryByRole("radio")).not.toBeInTheDocument();
  });
});
