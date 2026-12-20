import { useEffect } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import userEvent from "@testing-library/user-event";
import { render, screen, waitFor, within } from "@testing-library/react";
import { MemoryRouter, Route, Routes, useLocation } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import type { Me } from "@/api/hooks";
import { AuthContext } from "@/auth/useAuth";
import { TooltipProvider } from "@/components/ui/tooltip";
import LineagePage from "@/routes/governance/lineage/LineagePage";
import { browseItems, catalog, serveData, type FakeData } from "@/routes/governance/data/__tests__/fakeDataServer";
import { MAX_DEPTH } from "@/routes/governance/lineage/lineageGraph";

const ICE = catalog("c-ice", "ice", "iceberg", true);
const PG = catalog("c-pg", "pg", "hive");
const ok = (body: unknown) => ({ status: 200, body });
const ME: Me = { user_id: "u1", email: "s@egret.local", platform_roles: [], permissions: ["tag:read"] };

const reader = (name: string, over: Record<string, unknown> = {}) => ({
  catalog: "ice",
  schema: "sales",
  name,
  kind: "view",
  matchedBy: "lineage",
  ...over,
});
const defView = (bases: string[], over: Record<string, unknown> = {}) => ({
  securityMode: "definer",
  owner: "svc_etl",
  ownerCleared: false,
  lineageState: "computed",
  bases: bases.map((table) => ({ catalog: "ice", schema: "sales", table })),
  ...over,
});

function fixture(lineage: FakeData["lineage"], extra: Partial<FakeData> = {}): FakeData {
  return {
    catalogs: ok([ICE, PG]),
    browse: {
      "c-ice": ok(browseItems([{ name: "sales", kind: "schema" }])),
      "c-ice|sales": ok(
        browseItems([
          { name: "orders", kind: "table" },
          { name: "v_orders", kind: "view" },
        ]),
      ),
    },
    lineage,
    ...extra,
  };
}

const ROOT = "/governance/data-lineage?catalog=ice&schema=sales&table=orders";
const where = { url: "" };
function Where() {
  const l = useLocation();
  useEffect(() => {
    where.url = `${l.pathname}${l.search}`;
  });
  return null;
}

function open(url: string, me: Me = ME) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(
    <AuthContext.Provider value={{ me, isLoading: false }}>
      <QueryClientProvider client={client}>
        <TooltipProvider>
          <MemoryRouter initialEntries={[url]}>
            <Where />
            <Routes>
              <Route path="/governance/data-lineage" element={<LineagePage />} />
            </Routes>
          </MemoryRouter>
        </TooltipProvider>
      </QueryClientProvider>
    </AuthContext.Provider>,
  );
}

afterEach(() => vi.unstubAllGlobals());

const TWO_HOP = fixture({
  "c-ice|sales|orders": ok({ readers: [reader("v_orders")] }),
  "c-ice|sales|v_orders": ok({ readers: [reader("v_summary")], view: defView(["orders"]) }),
  "c-ice|sales|v_summary": ok({ readers: [], view: defView(["v_orders"], { securityMode: "invoker", owner: null, ownerCleared: null }) }),
});

