import type { ReactNode } from "react";
import { act, renderHook, waitFor } from "@testing-library/react";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { afterEach, describe, expect, test, vi } from "vitest";
import {
  useDefaultExplorePath,
  useWorkspaceFeatures,
  useWorkspacePermission,
  useWorkspacePermissionState,
} from "@/hooks/useWorkspaceFeatures";

afterEach(() => vi.restoreAllMocks());

const wsResponse = (features: string[]) =>
  Promise.resolve(
    new Response(JSON.stringify([{ id: "1", slug: "eng", name: "Engineering", features }]), {
      status: 200,
      headers: { "content-type": "application/json" },
    }),
  );

function makeWrapper(fetchImpl: () => Promise<Response> = () => new Promise(() => {})) {
  vi.spyOn(globalThis, "fetch").mockImplementation(fetchImpl);
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const wrapper = ({ children }: { children: ReactNode }) => (
    <QueryClientProvider client={qc}>
      <MemoryRouter initialEntries={["/explore/eng/sql-lab"]}>
        <Routes>
          <Route path="/explore/:workspace/*" element={children} />
        </Routes>
      </MemoryRouter>
    </QueryClientProvider>
  );
  return { qc, wrapper };
}

function wrap(fetchImpl: () => Promise<Response> = () => new Promise(() => {})) {
  return makeWrapper(fetchImpl).wrapper;
}

describe("useWorkspaceFeatures", () => {
  test("returns every key while /me/workspaces is still loading", () => {
    const { result } = renderHook(() => useWorkspaceFeatures(), { wrapper: wrap() });
    expect(result.current).toEqual([
      "sql_lab",
      "datasets",
      "charts",
      "dashboards",
      "sheets",
      "apps",
      "alerts",
      "data_api",
      "workflows",
      "dbt",
    ]);
  });

  test("returns the current workspace's actual features once loaded", async () => {
    const { result } = renderHook(() => useWorkspaceFeatures(), {
      wrapper: wrap(() => wsResponse(["sql_lab", "charts"])),
    });
    await waitFor(() => expect(result.current).toEqual(["sql_lab", "charts"]));
  });
});

describe("useDefaultExplorePath", () => {
  test("while loading, defaults to sql-lab (first in nav order)", () => {
    const { result } = renderHook(() => useDefaultExplorePath(), { wrapper: wrap() });
    expect(result.current).toBe("sql-lab");
  });

  test("picks the first enabled module in nav order when sql_lab is off", async () => {
    const { result } = renderHook(() => useDefaultExplorePath(), {
      wrapper: wrap(() => wsResponse(["charts", "apps"])),
    });
    await waitFor(() => expect(result.current).toBe("charts"));
  });

  test("lands on alerts when it is the only enabled module", async () => {
    // Alerts sits LAST in nav order, so it is the module a workspace falls back
    // to rather than one that can ever displace SQL Lab as the default landing
    // page — the ordering consequence of adding an entry to EXPLORE_MODULES.
    const { result } = renderHook(() => useDefaultExplorePath(), {
      wrapper: wrap(() => wsResponse(["alerts"])),
    });
    await waitFor(() => expect(result.current).toBe("alerts"));
  });

  test("falls back to Workspace settings when every module is disabled", async () => {
    const { result } = renderHook(() => useDefaultExplorePath(), {
      wrapper: wrap(() => wsResponse([])),
    });
    await waitFor(() => expect(result.current).toBe("settings"));
  });
});

describe("useWorkspacePermission with a list", () => {
  const ws = (permissions: string[]) => () =>
    Promise.resolve(
      new Response(JSON.stringify([{ id: "1", slug: "eng", name: "Engineering", features: [], permissions }]), {
        status: 200,
        headers: { "content-type": "application/json" },
      }),
    );

  test("a list is any-of, and an EMPTY list is never held (unlike undefined)", async () => {
    const { result } = renderHook(() => useWorkspacePermission(), { wrapper: wrap(ws(["dataset:read"])) });
    await waitFor(() => expect(result.current(["query:run"])).toBe(false));
    expect(result.current(["query:run", "dataset:read"])).toBe(true);
    expect(result.current([])).toBe(false);
    expect(result.current(undefined)).toBe(true);
  });

  test("still treats loading as held, so optimistic nav filtering does not flash entries away", () => {
    const { result } = renderHook(() => useWorkspacePermission(), { wrapper: wrap() });
    expect(result.current("query:run")).toBe(true);
  });
});

describe("useWorkspacePermissionState", () => {
  const ws = (permissions: string[]) => () =>
    Promise.resolve(
      new Response(JSON.stringify([{ id: "1", slug: "eng", name: "Engineering", features: [], permissions }]), {
        status: 200,
        headers: { "content-type": "application/json" },
      }),
    );

  test("treats loading as NOT held, unlike the optimistic hook", () => {
    const { result } = renderHook(() => useWorkspacePermissionState(), { wrapper: wrap() });
    expect(result.current.loading).toBe(true);
    expect(result.current.allowed("query:run")).toBe(false);
    // No gate still means no permission needed.
    expect(result.current.allowed(undefined)).toBe(true);
  });

  test("reports held and missing permissions once /me/workspaces resolves", async () => {
    const { result } = renderHook(() => useWorkspacePermissionState(), {
      wrapper: wrap(ws(["service_account:manage"])),
    });
    await waitFor(() => expect(result.current.loading).toBe(false));
    expect(result.current.allowed("service_account:manage")).toBe(true);
    expect(result.current.allowed("data_api_endpoint:manage")).toBe(false);
    expect(result.current.allowed(["data_api_endpoint:manage", "service_account:manage"])).toBe(true);
    expect(result.current.allowed([])).toBe(false);
  });

  test("treats a failed /me/workspaces fetch as unknown-held, not still loading", async () => {
    const { wrapper } = makeWrapper(() => Promise.reject(new Error("workspace list failed")));
    const { result } = renderHook(() => useWorkspacePermissionState(), { wrapper });
    await waitFor(() => expect(result.current.loading).toBe(false));
    expect(result.current.allowed("query:run")).toBe(true);
  });

  test("changes revision on refetch, so a caller can notice permissions that are now held", async () => {
    let permissions: string[] = [];
    const { qc, wrapper } = makeWrapper(() =>
      Promise.resolve(
        new Response(
          JSON.stringify([{ id: "1", slug: "eng", name: "Engineering", features: [], permissions }]),
          { status: 200, headers: { "content-type": "application/json" } },
        ),
      ),
    );
    const { result } = renderHook(() => useWorkspacePermissionState(), { wrapper });
    await waitFor(() => expect(result.current.loading).toBe(false));
    expect(result.current.allowed("service_account:manage")).toBe(false);
    const before = result.current.revision;

    permissions = ["service_account:manage"];
    await act(async () => {
      await qc.invalidateQueries({ queryKey: ["my-workspaces"] });
    });
    await waitFor(() => expect(result.current.revision).toBeGreaterThan(before));
    expect(result.current.allowed("service_account:manage")).toBe(true);
  });
});
