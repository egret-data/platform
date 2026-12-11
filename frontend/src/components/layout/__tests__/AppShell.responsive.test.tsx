import { describe, it, expect, vi, beforeEach } from "vitest";
import { render, screen, } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { AppShell } from "../AppShell";

// `useMyWorkspaces` decides "outside the workspace" (no nav at all). Real by default; a test sets
// `membership.slugs` to make the reader a member of other workspaces only.
const membership = vi.hoisted(() => ({ slugs: undefined as string[] | undefined }));
vi.mock("@/api/hooks", async (orig) => ({
  ...(await orig<typeof import("@/api/hooks")>()),
  useMyWorkspaces: () => ({ data: membership.slugs?.map((slug) => ({ slug })) }),
}));

// AppShell mounts Header and Sidebar, and both reach for TanStack Query (workspace
// entitlements, notification counts). The shell cannot render without a client.
const renderShell = () =>
  render(
    <QueryClientProvider client={new QueryClient()}>
      <MemoryRouter>
        <AppShell>
          <div />
        </AppShell>
      </MemoryRouter>
    </QueryClientProvider>,
  );

/** `width`: the stubbed window width. A query `(max-width: Npx)` matches when `width <= N`,
 *  so the rail breakpoint (1023px) and the phone breakpoint (639px) answer separately. */
function stubWidth(width: number) {
  vi.stubGlobal("matchMedia", (query: string) => ({
    matches: width <= Number(/max-width:\s*(\d+)px/.exec(query)?.[1] ?? -1),
    media: query,
    onchange: null,
    addEventListener: () => {},
    removeEventListener: () => {},
    addListener: () => {},
    removeListener: () => {},
    dispatchEvent: () => false,
  }));
}

beforeEach(() => {
  membership.slugs = undefined;
  localStorage.clear();
});

describe("AppShell sidebar on a narrow viewport", () => {
  it("collapses the sidebar below the breakpoint even when localStorage says expanded", () => {
    // The stored preference is a DESKTOP preference. Honouring it at 390px is what leaves the
    // dashboard canvas 86px wide.
    localStorage.setItem("egret:sidebar-collapsed", "0");
    stubWidth(768);
    renderShell();
    expect(screen.getByTestId("app-sidebar").getAttribute("data-collapsed")).toBe("true");
  });

  it("honours the stored preference above the breakpoint", () => {
    localStorage.setItem("egret:sidebar-collapsed", "0");
    stubWidth(1280);
    renderShell();
    expect(screen.getByTestId("app-sidebar").getAttribute("data-collapsed")).toBe("false");
  });

  it("still collapses to the icon rail width, not to nothing", () => {
    // `collapsed` is what drives the rail's width class. A narrow viewport must land on the
    // 64px rail — the same state the toggle produces — rather than some third rendering.
    localStorage.setItem("egret:sidebar-collapsed", "0");
    stubWidth(768);
    renderShell();
    expect(screen.getByTestId("app-sidebar").className).toContain("w-16");
  });
});

describe("AppShell on a phone (< 640px): the navigation is a drawer", () => {
  it("has no rail; a menu button in the header opens the navigation, Esc closes it, focus returns", async () => {
    stubWidth(390);
    renderShell();
    expect(screen.queryByTestId("app-sidebar")).toBeNull();
    const menu = screen.getByRole("button", { name: "Open navigation" });
    await userEvent.click(menu);
    expect(screen.getByRole("dialog", { name: "Navigation" })).toBeInTheDocument();
    await userEvent.keyboard("{Escape}");
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(menu).toHaveFocus();
  });

  it("shows the rail and no menu button from 640px up", () => {
    stubWidth(768);
    renderShell();
    expect(screen.queryByRole("button", { name: "Open navigation" })).toBeNull();
    expect(screen.getByTestId("app-sidebar")).toBeInTheDocument();
  });

  it("does not nest paddings: main has none below sm, p-6 from sm", () => {
    stubWidth(390);
    const { container } = renderShell();
    const main = container.querySelector("main")!;
    expect(main.className).toContain("p-0");
    expect(main.className).toContain("sm:p-6");
  });

  it("has no menu button when the reader has no navigation here (a workspace they are not in)", () => {
    stubWidth(390);
    membership.slugs = ["other"];
    render(
      <QueryClientProvider client={new QueryClient()}>
        <MemoryRouter initialEntries={["/explore/acme/charts"]}>
          <Routes>
            <Route path="/explore/:workspace/*" element={<AppShell><div /></AppShell>} />
          </Routes>
        </MemoryRouter>
      </QueryClientProvider>,
    );
    expect(screen.queryByRole("button", { name: "Open navigation" })).toBeNull();
  });

  it("keeps the menu button when the reader is a member", () => {
    stubWidth(390);
    membership.slugs = ["acme"];
    render(
      <QueryClientProvider client={new QueryClient()}>
        <MemoryRouter initialEntries={["/explore/acme/charts"]}>
          <Routes>
            <Route path="/explore/:workspace/*" element={<AppShell><div /></AppShell>} />
          </Routes>
        </MemoryRouter>
      </QueryClientProvider>,
    );
    expect(screen.getByRole("button", { name: "Open navigation" })).toBeInTheDocument();
  });
});
