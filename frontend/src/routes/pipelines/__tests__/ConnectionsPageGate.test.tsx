import { render, screen, waitFor } from "@testing-library/react";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { afterEach, describe, expect, it, vi } from "vitest";
import ConnectionsPage from "@/routes/pipelines/ConnectionsPage";

// The real useDatabases, so a request (or its absence) is what is asserted.
const perms = vi.hoisted(() => ({ held: new Set<string>() }));
vi.mock("@/hooks/useWorkspaceFeatures", () => ({
  useWorkspacePermission: () => (p: string | readonly string[] | undefined) =>
    p === undefined || (typeof p === "string" ? perms.held.has(p) : p.some((x) => perms.held.has(x))),
}));

afterEach(() => vi.restoreAllMocks());

function renderPage() {
  const fetchSpy = vi.spyOn(globalThis, "fetch").mockImplementation(() =>
    Promise.resolve(new Response(JSON.stringify([{ id: "d2", name: "lake", engine: "trino", delegated: false }]), { status: 200, headers: { "content-type": "application/json" } })),
  );
  render(
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      <MemoryRouter initialEntries={["/pipelines/acme/connections"]}>
        <Routes>
          <Route path="/pipelines/:workspace/connections" element={<ConnectionsPage />} />
        </Routes>
      </MemoryRouter>
    </QueryClientProvider>,
  );
  return fetchSpy;
}
const listCalls = (spy: { mock: { calls: unknown[][] } }) => spy.mock.calls.filter((c) => String(c[0]).includes("/databases"));

describe("Connections page request gate", () => {
  it("makes no databases request without dataset:read or query:run", async () => {
    perms.held = new Set(["dbt:read"]);
    const spy = renderPage();
    expect(screen.getByText("You need permission to read connections in this workspace.")).toBeInTheDocument();
    await new Promise((r) => setTimeout(r, 50));
    expect(listCalls(spy)).toHaveLength(0);
  });

  it("fetches the list with query:run", async () => {
    perms.held = new Set(["query:run"]);
    const spy = renderPage();
    expect(await screen.findByText("lake")).toBeInTheDocument();
    await waitFor(() => expect(listCalls(spy).length).toBeGreaterThan(0));
  });
});
