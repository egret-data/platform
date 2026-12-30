import { render, screen } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { FlowStepper } from "@/routes/dbt/FlowStepper";

const held = vi.hoisted(() => ({ perms: new Set<string>(), designs: null as null | "ok" | number }));
vi.mock("@/api/client", async (orig) => ({
  ...(await orig<typeof import("@/api/client")>()),
  apiFetch: (await import("@/test/jsonFetch")).jsonFetch(async () => {
    if (held.designs === "ok") return { items: [], next_cursor: null, counts: {} };
    const { ApiError: E } = await vi.importActual<typeof import("@/api/client")>("@/api/client");
    throw new E(held.designs ?? 404, "nope");
  }),
}));
vi.mock("@/hooks/useWorkspaceFeatures", () => ({ useWorkspacePermission: () => (p: string) => held.perms.has(p) }));

function renderStepper() {
  return render(
    <QueryClientProvider client={new QueryClient()}>
      <MemoryRouter initialEntries={["/pipelines/acme/home"]}>
        <Routes>
          <Route path="/pipelines/:workspace/home" element={<FlowStepper />} />
        </Routes>
      </MemoryRouter>
    </QueryClientProvider>,
  );
}

describe("FlowStepper", () => {
  beforeEach(() => { held.designs = null; });
  it("shows the flow in order and links each step the reader may open", () => {
    held.perms = new Set(["dbt:read", "dbt:cr:read", "dbt:release:read"]);
    renderStepper();
    const items = screen.getAllByRole("listitem").map((li) => li.textContent);
    expect(items.map((t) => t?.replace(/^\d/, "").replace("(soon)", ""))).toEqual(["Design", "Develop", "Pull requests", "Deploy", "Operate"]);
    expect(screen.getByRole("link", { name: /Develop/ })).toHaveAttribute("href", "/pipelines/acme/projects");
    expect(screen.getByRole("link", { name: /Pull requests/ })).toHaveAttribute("href", "/pipelines/acme/changes");
    expect(screen.getByRole("link", { name: /Deploy/ })).toHaveAttribute("href", "/pipelines/acme/deploy");
    expect(screen.getByRole("link", { name: /Operate/ })).toHaveAttribute("href", "/pipelines/acme");
  });

  it("makes Design a link once the Designs API answers", async () => {
    held.perms = new Set(["dbt:read", "dbt:design:read"]);
    held.designs = "ok";
    renderStepper();
    expect(await screen.findByRole("link", { name: /Design/ })).toHaveAttribute("href", "/pipelines/acme/designs");
    expect(screen.queryByText("(soon)")).toBeNull();
  });

  it.each([404, 503, 403])("keeps Design as soon when the Designs API answers %i", async (status) => {
    held.perms = new Set(["dbt:read", "dbt:design:read"]);
    held.designs = status;
    renderStepper();
    await new Promise((r) => setTimeout(r, 20));
    expect(screen.queryByRole("link", { name: /Design/ })).toBeNull();
    expect(screen.getByText("(soon)")).toBeInTheDocument();
  });

  it("lists Design as soon, never a link", () => {
    held.perms = new Set(["dbt:read"]);
    renderStepper();
    expect(screen.queryByRole("link", { name: /Design/ })).toBeNull();
    expect(screen.getByText("(soon)")).toBeInTheDocument();
  });

  it("does not link a step whose permission the reader lacks", () => {
    held.perms = new Set(["dbt:read"]);
    renderStepper();
    expect(screen.queryByRole("link", { name: /Pull requests/ })).toBeNull();
    expect(screen.queryByRole("link", { name: /Deploy/ })).toBeNull();
    expect(screen.getByRole("link", { name: /Develop/ })).toBeInTheDocument();
  });
});
