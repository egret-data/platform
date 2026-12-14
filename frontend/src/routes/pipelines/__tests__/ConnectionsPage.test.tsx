import { render, screen } from "@testing-library/react";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { beforeEach, describe, expect, it, vi } from "vitest";
import ConnectionsPage from "@/routes/pipelines/ConnectionsPage";
import { ApiError } from "@/api/client";

const state = vi.hoisted(() => ({
  q: { data: undefined as unknown, isLoading: false, isError: false, error: null as unknown, refetch: () => undefined },
  manage: true,
  read: true,
}));
vi.mock("@/api/databases", async (orig) => ({ ...(await orig<typeof import("@/api/databases")>()), useDatabases: () => state.q }));
vi.mock("@/hooks/useWorkspaceFeatures", () => ({ useWorkspacePermission: () => (p: string | readonly string[] | undefined) => (p === "workspace:manage_members" ? state.manage : state.read) }));

function renderPage() {
  return render(
    <QueryClientProvider client={new QueryClient()}>
      <MemoryRouter initialEntries={["/pipelines/acme/connections"]}>
        <Routes>
          <Route path="/pipelines/:workspace/connections" element={<ConnectionsPage />} />
        </Routes>
      </MemoryRouter>
    </QueryClientProvider>,
  );
}

const FULL = { id: "d1", name: "core-pg", engine: "postgres", host: "core.internal", port: 5432, status: "ok", delegated: false };
const REDACTED = { id: "d2", name: "lake", engine: "trino", delegated: false };

beforeEach(() => {
  state.q = { data: undefined, isLoading: false, isError: false, error: null, refetch: () => undefined };
  state.manage = true;
  state.read = true;
});

describe("Connections (Pipelines)", () => {
  it("lists connections read-only and links to workspace settings", () => {
    state.q.data = [FULL, REDACTED];
    renderPage();
    expect(screen.getByRole("heading", { name: "Connections" })).toBeInTheDocument();
    expect(screen.getByText("core-pg")).toBeInTheDocument();
    expect(screen.getByText("core.internal:5432")).toBeInTheDocument();
    expect(screen.getByText("Healthy")).toBeInTheDocument();
    // a redacted row keeps its name and type, with no host or status
    expect(screen.getByText("lake")).toBeInTheDocument();
    expect(screen.getByRole("link", { name: "Manage connections" })).toHaveAttribute("href", "/explore/acme/settings/engines");
    expect(screen.queryByRole("button", { name: /Add|Delete|Test/ })).toBeNull();
  });

  it("disables Manage connections, with a reason, without workspace:manage_members", () => {
    state.q.data = [FULL];
    state.manage = false;
    renderPage();
    expect(screen.queryByRole("link", { name: "Manage connections" })).toBeNull();
    const b = screen.getByRole("button", { name: "Manage connections" });
    expect(b).toBeDisabled();
    expect(b).toHaveAttribute("title", "Only a workspace admin can manage connections.");
  });

  it("is Forbidden without dataset:read or query:run, before the list answers", () => {
    state.q.data = [FULL];
    state.read = false;
    renderPage();
    expect(screen.getByText("You need permission to read connections in this workspace.")).toBeInTheDocument();
    expect(screen.queryByText("core-pg")).toBeNull();
  });

  it("says so when there are none", () => {
    state.q.data = [];
    renderPage();
    expect(screen.getByText("No connections yet")).toBeInTheDocument();
  });

  it("shows an error row with Retry", () => {
    state.q.isError = true;
    state.q.error = new ApiError(500, "boom");
    renderPage();
    expect(screen.getByRole("button", { name: "Retry" })).toBeInTheDocument();
  });

  it("refuses a 403 inside the page", () => {
    state.q.isError = true;
    state.q.error = new ApiError(403, "forbidden");
    renderPage();
    expect(screen.queryByText("core-pg")).toBeNull();
    expect(screen.getByText(/permission/i)).toBeInTheDocument();
  });
});
