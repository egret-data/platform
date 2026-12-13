import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { TooltipProvider } from "@/components/ui/tooltip";
import { Toaster } from "@/components/ui/sonner";
import { RequireFeature } from "@/components/explore/RequireFeature";

vi.mock("@/components/monaco/MonacoEditor", () => import("./monacoStub"));
vi.mock("@/components/dbt/studio/monacoDbt", () => ({ setupDbtMonaco: vi.fn() }));
vi.mock("@/components/dbt/studio/LineageGraph", () => ({ default: () => <div /> }));

import DbtRoutes from "@/routes/dbt/DbtRoutes";
import { FakeDbtServer, WS } from "./fakeDbtServer";
import { CAT_ORDERS, CAT_SRC, CAT_STG } from "./fakeCatalog";

const LONG = { timeout: 6000 };
vi.setConfig({ testTimeout: 20000 });
const READ = ["dbt:read", "dbt:run:read", "dbt:environment:read"];

let server: FakeDbtServer;
beforeEach(() => localStorage.clear());
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

function open(path: string, permissions = [...READ, "dbt:job:run", "dbt:develop"], more?: (s: FakeDbtServer) => void) {
  server = new FakeDbtServer({ permissions });
  server.seedObservability();
  more?.(server);
  server.installFetch((name, value) => vi.stubGlobal(name, value));
  const client = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
  return render(
    <QueryClientProvider client={client}>
      <TooltipProvider>
        <Toaster />
        <MemoryRouter initialEntries={[`/explore/${WS}/dbt/${path}`]}>
          <Routes>
            <Route path="/explore/:workspace/dbt/*" element={<RequireFeature feature="dbt"><DbtRoutes /></RequireFeature>} />
          </Routes>
        </MemoryRouter>
      </TooltipProvider>
    </QueryClientProvider>,
  );
}
const sent = (method: string, suffix: string) => server.calls.filter((c) => c.method === method && c.path.endsWith(suffix));
const nodePath = (id: string, q = "") => `catalog/p1/${encodeURIComponent(id)}${q}`;

describe("Catalog list", () => {
  it("shows the 403 page when the project list is refused", async () => {
    open("catalog", undefined, (s) => s.failAlways.set(`GET /api/ws/${WS}/dbt/projects`, { status: 403, body: { error: "forbidden" } }));
    expect(await screen.findByText(/dbt:read permission to see the catalog/, undefined, LONG)).toBeTruthy();
  });

  it("lists the nodes of the production release with how each is doing", async () => {
    open("catalog");
    const row = await screen.findByTestId(`node-${CAT_ORDERS}`, undefined, LONG);
    expect(within(row).getByText("Tests failing")).toBeTruthy();
    expect(within(row).getByText("incremental")).toBeTruthy();
    expect(within(row).getByText("2 failing of 9")).toBeTruthy();
    expect(within(row).getByText(/contract/)).toBeTruthy();
    expect(within(row).getByRole("img", { name: /build time, last 7 days/ })).toBeTruthy();
    expect(within(row).getByRole("link", { name: "orders_enriched" })).toHaveAttribute("href", expect.stringContaining("/pipelines/acme/catalog/p1/model.shop.marts.orders_enriched?env=env-prod"));
    const q = sent("GET", "/catalog").at(-1)!.query;
    expect(q.get("env")).toBe("env-prod");
    expect(q.get("limit")).toBe("50");
    expect(screen.getByTestId(`node-${CAT_SRC}`)).toBeTruthy();
  });

  it("filters by type and status from the address and sends them to the server", async () => {
    open("catalog?type=source&status=late");
    await screen.findByTestId(`node-${CAT_SRC}`, undefined, LONG);
    expect(screen.queryByTestId(`node-${CAT_ORDERS}`)).toBeNull();
    const q = sent("GET", "/catalog").at(-1)!.query;
    expect(q.getAll("type")).toEqual(["source"]);
    expect(q.getAll("status")).toEqual(["late"]);
  });

  it("searches by name when Enter is pressed", async () => {
    const user = userEvent.setup();
    open("catalog");
    await screen.findByTestId(`node-${CAT_ORDERS}`, undefined, LONG);
    await user.type(screen.getByRole("textbox", { name: "Search the catalog" }), "revenue{Enter}");
    await vi.waitFor(() => expect(screen.queryByTestId(`node-${CAT_ORDERS}`)).toBeNull(), LONG);
    expect(screen.getByTestId("node-model.shop.marts.revenue")).toBeTruthy();
    expect(sent("GET", "/catalog").at(-1)!.query.get("q")).toBe("revenue");
  });

  it("says nothing matches and offers to clear the filters", async () => {
    const user = userEvent.setup();
    open("catalog?q=zzz");
    expect(await screen.findByText("Nothing matches these filters", undefined, LONG)).toBeTruthy();
    await user.click(screen.getByRole("button", { name: "Clear filters" }));
    await screen.findByTestId(`node-${CAT_ORDERS}`, undefined, LONG);
  });

  it("pages with Load more at 50", async () => {
    const user = userEvent.setup();
    open("catalog", undefined, (s) => {
      for (let i = 0; i < 52; i++) s.obs.catalog.items.push({ ...s.obs.catalog.items[0], unique_id: `model.shop.gen.m${String(i).padStart(2, "0")}`, name: `m${String(i).padStart(2, "0")}` });
    });
    await screen.findByTestId(`node-${CAT_ORDERS}`, undefined, LONG);
    expect(screen.queryByTestId("node-model.shop.gen.m51")).toBeNull();
    await user.click(screen.getByRole("button", { name: "Load more" }));
    await screen.findByTestId("node-model.shop.gen.m51", undefined, LONG);
    expect(sent("GET", "/catalog").at(-1)!.query.get("cursor")).toBe("50");
    expect(screen.queryByRole("button", { name: "Load more" })).toBeNull();
  });

  it("says the environment has no release yet", async () => {
    open("catalog", undefined, (s) => {
      s.obs.catalog.listReply = { status: 200, body: { items: [], next_cursor: null, release_id: null, env: { id: "env-prod", name: "prod", deployment_type: "production" } } };
    });
    expect(await screen.findByText("No release in prod yet", undefined, LONG)).toBeTruthy();
    expect(screen.getByRole("link", { name: "Open Deploy" })).toBeTruthy();
  });

  it("says the server does not have the catalog yet, and retries", async () => {
    const user = userEvent.setup();
    open("catalog", undefined, (s) => {
      s.obs.catalog.listReply = { status: 501, body: { error: "not implemented", code: "not_implemented" } };
    });
    expect(await screen.findByText("The catalog is not available on this server yet.", undefined, LONG)).toBeTruthy();
    server.obs.catalog.listReply = null;
    await user.click(screen.getByRole("button", { name: "Retry" }));
    await screen.findByTestId(`node-${CAT_ORDERS}`, undefined, LONG);
  });

  it("refuses a reader without dbt:read", async () => {
    open("catalog", ["dbt:run:read"]);
    expect(await screen.findByText(/dbt:read/, undefined, LONG)).toBeTruthy();
  });
});

