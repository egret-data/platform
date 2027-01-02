import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { render } from "@testing-library/react";
import { useEffect } from "react";
import { MemoryRouter, Route, Routes, useLocation, useNavigate } from "react-router-dom";
import type { NavigateFunction } from "react-router-dom";
import { vi } from "vitest";
import { apiFetch, ApiError } from "@/api/client";
import { AsUser } from "@/test/asUser";
import AirflowRoutes from "../AirflowRoutes";
import PipelinesIndex from "../PipelinesIndex";
import { fakeAirflow } from "./fakeAirflowRuns";

/** A fixed afternoon; only `Date` is faked, so nothing here waits on a real clock. */
export const NOW = new Date(2027, 0, 2, 14, 2, 0);

export function serve() {
  const fake = fakeAirflow(NOW);
  vi.mocked(apiFetch).mockImplementation((async (path: string, init?: RequestInit) => {
    const { status, body } = fake.handle(init?.method ?? "GET", path, init?.body as string | undefined);
    if (status >= 400) {
      const e = body as { error: string; code: string };
      throw new ApiError(status, e.error, e.code, body);
    }
    return new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });
  }) as typeof apiFetch);
  return fake;
}

export const at: { path: string; go: NavigateFunction } = { path: "", go: () => {} };
function Where() {
  const location = useLocation();
  const navigate = useNavigate();
  useEffect(() => {
    at.path = location.pathname + location.search;
    at.go = navigate;
  });
  return null;
}

export function show(entry = "/pipelines/ws", permissions = ["dbt:read", "dbt:run:read", "pipeline:manage"]) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  client.setQueryDefaults(["my-workspaces"], { staleTime: Infinity });
  client.setQueryData(["my-workspaces"], [{ id: "ws-1", slug: "ws", name: "ws", permissions }]);
  return {
    client,
    ...render(
      <QueryClientProvider client={client}>
        <AsUser>
          <MemoryRouter initialEntries={[entry]}>
            <Where />
            <Routes>
              <Route path="/pipelines/:workspace" element={<PipelinesIndex />} />
              <Route path="/pipelines/:workspace/airflow/*" element={<AirflowRoutes />} />
              <Route path="*" element={<p>Somewhere else</p>} />
            </Routes>
          </MemoryRouter>
        </AsUser>
      </QueryClientProvider>,
    ),
  };
}