describe("Data Lineage page: picker and graph", () => {
  it("shows the page title, the scope note, and asks for an object before any lineage read", async () => {
    const calls = serveData(TWO_HOP);
    open("/governance/data-lineage");
    expect(await screen.findByRole("heading", { level: 1, name: "Data Lineage" })).toBeInTheDocument();
    expect(screen.getByText(/Column-level lineage and consumers beyond views/)).toBeInTheDocument();
    expect(await screen.findByText("Pick an object to see its lineage")).toBeInTheDocument();
    expect(calls.lineageCalls).toEqual([]);
  });

  it("picks catalog, schema and object, then reads that object's lineage and puts it in the URL", async () => {
    const user = userEvent.setup();
    const calls = serveData(TWO_HOP);
    open("/governance/data-lineage");
    await user.click(await screen.findByRole("combobox", { name: "Catalog" }));
    await user.click(await screen.findByRole("option", { name: "ice" }));
    await user.click(await screen.findByRole("combobox", { name: "Schema" }));
    await user.click(await screen.findByRole("option", { name: "sales" }));
    await user.click(await screen.findByRole("combobox", { name: "Object" }));
    await user.click(await screen.findByRole("option", { name: "orders" }));
    expect(await screen.findByRole("button", { name: "Select v_orders" })).toBeInTheDocument();
    expect(calls.lineageCalls).toEqual(["c-ice|sales|orders"]);
    expect(where.url).toBe("/governance/data-lineage?catalog=ice&schema=sales&table=orders");
  });

  it("opens straight on a deep-linked object", async () => {
    const calls = serveData(TWO_HOP);
    open(ROOT);
    expect(await screen.findByRole("button", { name: "Select v_orders" })).toBeInTheDocument();
    expect(calls.lineageCalls).toEqual(["c-ice|sales|orders"]);
  });

  it("a deep link to a catalog the registry lacks says so and reads nothing", async () => {
    const calls = serveData(TWO_HOP);
    open("/governance/data-lineage?catalog=nope&schema=s&table=t");
    expect(await screen.findByText(/catalog "nope" is not in the registry/i)).toBeInTheDocument();
    expect(calls.lineageCalls).toEqual([]);
  });

  it("says plainly when nothing reads the object and it reads nothing", async () => {
    serveData(fixture({ "c-ice|sales|orders": ok({ readers: [] }) }));
    open(ROOT);
    expect(await screen.findByText("No view or materialized view reads this object, and egret has no recorded lineage for it.")).toBeInTheDocument();
  });
});

