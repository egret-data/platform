import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { installKeymapScreen, openPlan, perms, server } from "./keymapHarness";

// The toolbar's font size box on the real screen: what it sends to the server and where the focus goes after.

vi.mock("@/hooks/useWorkspaceFeatures", () => ({
  useWorkspacePermission: () => (p: string | readonly string[] | undefined) =>
    p === undefined || (typeof p === "string" ? perms.current.has(p) : p.some(x => perms.current.has(x))),
  useWorkspaceFeatures: () => ["sheets"],
}));

installKeymapScreen();

const opsSent = () => server.sheetOps.flatMap(o => (o.body as { ops: unknown[] }).ops);
const sizeBox = () => within(screen.getByRole("toolbar", { name: "Formatting" })).getByRole("combobox", { name: "Font size" }) as HTMLInputElement;

describe("workbook screen: the toolbar's font size", () => {
  it("14 and Enter formats the selection once and gives the grid its focus back, on the same cells", async () => {
    const grid = await openPlan();
    expect(sizeBox().value).toBe("10");
    fireEvent.focus(sizeBox());
    fireEvent.change(sizeBox(), { target: { value: "14" } });
    fireEvent.keyDown(sizeBox(), { key: "Enter", code: "Enter" });
    await waitFor(() => expect(opsSent()).toEqual([{ op: "format", range: { r0: 0, c0: 0, r1: 1, c1: 1 }, style: { size: 14 } }]));
    expect(grid).toHaveFocus();
    expect((screen.getByRole("textbox", { name: "Name box" }) as HTMLInputElement).value).toBe("A1:B2");
  });

  it("73 and Enter sends nothing and the box shows the old size again", async () => {
    await openPlan();
    fireEvent.change(sizeBox(), { target: { value: "73" } });
    fireEvent.keyDown(sizeBox(), { key: "Enter", code: "Enter" });
    expect(sizeBox().value).toBe("10");
    expect(opsSent()).toEqual([]);
  });
});
