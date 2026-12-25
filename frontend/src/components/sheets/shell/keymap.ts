// The one table of grid, shell and tab shortcuts (G6 plan, "Keyboard map"). Handlers, menu labels and
// aria-keyshortcuts read it; nothing else defines a chord.
import { isTextEntry } from "../tabKeys";

export type KeyScope = "grid" | "shell" | "tabs";

/**
 * One key press. Name the key by exactly one of `code` (the physical key: digits, punctuation, and Mac Option chords,
 * where Option changes the character) or `key` (the character or named key: letters, so AZERTY's Ctrl+Z works).
 * `mod` is Ctrl on Windows and Linux and Cmd on macOS; `ctrl` is the Control key itself. Modifiers not set must be up.
 */
export interface Chord {
  code?: string;
  key?: string;
  mod?: boolean;
  ctrl?: boolean;
  alt?: boolean;
  shift?: boolean;
}

export interface KeyBinding {
  id: string;
  scope: KeyScope;
  win: Chord[];
  mac: Chord[];
  label: string;
}

const both = (chords: Chord[]) => ({ win: chords, mac: chords });
const modKey = (key: string, shift = false): Chord => (shift ? { key, mod: true, shift } : { key, mod: true });

const NUMBER_FORMATS = [
  ["number", "Number format"],
  ["time", "Time format"],
  ["date", "Date format"],
  ["currency", "Currency format"],
  ["percent", "Percent format"],
  ["scientific", "Scientific format"],
] as const;

const MENUS = [
  ["file", "F"],
  ["edit", "E"],
  ["view", "V"],
  ["insert", "I"],
  ["format", "O"],
  ["data", "D"],
  ["help", "H"],
] as const;

const EDGES = [
  ["up", "ArrowUp"],
  ["down", "ArrowDown"],
  ["left", "ArrowLeft"],
  ["right", "ArrowRight"],
] as const;

/**
 * Not taken, on purpose: Ctrl/Cmd+W, T and N (browsers keep them), Ctrl/Cmd+F (the browser's find must work),
 * Ctrl+PageDown/PageUp (the browser's tab switch), plain Alt+letter (the browser's menu) and single letters.
 */
export const KEYMAP: readonly KeyBinding[] = [
  { id: "edit.undo", scope: "grid", label: "Undo", ...both([modKey("z")]) },
  { id: "edit.redo", scope: "grid", label: "Redo", win: [modKey("y"), modKey("z", true)], mac: [modKey("z", true)] },
  { id: "edit.copy", scope: "grid", label: "Copy", ...both([modKey("c")]) },
  { id: "edit.cut", scope: "grid", label: "Cut", ...both([modKey("x")]) },
  { id: "edit.paste", scope: "grid", label: "Paste", ...both([modKey("v")]) },
  { id: "edit.paste-values", scope: "grid", label: "Paste values only", ...both([modKey("v", true)]) },
  { id: "format.bold", scope: "grid", label: "Bold", ...both([modKey("b")]) },
  { id: "format.italic", scope: "grid", label: "Italic", ...both([modKey("i")]) },
  { id: "format.underline", scope: "grid", label: "Underline", ...both([modKey("u")]) },
  // Cmd+Shift+3, 4 and 5 are macOS screenshots: the Mac keys use Control. Shifted digits differ by layout ("!", "1"),
  // so the digit is read from `code`.
  ...NUMBER_FORMATS.map(([name, label], i): KeyBinding => ({
    id: `format.num.${name}`,
    scope: "grid",
    label,
    win: [{ code: `Digit${i + 1}`, mod: true, shift: true }],
    mac: [{ code: `Digit${i + 1}`, ctrl: true, shift: true }],
  })),
  { id: "format.clear", scope: "grid", label: "Clear formatting", ...both([{ code: "Backslash", mod: true }]) },
  { id: "edit.fill-down", scope: "grid", label: "Fill down", ...both([modKey("d")]) },
  { id: "edit.fill-right", scope: "grid", label: "Fill right", ...both([modKey("r")]) },
  // macOS Ctrl+arrow switches desktops, so the Mac edge is Cmd+arrow (mod).
  ...EDGES.map(([dir, key]): KeyBinding => ({ id: `grid.edge-${dir}`, scope: "grid", label: `Go to the data's ${dir} edge`, ...both([{ key, mod: true }]) })),
  // Ctrl+Shift+PageDown and PageUp, as in Google Sheets, stay for the browsers that pass them on (plain Ctrl+PageDown
  // is the browser's own tab switch and is not taken).
  { id: "tabs.next", scope: "tabs", label: "Next sheet", ...both([{ key: "ArrowDown", alt: true }, { key: "PageDown", ctrl: true, shift: true }]) },
  { id: "tabs.prev", scope: "tabs", label: "Previous sheet", ...both([{ key: "ArrowUp", alt: true }, { key: "PageUp", ctrl: true, shift: true }]) },
  // Windows Alt+Shift+letter; Mac Ctrl+Option+letter, read from `code` because Option changes the character.
  ...MENUS.map(([menu, letter]): KeyBinding => ({
    id: `menu.${menu}`,
    scope: "shell",
    label: `Open the ${menu[0]!.toUpperCase()}${menu.slice(1)} menu`,
    win: [{ key: letter, alt: true, shift: true }],
    mac: [{ code: `Key${letter}`, ctrl: true, alt: true }],
  })),
  {
    id: "grid.context-menu",
    scope: "grid",
    label: "Open the context menu",
    win: [{ key: "F10", shift: true }, { key: "ContextMenu" }],
    mac: [{ key: "F10", shift: true }],
  },
  { id: "help.shortcuts", scope: "shell", label: "Keyboard shortcuts", ...both([{ code: "Slash", mod: true }]) },
  // F6 cycles the regions (shell/regions.ts); inside the cell editor or the formula bar it is held so no text is lost.
  { id: "shell.region-next", scope: "shell", label: "Next region", ...both([{ key: "F6" }]) },
  { id: "shell.region-prev", scope: "shell", label: "Previous region", ...both([{ key: "F6", shift: true }]) },
  { id: "grid.edit-cell", scope: "grid", label: "Edit the cell", ...both([{ key: "F2" }, { key: "Enter" }]) },
  { id: "edit.delete", scope: "grid", label: "Delete values", ...both([{ key: "Delete" }]) },
  // Windows and Linux Ctrl+Alt+M (allowed past the AltGr guard only as the plain letter); Mac Cmd+Option+M, read from
  // `code` because Option+M types "µ".
  {
    id: "comment.add",
    scope: "grid",
    label: "Add comment",
    win: [{ key: "m", mod: true, alt: true }],
    mac: [{ code: "KeyM", mod: true, alt: true }],
  },
];

