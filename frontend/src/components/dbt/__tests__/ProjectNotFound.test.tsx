import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen } from "@testing-library/react";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { TooltipProvider } from "@/components/ui/tooltip";
import { RequireFeature } from "@/components/explore/RequireFeature";

vi.mock("@/components/monaco/MonacoEditor", () => import("./monacoStub"));
vi.mock("@/components/dbt/studio/monacoDbt", () => ({ setupDbtMonaco: vi.fn() }));
vi.mock("@/components/dbt/studio/LineageGraph", () => ({ default: () => <div /> }));

import DbtRoutes from "@/routes/dbt/DbtRoutes";
import { SERVER_ERROR_TEXT } from "@/lib/errorText";
import { FakeDbtServer, PROJECT, WS } from "./fakeDbtServer";

vi.setConfig({ testTimeout: 20000 });
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

function open(reply: { status: number; body: unknown }) {
  const server = new FakeDbtServer({ permissions: ["dbt:read"] });
  server.failAlways.set("GET ", reply); // GET .../dbt/projects/{id}
  server.installFetch((name, value) => vi.stubGlobal(name, value));
  return render(
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      <TooltipProvider>
        <MemoryRouter initialEntries={[`/explore/${WS}/dbt/${PROJECT}`]}>
          <Routes>
            <Route path="/explore/:workspace/dbt/*" element={<RequireFeature feature="dbt"><DbtRoutes /></RequireFeature>} />
          </Routes>
        </MemoryRouter>
      </TooltipProvider>
    </QueryClientProvider>,
  );
}

describe("a project that cannot be opened", () => {
  it.each([
    [400, { error: "Bad Request" }],
    [404, { error: "Not Found", code: "not_found" }],
  ])("says Project not found on %i, with a way back to the dbt list", async (status, body) => {
    open({ status, body });
    expect(await screen.findByRole("heading", { name: "Project not found" })).toBeInTheDocument();
    expect(screen.queryByText("Bad Request")).toBeNull();
    expect(screen.queryByText("Not Found")).toBeNull();
    expect(screen.getByRole("link", { name: /dbt projects/i })).toHaveAttribute("href", `/pipelines/${WS}/projects`);
  });

  it("shows the shared server sentence for a 5xx, not the raw response body", async () => {
    open({ status: 500, body: { error: "database unavailable" } });
    expect(await screen.findByText(SERVER_ERROR_TEXT)).toBeInTheDocument();
    expect(screen.queryByText("database unavailable")).toBeNull();
  });
});
