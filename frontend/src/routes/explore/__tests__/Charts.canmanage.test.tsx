import { describe, it, expect, vi, beforeEach } from "vitest";
import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Routes, Route } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { TooltipProvider } from "@/components/ui/tooltip";

const perms = vi.hoisted(() => ({ list: undefined as string[] | undefined }));
vi.mock("@/api/hooks", () => ({
  useMyWorkspaces: () => ({
    data: [{
      id: "w1", slug: "eng", name: "Eng", features: ["charts"],
      ...(perms.list ? { permissions: perms.list } : {}),
    }],
  }),
}));

vi.mock("@/api/charts", () => ({
  useCharts: () => ({
    data: [{
      id: "c1", dataset_id: "d1", name: "Revenue bar", description: "", viz_type: "bar", params: {},
      created_by: null, updated_at: "2026-06-21T00:00:00Z", folder_id: null, bookmarked: false,
    }],
    isLoading: false,
  }),
  useChartMutations: () => ({
    remove: { mutateAsync: vi.fn() },
    duplicate: { mutateAsync: vi.fn().mockResolvedValue({}) },
    trash: { mutateAsync: vi.fn() },
    restore: { mutateAsync: vi.fn() },
    addBookmark: { mutateAsync: vi.fn() },
    removeBookmark: { mutateAsync: vi.fn() },
  }),
}));
vi.mock("@/api/folders", () => ({
  useFolders: () => ({ data: [] }),
  useSetFolder: () => ({ mutateAsync: vi.fn() }),
  useFolderMutations: () => ({
    create: { mutateAsync: vi.fn() },
    rename: { mutateAsync: vi.fn() },
    remove: { mutateAsync: vi.fn() },
  }),
}));

import Charts from "../Charts";

const VIEWER = ["dataset:read", "chart:read"];
const EDITOR = ["dataset:read", "chart:read", "chart:manage", "query:run"];

beforeEach(() => {
  vi.clearAllMocks();
  localStorage.clear();
  perms.list = VIEWER;
});

function renderList() {
  return render(
    <QueryClientProvider client={new QueryClient()}>
      <TooltipProvider>
        <MemoryRouter initialEntries={["/explore/eng/charts"]}>
          <Routes><Route path="/explore/:workspace/charts" element={<Charts />} /></Routes>
        </MemoryRouter>
      </TooltipProvider>
    </QueryClientProvider>,
  );
}

describe("KI-381: Charts list write controls follow chart:manage", () => {
  it("withholds + Chart, New folder and Bulk select from a Viewer", () => {
    renderList();
    expect(screen.getByText("Revenue bar")).toBeInTheDocument();
    expect(screen.queryByRole("link", { name: "+ Chart" })).toBeNull();
    expect(screen.queryByRole("button", { name: "New folder" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Bulk select" })).toBeNull();
    // KI-441: the trashed list is chart:manage-only, so a Viewer must not get the switch.
    expect(screen.queryByRole("button", { name: "Trash" })).toBeNull();
  });

  it("keeps Open in the row menu for a Viewer and drops the mutations", async () => {
    const user = userEvent.setup();
    renderList();
    await user.click(screen.getByRole("button", { name: "Actions" }));
    expect(await screen.findByRole("menuitem", { name: "Open" })).toBeInTheDocument();
    for (const gone of ["Duplicate", "Move to Trash", "Share…"]) {
      expect(screen.queryByRole("menuitem", { name: gone })).toBeNull();
    }
  });

  it("offers the controls to an Editor", async () => {
    const user = userEvent.setup();
    perms.list = EDITOR;
    renderList();
    expect(screen.getByRole("link", { name: "+ Chart" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "New folder" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Bulk select" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Trash" })).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Actions" }));
    expect(await screen.findByRole("menuitem", { name: "Duplicate" })).toBeInTheDocument();
    expect(screen.getByRole("menuitem", { name: "Move to Trash" })).toBeInTheDocument();
  });

  it("offers the controls when the server sends no permissions field", () => {
    perms.list = undefined;
    renderList();
    expect(screen.getByRole("link", { name: "+ Chart" })).toBeInTheDocument();
  });
});
