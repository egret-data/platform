import type { ReactNode } from "react";
import { renderHook, waitFor } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { useExitImpersonation, useLogin, useLogout } from "@/api/hooks";
import { bufferKey, readBuffer, writeBuffer } from "../buffers";
import { loadHistory, pushHistory } from "../commandBar";

function setup() {
  vi.stubGlobal("fetch", vi.fn(async () => new Response(JSON.stringify({ user_id: "u2", email: "b@x", platform_roles: [], permissions: [] }), { status: 200, headers: { "content-type": "application/json" } })));
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
  const wrapper = ({ children }: { children: ReactNode }) => <QueryClientProvider client={qc}>{children}</QueryClientProvider>;
  return wrapper;
}

const seed = () => {
  writeBuffer(bufferKey("u1", "ws", "p", "main", "a.sql"), { text: "private", base: "sha" });
  pushHistory("u1", "dbt run");
  localStorage.setItem("egret-theme", "dark");
};
const dbtKeys = () => Object.keys(localStorage).filter((k) => k.startsWith("egret:dbt:"));

describe("the previous user's dbt browser state does not survive", () => {
  beforeEach(() => localStorage.clear());
  afterEach(() => vi.unstubAllGlobals());

  it("logout removes unsaved buffers and command history, and leaves other preferences", async () => {
    seed();
    expect(dbtKeys()).toHaveLength(2);
    const { result } = renderHook(() => useLogout(), { wrapper: setup() });
    result.current.mutate();
    await waitFor(() => expect(dbtKeys()).toHaveLength(0));
    expect(localStorage.getItem("egret-theme")).toBe("dark");
  });

  it("logging in as another user removes them too", async () => {
    seed();
    const { result } = renderHook(() => useLogin(), { wrapper: setup() });
    result.current.mutate({ email: "b@x", password: "pw" });
    await waitFor(() => expect(dbtKeys()).toHaveLength(0));
    expect(readBuffer(bufferKey("u1", "ws", "p", "main", "a.sql"))).toBeNull();
    expect(loadHistory("u1")).toEqual([]);
  });

  it("ending an impersonation removes them as well", async () => {
    seed();
    const { result } = renderHook(() => useExitImpersonation(), { wrapper: setup() });
    result.current.mutate();
    await waitFor(() => expect(dbtKeys()).toHaveLength(0));
  });
});
