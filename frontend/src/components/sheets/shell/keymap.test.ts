import { afterEach, describe, expect, it } from "vitest";
import { KEYMAP, NATIVE, ariaKeys, ctrlAltAllowed, match, shortcutText, type Chord, type KeyScope } from "./keymap";

interface Press {
  key: string;
  code?: string;
  ctrl?: boolean;
  meta?: boolean;
  alt?: boolean;
  shift?: boolean;
  isComposing?: boolean;
  keyCode?: number;
  altGraph?: boolean;
  target?: EventTarget | null;
}

/** A real KeyboardEvent, dispatched on `target` (the body by default) so `event.target` is set as in the browser. */
function press(p: Press): KeyboardEvent {
  const event = new KeyboardEvent("keydown", {
    key: p.key,
    code: p.code ?? "",
    ctrlKey: p.ctrl === true,
    metaKey: p.meta === true,
    altKey: p.alt === true,
    shiftKey: p.shift === true,
    isComposing: p.isComposing === true,
    keyCode: p.keyCode ?? 0,
    bubbles: true,
    cancelable: true,
  });
  if (p.altGraph === true) {
    Object.defineProperty(event, "getModifierState", { value: (k: string) => k === "AltGraph" });
  }
  (p.target ?? document.body).dispatchEvent(event);
  return event;
}

const LETTER_CODE = (k: string) => `Key${k.toUpperCase()}`;

afterEach(() => {
  document.body.innerHTML = "";
});

