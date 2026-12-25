const OPEN = ':not([data-state="closed"])';
const OVERLAYS = ["dialog", "alertdialog", "menu"].map(role => `[role="${role}"]${OPEN}`).concat('[role="listbox"][data-state="open"]').join(", ");

/**
 * True while a dialog, a menu, a popover (Radix gives it the dialog role) or a select's list is open: the keys are its
 * own, and a shortcut would change cells behind it. One that is only fading out does not count.
 */
export function overlayOpen(): boolean {
  return document.querySelector(OVERLAYS) !== null;
}
