import { cleanup, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import { ZOOM_KEY } from "@/components/sheets/shell/zoom";
import { installKeymapScreen, openPlan, perms, server } from "./keymapHarness";

// Zoom on the real screen: the viewer's own, kept in this browser and never sent to the workbook. A tab's open
// (a POST that reads) may be in the request log; only a new request after picking a zoom would be a write.

vi.mock("@/hooks/useWorkspaceFeatures", () => ({
  useWorkspacePermission: () => (p: string | readonly string[] | undefined) =>
    p === undefined || (typeof p === "string" ? perms.current.has(p) : p.some(x => perms.current.has(x))),
  useWorkspaceFeatures: () => ["sheets"],
}));

installKeymapScreen();
afterEach(() => localStorage.removeItem(ZOOM_KEY));

const zoomButton = () => within(screen.getByRole("toolbar", { name: "Formatting" })).getByRole("button", { name: /^Zoom:/ });
const writes = () => server.requests.filter(r => r.method !== "GET");

async function pickZoom(level: string) {
  const u = userEvent.setup();
  await u.click(zoomButton());
  await u.click(await screen.findByRole("menuitemcheckbox", { name: level }));
}

describe("workbook screen: zoom", () => {
  it("200 % is kept in this browser and sends nothing to the workbook", async () => {
    await openPlan();
    expect(zoomButton()).toHaveTextContent("100%");
    const before = writes().length;
    await pickZoom("200%");
    await waitFor(() => expect(zoomButton()).toHaveTextContent("200%"));
    expect(localStorage.getItem(ZOOM_KEY)).toBe("200");
    expect(writes()).toHaveLength(before);
    expect(server.sheetOps).toEqual([]);
  });

  it("opens at the stored zoom, and an unreadable one is 100 %", async () => {
    localStorage.setItem(ZOOM_KEY, "150");
    await openPlan();
    expect(zoomButton()).toHaveTextContent("150%");
    cleanup();
    localStorage.setItem(ZOOM_KEY, "abc");
    await openPlan();
    expect(zoomButton()).toHaveTextContent("100%");
  });

  it("a viewer can zoom", async () => {
    perms.current = new Set(["sheet:read"]);
    await openPlan();
    expect(zoomButton()).not.toHaveAttribute("aria-disabled");
    const before = writes().length;
    await pickZoom("75%");
    await waitFor(() => expect(localStorage.getItem(ZOOM_KEY)).toBe("75"));
    expect(writes()).toHaveLength(before);
  });
});