/** Every row of the plan's keyboard map, as presses that must give that action on Windows and on macOS. */
const ROWS: { id: string; scope: KeyScope; win: Press[]; mac: Press[] }[] = [
  { id: "edit.undo", scope: "grid", win: [{ key: "z", code: "KeyZ", ctrl: true }], mac: [{ key: "z", code: "KeyZ", meta: true }] },
  {
    id: "edit.redo",
    scope: "grid",
    win: [{ key: "y", code: "KeyY", ctrl: true }, { key: "Z", code: "KeyZ", ctrl: true, shift: true }],
    mac: [{ key: "Z", code: "KeyZ", meta: true, shift: true }],
  },
  { id: "edit.copy", scope: "grid", win: [{ key: "c", code: "KeyC", ctrl: true }], mac: [{ key: "c", code: "KeyC", meta: true }] },
  { id: "edit.cut", scope: "grid", win: [{ key: "x", code: "KeyX", ctrl: true }], mac: [{ key: "x", code: "KeyX", meta: true }] },
  { id: "edit.paste", scope: "grid", win: [{ key: "v", code: "KeyV", ctrl: true }], mac: [{ key: "v", code: "KeyV", meta: true }] },
  {
    id: "edit.paste-values",
    scope: "grid",
    win: [{ key: "V", code: "KeyV", ctrl: true, shift: true }],
    mac: [{ key: "V", code: "KeyV", meta: true, shift: true }],
  },
  { id: "format.bold", scope: "grid", win: [{ key: "b", code: "KeyB", ctrl: true }], mac: [{ key: "b", code: "KeyB", meta: true }] },
  { id: "format.italic", scope: "grid", win: [{ key: "i", code: "KeyI", ctrl: true }], mac: [{ key: "i", code: "KeyI", meta: true }] },
  { id: "format.underline", scope: "grid", win: [{ key: "u", code: "KeyU", ctrl: true }], mac: [{ key: "u", code: "KeyU", meta: true }] },
  ...(["number", "time", "date", "currency", "percent", "scientific"] as const).map((name, i) => ({
    id: `format.num.${name}`,
    scope: "grid" as const,
    // With Shift held, US keys report "!", "@", "#"…: only `code` names the digit.
    win: [{ key: "!@#$%^"[i]!, code: `Digit${i + 1}`, ctrl: true, shift: true }],
    mac: [{ key: "!@#$%^"[i]!, code: `Digit${i + 1}`, ctrl: true, shift: true }],
  })),
  { id: "format.clear", scope: "grid", win: [{ key: "\\", code: "Backslash", ctrl: true }], mac: [{ key: "\\", code: "Backslash", meta: true }] },
  { id: "edit.fill-down", scope: "grid", win: [{ key: "d", code: "KeyD", ctrl: true }], mac: [{ key: "d", code: "KeyD", meta: true }] },
  { id: "edit.fill-right", scope: "grid", win: [{ key: "r", code: "KeyR", ctrl: true }], mac: [{ key: "r", code: "KeyR", meta: true }] },
  ...(["Up", "Down", "Left", "Right"] as const).map(dir => ({
    id: `grid.edge-${dir.toLowerCase()}`,
    scope: "grid" as const,
    win: [{ key: `Arrow${dir}`, code: `Arrow${dir}`, ctrl: true }],
    mac: [{ key: `Arrow${dir}`, code: `Arrow${dir}`, meta: true }],
  })),
  {
    id: "tabs.next",
    scope: "tabs",
    win: [{ key: "ArrowDown", code: "ArrowDown", alt: true }, { key: "PageDown", code: "PageDown", ctrl: true, shift: true }],
    mac: [{ key: "ArrowDown", code: "ArrowDown", alt: true }, { key: "PageDown", code: "PageDown", ctrl: true, shift: true }],
  },
  {
    id: "tabs.prev",
    scope: "tabs",
    win: [{ key: "ArrowUp", code: "ArrowUp", alt: true }, { key: "PageUp", code: "PageUp", ctrl: true, shift: true }],
    mac: [{ key: "ArrowUp", code: "ArrowUp", alt: true }, { key: "PageUp", code: "PageUp", ctrl: true, shift: true }],
  },
  ...(
    [
      ["file", "F"],
      ["edit", "E"],
      ["view", "V"],
      ["insert", "I"],
      ["format", "O"],
      ["data", "D"],
      ["help", "H"],
    ] as const
  ).map(([menu, letter]) => ({
    id: `menu.${menu}`,
    scope: "shell" as const,
    win: [{ key: letter, code: LETTER_CODE(letter), alt: true, shift: true }],
    // Option changes the character macOS reports (Option+F is "ƒ"), so the Mac chord reads the physical key.
    mac: [{ key: "ƒ", code: LETTER_CODE(letter), ctrl: true, alt: true }],
  })),
  {
    id: "grid.context-menu",
    scope: "grid",
    win: [{ key: "F10", code: "F10", shift: true }, { key: "ContextMenu", code: "ContextMenu" }],
    mac: [{ key: "F10", code: "F10", shift: true }],
  },
  { id: "help.shortcuts", scope: "shell", win: [{ key: "/", code: "Slash", ctrl: true }], mac: [{ key: "/", code: "Slash", meta: true }] },
  { id: "shell.region-next", scope: "shell", win: [{ key: "F6", code: "F6" }], mac: [{ key: "F6", code: "F6" }] },
  { id: "shell.region-prev", scope: "shell", win: [{ key: "F6", code: "F6", shift: true }], mac: [{ key: "F6", code: "F6", shift: true }] },
  {
    id: "grid.edit-cell",
    scope: "grid",
    win: [{ key: "F2", code: "F2" }, { key: "Enter", code: "Enter" }],
    mac: [{ key: "F2", code: "F2" }, { key: "Enter", code: "Enter" }],
  },
  { id: "edit.delete", scope: "grid", win: [{ key: "Delete", code: "Delete" }], mac: [{ key: "Delete", code: "Delete" }] },
  {
    id: "comment.add",
    scope: "grid",
    win: [{ key: "m", code: "KeyM", ctrl: true, alt: true }, { key: "M", code: "KeyM", ctrl: true, alt: true }],
    // Option+M types "µ" on a US Mac, so the Mac key is read from `code`.
    mac: [{ key: "µ", code: "KeyM", meta: true, alt: true }],
  },
];