/** True on macOS and iOS, where `mod` is Cmd. Read at each call, so a test can switch platform. */
export function isMacPlatform(): boolean {
  if (typeof navigator === "undefined") return false;
  const data = (navigator as Navigator & { userAgentData?: { platform?: string } }).userAgentData;
  return /^(mac|iphone|ipad|ipod)/i.test(data?.platform ?? navigator.platform ?? "");
}

/** The fields of a Glide grid key event this file reads. */
export interface GridKeyLike {
  key: string;
  ctrlKey: boolean;
  metaKey: boolean;
  shiftKey: boolean;
  altKey: boolean;
  rawEvent?: { nativeEvent: KeyboardEvent };
}

/**
 * A Glide key event's browser event, which carries `code`, the composition state and AltGr. The grid API's emit()
 * calls the handler with no browser event: a stand-in is built from its fields.
 */
export function browserKey(event: GridKeyLike): KeyboardEvent {
  return (
    event.rawEvent?.nativeEvent ??
    new KeyboardEvent("keydown", { key: event.key, ctrlKey: event.ctrlKey, metaKey: event.metaKey, shiftKey: event.shiftKey, altKey: event.altKey })
  );
}

/** Actions whose key press must reach the browser unprevented, so it still fires `copy`, `cut` and `paste`. */
export const NATIVE: ReadonlySet<string> = new Set(["edit.copy", "edit.cut", "edit.paste", "edit.paste-values"]);

const BY_ID = new Map(KEYMAP.map(b => [b.id, b]));

function chordMatches(event: KeyboardEvent, chord: Chord, mac: boolean): boolean {
  const wantCtrl = mac ? chord.ctrl === true : chord.ctrl === true || chord.mod === true;
  const wantMeta = mac && chord.mod === true;
  if (event.ctrlKey !== wantCtrl || event.metaKey !== wantMeta) return false;
  if (event.altKey !== (chord.alt === true) || event.shiftKey !== (chord.shift === true)) return false;
  if (chord.code !== undefined) return event.code === chord.code;
  if (chord.key === undefined) return false;
  return chord.key.length === 1 ? event.key.toLowerCase() === chord.key.toLowerCase() : event.key === chord.key;
}

/** The browser names AltGr: it types a character, on every platform. */
function altGraphNamed(event: KeyboardEvent): boolean {
  return typeof event.getModifierState === "function" && event.getModifierState("AltGraph");
}

/**
 * Windows reports AltGr as Ctrl+Alt, and not every browser names it. So a Windows Ctrl+Alt press only matches a chord
 * that itself asks for Ctrl+Alt and a letter, and only when the key is that plain letter (AltGr+M gives "µ" or "ł").
 */
export function ctrlAltAllowed(event: KeyboardEvent, chord: Chord): boolean {
  const asksCtrlAlt = (chord.mod === true || chord.ctrl === true) && chord.alt === true;
  const letter = chord.key !== undefined && /^[a-z]$/i.test(chord.key) ? chord.key.toLowerCase() : undefined;
  return asksCtrlAlt && letter !== undefined && event.key.toLowerCase() === letter;
}

