/** The keys that move between workbook tabs, as spreadsheets have them. */
export interface TabStepKey {
  key: string;
  ctrlKey: boolean;
  altKey: boolean;
  metaKey: boolean;
}

/**
 * +1 for the next tab (Ctrl+PgDn, Alt+Down), -1 for the previous one (Ctrl+PgUp, Alt+Up), 0 for any other key.
 * Shift may be held with Ctrl+PgDn/PgUp: Chrome keeps plain Ctrl+PgDn for its own tabs.
 */
export function tabStep(event: TabStepKey): -1 | 0 | 1 {
  if (event.metaKey) return 0;
  const ctrlOnly = event.ctrlKey && !event.altKey;
  const altOnly = event.altKey && !event.ctrlKey;
  if ((ctrlOnly && event.key === "PageDown") || (altOnly && event.key === "ArrowDown")) return 1;
  if ((ctrlOnly && event.key === "PageUp") || (altOnly && event.key === "ArrowUp")) return -1;
  return 0;
}

/** True where keys type text (an input, text area, select or editable content), so tab keys must leave them alone. */
export function isTextEntry(target: EventTarget | null): boolean {
  if (!(target instanceof Element)) return false;
  return target.closest('input, textarea, select, [contenteditable]:not([contenteditable="false"])') !== null;
}