describe("the keyboard map", () => {
  it.each(ROWS)("$id: every listed key gives the action on Windows and macOS, in its own scope only", row => {
    for (const p of row.win) expect(match(press(p), row.scope, false), JSON.stringify(p)).toBe(row.id);
    for (const p of row.mac) expect(match(press(p), row.scope, true), JSON.stringify(p)).toBe(row.id);
    const others = (["grid", "shell", "tabs"] as const).filter(s => s !== row.scope);
    for (const s of others) expect(match(press(row.win[0]!), s, false)).toBeNull();
  });

  it("holds exactly the rows of the plan, each once", () => {
    expect(KEYMAP.map(b => b.id).sort()).toEqual(ROWS.map(r => r.id).sort());
    expect(new Set(KEYMAP.map(b => b.id)).size).toBe(KEYMAP.length);
  });

  it("every binding has a label and at least one chord per platform", () => {
    for (const b of KEYMAP) {
      expect(b.label.trim(), b.id).not.toBe("");
      expect(b.win.length, b.id).toBeGreaterThan(0);
      expect(b.mac.length, b.id).toBeGreaterThan(0);
    }
  });

  it("no two actions in a scope share a chord", () => {
    const sig = (c: Chord) => JSON.stringify([c.code ?? null, c.key?.toLowerCase() ?? null, !!c.mod, !!c.ctrl, !!c.alt, !!c.shift]);
    for (const platform of ["win", "mac"] as const) {
      const seen = new Map<string, string>();
      for (const b of KEYMAP) {
        for (const c of b[platform]) {
          const k = `${b.scope}|${sig(c)}`;
          expect(seen.get(k), `${platform} ${b.id} vs ${seen.get(k)}`).toBeUndefined();
          seen.set(k, b.id);
        }
      }
    }
  });

  it("every chord names its key by exactly one of code or key", () => {
    for (const b of KEYMAP) for (const c of [...b.win, ...b.mac]) expect((c.code === undefined) !== (c.key === undefined), b.id).toBe(true);
  });
});

describe("macOS", () => {
  it("mac number formats use Control", () => {
    const formats = KEYMAP.filter(b => b.id.startsWith("format.num."));
    expect(formats).toHaveLength(6);
    for (const b of formats) {
      for (const c of b.mac) {
        expect(c.ctrl, b.id).toBe(true);
        expect(c.mod ?? false, b.id).toBe(false);
      }
    }
    // Cmd+Shift+3, 4 and 5 are the system's screenshots: the page must never claim them.
    for (const d of [3, 4, 5]) expect(match(press({ key: "#", code: `Digit${d}`, meta: true, shift: true }), "grid", true)).toBeNull();
  });

  it("Cmd is the Mac's mod and Control alone does not stand in for it", () => {
    expect(match(press({ key: "b", code: "KeyB", ctrl: true }), "grid", true)).toBeNull();
    expect(match(press({ key: "z", code: "KeyZ", ctrl: true }), "grid", true)).toBeNull();
  });

  it("Cmd does not stand in for Ctrl on Windows, and Ctrl+Cmd is neither", () => {
    expect(match(press({ key: "b", code: "KeyB", meta: true }), "grid", false)).toBeNull();
    expect(match(press({ key: "b", code: "KeyB", meta: true, ctrl: true }), "grid", true)).toBeNull();
    expect(match(press({ key: "b", code: "KeyB", meta: true, ctrl: true }), "grid", false)).toBeNull();
  });

  it("Cmd+Y is not redo and Ctrl+arrow is not the data edge on a Mac", () => {
    expect(match(press({ key: "y", code: "KeyY", meta: true }), "grid", true)).toBeNull();
    expect(match(press({ key: "ArrowDown", code: "ArrowDown", ctrl: true }), "grid", true)).toBeNull();
  });

  it("Windows number formats do not answer Control+Shift with the Mac's Cmd", () => {
    expect(match(press({ key: "!", code: "Digit1", meta: true, shift: true }), "grid", false)).toBeNull();
  });
});

