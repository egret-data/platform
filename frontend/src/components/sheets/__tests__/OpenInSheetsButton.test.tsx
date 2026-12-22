import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { ApiError } from "@/api/client";
import { OpenInSheetsButton } from "@/components/sheets/OpenInSheetsButton";
import { workbook } from "@/test/sheetsFixtures";

const h = vi.hoisted(() => ({
  perms: new Set<string>(),
  features: ["sheets"] as string[],
  calls: [] as { method: string; path: string; body?: unknown }[],
  reply: (_path: string, _init?: RequestInit): unknown => undefined,
}));
vi.mock("@/hooks/useWorkspaceFeatures", () => ({
  useWorkspacePermission: () => (p: string | undefined) => p === undefined || h.perms.has(p),
  useWorkspaceFeatures: () => h.features,
}));
vi.mock("@/api/client", async (orig) => ({
  ...(await orig<typeof import("@/api/client")>()),
  apiFetch: (await import("@/test/jsonFetch")).jsonFetch(async (path: string, init?: RequestInit) => {
    h.calls.push({ method: init?.method ?? "GET", path, body: typeof init?.body === "string" ? JSON.parse(init.body) : undefined });
    const r = h.reply(path, init);
    if (r instanceof Error) throw r;
    return r;
  }),
}));

function renderButton() {
  return render(
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      <MemoryRouter initialEntries={["/explore/eng/sql-lab"]}>
        <Routes>
          <Route path="/explore/:workspace/sql-lab" element={<OpenInSheetsButton source={{ type: "dataset", dataset_id: "ds1" }} name="Orders" />} />
          <Route path="/explore/:workspace/sheets/:id" element={<p>workbook screen</p>} />
        </Routes>
      </MemoryRouter>
    </QueryClientProvider>,
  );
}

beforeEach(() => {
  h.perms = new Set(["sheet:write"]);
  h.features = ["sheets"];
  h.calls = [];
  h.reply = () => workbook({ id: "new1" });
});

describe("Open in Sheets button", () => {
  it("creates a workbook named after the source and opens it", async () => {
    renderButton();
    await userEvent.click(screen.getByRole("button", { name: "Open in Sheets" }));
    expect(await screen.findByText("workbook screen")).toBeInTheDocument();
    const post = h.calls.find((c) => c.method === "POST")!;
    expect(post.path).toBe("/v1/ws/eng/sheets");
    expect(post.body).toMatchObject({ name: "Orders", doc: { schema: 1, tabs: [{ name: "Orders", kind: "data", source: { type: "dataset", dataset_id: "ds1" } }] } });
  });

  it("is absent without sheet:write", () => {
    h.perms = new Set(["sheet:read"]);
    renderButton();
    expect(screen.queryByRole("button", { name: "Open in Sheets" })).not.toBeInTheDocument();
  });

  it("is absent when the workspace has the feature off", () => {
    h.features = ["dashboards"];
    renderButton();
    expect(screen.queryByRole("button", { name: "Open in Sheets" })).not.toBeInTheDocument();
  });

  it("shows the access message with the Access requests link on 403 source_forbidden", async () => {
    h.reply = () => new ApiError(403, "forbidden", "source_forbidden", { object: "ice.sales.orders" });
    renderButton();
    await userEvent.click(screen.getByRole("button", { name: "Open in Sheets" }));
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("You do not have access to ice.sales.orders.");
    expect(screen.getByRole("link", { name: "Access requests" })).toHaveAttribute("href", "/explore/eng/settings/requests");
    expect(screen.queryByText("workbook screen")).not.toBeInTheDocument();
    await waitFor(() => expect(h.calls).toHaveLength(1));
  });
});
