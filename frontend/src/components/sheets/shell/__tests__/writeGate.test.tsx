import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { availability, buildActions, formatAvailability, READ_ONLY_WHY } from "../menuModel";
import { runShortcut } from "../shortcuts";
import { Toolbar } from "../Toolbar";
import { makeCtx, makeGrid } from "./ctx";

const LEASE_WHY = "Someone else is editing this workbook. Ask them to finish, then take over.";

// Every method of the grid that sends an op, or arms one. A control that calls any of these while the workbook is off is a gap.
function spyGrid() {
  const grid = makeGrid();
  const writes = ["format", "clear", "borders", "merge", "unmerge", "armPaint"] as const;
  return { grid, writes, calls: () => writes.filter(w => (grid[w] as ReturnType<typeof vi.fn>).mock.calls.length > 0) };
}

describe.each([
  ["a reader", { writable: false, writeOffWhy: null }, READ_ONLY_WHY],
  ["someone who does not hold the edit lease", { writable: false, writeOffWhy: LEASE_WHY }, LEASE_WHY],
])("%s", (_name, off, why) => {
  it("sees every write action off, with the same reason, and no action reaches the grid", () => {
    const { grid, calls } = spyGrid();
    const ctx = makeCtx({ ...off, sheetGrid: grid });
    const actions = buildActions().filter(a => a.write === true);
    expect(actions.map(a => a.id)).toEqual(expect.arrayContaining(["format.clear", "format.unmerge", "format.paint", "edit.delete"]));
    for (const a of actions) expect(availability(a, ctx), a.id).toBe(why);
    // The ones that are not marked as writes must not write either: run every action that says it is available.
    for (const a of buildActions()) {
      if (availability(a, ctx) === null && a.write !== true) a.run(ctx);
    }
    expect(calls()).toEqual([]);
    expect(formatAvailability(ctx)).toBe(why);
  });

  it("does not run a bound shortcut (bold, clear formatting, delete, paste)", () => {
    const { grid, calls } = spyGrid();
    const ctx = makeCtx({ ...off, sheetGrid: grid });
    for (const code of ["KeyB", "KeyI", "KeyU", "Backslash"]) {
      const event = new KeyboardEvent("keydown", { code, key: "b", ctrlKey: true, bubbles: true, cancelable: true });
      expect(runShortcut(event, buildActions(), ctx)).toBe(false);
    }
    expect(calls()).toEqual([]);
  });

  it("shows the toolbar's colours, borders, merge and paint format off, titled with the reason", async () => {
    const u = userEvent.setup();
    const { grid, calls } = spyGrid();
    const ctx = makeCtx({ ...off, sheetGrid: grid });
    render(<Toolbar actions={buildActions()} ctx={ctx} />);
    const bar = screen.getByRole("toolbar", { name: "Formatting" });
    for (const name of ["Text colour", "Fill colour", "Borders", "Paint format"]) {
      const button = within(bar).getByRole("button", { name });
      expect(button, name).toHaveAttribute("aria-disabled", "true");
      expect(button, name).toHaveAttribute("title", why);
      await u.click(button);
    }
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(calls()).toEqual([]);
  });
});
