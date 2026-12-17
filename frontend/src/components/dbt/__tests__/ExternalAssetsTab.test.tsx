import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { TooltipProvider } from "@/components/ui/tooltip";
import { RequireFeature } from "@/components/explore/RequireFeature";
import PipelinesRoutes from "@/routes/pipelines/PipelinesRoutes";
import { FakeDbtServer, PROJECT, WS } from "./fakeDbtServer";
import { PROD_ENV_ID, STG_ENV_ID } from "./fakeBackfills";

const LONG = { timeout: 6000 };
vi.setConfig({ testTimeout: 20000 });
const READ = ["dbt:read", "dbt:environment:read", "dbt:run:read"];
const LONG_NAME = `ext.${"a".repeat(127)}`;
let server: FakeDbtServer;

beforeEach(() => localStorage.clear());
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

function setup(permissions: string[] = READ, tweak?: (s: FakeDbtServer) => void) {
  server = new FakeDbtServer({ permissions });
  server.seedPipelineRuns();
  server.externalAssets.push(
    { name: "ext.sales_raw", description: "Sales landing zone", created_at: "2026-12-10T08:00:00Z", last_published_at: "2026-12-15T09:00:00Z" },
    { name: LONG_NAME, description: "", created_at: "2026-12-11T08:00:00Z", last_published_at: null },
  );
  server.setExternalAssetHistory(PROD_ENV_ID, "ext.sales_raw", [
    { partition_key: "2026-12-15", published_at: "2026-12-15T09:00:00Z", published_by: "u-publisher", run_id: null },
  ]);
  server.setExternalAssetHistory(STG_ENV_ID, "ext.sales_raw", [
    { partition_key: "2026-12-16", published_at: "2026-12-16T09:00:00Z", published_by: "u-staging", run_id: null },
  ]);
  tweak?.(server);
  server.installFetch((n, v) => vi.stubGlobal(n, v));
  const client = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
  return render(
    <QueryClientProvider client={client}>
      <TooltipProvider>
        <MemoryRouter initialEntries={[`/pipelines/${WS}/projects/${PROJECT}?tab=assets`]}>
          <Routes>
            <Route path="/pipelines/:workspace/*" element={<RequireFeature feature="dbt"><PipelinesRoutes /></RequireFeature>} />
          </Routes>
        </MemoryRouter>
      </TooltipProvider>
    </QueryClientProvider>,
  );
}