describe("Catalog node permissions", () => {
  it("locks Runs, Tests and Cost without dbt:run:read, and names the permission", async () => {
    open(nodePath(CAT_ORDERS, "?tab=runs"), ["dbt:read", "dbt:environment:read"]);
    expect(await screen.findByTestId("run-read-locked", undefined, LONG)).toHaveTextContent("dbt:run:read");
    for (const name of ["Runs", "Tests", "Cost"]) expect(screen.getByRole("tab", { name })).toHaveAttribute("title", "Needs the dbt:run:read permission");
    expect(screen.getByRole("tab", { name: "Overview" })).not.toHaveAttribute("title");
    expect(sent("GET", `/nodes/${CAT_ORDERS}/history`)).toHaveLength(0);
  });

  it("disables the freshness policy button without dbt:develop, with the permission in the tooltip", async () => {
    open(nodePath(CAT_SRC, "?tab=freshness"), READ);
    const btn = await screen.findByRole("button", { name: "Change freshness policy" }, LONG);
    expect(btn).toBeDisabled();
    expect(btn.parentElement).toHaveAttribute("title", "Needs the dbt:develop permission");
  });
});

describe("Catalog node", () => {
  it("shows the overview: facts, last 7 days and columns", async () => {
    open(nodePath(CAT_ORDERS));
    expect(await screen.findByTestId("node-table", undefined, LONG)).toHaveTextContent("lake.prod.orders_enriched");
    expect(screen.getByTestId("overview-facts")).toHaveTextContent("order_id");
    expect(screen.getByTestId("last7")).toHaveTextContent("93%");
    expect(screen.getByTestId("last7")).toHaveTextContent("3m 10s");
    const cols = screen.getByTestId("columns-table");
    expect(within(cols).getByText("customer_id")).toBeTruthy();
    expect(within(cols).getByText("unique, not_null")).toBeTruthy();
    expect(screen.getByRole("link", { name: "Open in Studio" })).toHaveAttribute("href", expect.stringContaining("/pipelines/acme/projects/p1/studio"));
    expect(sent("GET", `/nodes/${CAT_ORDERS}`).at(-1)!.query.get("env")).toBe("env-prod");
  });

  it("keeps the tab in the address and opens Runs with the chart and the run link", async () => {
    open(nodePath(CAT_ORDERS, "?tab=runs"));
    expect(await screen.findByTestId("runs-chart", undefined, LONG)).toBeTruthy();
    const table = await screen.findByTestId("runs-table");
    expect(within(table).getAllByRole("row")).toHaveLength(3);
    expect(within(table).getAllByRole("link", { name: /Open run/ })[0]).toHaveAttribute("href", expect.stringContaining("/pipelines/acme/runs/p1/"));
    expect(sent("GET", "/history").at(-1)!.query.get("env")).toBe("env-prod");
  });

  it("opens Tests with the last result, severity and history of each test", async () => {
    open(nodePath(CAT_ORDERS, "?tab=tests"));
    const row = await screen.findByTestId("test-test.shop.unique_orders_id", undefined, LONG);
    expect(within(row).getByText("Failed")).toBeTruthy();
    expect(within(row).getByText("12 rows failed")).toBeTruthy();
    expect(within(row).getByRole("img", { name: /Last 2 results: pass, fail/ })).toBeTruthy();
    expect(within(screen.getByTestId("test-test.shop.not_null_orders_customer")).getByText("Warn")).toBeTruthy();
  });

  it("says a node without tests has none", async () => {
    open(nodePath(CAT_SRC, "?tab=tests"));
    expect(await screen.findByTestId("tests-empty", undefined, LONG)).toBeTruthy();
  });

  it("opens Freshness with the policy in the server's seconds", async () => {
    open(nodePath(CAT_SRC, "?tab=freshness"));
    const cur = await screen.findByTestId("freshness-current", undefined, LONG);
    expect(cur).toHaveTextContent("warn 6h · error 12h");
    expect(cur).toHaveTextContent("models/marts/schema.yml:30");
    expect(within(cur).getByRole("button", { name: "Change freshness policy" })).toBeTruthy();
  });

  it("builds the YAML for a source's freshness policy and writes nothing", async () => {
    const user = userEvent.setup();
    open(nodePath(CAT_SRC, "?tab=freshness"));
    await user.click(await screen.findByRole("button", { name: "Change freshness policy" }, LONG));
    const dialog = await screen.findByRole("dialog");
    await user.click(within(dialog).getByRole("button", { name: "Show the YAML" }));
    const yaml = await within(dialog).findByTestId("snippet-yaml", undefined, LONG);
    expect(yaml).toHaveTextContent("freshness");
    expect(within(dialog).getByText("models/marts/schema.yml")).toBeTruthy();
    expect(server.obs.catalog.snippetAsked).toEqual([{ node: CAT_SRC, warn_after_s: 21600, error_after_s: 43200, measure: "loaded_at_field" }]);
    expect(server.calls.filter((c) => c.method !== "GET" && c.method !== "POST")).toHaveLength(0);
    expect(within(dialog).getByText(/Nothing was saved/)).toBeTruthy();
  });

  it("sends the load-time column when one is typed", async () => {
    const user = userEvent.setup();
    open(nodePath(CAT_SRC, "?tab=freshness"));
    await user.click(await screen.findByRole("button", { name: "Change freshness policy" }, LONG));
    const dialog = await screen.findByRole("dialog");
    await user.type(within(dialog).getByLabelText(/Load-time column/), "loaded_at");
    await user.click(within(dialog).getByRole("button", { name: "Show the YAML" }));
    await within(dialog).findByTestId("snippet-yaml", undefined, LONG);
    expect(server.obs.catalog.snippetAsked).toEqual([{ node: CAT_SRC, warn_after_s: 21600, error_after_s: 43200, measure: "loaded_at_field", column: "loaded_at" }]);
  });

  it("offers no freshness button on a model and says where the rule goes", async () => {
    open(nodePath("seed.shop.country_codes", "?tab=freshness"));
    expect(await screen.findByTestId("freshness-empty", undefined, LONG)).toHaveTextContent(/written for a source, not for a model/);
    expect(screen.queryByRole("button", { name: /freshness policy/ })).toBeNull();
    expect(server.obs.catalog.snippetAsked).toEqual([]);
  });

  it.each([
    [400, "a rule can be written for a source with measure loaded_at_field only"],
    [404, "node not found in the newest manifest"],
  ])("shows the server's %i reason in the dialog and keeps the form", async (status, message) => {
    const user = userEvent.setup();
    open(nodePath(CAT_SRC, "?tab=freshness"));
    server.obs.catalog.snippetReply = { status, body: { error: message, code: status === 404 ? "not_found" : "bad_request" } };
    await user.click(await screen.findByRole("button", { name: "Change freshness policy" }, LONG));
    const dialog = await screen.findByRole("dialog");
    await user.click(within(dialog).getByRole("button", { name: "Show the YAML" }));
    expect(await within(dialog).findByText(message, undefined, LONG)).toBeInTheDocument();
    expect(within(dialog).getByRole("button", { name: "Show the YAML" })).toBeEnabled();
    expect(within(dialog).queryByTestId("snippet-yaml")).toBeNull();
  });

  it("says a freshness policy cannot be built yet when the server answers 501", async () => {
    const user = userEvent.setup();
    open(nodePath(CAT_SRC, "?tab=freshness"), undefined, (s) => {
      s.obs.catalog.snippetReply = { status: 501, body: { error: "not implemented yet", code: "not_implemented" } };
    });
    await user.click(await screen.findByRole("button", { name: "Change freshness policy" }, LONG));
    const dialog = await screen.findByRole("dialog");
    await user.click(within(dialog).getByRole("button", { name: "Show the YAML" }));
    expect(await within(dialog).findByText("Freshness policies cannot be built on this server yet.", undefined, LONG)).toBeTruthy();
    expect(within(dialog).queryByText("not implemented yet")).toBeNull();
  });

  it("refuses a warn limit that is not shorter than the error limit", async () => {
    const user = userEvent.setup();
    open(nodePath(CAT_SRC, "?tab=freshness"));
    await user.click(await screen.findByRole("button", { name: "Change freshness policy" }, LONG));
    const dialog = await screen.findByRole("dialog");
    const warn = within(dialog).getByLabelText("Warn after");
    await user.clear(warn);
    await user.type(warn, "24");
    expect(await within(dialog).findByText("The warn limit must be shorter than the error limit.")).toBeTruthy();
    expect(within(dialog).getByRole("button", { name: "Show the YAML" })).toBeDisabled();
    await user.clear(warn);
    await user.clear(within(dialog).getByLabelText("Error after"));
    expect(await within(dialog).findByText("Set at least one limit.")).toBeTruthy();
  });

  it("shows the neighbours of the node with their health on Lineage", async () => {
    open(nodePath(CAT_ORDERS, "?tab=lineage"));
    const li = await screen.findByTestId(`lineage-${CAT_STG}`, undefined, LONG);
    expect(li).toHaveTextContent("Failing");
    expect(screen.getByTestId(`lineage-${CAT_ORDERS}`)).toHaveTextContent("Tests failing");
    expect(sent("GET", "/catalog/lineage").at(-1)!.query.get("node")).toBe(CAT_ORDERS);
  });

  it("says on Cost that only build time is measured", async () => {
    open(nodePath(CAT_ORDERS, "?tab=cost"));
    const tab = await screen.findByTestId("cost-tab", undefined, LONG);
    expect(tab).toHaveTextContent("Build time is measured by dbt. Engine cost (CPU, bytes) is not measured yet.");
    expect(tab).toHaveTextContent("3m 10s");
  });

  it("says a node that is not in the release is gone", async () => {
    open(nodePath("model.shop.nope"));
    expect(await screen.findByText("This node is not in the release this environment runs.", undefined, LONG)).toBeTruthy();
  });

  it("shows a failing tab with a Retry", async () => {
    const user = userEvent.setup();
    open(nodePath(CAT_ORDERS, "?tab=runs"), undefined, (s) => {
      s.obs.catalog.historyReply = { status: 500, body: { error: "boom", code: "internal" } };
    });
    await screen.findByTestId("tab-error", undefined, LONG);
    server.obs.catalog.historyReply = null;
    await user.click(screen.getByRole("button", { name: "Retry" }));
    await screen.findByTestId("runs-table", undefined, LONG);
  });
});

describe("Health links to the catalog", () => {
  it("opens the model behind a failing test, and a late source on its Freshness tab", async () => {
    open("health");
    const fail = await screen.findByTestId("failure-test.shop.unique_orders_id", undefined, LONG);
    expect(within(fail).getByRole("link", { name: "orders_enriched" })).toHaveAttribute("href", expect.stringContaining("/pipelines/acme/catalog/p1/model.shop.marts.orders_enriched?env=env-prod&tab=tests"));
    const fresh = await screen.findByTestId("fresh-source.shop.raw.orders");
    expect(within(fresh).getByRole("link", { name: "raw.orders" })).toHaveAttribute("href", expect.stringContaining("tab=freshness"));
  });
});
