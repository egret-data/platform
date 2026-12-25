import { isMacPlatform, match } from "./shell/keymap";

/**
 * +1 for the next tab, -1 for the previous one, 0 for any other key: the keymap's tabs.next and tabs.prev (Alt+Down
 * and Alt+Up, or Ctrl+Shift+PgDn and PgUp). Plain Ctrl+PgDn and PgUp are the browser's own tab switch.
 */
export function tabStep(event: KeyboardEvent, mac = isMacPlatform()): -1 | 0 | 1 {
  const id = match(event, "tabs", mac);
  return id === "tabs.next" ? 1 : id === "tabs.prev" ? -1 : 0;
}

/** True where keys type text (an input, text area, select or editable content), so tab keys must leave them alone. */
export function isTextEntry(target: EventTarget | null): boolean {
  if (!(target instanceof Element)) return false;
  return target.closest('input, textarea, select, [contenteditable]:not([contenteditable="false"])') !== null;
}
