import { isMacPlatform, KEYMAP, match, shortcutTexts } from "./keymap";
import { availability, type ShellAction, type ShellContext } from "./menuModel";
import { overlayOpen } from "./overlay";

/**
 * Keys in the map that do nothing in this build, so neither the shortcuts dialog nor a menu may show them:
 * comments arrive with S5.
 */
export const NOT_BOUND: ReadonlySet<string> = new Set(["comment.add"]);

/** The rows of the Keyboard shortcuts dialog: every chord of the keymap that does something, in the map's order. */
export function shortcutRows(mac: boolean): { id: string; label: string; keys: string[] }[] {
  return KEYMAP.filter(b => !NOT_BOUND.has(b.id)).map(b => ({ id: b.id, label: b.label, keys: shortcutTexts(b.id, mac) }));
}

/**
 * Runs the bound action a key press asks for, when it may: not while a text field, text area or editable element
 * has the key (the keymap's `match` refuses those, an input method's composition and AltGr), not when something
 * already handled it, not while a dialog, menu or popover is open, and not when the action is off (a viewer's Ctrl+B
 * changes nothing). Returns whether it ran.
 */
export function runShortcut(event: KeyboardEvent, actions: readonly ShellAction[], ctx: ShellContext, mac = isMacPlatform()): boolean {
  if (event.defaultPrevented) return false;
  const id = match(event, "shell", mac) ?? match(event, "grid", mac);
  if (id === null || overlayOpen()) return false;
  const action = actions.find(a => a.bind === true && a.id === id);
  if (action === undefined || availability(action, ctx) !== null) return false;
  event.preventDefault();
  action.run(ctx);
  return true;
}
