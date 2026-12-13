import { describe, it, expect, vi, afterEach } from "vitest";
import { render, screen } from "@testing-library/react";
import { MemoryRouter } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { AppShell } from "../AppShell";

afterEach(() => vi.unstubAllGlobals());

const renderShell = () =>
  render(
    <QueryClientProvider client={new QueryClient()}>
      <MemoryRouter>
        <AppShell>
          <div data-testid="child" />
        </AppShell>
      </MemoryRouter>
    </QueryClientProvider>,
  );

// Node 25+ leaves `localStorage` undefined without --localstorage-file; a blocked storage throws.
describe("AppShell without usable localStorage", () => {
  it("renders when localStorage is undefined", () => {
    vi.stubGlobal("localStorage", undefined);
    renderShell();
    expect(screen.getByTestId("child")).toBeInTheDocument();
  });

  it("renders when localStorage throws", () => {
    vi.stubGlobal("localStorage", {
      getItem: () => {
        throw new Error("blocked");
      },
      setItem: () => {
        throw new Error("blocked");
      },
    });
    renderShell();
    expect(screen.getByTestId("child")).toBeInTheDocument();
  });
});
