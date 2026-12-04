/** The Studio's keyboard commands (spec §7). `mod` is Cmd on macOS and Ctrl elsewhere. */
export type StudioShortcut = "save" | "preview" | "compile";

export interface KeyLike {
  key: string;
  metaKey: boolean;
  ctrlKey: boolean;
  shiftKey: boolean;
  altKey: boolean;
}

/**
 * Cmd/Ctrl-S saves, Cmd/Ctrl-Enter previews, Cmd/Ctrl-Shift-Enter compiles.
 * Either modifier counts, on any platform: a user on a Mac with a PC keyboard
 * still gets the shortcut. Alt combinations are left to the browser.
 */
export function shortcutFor(e: KeyLike): StudioShortcut | null {
  if (!(e.metaKey || e.ctrlKey) || e.altKey) return null;
  const key = e.key.toLowerCase();
  if (key === "s" && !e.shiftKey) return "save";
  if (key === "enter") return e.shiftKey ? "compile" : "preview";
  return null;
}
