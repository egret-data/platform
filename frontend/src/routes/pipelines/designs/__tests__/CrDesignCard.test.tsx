import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { Route, Routes } from "react-router-dom";
import { CrDesignCard } from "@/routes/pipelines/designs/CrDesignCard";
import type { DbtDesignRefDto } from "@/api/generated/model";
import { item, page } from "./fixtures";

const h = vi.hoisted(() => ({ perms: new Set<string>(), probe: "ok" as "ok" | number, calls: [] as { m: string; path: string; body?: string }[] }));
vi.mock("@/hooks/useWorkspaceFeatures", () => ({ useWorkspacePermission: () => (p: string | undefined) => p === undefined || h.perms.has(p) }));
vi.mock("@/api/client", async (orig) => {
  const real = await orig<typeof import("@/api/client")>();
  return {
    ...real,
    apiFetch: (await import("@/test/jsonFetch")).jsonFetch(async (path: string, init?: RequestInit) => {
      const m = init?.method ?? "GET";
      h.calls.push({ m, path, body: init?.body as string | undefined });
      if (path.endsWith("/dbt/designs?limit=1")) {
        if (h.probe !== "ok") throw new real.ApiError(h.probe, "no");
        return page([]);
      }
      if (path.includes("/projects/p1/designs")) return page([item({ name: "orders-daily", title: "Orders daily", state: "approved" })]);
      return {};
    }),
  };
});

const REF: DbtDesignRefDto = { name: "orders-daily", title: "Orders daily", state: "approved", project_id: "p1", approved_revision: 3, approved_by: { id: "u2", display_name: "Bo" }, approved_at: null };

function renderCard(design: DbtDesignRefDto | null) {
  return render(
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      <MemoryRouter initialEntries={["/pipelines/acme/changes/p1/7"]}>
        <Routes><Route path="/pipelines/:workspace/changes/:projectId/:n" element={<CrDesignCard ws="acme" projectId="p1" n={7} design={design} />} /></Routes>
      </MemoryRouter>
    </QueryClientProvider>,
  );
}

beforeEach(() => {
  h.perms = new Set(["dbt:read", "dbt:design:read", "dbt:cr:create"]);
  h.probe = "ok";
  h.calls = [];
});

describe("CR design card", () => {
  it("renders nothing while the Designs API is absent", async () => {
    h.probe = 404;
    const { container } = renderCard(REF);
    await new Promise((r) => setTimeout(r, 30));
    expect(container).toBeEmptyDOMElement();
  });

  it("renders nothing without design read permission, and does not even probe", async () => {
    h.perms = new Set(["dbt:read"]);
    const { container } = renderCard(REF);
    await new Promise((r) => setTimeout(r, 30));
    expect(container).toBeEmptyDOMElement();
    expect(h.calls).toHaveLength(0);
  });

  it("shows the linked design: title, state word, approved version, link", async () => {
    renderCard(REF);
    expect(await screen.findByRole("link", { name: "Orders daily" })).toHaveAttribute("href", "/pipelines/acme/designs/p1/orders-daily");
    expect(screen.getByText("Approved")).toBeInTheDocument();
    expect(screen.getByText("Approved as version 3 by Bo.")).toBeInTheDocument();
  });

  it("says an unapproved design is not approved yet", async () => {
    renderCard({ ...REF, state: "in_review", approved_revision: null, approved_by: null });
    expect(await screen.findByText(/Not approved yet/)).toBeInTheDocument();
  });

  it("links a design from the picker with PATCH {design}", async () => {
    renderCard(null);
    await userEvent.click(await screen.findByRole("button", { name: "Link a design" }));
    await userEvent.click(await screen.findByRole("button", { name: /Orders daily/ }));
    await waitFor(() => {
      const c = h.calls.find((x) => x.m === "PATCH");
      expect(c?.path).toBe("/ws/acme/dbt/projects/p1/change-requests/7");
      expect(c?.body).toBe(JSON.stringify({ design: "orders-daily" }));
    });
  });

  it("unlinks after a confirmation with {design: null}", async () => {
    renderCard(REF);
    await userEvent.click(await screen.findByRole("button", { name: "Unlink" }));
    expect(h.calls.some((c) => c.m === "PATCH")).toBe(false);
    await userEvent.click(within(await screen.findByRole("alertdialog")).getByRole("button", { name: "Unlink" }));
    await waitFor(() => expect(h.calls.find((x) => x.m === "PATCH")?.body).toBe(JSON.stringify({ design: null })));
  });

  it("disables Link a design, with a reason, without cr:create", async () => {
    h.perms = new Set(["dbt:read", "dbt:design:read"]);
    renderCard(null);
    const b = await screen.findByRole("button", { name: "Link a design" });
    expect(b).toBeDisabled();
    expect(b).toHaveAttribute("title", expect.stringMatching(/permission/));
  });
});