describe("reserved and unsafe keys", () => {
  it("reserved browser keys are never bound", () => {
    for (const letter of ["w", "t", "n", "f"]) {
      for (const b of KEYMAP) {
        for (const c of [...b.win, ...b.mac]) {
          const sameKey = c.key?.toLowerCase() === letter || c.code === LETTER_CODE(letter);
          const plainMod = (c.mod === true || c.ctrl === true) && c.alt !== true && c.shift !== true;
          expect(sameKey && plainMod, `${b.id} binds Ctrl/Cmd+${letter.toUpperCase()}`).toBe(false);
        }
      }
      for (const scope of ["grid", "shell", "tabs"] as const) {
        expect(match(press({ key: letter, code: LETTER_CODE(letter), ctrl: true }), scope, false)).toBeNull();
        expect(match(press({ key: letter, code: LETTER_CODE(letter), meta: true }), scope, true)).toBeNull();
      }
    }
  });

  it("Ctrl+PageDown and Ctrl+PageUp are left to the browser; only the Shift variants (as in Google Sheets) switch sheets", () => {
    expect(match(press({ key: "PageDown", code: "PageDown", ctrl: true }), "tabs", false)).toBeNull();
    expect(match(press({ key: "PageUp", code: "PageUp", ctrl: true }), "tabs", false)).toBeNull();
    expect(match(press({ key: "PageUp", code: "PageUp", meta: true, shift: true }), "tabs", true)).toBeNull();
    expect(match(press({ key: "PageUp", code: "PageUp", ctrl: true, shift: true }), "tabs", false)).toBe("tabs.prev");
  });

  it("plain Alt+F is not a menu key (the browser's own menu)", () => {
    expect(match(press({ key: "f", code: "KeyF", alt: true }), "shell", false)).toBeNull();
  });

  it("no shortcut is a single unmodified letter or digit", () => {
    for (const b of KEYMAP) {
      for (const c of [...b.win, ...b.mac]) {
        const printable = (c.key !== undefined && c.key.length === 1) || /^(Key|Digit)/.test(c.code ?? "");
        const modified = c.mod === true || c.ctrl === true || c.alt === true;
        expect(printable && !modified, b.id).toBe(false);
      }
    }
  });

  it("composition keys never match", () => {
    expect(match(press({ key: "b", code: "KeyB", ctrl: true, isComposing: true }), "grid", false)).toBeNull();
    expect(match(press({ key: "Process", code: "KeyB", ctrl: true, keyCode: 229 }), "grid", false)).toBeNull();
    expect(match(press({ key: "Enter", code: "Enter", isComposing: true }), "grid", false)).toBeNull();
    expect(match(press({ key: "Enter", code: "Enter", keyCode: 229 }), "grid", true)).toBeNull();
  });

  it("AltGr is not Ctrl+Alt", () => {
    // Windows reports AltGr as Ctrl+Alt. Polish AltGr+Z types "ż" and must not undo; AltGr+V must not paste values.
    expect(match(press({ key: "ż", code: "KeyZ", ctrl: true, alt: true }), "grid", false)).toBeNull();
    expect(match(press({ key: "z", code: "KeyZ", ctrl: true, alt: true, altGraph: true }), "grid", false)).toBeNull();
    expect(match(press({ key: "F", code: "KeyF", ctrl: true, alt: true, altGraph: true }), "shell", true)).toBeNull();
    // The Mac menu chord is Ctrl+Option and stays usable on a Mac.
    expect(match(press({ key: "ƒ", code: "KeyF", ctrl: true, alt: true }), "shell", true)).toBe("menu.file");
  });

  it("Ctrl+Alt+M adds a comment on Windows, but AltGr never does", () => {
    // A real Ctrl+Alt+M: AltGraph is up and the key is the plain letter.
    expect(match(press({ key: "m", code: "KeyM", ctrl: true, alt: true }), "grid", false)).toBe("comment.add");
    // AltGr+M on a Polish layout types "µ": Windows reports Ctrl+Alt and names AltGraph.
    expect(match(press({ key: "µ", code: "KeyM", ctrl: true, alt: true, altGraph: true }), "grid", false)).toBeNull();
    // A layout where AltGr+M gives another character, even if the browser does not name AltGraph.
    expect(match(press({ key: "ł", code: "KeyM", ctrl: true, alt: true }), "grid", false)).toBeNull();
    expect(match(press({ key: "µ", code: "KeyM", ctrl: true, alt: true }), "grid", false)).toBeNull();
    // AltGraph down with the plain letter is still AltGr.
    expect(match(press({ key: "m", code: "KeyM", ctrl: true, alt: true, altGraph: true }), "grid", false)).toBeNull();
    // The plain-letter exception is only for chords that ask for Ctrl+Alt: Ctrl+Alt+Z is not undo, Ctrl+Alt+B not bold.
    expect(match(press({ key: "z", code: "KeyZ", ctrl: true, alt: true }), "grid", false)).toBeNull();
    expect(match(press({ key: "b", code: "KeyB", ctrl: true, alt: true }), "grid", false)).toBeNull();
    // Ctrl+Alt with a non-letter key stays refused, even where AltGraph is up.
    expect(match(press({ key: "ArrowDown", code: "ArrowDown", ctrl: true, alt: true }), "tabs", false)).toBeNull();
    // The Mac key is Cmd+Option+M, read from `code`; Ctrl+Option+M is not it.
    expect(match(press({ key: "µ", code: "KeyM", meta: true, alt: true }), "grid", true)).toBe("comment.add");
    expect(match(press({ key: "µ", code: "KeyM", ctrl: true, alt: true }), "grid", true)).toBeNull();
  });

  it("the Windows Ctrl+Alt exception takes only a chord asking for Ctrl+Alt and a letter, given as that letter", () => {
    const m = press({ key: "m", code: "KeyM", ctrl: true, alt: true });
    expect(ctrlAltAllowed(m, { key: "m", mod: true, alt: true })).toBe(true);
    expect(ctrlAltAllowed(m, { key: "m", ctrl: true, alt: true })).toBe(true);
    expect(ctrlAltAllowed(press({ key: "M", code: "KeyM", ctrl: true, alt: true }), { key: "m", mod: true, alt: true })).toBe(true);
    // A chord read from `code` would match whatever AltGr types on that key.
    expect(ctrlAltAllowed(m, { code: "KeyM", mod: true, alt: true })).toBe(false);
    expect(ctrlAltAllowed(m, { key: "m", mod: true })).toBe(false);
    expect(ctrlAltAllowed(m, { key: "m", alt: true })).toBe(false);
    expect(ctrlAltAllowed(press({ key: "µ", code: "KeyM", ctrl: true, alt: true }), { key: "m", mod: true, alt: true })).toBe(false);
    expect(ctrlAltAllowed(press({ key: "ArrowDown", code: "ArrowDown", ctrl: true, alt: true }), { key: "ArrowDown", ctrl: true, alt: true })).toBe(false);
    expect(ctrlAltAllowed(press({ key: "4", code: "Digit4", ctrl: true, alt: true }), { key: "4", ctrl: true, alt: true })).toBe(false);
  });

  it("every Windows chord with Ctrl+Alt names a plain letter by key, so the AltGr guard can tell it apart", () => {
    for (const b of KEYMAP) {
      for (const c of b.win) {
        if (!((c.mod === true || c.ctrl === true) && c.alt === true)) continue;
        expect(c.code, b.id).toBeUndefined();
        expect(c.key ?? "", b.id).toMatch(/^[a-z]$/);
      }
    }
  });

  it("an extra modifier means another chord", () => {
    expect(match(press({ key: "B", code: "KeyB", ctrl: true, shift: true }), "grid", false)).toBeNull();
    expect(match(press({ key: "ArrowDown", code: "ArrowDown", ctrl: true, shift: true }), "grid", false)).toBeNull();
    expect(match(press({ key: "ArrowDown", code: "ArrowDown", alt: true, shift: true }), "tabs", false)).toBeNull();
    expect(match(press({ key: "F2", code: "F2", ctrl: true }), "grid", false)).toBeNull();
    expect(match(press({ key: "!", code: "Digit1", ctrl: true, shift: true, alt: true }), "grid", false)).toBeNull();
  });

  it("Ctrl+Shift+7 is not a number format", () => {
    expect(match(press({ key: "&", code: "Digit7", ctrl: true, shift: true }), "grid", false)).toBeNull();
    expect(match(press({ key: ")", code: "Digit0", ctrl: true, shift: true }), "grid", false)).toBeNull();
  });
});

