import { act, renderHook, waitFor } from "@testing-library/react";
import type { ReactNode } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { useLineageWalk } from "@/routes/governance/lineage/useLineageWalk";

const ROOT = { catalog: "ice", schema: "sales", name: "orders" };
const IDS = new Map([["ice", "c-ice"]]);

function setup() {
  const fetched: string[] = [];
  // Every lineage read stays pending, like a slow backend.
  vi.stubGlobal(
    "fetch",
    vi.fn((input: RequestInfo | URL) => {
      fetched.push(new URL(String(input), "http://localhost").searchParams.get("table") ?? "");
      return new Promise<Response>(() => {});
    }),
  );
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const wrapper = ({ children }: { children: ReactNode }) => <QueryClientProvider client={client}>{children}</QueryClientProvider>;
  return { fetched, ...renderHook(() => useLineageWalk(ROOT, IDS), { wrapper }) };
}

afterEach(() => vi.unstubAllGlobals());

describe("useLineageWalk request cap", () => {
  it("starts at most 20 reads however many expands are asked for while the answers are pending", async () => {
    const { result, fetched } = setup();
    act(() => {
      for (let i = 1; i <= 30; i++) result.current.expand({ ...ROOT, name: `v${i}` });
    });
    await waitFor(() => expect(fetched.length).toBeGreaterThan(1));
    expect(result.current.used).toBe(20);
    expect(new Set(fetched).size).toBe(20);
    expect(fetched).toHaveLength(20);
  });

  it("ignores the same object twice, the starting object, and a catalog the registry lacks", async () => {
    const { result, fetched } = setup();
    act(() => {
      result.current.expand({ ...ROOT, name: "v1" });
      result.current.expand({ ...ROOT, name: "v1" });
      result.current.expand(ROOT);
      result.current.expand({ catalog: "ghost", schema: "s", name: "x" });
    });
    await waitFor(() => expect(fetched.length).toBe(2));
    expect(result.current.used).toBe(2);
  });
});
