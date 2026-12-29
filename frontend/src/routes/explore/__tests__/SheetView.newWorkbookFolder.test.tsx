import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { MemoryRouter, Route, Routes, useLocation } from "react-router-dom";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AuthContext } from "@/auth/useAuth";
import { ThemeProvider } from "@/components/theme-provider";
import { FakeSheetsServer, WORKBOOK, WS } from "@/components/sheets/grid/__tests__/fakeSheetsServer";
import { TooltipProvider } from "@/components/ui/tooltip";
import SheetView from "../SheetView";

const h = vi.hoisted(() => ({ perms: new Set<string>() }));
vi.mock("@/hooks/useWorkspaceFeatures", () => ({
  useWorkspacePermission: () => (p: string | readonly string[] | undefined) =>
    p === undefined || (typeof p === "string" ? h.perms.has(p) : p.some((x) => h.perms.has(x))),
  useWorkspaceFeatures: () => ["sheets"],
}));
vi.mock("sonner", () => ({ toast: Object.assign(vi.fn(), { error: vi.fn(), success: vi.fn() }) }));

function ListProbe() {
  const loc = useLocation();
  return <p data-testid="list-location">{`${loc.pathname}${loc.search}`}</p>;
}

let server: FakeSheetsServer;

beforeEach(() => {
  vi.stubGlobal(
    "ResizeObserver",
    class {
      observe() {}
      unobserve() {}
      disconnect() {}
    },
  );
  h.perms = new Set(["sheet:read", "sheet:write", "sheet:manage"]);
  server = new FakeSheetsServer();
});
afterEach(() => vi.unstubAllGlobals());

function renderWorkbook() {
  server.installFetch(vi.stubGlobal);
  return render(
    <AuthContext.Provider value={{ me: { user_id: "u1", email: "me@example.com", platform_roles: [], permissions: [] }, isLoading: false }}>
      <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
        <ThemeProvider defaultTheme="light">
          <TooltipProvider>
            <MemoryRouter initialEntries={[`/explore/${WS}/sheets/${WORKBOOK}`]}>
              <Routes>
                <Route path="/explore/:workspace/sheets" element={<ListProbe />} />
                <Route path="/explore/:workspace/sheets/:id" element={<SheetView />} />
              </Routes>
            </MemoryRouter>
          </TooltipProvider>
        </ThemeProvider>
      </QueryClientProvider>
    </AuthContext.Provider>,
  );
}

async function clickNewWorkbook() {
  const u = userEvent.setup();
  await screen.findByRole("textbox", { name: "Workbook name" });
  const bar = screen.getByRole("menubar", { name: "Workbook menu" });
  await u.click(within(bar).getByRole("menuitem", { name: "File" }));
  await u.click(await screen.findByRole("menuitem", { name: "New workbook" }));
}

describe("workbook screen: File → New workbook carries the workbook's folder", () => {
  it("names the open workbook's folder in the list link", async () => {
    server.workbook = { ...server.workbook, folder_id: "f-fin" };
    renderWorkbook();
    await clickNewWorkbook();
    await waitFor(() =>
      expect(screen.getByTestId("list-location")).toHaveTextContent(`/explore/${WS}/sheets?new=1&folder=f-fin`),
    );
  });

  it("names no folder for an Uncategorized workbook", async () => {
    server.workbook = { ...server.workbook, folder_id: null };
    renderWorkbook();
    await clickNewWorkbook();
    await waitFor(() => expect(screen.getByTestId("list-location")).toHaveTextContent(`/explore/${WS}/sheets?new=1`));
    expect(screen.getByTestId("list-location")).not.toHaveTextContent("folder=");
  });
});