describe("layouts", () => {
  it("letters use key, so AZERTY's Ctrl+Z (physical W) undoes and its physical Z does not", () => {
    expect(match(press({ key: "z", code: "KeyW", ctrl: true }), "grid", false)).toBe("edit.undo");
    expect(match(press({ key: "w", code: "KeyZ", ctrl: true }), "grid", false)).toBeNull();
    expect(match(press({ key: "a", code: "KeyQ", ctrl: true }), "grid", false)).toBeNull();
  });

  it("digits use code, so AZERTY's Ctrl+Shift+1 (key '1') is a number format and its unshifted '&' is not read", () => {
    expect(match(press({ key: "1", code: "Digit1", ctrl: true, shift: true }), "grid", false)).toBe("format.num.number");
    expect(match(press({ key: "1", code: "Numpad1", ctrl: true, shift: true }), "grid", false)).toBeNull();
  });

  it("Caps Lock or Shift do not stop a letter from matching by key", () => {
    expect(match(press({ key: "B", code: "KeyB", ctrl: true }), "grid", false)).toBe("format.bold");
  });
});

describe("text fields and the formula editor keep their keys", () => {
  it.each([
    ["an input", () => document.createElement("input")],
    ["a text area", () => document.createElement("textarea")],
    ["a select", () => document.createElement("select")],
    [
      "the formula editor (contenteditable)",
      () => {
        const d = document.createElement("div");
        d.setAttribute("contenteditable", "true");
        return d;
      },
    ],
  ])("nothing matches while %s has the key", (_name, make) => {
    const el = make();
    document.body.append(el);
    expect(match(press({ key: "b", code: "KeyB", ctrl: true, target: el }), "grid", false)).toBeNull();
    expect(match(press({ key: "F6", code: "F6", target: el }), "shell", false)).toBeNull();
    expect(match(press({ key: "ArrowDown", code: "ArrowDown", alt: true, target: el }), "tabs", false)).toBeNull();
  });

  it("a child of an editable element is editable too, and contenteditable=false is not", () => {
    const host = document.createElement("div");
    host.setAttribute("contenteditable", "true");
    const line = document.createElement("span");
    host.append(line);
    const off = document.createElement("div");
    off.setAttribute("contenteditable", "false");
    document.body.append(host, off);
    expect(match(press({ key: "b", code: "KeyB", ctrl: true, target: line }), "grid", false)).toBeNull();
    expect(match(press({ key: "b", code: "KeyB", ctrl: true, target: off }), "grid", false)).toBe("format.bold");
  });

  it("an unknown key gives null", () => {
    expect(match(press({ key: "q", code: "KeyQ", ctrl: true }), "grid", false)).toBeNull();
    expect(match(press({ key: "Unidentified" }), "grid", false)).toBeNull();
  });
});

