import { describe, it, expect, vi, beforeEach } from "vitest";
import { render, screen, within } from "@testing-library/react";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { Header } from "../Header";
import { AuthContext } from "@/auth/useAuth";

// jsdom has no layout engine, so `scrollWidth` is 0 for everything and the real acceptance
// check — document scrollWidth vs innerWidth at 390px — cannot live here. It lives in
// tests/e2e/narrow-viewport-kind.spec.ts, against a real browser. What is pinned here is the
// mechanism that produces it: which fixed-width children the header stops rendering when the
// viewport is narrow.
function stubMatchMedia(matches: boolean) {
  vi.stubGlobal("matchMedia", (query: string) => ({
    matches,
    media: query,
    onchange: null,
    addEventListener: () => {},
    removeEventListener: () => {},
    addListener: () => {},
    removeListener: () => {},
    dispatchEvent: () => false,
  }));
}

const me = {
  user_id: "u1",
  email: "admin@egret.local",
  platform_roles: ["platform_admin"],
  permissions: ["workspace:read"],
};

const renderHeader = () =>
  render(
    <QueryClientProvider client={new QueryClient()}>
      <AuthContext.Provider value={{ me, isLoading: false }}>
        <MemoryRouter initialEntries={["/explore/demo/dashboards/d1"]}>
          <Routes>
            <Route path="/explore/:workspace/*" element={<Header />} />
          </Routes>
        </MemoryRouter>
      </AuthContext.Provider>
    </QueryClientProvider>,
  );

beforeEach(() => {
  localStorage.clear();
});

describe("Header on a narrow viewport", () => {
  it("drops the wordmark and the Control Plane label, keeping both reachable", () => {
    stubMatchMedia(true);
    renderHeader();
    // The wordmark is the only element in the row with no function of its own, so it is the
    // one thing that may disappear outright.
    expect(screen.queryByText("Egret")).toBeNull();
    // The Control Plane entry loses its visible text but keeps its accessible name — a
    // control that is merely narrower, not a control that is gone.
    expect(screen.queryByText("Control Plane")).toBeNull();
    expect(screen.getByRole("link", { name: "Control Plane" })).toBeInTheDocument();
    // Same for the other two switcher entries.
    expect(screen.queryByText("Governance")).toBeNull();
    expect(screen.getByRole("link", { name: "Governance" })).toBeInTheDocument();
    expect(screen.queryByText("Explorer")).toBeNull();
    expect(screen.getByRole("button", { name: "Explorer" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Toggle theme" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "User menu" })).toBeInTheDocument();
  });

  it("gives each icon-only switcher entry a visible tooltip naming it", () => {
    stubMatchMedia(true);
    renderHeader();
    expect(screen.getByRole("button", { name: "Explorer" })).toHaveAttribute("title", "Explorer");
    expect(screen.getByRole("link", { name: "Governance" })).toHaveAttribute("title", "Governance");
    expect(screen.getByRole("link", { name: "Control Plane" })).toHaveAttribute("title", "Control Plane");
  });

  it("renders the workspace switcher as a compact icon naming the workspace at phone width", () => {
    // `w-56` cannot shrink; it is what pushes the theme toggle and the avatar past the right
    // edge of a 390px viewport. At phone width the switcher is a fixed icon whose accessible
    // name and tooltip carry the workspace, so the name is not lost in an empty box.
    stubMatchMedia(true);
    renderHeader();
    const trigger = screen.getByRole("combobox", { name: "Workspace: demo" });
    expect(trigger.className).not.toContain("w-56");
    expect(trigger).toHaveAttribute("title", "Workspace: demo");
  });

  it("keeps a shrinking named switcher between phone and desktop widths", () => {
    vi.stubGlobal("matchMedia", (query: string) => ({
      matches: query === "(max-width: 1023px)",
      media: query,
      onchange: null,
      addEventListener: () => {},
      removeEventListener: () => {},
      addListener: () => {},
      removeListener: () => {},
      dispatchEvent: () => false,
    }));
    renderHeader();
    const trigger = screen.getByLabelText("Workspace");
    expect(trigger.className).not.toContain("w-56");
    expect(trigger.className).toContain("min-w-0");
  });

  it("renders the wordmark and full switcher labels at desktop width", () => {
    stubMatchMedia(false);
    renderHeader();
    expect(screen.getByText("Egret")).toBeInTheDocument();
    expect(screen.getByText("Control Plane")).toBeInTheDocument();
    expect(screen.getByText("Governance")).toBeInTheDocument();
    expect(screen.getByText("Explorer")).toBeInTheDocument();
    expect(screen.getByLabelText("Workspace").className).toContain("w-56");
  });

  it("collapses at the sidebar-rail breakpoint so admin fits at 768 (KI-418, KI-438)", () => {
    const queries: string[] = [];
    vi.stubGlobal("matchMedia", (query: string) => {
      queries.push(query);
      return {
        matches: false,
        media: query,
        onchange: null,
        addEventListener: () => {},
        removeEventListener: () => {},
        addListener: () => {},
        removeListener: () => {},
        dispatchEvent: () => false,
      };
    });
    renderHeader();
    expect(queries).toContain("(max-width: 1023px)");
  });

  it("groups the three switcher entries under an Apps navigation landmark", () => {
    stubMatchMedia(false);
    renderHeader();
    const nav = screen.getByRole("navigation", { name: "Apps" });
    expect(within(nav).getByRole("button", { name: "Explorer" })).toBeInTheDocument();
    expect(within(nav).getByRole("link", { name: "Governance" })).toBeInTheDocument();
    expect(within(nav).getByRole("link", { name: "Control Plane" })).toBeInTheDocument();
  });
});
