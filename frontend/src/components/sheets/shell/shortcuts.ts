import { isTextEntry } from "../tabKeys";
import { availability, buildActions, type ShellAction, type ShellContext } from "./menuModel";

/** The rows of the Keyboard shortcuts dialog: one per action that shows a shortcut. */
export const SHORTCUT_TABLE: { id: string; label: string; keys: string }[] = buildActions()
  .filter(a => a.shortcut !== undefined)
  .map(a => ({ id: a.id, label: a.label, keys: a.shortcut! }));

/**
 * Runs the bound action a key press asks for, when it may: not while a text field, text area or editable element
 * has the key, not when something already handled it, and not for a viewer. Returns whether it ran.
 */
export function runShortcut(event: KeyboardEvent, actions: readonly ShellAction[], ctx: ShellContext): boolean {
  if (event.defaultPrevented || isTextEntry(event.target)) return false;
  if (!(event.ctrlKey || event.metaKey) || event.altKey || event.shiftKey) return false;
  const action = actions.find(a => a.bind === true && a.code === event.code);
  if (action === undefined || availability(action, ctx) !== null) return false;
  event.preventDefault();
  action.run(ctx);
  return true;
}
