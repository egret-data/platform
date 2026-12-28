import { isMacPlatform, KEYMAP, match, shortcutTexts } from "./keymap";
import { availability, type ShellAction, type ShellContext } from "./menuModel";
import { overlayOpen } from "./overlay";

/**
 * The rows of the Keyboard shortcuts dialog: every chord of the keymap that does something, in the map's order.
 * `comments`: this person can comment here; without it "Add comment" does nothing and is not listed.
 */
export function shortcutRows(mac: boolean, comments = false): { id: string; label: string; keys: string[] }[] {
  return KEYMAP.filter(b => comments || b.id !== "comment.add").map(b => ({ id: b.id, label: b.label, keys: shortcutTexts(b.id, mac) }));
}

/** The keys of a selected chart, which are its own (`ChartObject`, `useChartNudge`): the grid's do not reach it. */
export function chartShortcutRows(mac: boolean): { label: string; keys: string[] }[] {
  const shift = mac ? "⇧" : "Shift+";
  const arrows = ["↑", "↓", "←", "→"];
  return [
    { label: "Move by one cell", keys: arrows },
    { label: "Resize by one cell", keys: arrows.map(a => `${shift}${a}`) },
    { label: "Next chart", keys: ["Tab"] },
    { label: "Previous chart", keys: [`${shift}Tab`] },
    { label: "Edit the chart", keys: ["Enter"] },
    { label: "Back to the cells", keys: ["Esc"] },
    { label: "Duplicate the chart", keys: [mac ? "⌘D" : "Ctrl+D"] },
    { label: "Delete the chart", keys: ["Delete"] },
    { label: "Open the chart's menu", keys: mac ? ["⇧F10"] : ["Shift+F10", "Menu"] },
  ];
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

/**
 * "Add comment" (the keymap's `comment.add`) is not a menu action: the screen runs it while this person can comment.
 * It has the same guards as `runShortcut`. Returns whether it ran.
 */
export function runCommentShortcut(event: KeyboardEvent, run: () => void, mac = isMacPlatform()): boolean {
  if (event.defaultPrevented || match(event, "grid", mac) !== "comment.add" || overlayOpen()) return false;
  event.preventDefault();
  run();
  return true;
}
