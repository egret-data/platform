import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { beforeEach, describe, expect, it, vi } from "vitest";
import DesignsListPage from "@/routes/pipelines/designs/DesignsListPage";
import { item, page } from "./fixtures";

const h = vi.hoisted(() => ({
  perms: new Set<string>(),
  calls: [] as string[],
  reply: (_path: string, _init?: RequestInit): unknown => undefined,
}));
vi.mock("@/hooks/useWorkspaceFeatures", () => ({ useWorkspacePermission: () => (p: string | undefined) => p === undefined || h.perms.has(p) }));
vi.mock("@/api/generated/dbt/dbt", async (orig) => ({
  ...(await orig<typeof import("@/api/generated/dbt/dbt")>()),
  useDbtListProjects: () => ({ data: { status: 200, data: [{ id: "p1", name: "Core" }] } }),
}));
vi.mock("@/api/client", async (orig) => ({
  ...(await orig<typeof import("@/api/client")>()),
  apiFetch: (await import("@/test/jsonFetch")).jsonFetch(async (path: string, init?: RequestInit) => {
    h.calls.push(`${init?.method ?? "GET"} ${path}`);
    const r = h.reply(path, init);
    if (r instanceof Error) throw r;
    return r;
  }),
}));

function renderPage() {
  return render(
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      <MemoryRouter initialEntries={["/pipelines/acme/designs"]}>
        <Routes>
          <Route path="/pipelines/:workspace/designs" element={<DesignsListPage />} />
          <Route path="/pipelines/:workspace/designs/:projectId/:name" element={<p>design page</p>} />
        </Routes>
      </MemoryRouter>
    </QueryClientProvider>,
  );
}

beforeEach(() => {
  h.perms = new Set(["dbt:read", "dbt:design:read", "dbt:design:write"]);
  h.calls = [];
  h.reply = () => page([]);
});

describe("Designs list", () => {
  it("lists designs with state words, counts and a link to each", async () => {
    h.reply = () => page([item(), item({ name: "x", title: "Revenue", state: "in_review", needs_my_decision: true })], { draft: 1, in_review: 1, needs_my_decision: 1 });
    renderPage();
    expect(await screen.findByRole("link", { name: "Orders daily" })).toHaveAttribute("href", "/pipelines/acme/designs/p1/orders-daily");
    expect(screen.getAllByText("Draft").length).toBeGreaterThan(0);
    expect(screen.getAllByText("In review").length).toBeGreaterThan(0);
    expect(screen.getByText("Needs your decision")).toBeInTheDocument();
    expect(screen.getByRole("status")).toHaveTextContent("1 design needs your decision.");
  });

  it("shows the first-run empty state, with New design for a writer", async () => {
    renderPage();
    expect(await screen.findByText("No designs yet")).toBeInTheDocument();
    expect(screen.getAllByRole("button", { name: "New design" }).every((b) => !b.hasAttribute("disabled"))).toBe(true);
  });

  it("says a filter missed, not that there are no designs", async () => {
    renderPage();
    await screen.findByText("No designs yet");
    await userEvent.click(screen.getByRole("button", { name: /^Approved/ }));
    expect(await screen.findByText("No designs match")).toBeInTheDocument();
    await waitFor(() => expect(h.calls.some((c) => c.includes("state=approved"))).toBe(true));
  });

  it("disables New design, with a reason, without the write permission", async () => {
    h.perms = new Set(["dbt:read", "dbt:design:read"]);
    renderPage();
    await screen.findByText("No designs yet");
    const b = screen.getByRole("button", { name: "New design" });
    expect(b).toBeDisabled();
    expect(b).toHaveAttribute("title", expect.stringMatching(/permission/));
  });

  it("is Not found while the server has no Designs API (404) and Forbidden without read", async () => {
    const { ApiError } = await import("@/api/client");
    h.reply = () => new ApiError(404, "not found");
    const { unmount } = renderPage();
    expect(await screen.findByText(/not found/i)).toBeInTheDocument();
    unmount();
    h.perms = new Set(["dbt:read"]);
    h.reply = () => page([]);
    renderPage();
    expect(await screen.findByText(/permission to read designs/i)).toBeInTheDocument();
  });

  it("creates a design and opens it", async () => {
    h.reply = (_path, init) => (init?.method === "POST" ? item({ name: "new-one" }) : page([]));
    renderPage();
    await screen.findByText("No designs yet");
    await userEvent.click(screen.getAllByRole("button", { name: "New design" })[0]);
    await userEvent.click(screen.getByRole("combobox", { name: "Project" }));
    await userEvent.click(await screen.findByRole("option", { name: "Core" }));
    await userEvent.type(screen.getByLabelText("Title"), "New one");
    expect(screen.getByLabelText("Name")).toHaveValue("new-one");
    await userEvent.click(screen.getByRole("button", { name: "Create design" }));
    expect(await screen.findByText("design page")).toBeInTheDocument();
    expect(h.calls).toContain("POST /ws/acme/dbt/projects/p1/designs");
  });
});