/**
 * The action a key press asks for in `scope`, or null. Never while an input method composes, for AltGr (see
 * `ctrlAltAllowed` for the one Windows Ctrl+Alt exception), or while a
 * text field, text area, select or editable element (the formula editor) has the key.
 */
export function match(event: KeyboardEvent, scope: KeyScope, mac: boolean): string | null {
  if (event.isComposing || event.keyCode === 229) return null;
  if (altGraphNamed(event)) return null;
  if (isTextEntry(event.target)) return null;
  const windowsCtrlAlt = !mac && event.ctrlKey && event.altKey;
  for (const binding of KEYMAP) {
    if (binding.scope !== scope) continue;
    const chords = mac ? binding.mac : binding.win;
    if (chords.some(c => chordMatches(event, c, mac) && (!windowsCtrlAlt || ctrlAltAllowed(event, c)))) return binding.id;
  }
  return null;
}

/**
 * True when a key press is one of the chords of action `id`, wherever focus is: unlike `match`, a text field may have
 * the key. Still never while an input method composes or for AltGr. F6 uses it to leave (or hold) an editor.
 */
export function pressed(event: KeyboardEvent, id: string, mac: boolean): boolean {
  if (event.isComposing || event.keyCode === 229 || altGraphNamed(event)) return false;
  const binding = BY_ID.get(id);
  if (binding === undefined) return false;
  const windowsCtrlAlt = !mac && event.ctrlKey && event.altKey;
  return (mac ? binding.mac : binding.win).some(c => chordMatches(event, c, mac) && (!windowsCtrlAlt || ctrlAltAllowed(event, c)));
}

const KEY_NAMES: Record<string, string> = { ArrowUp: "↑", ArrowDown: "↓", ArrowLeft: "←", ArrowRight: "→", ContextMenu: "Menu", Backslash: "\\", Slash: "/", PageDown: "PgDn", PageUp: "PgUp" };
const ARIA_NAMES: Record<string, string> = { Backslash: "\\", Slash: "/" };

function keyName(chord: Chord, names: Record<string, string>): string {
  const raw = chord.code ?? chord.key ?? "";
  const named = names[raw];
  if (named !== undefined) return named;
  const physical = /^(?:Key|Digit)(.)$/.exec(raw);
  if (physical !== null) return physical[1]!;
  return raw.length === 1 ? raw.toUpperCase() : raw;
}

function winText(chord: Chord): string {
  const parts: string[] = [];
  if (chord.ctrl === true || chord.mod === true) parts.push("Ctrl");
  if (chord.alt === true) parts.push("Alt");
  if (chord.shift === true) parts.push("Shift");
  parts.push(keyName(chord, KEY_NAMES));
  return parts.join("+");
}

/** Apple's order: Control, Option, Shift, Command. */
function macText(chord: Chord): string {
  return `${chord.ctrl === true ? "⌃" : ""}${chord.alt === true ? "⌥" : ""}${chord.shift === true ? "⇧" : ""}${chord.mod === true ? "⌘" : ""}${keyName(chord, KEY_NAMES)}`;
}

function ariaText(chord: Chord, mac: boolean): string {
  const parts: string[] = [];
  if (chord.ctrl === true || (chord.mod === true && !mac)) parts.push("Control");
  if (chord.mod === true && mac) parts.push("Meta");
  if (chord.alt === true) parts.push("Alt");
  if (chord.shift === true) parts.push("Shift");
  parts.push(keyName(chord, ARIA_NAMES));
  return parts.join("+");
}

/** The first chord of an action as people read it: "Ctrl+B" on Windows and Linux, "⌘B" on macOS. */
export function shortcutText(id: string, mac: boolean): string | undefined {
  const binding = BY_ID.get(id);
  const chord = binding === undefined ? undefined : (mac ? binding.mac : binding.win)[0];
  if (chord === undefined) return undefined;
  return mac ? macText(chord) : winText(chord);
}

/** Every chord of an action as people read it, the first one first ("Ctrl+Y", "Ctrl+Shift+Z"). */
export function shortcutTexts(id: string, mac: boolean): string[] {
  const binding = BY_ID.get(id);
  if (binding === undefined) return [];
  return (mac ? binding.mac : binding.win).map(c => (mac ? macText(c) : winText(c)));
}

/** Every chord of an action as an `aria-keyshortcuts` value: "Control+B", "Control+Y Control+Shift+Z". */
export function ariaKeys(id: string, mac: boolean): string | undefined {
  const binding = BY_ID.get(id);
  if (binding === undefined) return undefined;
  return (mac ? binding.mac : binding.win).map(c => ariaText(c, mac)).join(" ");
}
