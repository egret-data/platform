import { useEffect, useRef, useState } from "react";

/** localStorage key of the Plan keyboard shortcuts preference (`"on"` by default, `"off"` disables). */
export const PLAN_SHORTCUTS_KEY = "egret:plan-shortcuts";
const CHANGE_EVENT = "egret:plan-shortcuts-change";

/** Whether the Plan single-key shortcuts are switched on (the default). */
export function readPlanShortcuts(): boolean {
  try {
    return globalThis.localStorage?.getItem(PLAN_SHORTCUTS_KEY) !== "off";
  } catch {
    return true;
  }
}

/** Switch the shortcuts on or off for this browser and tell every mounted hook. */
export function writePlanShortcuts(enabled: boolean): void {
  try {
    globalThis.localStorage?.setItem(PLAN_SHORTCUTS_KEY, enabled ? "on" : "off");
  } catch {
    /* blocked storage: the preference just does not persist */
  }
  if (typeof window !== "undefined") window.dispatchEvent(new Event(CHANGE_EVENT));
}

/** The shortcuts preference as state (for the user menu switch and the hook). */
export function usePlanShortcutsPreference(): [boolean, (enabled: boolean) => void] {
  const [enabled, setEnabled] = useState(readPlanShortcuts);
  useEffect(() => {
    const sync = () => setEnabled(readPlanShortcuts());
    window.addEventListener(CHANGE_EVENT, sync);
    window.addEventListener("storage", sync);
    return () => {
      window.removeEventListener(CHANGE_EVENT, sync);
      window.removeEventListener("storage", sync);
    };
  }, []);
  return [enabled, writePlanShortcuts];
}

const FIELD_OR_MENU =
  "input, textarea, select, [contenteditable=''], [contenteditable='true'], [role='textbox'], [role='combobox'], [role='searchbox'], [role='dialog'], [role='alertdialog'], [role='menu'], [role='menubar'], [role='listbox'], [data-radix-popper-content-wrapper]";

function blockedBy(node: EventTarget | null): boolean {
  const el =
    node instanceof HTMLElement
      ? node
      : node === document
        ? document.body
        : null;
  return Boolean(el?.closest(FIELD_OR_MENU));
}

function modalOrMenuOpen(): boolean {
  return Boolean(document.querySelector("[role='dialog'], [role='alertdialog'], [role='menu']"));
}

export interface PlanShortcutHandlers {
  /** `c`: open New issue. Absent when the reader may not write. */
  newIssue?: () => void;
  /** `/`: focus the search box. Absent where the page has none. */
  search?: () => void;
}

/**
 * The Plan single-key shortcuts of spec 11: `c` opens New issue and `/` focuses the search box.
 * They do nothing while a field, menu or dialog has the focus, with Ctrl/Cmd/Alt, during an IME
 * composition or on key repeat, and can be switched off (WCAG 2.1.4). Only the Plan pages mount
 * this hook, so nothing listens on the other pages.
 */
export function usePlanShortcuts(handlers: PlanShortcutHandlers): void {
  const [enabled] = usePlanShortcutsPreference();
  const handlersRef = useRef(handlers);
  handlersRef.current = handlers;

  useEffect(() => {
    if (!enabled) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.repeat) return;
      if (event.ctrlKey || event.metaKey || event.altKey) return;
      if (event.isComposing || event.keyCode === 229) return;
      const target = event.target instanceof HTMLElement ? event.target : null;
      if (blockedBy(target) || blockedBy(document.activeElement) || modalOrMenuOpen()) return;
      if (event.key === "c" && handlersRef.current.newIssue) {
        event.preventDefault();
        handlersRef.current.newIssue();
      } else if (event.key === "/" && handlersRef.current.search) {
        event.preventDefault();
        handlersRef.current.search();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [enabled]);
}
