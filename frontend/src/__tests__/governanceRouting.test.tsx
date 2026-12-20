import { cleanup, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import App from "@/App";
import { queryClient } from "@/api/queryClient";
import type { Me } from "@/api/hooks";

/**
 * The REAL route table, not a copy. The failure this guards is one a copy
 * cannot see: where a redirect is mounted relative to an area guard. A
 * governance-only user fails `RequireControlPlaneAccess`, so any redirect
 * inside `ControlPlaneRoutes` would 403 them instead of moving them.
 *
 * `/api/auth/me` answers with the user under test; every other request rejects
 * (pages render their error states, which is fine — only routing is asserted).
 * "Page mounted without a 403" is read off `app-sidebar`: `AppShell` renders
 * inside both area guards and around the per-route `RequirePermission`, so once
 * the sidebar is in the DOM the per-route guard has rendered too.
 */
const TIMEOUT = { timeout: 4000 };

const me = (permissions: string[], platform_roles: string[] = []): Me => ({
  user_id: "u1",
  email: "u1@example.com",
  platform_roles,
  permissions,
});
const GOVERNANCE_ONLY = me(["policy:read", "tag:read"]);
const TAG_ONLY = me(["tag:read"]);
const INFRA_ONLY = me(["engine:read"]);
const ADMIN = me([], ["platform_admin"]);

/** `profiles`, when given, answers the policy profile list (the old policy URLs' resolver reads it). */
function openApp(url: string, as: Me, profiles?: unknown[]) {
  const ok = (body: unknown) =>
    Promise.resolve(new Response(JSON.stringify(body), { status: 200, headers: { "content-type": "application/json" } }));
  vi.stubGlobal(
    "fetch",
    vi.fn((input: RequestInfo | URL) => {
      const s = String(input);
      if (s === "/api/auth/me") return ok(as);
      if (profiles && s === "/api/control-plane/policies/services") return ok(profiles);
      return Promise.reject(new Error("no network in test"));
    }),
  );
  window.history.pushState({}, "", url);
  render(<App />);
}

/**
 * Like `openApp`, but also answers `/api/me/workspaces` (the real endpoint
 * behind `useMyWorkspaces`) so a `HomeRedirect` test can exercise the
 * has-workspaces branch instead of `useMyWorkspaces` rejecting.
 */
function openWithWorkspaces(url: string, as: Me, workspaces: { id: string; slug: string; name: string; features: string[] }[]) {
  vi.stubGlobal(
    "fetch",
    vi.fn((input: RequestInfo | URL) => {
      const s = String(input);
      if (s === "/api/auth/me") {
        return Promise.resolve(
          new Response(JSON.stringify(as), { status: 200, headers: { "content-type": "application/json" } }),
        );
      }
      if (s === "/api/me/workspaces") {
        return Promise.resolve(
          new Response(JSON.stringify(workspaces), { status: 200, headers: { "content-type": "application/json" } }),
        );
      }
      return Promise.reject(new Error("no network in test"));
    }),
  );
  window.history.pushState({}, "", url);
  render(<App />);
}

const currentUrl = () => `${window.location.pathname}${window.location.search}${window.location.hash}`;

afterEach(() => {
  cleanup();
  queryClient.clear();
  vi.unstubAllGlobals();
  window.history.replaceState({}, "", "/");
});

describe("Governance routing in App", () => {
  it("sends a governance-only user who opens /control-plane to Governance, not a 403", async () => {
    openApp("/control-plane", GOVERNANCE_ONLY);
    await waitFor(() => expect(currentUrl()).toBe("/governance"), TIMEOUT);
    await screen.findByTestId("app-sidebar", {}, TIMEOUT);
    expect(screen.queryByText("403 — Forbidden")).not.toBeInTheDocument();
  }, 15_000);

  it("lands an old policy-editor bookmark on the Governance editor with its query and hash", async () => {
    // An unbound profile: the resolver lands on the profile's Advanced editor (spec §3, EP15).
    const trino = {
      id: 1,
      name: "trino",
      type: "trino",
      origin: "manual",
      policy_version: 1,
      policy_count: 0,
      policy_counts: { compiler: 0, infra: 0, operator: 0 },
      engines: [],
    };
    openApp("/control-plane/policies/trino/access/new?scope=tag#deny", GOVERNANCE_ONLY, [trino]);
    await waitFor(
      () => expect(currentUrl()).toBe("/governance/engines/profiles/trino/advanced/policies/access/new?scope=tag#deny"),
      TIMEOUT,
    );
    // The editor itself rendered: its way back is the profile's Advanced tab.
    expect(await screen.findByRole("link", { name: "trino" }, TIMEOUT)).toHaveAttribute(
      "href",
      "/governance/engines/profiles/trino?tab=advanced",
    );
    await screen.findByTestId("app-sidebar", {}, TIMEOUT);
    expect(screen.queryByText("403 — Forbidden")).not.toBeInTheDocument();
  }, 15_000);

  it("lands an old tag bookmark on the Governance tag page", async () => {
    openApp("/control-plane/classifications/t1?tab=clearance", TAG_ONLY);
    await waitFor(() => expect(currentUrl()).toBe("/governance/classifications/t1?tab=clearance"), TIMEOUT);
    await screen.findByTestId("app-sidebar", {}, TIMEOUT);
    expect(screen.queryByText("403 — Forbidden")).not.toBeInTheDocument();
  }, 15_000);

  it("moves the old Data Lineage URL to the real page for an admin", async () => {
    openApp("/control-plane/data-lineage", ADMIN);
    await waitFor(() => expect(currentUrl()).toBe("/governance/data-lineage"), TIMEOUT);
    expect(await screen.findByRole("heading", { level: 1, name: "Data Lineage" }, TIMEOUT)).toBeInTheDocument();
    expect(screen.queryByText("This feature is not available yet.")).not.toBeInTheDocument();
  }, 15_000);

  it.each([
    ["a policy-only user", me(["policy:read"])],
    ["a tag-only user", TAG_ONLY],
  ])("opens Data Lineage for %s, which the placeholder refused", async (_who, as) => {
    openApp("/governance/data-lineage", as);
    expect(await screen.findByRole("heading", { level: 1, name: "Data Lineage" }, TIMEOUT)).toBeInTheDocument();
    expect(screen.queryByText("403 — Forbidden")).not.toBeInTheDocument();
  }, 15_000);

  it("refuses Data Lineage to a user holding neither governance read permission", async () => {
    openApp("/governance/data-lineage", me(["user:read"]));
    expect(await screen.findByText("403 — Forbidden", {}, TIMEOUT)).toBeInTheDocument();
    expect(screen.queryByRole("heading", { level: 1, name: "Data Lineage" })).not.toBeInTheDocument();
    const urls = vi.mocked(fetch).mock.calls.map((c) => String(c[0]));
    expect(urls.some((u) => u.includes("/governance/lineage/"))).toBe(false);
  }, 15_000);

  it.each([
    ["a governance user", GOVERNANCE_ONLY],
    ["a tag-only user", TAG_ONLY],
    ["a policy-only user", me(["policy:read"])],
    ["an admin", ADMIN],
  ])("opens the Overview as the Governance index for %s (DG #3, O11)", async (_who, as) => {
    openApp("/governance", as);
    expect(await screen.findByRole("heading", { level: 1, name: "Overview" }, TIMEOUT)).toBeInTheDocument();
    expect(currentUrl()).toBe("/governance");
    expect(screen.queryByText("403 — Forbidden")).not.toBeInTheDocument();
  }, 15_000);

  it("sends an unknown Governance URL to the Overview, replacing it", async () => {
    window.history.pushState({}, "", "/before");
    openApp("/governance/nope", GOVERNANCE_ONLY);
    expect(await screen.findByRole("heading", { level: 1, name: "Overview" }, TIMEOUT)).toBeInTheDocument();
    expect(currentUrl()).toBe("/governance");
    // `replace`: Back leaves the bad URL behind instead of bouncing on it.
    window.history.back();
    await waitFor(() => expect(currentUrl()).toBe("/before"), TIMEOUT);
  }, 15_000);

  it("still opens Data at its own URL", async () => {
    openApp("/governance/data", TAG_ONLY);
    expect(await screen.findByRole("heading", { level: 1, name: "Data" }, TIMEOUT)).toBeInTheDocument();
    expect(currentUrl()).toBe("/governance/data");
  }, 15_000);

  it("keeps a Data object URL, names and all", async () => {
    openApp("/governance/data/my%20cat/50%25/a%2Fb?tab=details", TAG_ONLY);
    expect(await screen.findByRole("heading", { level: 1, name: "a/b" }, TIMEOUT)).toBeInTheDocument();
    expect(currentUrl()).toBe("/governance/data/my%20cat/50%25/a%2Fb?tab=details");
  }, 15_000);

  it("403s an infra-only user who opens a Governance URL, without changing the URL", async () => {
    openApp("/governance/policies", INFRA_ONLY);
    expect(await screen.findByText("403 — Forbidden", {}, TIMEOUT)).toBeInTheDocument();
    expect(currentUrl()).toBe("/governance/policies");
  }, 15_000);

  it("a refused Governance page says why and offers a way back", async () => {
    openApp("/governance/classifications", me([]));
    expect(
      await screen.findByRole("heading", { level: 1, name: "You don't have access to this page." }, TIMEOUT),
    ).toBeInTheDocument();
    expect(screen.getByText("Governance needs a governance permission such as tag:read or policy:read.")).toBeInTheDocument();
    expect(screen.getByRole("link", { name: "Go to the home page" })).toHaveAttribute("href", "/");
  }, 15_000);

  it("a page refused by its own permission names that permission", async () => {
    // TAG_ONLY enters Governance but People needs policy:read.
    openApp("/governance/people", TAG_ONLY);
    expect(await screen.findByText("This page needs the policy:read permission.", {}, TIMEOUT)).toBeInTheDocument();
    expect(screen.getByRole("link", { name: "Go to the home page" })).toHaveAttribute("href", "/");
  }, 15_000);

  it("still lands an infra-only user on their first Control Plane section", async () => {
    openApp("/control-plane", INFRA_ONLY);
    await waitFor(() => expect(currentUrl()).toBe("/control-plane/engines"), TIMEOUT);
  }, 15_000);

  it("sends a Control Plane user who matches no section to Governance instead of 403ing", async () => {
    // `workspace:read` alone unlocks Control Plane (`RequireControlPlaneAccess`)
    // but matches nothing in `FIRST_SECTION_BY_PERM`, so `ControlPlaneIndex`
    // used to fall back to the platform_admin-only "workspaces" section — a 403
    // for anyone but an admin. With a Governance permission too, there is
    // somewhere else to send them.
    openApp("/control-plane", me(["workspace:read", "policy:read"]));
    await waitFor(() => expect(currentUrl()).toBe("/governance"), TIMEOUT);
    expect(screen.queryByText("403 — Forbidden")).not.toBeInTheDocument();
  }, 15_000);

  it("sends a user with no workspace but Governance access from / to Governance", async () => {
    openApp("/", GOVERNANCE_ONLY);
    await waitFor(() => expect(currentUrl()).toBe("/governance"), TIMEOUT);
  }, 15_000);

  it("sends a user with no workspace but only Control Plane access from / to Control Plane", async () => {
    openApp("/", INFRA_ONLY);
    await waitFor(() => expect(currentUrl().startsWith("/control-plane")).toBe(true), TIMEOUT);
  }, 15_000);

  it("still tells a plain user with no workspace to ask an admin", async () => {
    openApp("/", me([]));
    expect(await screen.findByText(/No workspaces yet/, {}, TIMEOUT)).toBeInTheDocument();
    expect(currentUrl()).toBe("/");
    // KI-185: the page names the address an admin adds them by, and has a way out.
    expect(screen.getByText("u1@example.com")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Sign out" })).toBeInTheDocument();
  }, 15_000);

  it("does not bounce a member with workspaces to Governance while the workspace list is still loading", async () => {
    openWithWorkspaces("/", me(["policy:read"]), [{ id: "w1", slug: "w1", name: "W1", features: [] }]);
    await waitFor(() => expect(currentUrl()).toBe("/explore/w1"), TIMEOUT);
  }, 15_000);
});
