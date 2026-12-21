import { render, screen, within } from "@testing-library/react";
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
  { id: "d1", name: "Sales", chart_ids: ["c1", "c2"] },
  { id: "d2", name: "Ops", chart_ids: ["c3"] },
];

describe("UsageTab dashboards (KI-108)", () => {
  beforeEach(() => {
    fetchMock.mockReset();
    toast.error.mockReset();
    toast.success.mockReset();
  });

  test("a dataset with no charts or dashboards shows both empty states from one request", async () => {
    fetchMock.mockImplementation(async (url: string) => {
      if (String(url) === "/api/ws/eng/datasets/ds1/usage") return json({ charts: [], dashboards: [] });
      throw new Error(`unexpected GET ${url}`);
    });
    renderUi(<UsageTab ws="eng" datasetId="ds1" />);

    expect(await screen.findByText("No charts use this dataset yet.")).toBeInTheDocument();
    expect(await screen.findByText("No dashboards use this dataset yet.")).toBeInTheDocument();
    expect(fetchMock.mock.calls.map(([url]) => `GET ${String(url)}`)).toEqual([
      "GET /api/ws/eng/datasets/ds1/usage",
    ]);
  });

  test("lists the charts and dashboards from one usage request", async () => {
    fetchMock.mockImplementation(async (url: string) => {
      if (String(url) === "/api/ws/eng/datasets/ds1/usage") return json({ charts: chartRows, dashboards: dashboardRows });
      throw new Error(`unexpected GET ${url}`);
    });
    renderUi(<UsageTab ws="eng" datasetId="ds1" />);

    expect(await screen.findByText("Revenue by region")).toBeInTheDocument();
    expect(screen.getByText("Orders table")).toBeInTheDocument();
    const dashboards = screen.getByRole("heading", { name: "Dashboards" }).closest("section") as HTMLElement;
    const sales = await within(dashboards).findByRole("link", { name: /Sales/ });
    expect(sales).toHaveAttribute("href", "/explore/eng/dashboards/d1");
    expect(within(dashboards).getByRole("link", { name: /Ops/ })).toHaveAttribute("href", "/explore/eng/dashboards/d2");
    expect(within(dashboards).getByText("2 dashboards use this dataset")).toBeInTheDocument();
    expect(fetchMock).toHaveBeenCalledTimes(1);
    expect(fetchMock.mock.calls.map(([url]) => `GET ${String(url)}`)).toEqual([
      "GET /api/ws/eng/datasets/ds1/usage",
    ]);
  });

  test("a 5xx on the usage request shows an error and hides both empty states", async () => {
    fetchMock.mockImplementation(async (url: string) => {
      if (String(url) === "/api/ws/eng/datasets/ds1/usage") return json({ error: "usage unavailable" }, 503);
      throw new Error(`unexpected GET ${url}`);
    });
    renderUi(<UsageTab ws="eng" datasetId="ds1" />);

    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("usage unavailable");
    expect(screen.queryByText("No charts use this dataset yet.")).toBeNull();
    expect(screen.queryByText("No dashboards use this dataset yet.")).toBeNull();
    expect(fetchMock.mock.calls.map(([url]) => `GET ${String(url)}`)).toEqual([
      "GET /api/ws/eng/datasets/ds1/usage",
    ]);
  });

  test("a 403 on the usage request shows an error, never the empty states", async () => {
    fetchMock.mockImplementation(async (url: string) => {
      if (String(url) === "/api/ws/eng/datasets/ds1/usage") return json({ error: "forbidden" }, 403);
      throw new Error(`unexpected GET ${url}`);
    });
    renderUi(<UsageTab ws="eng" datasetId="ds1" />);

    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent(/permission/i);
    expect(screen.queryByText("No charts use this dataset yet.")).toBeNull();
    expect(screen.queryByText("No dashboards use this dataset yet.")).toBeNull();
  });

  test("a chart in no dashboard still shows the dashboards empty state", async () => {
    fetchMock.mockImplementation(async (url: string) => {
      const u = String(url);
      if (u === "/api/ws/eng/datasets/ds1/usage") return json({ charts: [chartRows[0]], dashboards: [] });
      throw new Error(`unexpected GET ${u}`);
    });
    renderUi(<UsageTab ws="eng" datasetId="ds1" />);
    expect(await screen.findByText("No dashboards use this dataset yet.")).toBeInTheDocument();
    expect(screen.getByText("1 chart built on this dataset")).toBeInTheDocument();
    expect(fetchMock).toHaveBeenCalledTimes(1);
  });
});
