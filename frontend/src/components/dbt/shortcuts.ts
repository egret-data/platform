/** The Studio's keyboard commands (spec §7). `mod` is Cmd on macOS and Ctrl elsewhere. */
export type StudioShortcut = "save" | "preview" | "compile" | "format";

export interface KeyLike {
  key: string;
  metaKey: boolean;
  ctrlKey: boolean;
  shiftKey: boolean;
  altKey: boolean;
  /** Physical key: on a Mac, Alt-F types "ƒ", so the letter alone cannot tell. */
  code?: string;
}

/**
 * Cmd/Ctrl-S saves, Cmd/Ctrl-Enter previews, Cmd/Ctrl-Shift-Enter compiles.
 * Either modifier counts, on any platform: a user on a Mac with a PC keyboard
 * still gets the shortcut. Shift-Alt-F formats (the editor's usual "format document" key).
 * Other Alt combinations are left to the browser.
 */
export function shortcutFor(e: KeyLike): StudioShortcut | null {
  if (e.altKey && e.shiftKey && !e.metaKey && !e.ctrlKey && (e.code === "KeyF" || e.key.toLowerCase() === "f")) return "format";
  if (!(e.metaKey || e.ctrlKey) || e.altKey) return null;
  const key = e.key.toLowerCase();
  if (key === "s" && !e.shiftKey) return "save";
  if (key === "enter") return e.shiftKey ? "compile" : "preview";
  return null;
}
