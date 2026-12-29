import { act, createEvent, fireEvent, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { chordsFor, openPlan, opsSent, perms, pressAndRecord, installKeymapScreen } from "./keymapHarness";

// G6 T8 step 4 (Windows and Linux): every chord of the keyboard map pressed on the real grid, and what it did. The handlers
// behind the chords may change; a change to this table is a change in behaviour and is named in its commit.

vi.mock("@/hooks/useWorkspaceFeatures", () => ({
  useWorkspacePermission: () => (p: string | readonly string[] | undefined) =>
    p === undefined || (typeof p === "string" ? perms.current.has(p) : p.some(x => perms.current.has(x))),
  useWorkspaceFeatures: () => ["sheets"],
}));

installKeymapScreen();

const EXPECTED: Record<string, string> = {
  "comment.add#0": "nothing",
  "edit.copy#0": `clipboard "\\t\\r\\n\\t"`,
  "edit.cut#0": `clipboard "\\t\\r\\n\\t"`,
  "edit.fill-down#0": `ops [{"op":"fill","src":{"r0":0,"c0":0,"r1":0,"c1":1},"dst":{"r0":0,"c0":0,"r1":1,"c1":1},"series":false}]`,
  "edit.fill-right#0": `ops [{"op":"fill","src":{"r0":0,"c0":0,"r1":1,"c1":0},"dst":{"r0":0,"c0":0,"r1":1,"c1":1},"series":false}]`,
  "edit.paste#0": `ops [{"op":"set_range","r":0,"c":0,"inputs":[["7","7"],["7","7"]]},{"op":"format","range":{"r0":0,"c0":0,"r1":0,"c1":1},"style":{"num_fmt":"0.0"}},{"op":"format","range":{"r0":1,"c0":0,"r1":1,"c1":1},"style":{"num_fmt":"0.0"}}]`,
  "edit.paste-values#0": `ops [{"op":"set_range","r":0,"c":0,"inputs":[["7","7"],["7","7"]]}]`,
  "edit.redo#0": `ops [{"op":"clear","range":{"r0":0,"c0":0,"r1":0,"c1":0},"what":"contents"}]`,
  "edit.redo#1": `ops [{"op":"clear","range":{"r0":0,"c0":0,"r1":0,"c1":0},"what":"contents"}]`,
  "edit.undo#0": `ops [{"op":"clear","range":{"r0":0,"c0":0,"r1":0,"c1":0},"what":"contents"}]`,
  "format.bold#0": `prevented; ops [{"op":"format","range":{"r0":0,"c0":0,"r1":1,"c1":1},"style":{"b":true}}]`,
  "format.clear#0": `prevented; ops [{"op":"clear","range":{"r0":0,"c0":0,"r1":1,"c1":1},"what":"formats"}]`,
  "format.italic#0": `prevented; ops [{"op":"format","range":{"r0":0,"c0":0,"r1":1,"c1":1},"style":{"i":true}}]`,
  "format.num.currency#0": `prevented; ops [{"op":"format","range":{"r0":0,"c0":0,"r1":1,"c1":1},"style":{"num_fmt":"$#,##0.00"}}]`,
  "format.num.date#0": `prevented; ops [{"op":"format","range":{"r0":0,"c0":0,"r1":1,"c1":1},"style":{"num_fmt":"d-mmm-yy"}}]`,
  "format.num.number#0": `prevented; ops [{"op":"format","range":{"r0":0,"c0":0,"r1":1,"c1":1},"style":{"num_fmt":"#,##0.00"}}]`,
  "format.num.percent#0": `prevented; ops [{"op":"format","range":{"r0":0,"c0":0,"r1":1,"c1":1},"style":{"num_fmt":"0%"}}]`,
  "format.num.scientific#0": `prevented; ops [{"op":"format","range":{"r0":0,"c0":0,"r1":1,"c1":1},"style":{"num_fmt":"0.00E+00"}}]`,
  "format.num.time#0": `prevented; ops [{"op":"format","range":{"r0":0,"c0":0,"r1":1,"c1":1},"style":{"num_fmt":"h:mm AM/PM"}}]`,
  "format.underline#0": `prevented; ops [{"op":"format","range":{"r0":0,"c0":0,"r1":1,"c1":1},"style":{"u":true}}]`,
  "grid.context-menu#0": "prevented; menu Columns A–B",
  "grid.context-menu#1": "prevented; menu Columns A–B",
  "grid.edge-down#0": "prevented; cell A100",
  "grid.edge-left#0": "prevented; cell A1",
  "grid.edge-right#0": "prevented; cell Z1",
  "grid.edge-up#0": "prevented; cell A1",
  "edit.delete#0": `ops [{"op":"clear","range":{"r0":0,"c0":0,"r1":1,"c1":1},"what":"contents"}]`,
  "grid.edit-cell#0": "prevented; editor",
  "grid.edit-cell#1": "prevented; editor",
  "help.shortcuts#0": "prevented; dialog Keyboard shortcuts",
  "menu.data#0": "prevented; menu Data",
  "menu.edit#0": "prevented; menu Edit",
  "menu.file#0": "prevented; menu File",
  "menu.format#0": "prevented; menu Format",
  "menu.help#0": "prevented; menu Help",
  "menu.insert#0": "prevented; menu Insert",
  "menu.view#0": "prevented; menu View",
  "shell.region-next#0": "prevented; focus tabs",
  "shell.region-prev#0": "prevented; focus namebox",
  "tabs.next#0": "prevented; tab Data tabOrders; cell A1",
  "tabs.next#1": "prevented; tab Data tabOrders; cell A1",
  "tabs.prev#0": "prevented; tab Sheet tabBefore; cell A1",
  "tabs.prev#1": "prevented; tab Sheet tabBefore; cell A1",
};

describe("every chord of the keyboard map on the real grid (Windows and Linux)", () => {
  const chords = chordsFor(false);
  it("names an answer for every chord, and only for chords in the map", () => {
    expect(Object.keys(EXPECTED).sort()).toEqual(chords.map(c => c.name).sort());
  });
  it.each(chords.map(c => [c.name, c] as const))("%s", async (_name, c) => {
    expect(await pressAndRecord(c.chord, false, c.id)).toBe(EXPECTED[c.name]);
  });
});

describe("where a shortcut must do nothing", () => {
  const BOLD = { key: "b", mod: true } as const;
  const FORMAT_KEYS = [
    ["format.bold", BOLD],
    ["format.num.currency", { code: "Digit4", mod: true, shift: true }],
    ["format.clear", { code: "Backslash", mod: true }],
    ["edit.fill-down", { key: "d", mod: true }],
    ["edit.delete", { key: "Delete" }],
  ] as const;
  // Glide keeps Delete from the browser whoever presses it.
  const VIEWER = { "edit.delete": "prevented" } as Record<string, string>;

  it.each(FORMAT_KEYS)("a viewer pressing %s changes nothing", async (id, chord) => {
    perms.current = new Set(["sheet:read"]);
    expect(await pressAndRecord(chord, false, id)).toBe(VIEWER[id] ?? "nothing");
  });

  it.each([
    ["a dialog", { key: "/", code: "Slash", ctrlKey: true }, "dialog"],
    ["a menu", { key: "F", code: "KeyF", altKey: true, shiftKey: true }, "menu"],
  ] as const)("behind %s, grid and menu shortcuts do nothing, and are left to it", async (_name, opener, role) => {
    const grid = await openPlan();
    fireEvent.keyDown(grid, opener);
    const over = await screen.findByRole(role);
    const selectedTab = () => screen.getAllByRole("tab", { hidden: true }).find(t => t.getAttribute("aria-selected") === "true")?.textContent;
    const before = selectedTab();
    for (const key of [
      { key: "b", code: "KeyB", ctrlKey: true },
      { key: "\\", code: "Backslash", ctrlKey: true },
      { key: "!", code: "Digit1", ctrlKey: true, shiftKey: true },
      { key: "O", code: "KeyO", altKey: true, shiftKey: true },
      { key: "ArrowDown", code: "ArrowDown", altKey: true },
      { key: "ArrowUp", code: "ArrowUp", altKey: true },
      { key: "PageDown", code: "PageDown", ctrlKey: true, shiftKey: true },
    ]) {
      const event = createEvent.keyDown(over, key);
      fireEvent(over, event);
      // A menu handles its own arrow and page navigation; the sheet must not change for any key.
      if (role === "dialog") expect(event.defaultPrevented, key.code).toBe(false);
    }
    await act(async () => void (await new Promise(resolve => setTimeout(resolve, 30))));
    expect(opsSent()).toEqual([]);
    expect(selectedTab(), "the sheet behind the overlay did not change").toBe(before);
    expect(screen.getAllByRole(role)).toEqual([over]);
    // Closed again, the same key works.
    fireEvent.keyDown(document.activeElement ?? over, { key: "Escape", code: "Escape" });
    await waitFor(() => expect(screen.queryByRole(role)).toBeNull());
    act(() => grid.focus());
    fireEvent.keyDown(grid, { key: "b", code: "KeyB", ctrlKey: true });
    await waitFor(() => expect(opsSent()).toHaveLength(1));
  });

  it("behind a toolbar popover too", async () => {
    await openPlan();
    fireEvent.click(screen.getByRole("button", { name: "Borders" }));
    const popover = await screen.findByRole("dialog");
    fireEvent.keyDown(popover, { key: "b", code: "KeyB", ctrlKey: true });
    fireEvent.keyDown(popover, { key: "F", code: "KeyF", altKey: true, shiftKey: true });
    await act(async () => void (await new Promise(resolve => setTimeout(resolve, 30))));
    expect(opsSent()).toEqual([]);
    expect(screen.queryByRole("menu")).toBeNull();
  });

  it.each(["editor", "formula-bar", "name-box"] as const)("Ctrl+B inside the %s does not format the cells", async target => {
    expect(await pressAndRecord(BOLD, false, "format.bold", { target })).not.toMatch(/ops/);
  });

  it("Ctrl+Shift+4 inside the cell editor does not format the cells", async () => {
    expect(await pressAndRecord({ code: "Digit4", mod: true, shift: true }, false, "format.num.currency", { target: "editor" })).not.toMatch(/ops/);
  });

  it.each([
    ["isComposing", { isComposing: true }],
    ["keyCode 229", { keyCode: 229 }],
  ] as const)("Ctrl+B while an input method composes (%s) does nothing", async (_name, init) => {
    expect(await pressAndRecord(BOLD, false, "format.bold", { init })).toBe("nothing");
  });

  it("AltGr (Ctrl+Alt on Windows) typing µ is not Ctrl+Alt+M, nor any other chord", async () => {
    expect(await pressAndRecord({ key: "m", mod: true, alt: true }, false, "comment.add", { init: { key: "µ" } })).toBe("nothing");
  });

  it.each([
    ["PageDown", "tabs.next"],
    ["PageUp", "tabs.prev"],
  ] as const)("plain Ctrl+%s on the grid is left to the browser", async (key, id) => {
    expect(await pressAndRecord({ key, ctrl: true }, false, id)).toBe("nothing");
  });

  it("Alt+Down inside the cell editor does not switch tabs", async () => {
    expect(await pressAndRecord({ key: "ArrowDown", alt: true }, false, "tabs.next", { target: "editor" })).not.toMatch(/tab /);
  });

  it("AltGr named by the browser with B is not Ctrl+B", async () => {
    expect(await pressAndRecord({ key: "b", mod: true, alt: true }, false, "format.bold", { altGraph: true })).toBe("nothing");
  });

  it("Alt+Shift+F inside the cell editor opens no menu", async () => {
    expect(await pressAndRecord({ key: "f", alt: true, shift: true }, false, "menu.file", { target: "editor" })).not.toMatch(/menu/);
  });
});

describe("F6 and the menu keys on the real screen (G6 T9)", () => {
  const F6 = { key: "F6" } as const;

  it.each([
    ["F6", "editor"],
    ["F6", "formula-bar"],
    ["Shift+F6", "editor"],
    ["Shift+F6", "formula-bar"],
  ] as const)("%s inside the %s is held: the text stays, nothing is sent, focus stays", async (keys, target) => {
    const shift = keys === "Shift+F6";
    expect(await pressAndRecord(shift ? { key: "F6", shift } : F6, false, shift ? "shell.region-prev" : "shell.region-next", { target })).toBe("prevented");
  });

  it("F6 in the name box moves on to the grid", async () => {
    expect(await pressAndRecord(F6, false, "shell.region-next", { target: "name-box" })).toBe("prevented; focus grid");
  });

  it("F6 from the sheet tabs, the last region, is left to the browser", async () => {
    await openPlan();
    const tab = screen.getByRole("tab", { name: /Plan/ });
    act(() => tab.focus());
    expect(fireEvent.keyDown(tab, { key: "F6", code: "F6" })).toBe(true);
    expect(tab).toHaveFocus();
  });

  it("Esc closes a menu opened from the grid and gives focus back to the same cell", async () => {
    const grid = await openPlan();
    fireEvent.keyDown(grid, { key: "O", code: "KeyO", altKey: true, shiftKey: true });
    await screen.findByRole("menu");
    fireEvent.keyDown(document.activeElement!, { key: "Escape", code: "Escape" });
    await waitFor(() => expect(screen.queryByRole("menu")).toBeNull());
    expect(grid).toHaveFocus();
    expect((screen.getByRole("textbox", { name: "Name box" }) as HTMLInputElement).value).toBe("A1:B2");
  });
});
