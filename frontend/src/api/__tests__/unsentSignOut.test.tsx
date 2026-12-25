import type { ReactNode } from "react";
import { renderHook, waitFor } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { useExitImpersonation, useLogin, useLogout, useMe } from "@/api/hooks";
import { isSignedOut, noteSignedIn } from "@/components/sheets/collab/signOutSync";
import { loadUnsent, saveUnsent } from "@/components/sheets/collab/unsentStore";

const ops = [{ op: "set", r: 0, c: 0, input: "private" }] as const;

function setup(me: { user_id: string } | null, seedMe: { user_id: string } | null = { user_id: "u1" }) {
  vi.stubGlobal("fetch", vi.fn(async (url: string) => (String(url).endsWith("/auth/me") && me === null ? new Response("{}", { status: 401 }) : new Response(JSON.stringify({ ...me, email: "x@x", platform_roles: [], permissions: [] }), { status: 200, headers: { "content-type": "application/json" } }))));
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false }, mutations: { retry: false } } });
  qc.setQueryData(["me"], seedMe);
  return ({ children }: { children: ReactNode }) => <QueryClientProvider client={qc}>{children}</QueryClientProvider>;
}

beforeEach(() => {
  sessionStorage.clear();
  noteSignedIn();
  saveUnsent("u1", "wb1", { baseRev: 1, ops: [...ops] });
});
afterEach(() => {
  vi.unstubAllGlobals();
  noteSignedIn();
});

describe("kept sheet edits and who is signed in (S5 §5.1)", () => {
  it("logout clears the kept edits and stops this tab keeping more", async () => {
    const { result } = renderHook(() => useLogout(), { wrapper: setup(null) });
    result.current.mutate();
    await waitFor(() => expect(loadUnsent("u1", "wb1")).toBeNull());
    expect(isSignedOut()).toBe(true);
  });

  it("logging in as another user removes the first user's kept edits", async () => {
    const { result } = renderHook(() => useLogin(), { wrapper: setup({ user_id: "u2" }) });
    result.current.mutate({ email: "b@x", password: "pw" });
    await waitFor(() => expect(loadUnsent("u1", "wb1")).toBeNull());
  });

  it("logging in again as the same user, after the session expired, keeps them", async () => {
    const { result } = renderHook(() => useLogin(), { wrapper: setup({ user_id: "u1" }) });
    result.current.mutate({ email: "a@x", password: "pw" });
    await waitFor(() => expect(result.current.isSuccess).toBe(true));
    expect(loadUnsent("u1", "wb1")?.ops).toHaveLength(1);
    expect(isSignedOut()).toBe(false);
  });

  it("ending an impersonation removes edits kept as the other identity", async () => {
    const { result } = renderHook(() => useExitImpersonation(), { wrapper: setup({ user_id: "admin" }) });
    result.current.mutate();
    await waitFor(() => expect(loadUnsent("u1", "wb1")).toBeNull());
  });

  it("the page learning who is signed in (OIDC return, a 401 and a new sign-in) removes what another user kept", async () => {
    const { result } = renderHook(() => useMe(), { wrapper: setup({ user_id: "u2" }, undefined) });
    await waitFor(() => expect(result.current.data?.user_id).toBe("u2"));
    expect(loadUnsent("u1", "wb1")).toBeNull();
  });

  it("the same user learned again keeps theirs", async () => {
    const { result } = renderHook(() => useMe(), { wrapper: setup({ user_id: "u1" }, undefined) });
    await waitFor(() => expect(result.current.data?.user_id).toBe("u1"));
    expect(loadUnsent("u1", "wb1")?.ops).toHaveLength(1);
  });

  it("a tab that heard a sign-out allows keeping again once somebody is signed in, without a reload", async () => {
    const { announceSignOut } = await import("@/components/sheets/collab/signOutSync");
    announceSignOut();
    expect(isSignedOut()).toBe(true);
    const { result } = renderHook(() => useMe(), { wrapper: setup({ user_id: "u1" }, undefined) });
    await waitFor(() => expect(result.current.data?.user_id).toBe("u1"));
    expect(isSignedOut()).toBe(false);
  });
});