describe("Data Lineage page: expanding", () => {
  it("expand adds a hop, and asking for a node already read does not fetch it again", async () => {
    const user = userEvent.setup();
    const calls = serveData(TWO_HOP);
    open(ROOT);
    await user.click(await screen.findByRole("button", { name: "Expand v_orders" }));
    expect(await screen.findByRole("button", { name: "Select v_summary" })).toBeInTheDocument();
    // The root was read once; v_orders once. Its base, the root, is already loaded.
    expect(calls.lineageCalls).toEqual(["c-ice|sales|orders", "c-ice|sales|v_orders"]);
    expect(screen.queryByRole("button", { name: "Expand v_orders" })).not.toBeInTheDocument();
    // Switching view and back never re-reads.
    await user.click(screen.getByRole("button", { name: "List" }));
    await user.click(screen.getByRole("button", { name: "Graph" }));
    expect(calls.lineageCalls).toHaveLength(2);
  });

  it("stops at the depth cap and says why, without reading the next hop", async () => {
    const user = userEvent.setup();
    const chain: NonNullable<FakeData["lineage"]> = {};
    const names = ["orders", ...Array.from({ length: MAX_DEPTH + 1 }, (_, i) => `n${i + 1}`)];
    names.forEach((n, i) => {
      chain[`c-ice|sales|${n}`] = ok({ readers: names[i + 1] ? [reader(names[i + 1])] : [] });
    });
    const calls = serveData(fixture(chain));
    open(ROOT);
    for (let i = 1; i < MAX_DEPTH; i++) {
      await user.click(await screen.findByRole("button", { name: `Expand n${i}` }));
    }
    const last = await screen.findByRole("button", { name: `Expand n${MAX_DEPTH}` });
    expect(last).toHaveAttribute("aria-disabled", "true");
    await user.click(last);
    expect(calls.lineageCalls).not.toContain(`c-ice|sales|n${MAX_DEPTH}`);
    expect(screen.getByText(new RegExp(`Depth limit reached \\(${MAX_DEPTH} hops`))).toBeInTheDocument();
  });

  it("never starts more reads than the cap, even when every expand is clicked while the answers are pending", async () => {
    const user = userEvent.setup();
    const names = Array.from({ length: 30 }, (_, i) => `v${i + 1}`);
    const lineage: NonNullable<FakeData["lineage"]> = { "c-ice|sales|orders": ok({ readers: names.map((n) => reader(n)) }) };
    for (const n of names) lineage[`c-ice|sales|${n}`] = "never" as never;
    const calls = serveData(fixture(lineage));
    open(ROOT);
    for (const n of names) {
      await user.click(await screen.findByRole("button", { name: `Expand ${n}` }));
    }
    // The starting object plus 19 expands is the 20 the page may read.
    expect(calls.lineageCalls).toHaveLength(20);
    const blocked = screen.getByRole("button", { name: `Expand ${names[names.length - 1]}` });
    expect(blocked).toHaveAttribute("aria-disabled", "true");
    expect(screen.getAllByText(new RegExp(`Read limit reached \\(20 objects`)).length).toBeGreaterThan(0);
  });

  it("a click on an object that is already being read does not start a second read", async () => {
    const user = userEvent.setup();
    const calls = serveData(fixture({
      "c-ice|sales|orders": ok({ readers: [reader("v_orders")] }),
      "c-ice|sales|v_orders": "never" as never,
    }));
    open(ROOT);
    const btn = await screen.findByRole("button", { name: "Expand v_orders" });
    await user.click(btn);
    await user.click(btn);
    expect(calls.lineageCalls.filter((k) => k.endsWith("v_orders"))).toHaveLength(1);
  });

  it("leaving the page aborts a read that is still pending", async () => {
    const user = userEvent.setup();
    serveData(fixture({
      "c-ice|sales|orders": ok({ readers: [reader("v_orders")] }),
      "c-ice|sales|v_orders": "never" as never,
    }));
    const signals = new Map<string, AbortSignal>();
    const inner = globalThis.fetch;
    vi.stubGlobal("fetch", (input: RequestInfo | URL, init?: RequestInit) => {
      const u = new URL(String(input), "http://localhost");
      if (init?.signal && /\/governance\/lineage\//.test(u.pathname)) signals.set(u.searchParams.get("table") ?? "", init.signal);
      return inner(input, init);
    });
    const view = open(ROOT);
    await user.click(await screen.findByRole("button", { name: "Expand v_orders" }));
    await waitFor(() => expect(signals.has("v_orders")).toBe(true));
    expect(signals.get("v_orders")!.aborted).toBe(false);
    view.unmount();
    await waitFor(() => expect(signals.get("v_orders")!.aborted).toBe(true));
  });

  it("a reader in a catalog the registry does not list cannot be expanded", async () => {
    serveData(fixture({ "c-ice|sales|orders": ok({ readers: [reader("v_x", { catalog: "ghost" })] }) }));
    open(ROOT);
    const btn = await screen.findByRole("button", { name: "Expand v_x" });
    expect(btn).toHaveAttribute("aria-disabled", "true");
    expect(screen.getByText(/catalog is not in the registry/i)).toBeInTheDocument();
  });

  it("a failed expand shows an error with Retry on that node and keeps the rest of the graph", async () => {
    const user = userEvent.setup();
    const data = fixture({
      "c-ice|sales|orders": ok({ readers: [reader("v_orders")] }),
      "c-ice|sales|v_orders": { status: 500, body: { error: "boom" } },
    });
    const calls = serveData(data);
    open(ROOT);
    await user.click(await screen.findByRole("button", { name: "Expand v_orders" }));
    expect(await screen.findByText(/lineage of v_orders could not be loaded/i)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Select v_orders" })).toBeInTheDocument();
    data.lineage!["c-ice|sales|v_orders"] = ok({ readers: [reader("v_summary")] });
    await user.click(screen.getByRole("button", { name: "Retry" }));
    expect(await screen.findByRole("button", { name: "Select v_summary" })).toBeInTheDocument();
    expect(calls.lineageCalls.filter((k) => k.endsWith("v_orders"))).toHaveLength(2);
  });
});

describe("Data Lineage page: honest states", () => {
  it("shows a may-be-incomplete badge with the server's reason", async () => {
    serveData(fixture({ "c-ice|sales|orders": ok({ readers: [reader("v_orders")], readersIncomplete: { detail: "This catalog is not managed by egret." } }) }));
    open(ROOT);
    expect(await screen.findByText("May be incomplete")).toBeInTheDocument();
    expect(screen.getByText(/This catalog is not managed by egret\./)).toBeInTheDocument();
  });

  it("a complete answer shows no incomplete badge", async () => {
    serveData(TWO_HOP);
    open(ROOT);
    await screen.findByRole("button", { name: "Select v_orders" });
    expect(screen.queryByText("May be incomplete")).not.toBeInTheDocument();
  });

  it("a failed root read shows an error with Retry, never an empty graph", async () => {
    const user = userEvent.setup();
    const data = fixture({ "c-ice|sales|orders": { status: 500, body: { error: "boom" } } });
    const calls = serveData(data);
    open(ROOT);
    expect(await screen.findByText(/lineage could not be loaded/i)).toBeInTheDocument();
    expect(screen.queryByText(/No view or materialized view reads this object/)).not.toBeInTheDocument();
    data.lineage!["c-ice|sales|orders"] = ok({ readers: [reader("v_orders")] });
    await user.click(screen.getByRole("button", { name: "Retry" }));
    expect(await screen.findByRole("button", { name: "Select v_orders" })).toBeInTheDocument();
    expect(calls.lineageCalls).toHaveLength(2);
  });

  it("a refused read renders the Forbidden page, not a red box", async () => {
    serveData(fixture({ "c-ice|sales|orders": { status: 403, body: { error: "forbidden" } } }));
    open(ROOT);
    expect(await screen.findByText("403 — Forbidden")).toBeInTheDocument();
  });

  it("shows a skeleton while the root read is pending", async () => {
    serveData(fixture({ "c-ice|sales|orders": "never" as never }));
    open(ROOT);
    expect(await screen.findByTestId("lineage-loading")).toBeInTheDocument();
  });

  it("a failed catalog list is an error with Retry, not an empty picker", async () => {
    serveData({ ...TWO_HOP, catalogs: { status: 500, body: { error: "boom" } } });
    open("/governance/data-lineage");
    expect(await screen.findByText(/catalogs could not be loaded/i)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Retry" })).toBeInTheDocument();
  });
});

describe("Data Lineage page: list fallback", () => {
  it("lists the same objects in a table whose Expand and Select work from the keyboard", async () => {
    const user = userEvent.setup();
    const calls = serveData(TWO_HOP);
    open(ROOT);
    await screen.findByRole("button", { name: "Select v_orders" });
    await user.click(screen.getByRole("button", { name: "List" }));
    const table = screen.getByRole("table", { name: "Objects in the lineage graph" });
    expect(within(table).getByRole("row", { name: /orders.*Starting object/ })).toBeInTheDocument();
    expect(screen.queryByTestId("lineage-graph")).not.toBeInTheDocument();
    const expand = within(table).getByRole("button", { name: "Expand v_orders" });
    expand.focus();
    await user.keyboard("{Enter}");
    expect(await within(table).findByRole("button", { name: "Select v_summary" })).toBeInTheDocument();
    expect(calls.lineageCalls).toHaveLength(2);
    expect(where.url).toContain("view=list");
  });
});

describe("Data Lineage page: classification overlay and impact list", () => {
  it("marks a DEFINER view whose owner is not cleared, once it has been read", async () => {
    const user = userEvent.setup();
    serveData(TWO_HOP);
    open(ROOT);
    await user.click(await screen.findByRole("button", { name: "Expand v_orders" }));
    const card = await screen.findByTestId("lineage-node-ice.sales.v_orders");
    expect(within(card).getByText("DEFINER")).toBeInTheDocument();
    expect(within(card).getByText("Owner not cleared")).toBeInTheDocument();
  });

  it("shows no overlay for an object that has not been read, and none for a plain table", async () => {
    serveData(TWO_HOP);
    open(ROOT);
    await screen.findByRole("button", { name: "Select v_orders" });
    const card = screen.getByTestId("lineage-node-ice.sales.v_orders");
    expect(within(card).queryByText("DEFINER")).not.toBeInTheDocument();
    expect(within(card).queryByText("Owner not cleared")).not.toBeInTheDocument();
    expect(within(card).getByText("Not expanded")).toBeInTheDocument();
    expect(within(screen.getByTestId("lineage-node-ice.sales.orders")).queryByText(/cleared/i)).not.toBeInTheDocument();
  });

  it("a cleared or invoker view carries no warning", async () => {
    const user = userEvent.setup();
    serveData(fixture({
      "c-ice|sales|orders": ok({ readers: [reader("v_a")] }),
      "c-ice|sales|v_a": ok({ readers: [], view: defView(["orders"], { ownerCleared: true }) }),
    }));
    open(ROOT);
    await user.click(await screen.findByRole("button", { name: "Expand v_a" }));
    const card = await screen.findByTestId("lineage-node-ice.sales.v_a");
    expect(await within(card).findByText("Owner cleared")).toBeInTheDocument();
    expect(within(card).queryByText("Owner not cleared")).not.toBeInTheDocument();
  });

  it("lists everything downstream of the selection with its distance, and says what is not expanded", async () => {
    const user = userEvent.setup();
    serveData(TWO_HOP);
    open(ROOT);
    const impact = () => screen.getByRole("region", { name: "Downstream impact" });
    await screen.findByRole("region", { name: "Downstream impact" });
    expect(await within(impact()).findByText("v_orders")).toBeInTheDocument();
    expect(within(impact()).getByText("1 hop")).toBeInTheDocument();
    expect(within(impact()).getByText(/1 object has not been expanded; what reads it is not known/)).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Expand v_orders" }));
    await screen.findByRole("button", { name: "Select v_summary" });
    expect(within(impact()).getByText("2 hops")).toBeInTheDocument();
    expect(within(impact()).getByText("Owner not cleared")).toBeInTheDocument();
  });

  it("selecting an object re-aims the impact list and the URL", async () => {
    const user = userEvent.setup();
    serveData(TWO_HOP);
    open(ROOT);
    await user.click(await screen.findByRole("button", { name: "Expand v_orders" }));
    await user.click(await screen.findByRole("button", { name: "Select v_orders" }));
    const impact = screen.getByRole("region", { name: "Downstream impact" });
    expect(within(impact).getByText("v_summary")).toBeInTheDocument();
    expect(within(impact).queryByText("v_orders")).not.toBeInTheDocument();
    expect(where.url).toContain("selTable=v_orders");
  });

  it("says when nothing is downstream rather than leaving the list blank", async () => {
    serveData(fixture({ "c-ice|sales|orders": ok({ readers: [] }) }));
    open(ROOT);
    const impact = await screen.findByRole("region", { name: "Downstream impact" });
    expect(within(impact).getByText("Nothing recorded reads this object.")).toBeInTheDocument();
  });

  it("a selection that is not in the graph falls back to the starting object", async () => {
    serveData(TWO_HOP);
    open(`${ROOT}&selCatalog=ice&selSchema=sales&selTable=ghost`);
    const impact = await screen.findByRole("region", { name: "Downstream impact" });
    expect(await within(impact).findByText("v_orders")).toBeInTheDocument();
  });
});

describe("Data Lineage page: scope", () => {
  it("states that datasets, charts, dashboards and column-level lineage are not covered", async () => {
    serveData(TWO_HOP);
    open(ROOT);
    await screen.findByRole("button", { name: "Select v_orders" });
    expect(screen.getByText(/datasets, charts, dashboards, Data API endpoints and pipelines/)).toBeInTheDocument();
    await waitFor(() => expect(screen.getByText(/Column-level lineage/)).toBeInTheDocument());
  });
});
