import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import App from "@/App";
import { queryClient } from "@/api/queryClient";
import type { Me } from "@/api/hooks";

/**
 * The outer `RequireGovernanceAccess` admits exactly the same two permissions
 * as the Data Lineage route, so in the real app it masks the route's own
 * `RequirePermission`. This file lets everyone through the outer gate, so the
 * inner gate is the only thing that can refuse.
 */
vi.mock("@/auth/appAccess", async (orig) => ({
  ...(await orig<typeof import("@/auth/appAccess")>()),
  canEnterGovernance: () => true,
}));

const TIMEOUT = { timeout: 4000 };
const me = (permissions: string[], platform_roles: string[] = []): Me => ({ user_id: "u1", email: "u1@example.com", platform_roles, permissions });

function openApp(as: Me) {
  const ok = (body: unknown) => Promise.resolve(new Response(JSON.stringify(body), { status: 200, headers: { "content-type": "application/json" } }));
  vi.stubGlobal(
    "fetch",
    vi.fn((input: RequestInfo | URL) => (String(input) === "/api/auth/me" ? ok(as) : Promise.reject(new Error("no network in test")))),
  );
  window.history.pushState({}, "", "/governance/data-lineage");
  render(<App />);
}

afterEach(() => {
  cleanup();
  queryClient.clear();
  vi.unstubAllGlobals();
});

describe("Data Lineage route gate, with the outer governance gate open", () => {
  it("refuses a user holding neither policy:read nor tag:read", async () => {
    openApp(me(["user:read"]));
    expect(await screen.findByText(/needs the policy:read or tag:read permission/, {}, TIMEOUT)).toBeInTheDocument();
    expect(screen.queryByRole("heading", { level: 1, name: "Data Lineage" })).not.toBeInTheDocument();
  }, 15_000);

  it.each([["policy:read"], ["tag:read"]])("lets a %s holder in", async (perm) => {
    openApp(me([perm]));
    expect(await screen.findByRole("heading", { level: 1, name: "Data Lineage" }, TIMEOUT)).toBeInTheDocument();
  }, 15_000);
});