describe("External assets tab", () => {
  it("lists external assets and the selected asset's history for the environment", async () => {
    setup();
    const table = await screen.findByTestId("external-assets-table", undefined, LONG);
    expect(within(table).getByText("ext.sales_raw")).toBeTruthy();
    expect(within(table).getByText("Sales landing zone")).toBeTruthy();
    expect(screen.getByTestId("asset-history-scope").textContent).toBe("ext.sales_raw · prod");
    const history = await screen.findByTestId("asset-history-table", undefined, LONG);
    expect(within(history).getByText("2026-12-15")).toBeTruthy();
    expect(within(history).getByText("u-publisher")).toBeTruthy();
  });

  it("shows the empty history state for an asset that has never been published", async () => {
    setup();
    const longButton = await screen.findByTitle(LONG_NAME, undefined, LONG);
    expect(longButton.className).toContain("truncate");
    expect(longButton.className).toContain("max-w-72");
    await userEvent.click(longButton);
    expect((await screen.findByText("No publications yet", undefined, LONG)).textContent).toBe("No publications yet");
    expect(screen.getByTestId("asset-history-scope").textContent).toBe(`${LONG_NAME} · prod`);
  });

  it("shows a clear refusal when the history read is forbidden", async () => {
    setup(["dbt:read", "dbt:environment:read"]);
    await screen.findByTestId("external-assets-table", undefined, LONG);
    const refusal = await screen.findByText(/You don't have access to this section/, undefined, LONG);
    expect(refusal.textContent).toBeTruthy();
    expect(screen.getByText("403 — Forbidden")).toBeTruthy();
    expect(screen.getByText(/dbt:run:read/)).toBeTruthy();
    expect(screen.getByTestId("external-assets-table")).toBeTruthy();
  });

  it("shows a clear refusal when the external assets list is forbidden", async () => {
    setup(READ, (s) => s.failAlways.set("GET /external-assets", { status: 403, body: { error: "forbidden", code: "forbidden" } }));
    expect(await screen.findByText("403 — Forbidden", undefined, LONG)).toBeTruthy();
    expect(screen.getByText(/dbt:read/)).toBeTruthy();
  });

  it("shows the empty state when the project declares no external assets", async () => {
    setup(READ, (s) => { s.externalAssets = []; });
    expect(await screen.findByText("No external assets yet", undefined, LONG)).toBeTruthy();
  });

  it("refetches the history scoped to the newly selected environment", async () => {
    const user = userEvent.setup();
    setup();
    expect(await screen.findByText("2026-12-15", undefined, LONG)).toBeTruthy();
    const prodCalls = server.calls.filter((c) => c.path.includes(`/environments/${PROD_ENV_ID}/assets/ext.sales_raw/partitions`));
    expect(prodCalls).toHaveLength(1);

    await user.click(screen.getByRole("combobox", { name: "Environment" }));
    await user.click(await screen.findByRole("option", { name: "stg" }, LONG));

    expect(await screen.findByText("2026-12-16", undefined, LONG)).toBeTruthy();
    expect(screen.queryByText("2026-12-15")).toBeNull();
    expect(screen.getByTestId("asset-history-scope").textContent).toBe("ext.sales_raw · stg");
    const stgCalls = server.calls.filter((c) => c.path.includes(`/environments/${STG_ENV_ID}/assets/ext.sales_raw/partitions`));
    expect(stgCalls).toHaveLength(1);
  });

  it("prefers the production environment by default even when it is not listed first", async () => {
    setup(READ, (s) => {
      s.environments.reverse();
      expect(s.environments[0].deployment_type).toBe("staging");
    });
    const history = await screen.findByTestId("asset-history-table", undefined, LONG);
    expect(within(history).getByText("2026-12-15")).toBeTruthy();
    expect(screen.getByTestId("asset-history-scope").textContent).toBe("ext.sales_raw · prod");
    expect(server.calls.some((c) => c.path.includes(`/environments/${PROD_ENV_ID}/assets/ext.sales_raw/partitions`))).toBe(true);
  });

  it("falls back to the first environment when the project has no production environment", async () => {
    setup(READ, (s) => {
      s.environments = s.environments.filter((e) => e.deployment_type !== "production");
    });
    const history = await screen.findByTestId("asset-history-table", undefined, LONG);
    expect(within(history).getByText("2026-12-16")).toBeTruthy();
    expect(screen.getByTestId("asset-history-scope").textContent).toBe("ext.sales_raw · stg");
  });

  it("links a pipeline run in history with the project and run ids", async () => {
    setup(READ, (s) => {
      s.setExternalAssetHistory(PROD_ENV_ID, "ext.sales_raw", [
        { partition_key: "2026-12-15", published_at: "2026-12-15T09:00:00Z", published_by: "u-publisher", run_id: "r-linked" },
      ]);
    });
    const history = await screen.findByTestId("asset-history-table", undefined, LONG);
    const link = within(history).getByRole("link", { name: "Pipeline run" });
    expect(link.getAttribute("href")).toBe(`/pipelines/${WS}/runs/${PROJECT}/r-linked`);
  });

  it("shows the assets and publish history with publisher ids when the members read is forbidden", async () => {
    setup(READ, (s) => {
      s.failAlways.set(`GET /api/ws/${WS}/members`, { status: 403, body: { error: "forbidden", code: "forbidden" } });
      s.setExternalAssetHistory(PROD_ENV_ID, "ext.sales_raw", [
        { partition_key: "2026-12-15", published_at: "2026-12-15T09:00:00Z", published_by: "u-publisher", run_id: null },
      ]);
    });
    const table = await screen.findByTestId("external-assets-table", undefined, LONG);
    expect(within(table).getByText("ext.sales_raw")).toBeTruthy();
    const history = await screen.findByTestId("asset-history-table", undefined, LONG);
    expect(within(history).getByText("2026-12-15")).toBeTruthy();
    expect(within(history).getByText("u-publisher")).toBeTruthy();
  });

  it("shows a publisher's workspace name and falls back to the id when the member is unknown", async () => {
    setup(READ, (s) => {
      s.members.push({
        principal_type: "user",
        principal_id: "u-publisher",
        role: "ws_editor",
        principal_name: "publisher@example.com",
        granted_by_name: null,
        added_at: "2026-12-01T00:00:00Z",
        is_platform_admin: false,
      });
      s.setExternalAssetHistory(PROD_ENV_ID, "ext.sales_raw", [
        { partition_key: "2026-12-15", published_at: "2026-12-15T09:00:00Z", published_by: "u-publisher", run_id: null },
        { partition_key: "2026-12-14", published_at: "2026-12-14T09:00:00Z", published_by: "u-unknown", run_id: null },
      ]);
    });
    await screen.findByText("publisher@example.com", undefined, LONG);
    const history = await screen.findByTestId("asset-history-table", undefined, LONG);
    expect(within(history).queryByText("u-publisher")).toBeNull();
    expect(within(history).getByText("u-unknown")).toBeTruthy();
  });
});
