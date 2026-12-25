import { beforeEach, describe, expect, it, vi } from "vitest";
import { chordsFor, perms, pressAndRecord, installKeymapScreen } from "./keymapHarness";

// G6 T8 step 4 (macOS): every chord of the keyboard map pressed on the real grid, and what it did. The handlers
// behind the chords may change; a change to this table is a change in behaviour and is named in its commit.

vi.mock("@/hooks/useWorkspaceFeatures", () => ({
  useWorkspacePermission: () => (p: string | readonly string[] | undefined) =>
    p === undefined || (typeof p === "string" ? perms.current.has(p) : p.some(x => perms.current.has(x))),
  useWorkspaceFeatures: () => ["sheets"],
}));

installKeymapScreen();
// The grid reads the platform once, at its first key, so this whole file is macOS.
beforeEach(() => void vi.spyOn(navigator, "platform", "get").mockReturnValue("MacIntel"));

const EXPECTED: Record<string, string> = {
  "comment.add#0": "nothing",
  "edit.copy#0": `clipboard "\\t\\r\\n\\t"`,
  "edit.cut#0": `clipboard "\\t\\r\\n\\t"`,
  "edit.fill-down#0": `ops [{"op":"fill","src":{"r0":0,"c0":0,"r1":0,"c1":1},"dst":{"r0":0,"c0":0,"r1":1,"c1":1},"series":false}]`,
  "edit.fill-right#0": `ops [{"op":"fill","src":{"r0":0,"c0":0,"r1":1,"c1":0},"dst":{"r0":0,"c0":0,"r1":1,"c1":1},"series":false}]`,
  "edit.paste#0": `ops [{"op":"set_range","r":0,"c":0,"inputs":[["7","7"],["7","7"]]},{"op":"format","range":{"r0":0,"c0":0,"r1":0,"c1":1},"style":{"num_fmt":"0.0"}},{"op":"format","range":{"r0":1,"c0":0,"r1":1,"c1":1},"style":{"num_fmt":"0.0"}}]`,
  "edit.paste-values#0": `ops [{"op":"set_range","r":0,"c":0,"inputs":[["7","7"],["7","7"]]}]`,
  "edit.redo#0": `ops [{"op":"clear","range":{"r0":0,"c0":0,"r1":0,"c1":0},"what":"contents"}]`,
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

describe("every chord of the keyboard map on the real grid (macOS)", () => {
  const chords = chordsFor(true);
  it("names an answer for every chord, and only for chords in the map", () => {
    expect(Object.keys(EXPECTED).sort()).toEqual(chords.map(c => c.name).sort());
  });
  it.each(chords.map(c => [c.name, c] as const))("%s", async (_name, c) => {
    expect(await pressAndRecord(c.chord, true, c.id)).toBe(EXPECTED[c.name]);
  });
});
