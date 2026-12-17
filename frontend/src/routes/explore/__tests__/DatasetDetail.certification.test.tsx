import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { beforeEach, describe, expect, test, vi } from "vitest";

const fetchMock = vi.fn();
vi.stubGlobal("fetch", fetchMock);
const auth = vi.hoisted(() => ({ me: { platform_roles: [] as string[], permissions: ["dataset:certify"] as string[] } }));
vi.mock("@/auth/useAuth", () => ({ useAuth: () => auth }));
const toast = vi.hoisted(() => ({ success: vi.fn(), error: vi.fn() }));
vi.mock("sonner", () => ({ toast }));

const json = (body: unknown, status = 200) =>
  new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });

const col = {
  column_name: "order_id", data_type: "bigint", type_generic: "numeric", is_temporal: false, ordinal: 1,
  expression: null, verbose_name: "", description: "", is_calculated: false, groupby: true, filterable: true,
  format: "", semantic_type: "",
};

const detail = (certified: boolean) => ({
  id: "ds1", name: "Orders", description: "", database_id: "db1", kind: "physical",
  catalog: "tpch", schema: "tiny", table: "orders", sql: null, updated_at: "2026-12-01T00:00:00Z",
  columns: [col], metrics: [], certified, certified_by: certified ? "ana@egret.local" : "",
  certification_details: certified ? "Vetted by finance" : "", deleted_at: null,
});

async function mount() {
  const { default: DatasetDetail } = await import("../DatasetDetail");
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
  return render(
    <QueryClientProvider client={qc}>
      <MemoryRouter initialEntries={["/explore/eng/datasets/ds1"]}>
        <Routes>
          <Route path="/explore/:workspace/datasets/:id" element={<DatasetDetail />} />
        </Routes>
      </MemoryRouter>
    </QueryClientProvider>,
  );
}

describe("DatasetDetail certification", () => {
  beforeEach(() => {
    fetchMock.mockReset();
    toast.success.mockReset();
    toast.error.mockReset();
    auth.me.permissions = ["dataset:certify"];
  });

  test("removing certification sends certified false and shows the Certification removed toast", async () => {
    let certified = true;
    fetchMock.mockImplementation(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      const method = (init?.method ?? "GET").toUpperCase();
      if (url === "/api/ws/eng/datasets/ds1" && method === "GET") return json(detail(certified));
      if (url === "/api/ws/eng/datasets/ds1/certification" && method === "PUT") {
        certified = false;
        return json(detail(false));
      }
      throw new Error(`unexpected ${method} ${url}`);
    });

    const user = userEvent.setup();
    await mount();
    await screen.findByRole("heading", { name: "Orders" });

    await user.click(screen.getByRole("button", { name: "Certification" }));
    const dialog = await screen.findByRole("dialog");
    await user.click(within(dialog).getByRole("switch"));
    await user.click(within(dialog).getByRole("button", { name: "Save" }));

    await waitFor(() => expect(toast.success).toHaveBeenCalledWith("Certification removed"));
    const put = fetchMock.mock.calls.find(([url]) => String(url).endsWith("/certification"));
    expect(put).toBeTruthy();
    const [, init] = put as [string, RequestInit];
    expect((init.method ?? "GET").toUpperCase()).toBe("PUT");
    expect(JSON.parse(String(init.body))).toEqual({ certified: false, details: "Vetted by finance" });
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(toast.error).not.toHaveBeenCalled();
  });
});