describe("shortcutText and ariaKeys", () => {
  it("shows the first chord in each platform's words", () => {
    expect(shortcutText("format.bold", false)).toBe("Ctrl+B");
    expect(shortcutText("format.bold", true)).toBe("⌘B");
    expect(shortcutText("edit.redo", false)).toBe("Ctrl+Y");
    expect(shortcutText("edit.redo", true)).toBe("⇧⌘Z");
    expect(shortcutText("format.num.currency", false)).toBe("Ctrl+Shift+4");
    expect(shortcutText("format.num.currency", true)).toBe("⌃⇧4");
    expect(shortcutText("format.clear", false)).toBe("Ctrl+\\");
    expect(shortcutText("help.shortcuts", true)).toBe("⌘/");
    expect(shortcutText("menu.file", false)).toBe("Alt+Shift+F");
    expect(shortcutText("menu.file", true)).toBe("⌃⌥F");
    expect(shortcutText("tabs.next", false)).toBe("Alt+↓");
    expect(shortcutText("tabs.next", true)).toBe("⌥↓");
    expect(shortcutText("grid.edge-left", true)).toBe("⌘←");
    expect(shortcutText("grid.context-menu", false)).toBe("Shift+F10");
    expect(shortcutText("shell.region-prev", false)).toBe("Shift+F6");
    expect(shortcutText("grid.edit-cell", true)).toBe("F2");
    expect(shortcutText("comment.add", false)).toBe("Ctrl+Alt+M");
    expect(shortcutText("comment.add", true)).toBe("⌥⌘M");
  });

  it("gives aria-keyshortcuts values, every chord, space separated", () => {
    expect(ariaKeys("format.bold", false)).toBe("Control+B");
    expect(ariaKeys("format.bold", true)).toBe("Meta+B");
    expect(ariaKeys("edit.redo", false)).toBe("Control+Y Control+Shift+Z");
    expect(ariaKeys("format.num.percent", true)).toBe("Control+Shift+5");
    expect(ariaKeys("menu.help", true)).toBe("Control+Alt+H");
    expect(ariaKeys("grid.context-menu", false)).toBe("Shift+F10 ContextMenu");
    expect(ariaKeys("grid.edge-down", false)).toBe("Control+ArrowDown");
    expect(ariaKeys("format.clear", true)).toBe("Meta+\\");
    expect(ariaKeys("help.shortcuts", false)).toBe("Control+/");
    expect(ariaKeys("comment.add", false)).toBe("Control+Alt+M");
    expect(ariaKeys("comment.add", true)).toBe("Meta+Alt+M");
  });

  it("an unknown action has no text", () => {
    expect(shortcutText("nope", false)).toBeUndefined();
    expect(ariaKeys("nope", true)).toBeUndefined();
  });
});

describe("native clipboard keys", () => {
  it("names the actions a caller must not prevent, so the browser still fires copy, cut and paste", () => {
    expect([...NATIVE].sort()).toEqual(["edit.copy", "edit.cut", "edit.paste", "edit.paste-values"]);
    for (const id of NATIVE) expect(KEYMAP.some(b => b.id === id)).toBe(true);
  });
});
