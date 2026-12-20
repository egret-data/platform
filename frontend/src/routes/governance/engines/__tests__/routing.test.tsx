import { cleanup, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { queryClient } from "@/api/queryClient";
import { currentUrl, openApp, POLICY_READER, TAG_ONLY, TIMEOUT } from "./appHarness";

afterEach(() => {
  cleanup();
  queryClient.clear();
  vi.unstubAllGlobals();
  window.history.replaceState({}, "", "/");
});

/** Spec §2: the area's URLs, mounted lazily under `policy:read`. */
describe("the Engine & policy area's routes", () => {
  it("opens the index at /governance/engines", async () => {
    openApp("/governance/engines", POLICY_READER);
    expect(await screen.findByRole("heading", { level: 1, name: "Engine & policy" }, TIMEOUT)).toBeInTheDocument();
    expect(currentUrl()).toBe("/governance/engines");
  }, 15_000);

  it("opens an engine page at /governance/engines/:id", async () => {
    openApp("/governance/engines/7f1c0e8a-0000-4000-8000-000000000001?tab=plugin", POLICY_READER);
    // Every read but the profile list rejects here, so the page names the engine by its id.
    expect(await screen.findByRole("region", { name: "Engine" }, TIMEOUT)).toHaveTextContent(
      "7f1c0e8a-0000-4000-8000-000000000001",
    );
    expect(currentUrl()).toBe("/governance/engines/7f1c0e8a-0000-4000-8000-000000000001?tab=plugin");
  }, 15_000);

  it("opens the enforcement point page at /governance/engines/profiles/:service: the static segment wins over :id", async () => {
    openApp("/governance/engines/profiles/p1", POLICY_READER);
    expect(await screen.findByRole("heading", { level: 1, name: "p1" }, TIMEOUT)).toBeInTheDocument();
    expect(screen.queryByRole("region", { name: "Engine" })).not.toBeInTheDocument();
  }, 15_000);

  it("keeps an enforcement point named with a / in its segment", async () => {
    openApp("/governance/engines/profiles/a%2Fb", POLICY_READER);
    expect(await screen.findByRole("heading", { level: 1, name: "a/b" }, TIMEOUT)).toBeInTheDocument();
  }, 15_000);

  it("sends /governance/engines/profiles, which names no enforcement point, to the index", async () => {
    openApp("/governance/engines/profiles", POLICY_READER);
    expect(await screen.findByRole("heading", { level: 1, name: "Engine & policy" }, TIMEOUT)).toBeInTheDocument();
    expect(currentUrl()).toBe("/governance/engines");
  }, 15_000);

  it.each([
    ["/governance/engines/profiles/p2/advanced/policies/rowfilter/new"],
    ["/governance/engines/profiles/p2/advanced/policies/access/9"],
  ])("opens an unbound enforcement point's editor at %s (Q2: the kind stays in the URL)", async (url) => {
    openApp(url, POLICY_READER);
    // The editor's way back is the profile page's Advanced tab (spec §6.6).
    expect(await screen.findByRole("link", { name: "p2" }, TIMEOUT)).toHaveAttribute(
      "href",
      "/governance/engines/profiles/p2?tab=advanced",
    );
    expect(currentUrl()).toBe(url);
  }, 15_000);

  it.each([
    ["/governance/engines/e1/advanced/policies/access/new"],
    ["/governance/engines/e1/advanced/policies/masking/42"],
  ])("opens an engine's editor route at %s, which first asks the engine for its enforcement point", async (url) => {
    const fetchMock = openApp(url, POLICY_READER);
    // Every read but the profile list rejects here: the route stops at the engine's error.
    expect(await screen.findByText("The engine could not be loaded. Retry, or reload the page. Something went wrong.", {}, TIMEOUT)).toBeInTheDocument();
    expect(fetchMock.mock.calls.map((c) => String(c[0]))).toContain("/api/control-plane/perm/engines/e1/grants");
    expect(currentUrl()).toBe(url);
  }, 15_000);

  it.each([
    ["/governance/engines"],
    ["/governance/engines/e1"],
    ["/governance/engines/profiles/p1"],
    ["/governance/engines/e1/advanced/policies/access/new"],
  ])("refuses %s to a user without policy:read", async (url) => {
    openApp(url, TAG_ONLY);
    expect(await screen.findByText("403 — Forbidden", {}, TIMEOUT)).toBeInTheDocument();
    expect(currentUrl()).toBe(url);
  }, 15_000);

  it("refuses an old enforcement point URL to a user without policy:read, without an enforcement point lookup", async () => {
    const fetchMock = openApp("/governance/policies/p1", TAG_ONLY);
    expect(await screen.findByText("403 — Forbidden", {}, TIMEOUT)).toBeInTheDocument();
    await waitFor(() => expect(currentUrl()).toBe("/governance/policies/p1"));
    expect(fetchMock.mock.calls.map((c) => String(c[0]))).not.toContain("/api/control-plane/policies/services");
  }, 15_000);
});
