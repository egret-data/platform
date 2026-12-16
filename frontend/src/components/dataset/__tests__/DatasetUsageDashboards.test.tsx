import { render, screen, waitFor, within } from "@testing-library/react";
import { MemoryRouter } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { beforeEach, describe, expect, test, vi } from "vitest";

const fetchMock = vi.fn();
vi.stubGlobal("fetch", fetchMock);
const auth = vi.hoisted(() => ({ me: { platform_roles: [] as string[], permissions: [] as string[] } }));
vi.mock("@/auth/useAuth", () => ({ useAuth: () => auth }));
const toast = vi.hoisted(() => ({ success: vi.fn(), error: vi.fn() }));
vi.mock("sonner", () => ({ toast }));

import { UsageTab } from "@/components/dataset/UsageTab";

const json = (body: unknown, status = 200) =>
  new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });

function renderUi(ui: React.ReactElement) {
  const qc = new QueryClient({
    defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
  });
  return render(
    <QueryClientProvider client={qc}>
      <MemoryRouter>{ui}</MemoryRouter>
    </QueryClientProvider>,
  );
}

const chartRows = [
  { id: "c1", name: "Revenue by region", viz_type: "bar", trashed: false },
  { id: "c2", name: "Orders table", viz_type: "table", trashed: false },
  { id: "c3", name: "Top customers", viz_type: "pie", trashed: false },
];

const dashboardRows = [
  { id: "d1", name: "Sales", description: "", card_count: 3, updated_at: "2026-12-01T00:00:00Z", bookmarked: false, certified: false, can_manage: true },
  { id: "d2", name: "Ops", description: "", card_count: 1, updated_at: "2026-12-01T00:00:00Z", bookmarked: false, certified: false, can_manage: true },
  { id: "d3", name: "Restricted", description: "", card_count: 1, updated_at: "2026-12-01T00:00:00Z", bookmarked: false, certified: false, can_manage: true },
  { id: "d4", name: "Empty", description: "", card_count: 0, updated_at: "2026-12-01T00:00:00Z", bookmarked: false, certified: false, can_manage: true },
];

describe("UsageTab dashboards (KI-108)", () => {
  beforeEach(() => {
    fetchMock.mockReset();
    toast.error.mockReset();
    toast.success.mockReset();
  });

  test("a dataset with no charts shows both empty states and makes no dashboard calls", async () => {
    fetchMock.mockImplementation(async (url: string) => {
      if (String(url) === "/api/ws/eng/datasets/ds1/usage") return json([]);
      throw new Error(`unexpected GET ${url}`);
    });
    renderUi(<UsageTab ws="eng" datasetId="ds1" />);

    expect(await screen.findByText("No charts use this dataset yet.")).toBeInTheDocument();
    expect(await screen.findByText("No dashboards use this dataset yet.")).toBeInTheDocument();
    expect(fetchMock.mock.calls.map(([url]) => `GET ${String(url)}`)).toEqual([
      "GET /api/ws/eng/datasets/ds1/usage",
    ]);
  });

  test("lists each dashboard once, skips dashboards with other charts and ignores a 403 detail", async () => {
    fetchMock.mockImplementation(async (url: string) => {
      const u = String(url);
      if (u === "/api/ws/eng/datasets/ds1/usage") return json(chartRows);
      if (u === "/api/ws/eng/dashboards") return json(dashboardRows);
      if (u === "/api/ws/eng/dashboards/d1") {
        return json({ id: "d1", name: "Sales", cards: [
          { chart_id: "c1" }, { chart_id: "c2" }, { chart_id: "c3" },
        ] });
      }
      if (u === "/api/ws/eng/dashboards/d2") {
        return json({ id: "d2", name: "Ops", cards: [{ chart_id: "other-chart" }] });
      }
      if (u === "/api/ws/eng/dashboards/d3") return json({ error: "forbidden" }, 403);
      throw new Error(`unexpected GET ${u}`);
    });
    renderUi(<UsageTab ws="eng" datasetId="ds1" />);

    const dashboards = (await screen.findByRole("heading", { name: "Dashboards" })).closest("section") as HTMLElement;
    const sales = await within(dashboards).findByRole("link", { name: /Sales/ });
    expect(sales).toHaveAttribute("href", "/explore/eng/dashboards/d1");
    expect(within(dashboards).getAllByRole("link", { name: /Sales/ })).toHaveLength(1);
    expect(within(dashboards).queryByText("Ops")).toBeNull();
    expect(within(dashboards).queryByText("Restricted")).toBeNull();
    expect(within(dashboards).getByText("1 dashboard uses this dataset")).toBeInTheDocument();

    await waitFor(() => {
      const urls = fetchMock.mock.calls.map(([url]) => `GET ${String(url)}`);
      expect(urls).toEqual(expect.arrayContaining([
        "GET /api/ws/eng/datasets/ds1/usage",
        "GET /api/ws/eng/dashboards",
        "GET /api/ws/eng/dashboards/d1",
        "GET /api/ws/eng/dashboards/d2",
        "GET /api/ws/eng/dashboards/d3",
      ]));
      expect(urls).toHaveLength(5);
      expect(urls).not.toContain("GET /api/ws/eng/dashboards/d4");
    });
  });

  test("a chart in no dashboard still shows the dashboards empty state", async () => {
    fetchMock.mockImplementation(async (url: string) => {
      const u = String(url);
      if (u === "/api/ws/eng/datasets/ds1/usage") return json([chartRows[0]]);
      if (u === "/api/ws/eng/dashboards") return json([dashboardRows[1]]);
      if (u === "/api/ws/eng/dashboards/d2") return json({ id: "d2", cards: [{ chart_id: "other-chart" }] });
      throw new Error(`unexpected GET ${u}`);
    });
    renderUi(<UsageTab ws="eng" datasetId="ds1" />);
    expect(await screen.findByText("No dashboards use this dataset yet.")).toBeInTheDocument();
    expect(screen.getByText("1 chart built on this dataset")).toBeInTheDocument();
  });
});
