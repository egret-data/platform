import { isMacPlatform, pressed } from "./keymap";
import { GRID_TEST_ID } from "./panels";

/**
 * The parts of the workbook screen F6 moves between, in order. Shift+F6 goes back. A region that is not on screen (a
 * closed side panel, a chart tab's missing name box, a hidden toolbar) is skipped. From the last region F6 (and from
 * the first, Shift+F6) is left to the browser, which moves on to its own address bar: the page is never a trap.
 */
export const REGION_ORDER = ["menubar", "toolbar", "namebox", "grid", "sidepanel", "tabs"] as const;
export type RegionName = (typeof REGION_ORDER)[number];

const FORMULA_BAR = '[data-name="formula-bar"], [data-name="sheet-formula-bar"]';

const SELECTORS: Record<RegionName, string> = {
  menubar: '[role="menubar"][aria-label="Workbook menu"]',
  toolbar: '[role="toolbar"][aria-label="Formatting"]',
  namebox: FORMULA_BAR,
  grid: `[data-testid="${GRID_TEST_ID}"]`,
  sidepanel: '[data-name="side-panel"]',
  tabs: '[role="tablist"][aria-label="Workbook tabs"]',
};

// The formula bar sits inside the grid area on a sheet tab, so it is looked up before the grid.
const SPECIFIC_FIRST: readonly RegionName[] = ["namebox", "sidepanel", "tabs", "menubar", "toolbar", "grid"];

const TABBABLE = 'button, [href], input, select, textarea, [tabindex]:not([tabindex="-1"])';

/** On screen: not hidden by an attribute, and (where the browser can tell) laid out and visible. */
function shown(el: Element): boolean {
  if (el.closest('[hidden], [inert], [aria-hidden="true"]') !== null) return false;
  const check = (el as Element & { checkVisibility?: (o?: object) => boolean }).checkVisibility;
  return typeof check === "function" ? check.call(el, { visibilityProperty: true }) : true;
}

function usable(el: HTMLElement): boolean {
  return shown(el) && !(el as HTMLButtonElement).disabled;
}

/** The region holding `node`, or null when it is in none of them (the workbook name, the page around the shell). */
export function regionOf(node: Node | null): RegionName | null {
  const el = node instanceof Element ? node : (node?.parentElement ?? null);
  if (el === null) return null;
  for (const name of SPECIFIC_FIRST) if (el.closest(SELECTORS[name]) !== null) return name;
  return null;
}

function first(root: ParentNode, selector: string): HTMLElement | null {
  return Array.from(root.querySelectorAll<HTMLElement>(selector)).find(usable) ?? null;
}

/** Where focus lands in a region: its own tab stop (the roving item, the name box, the active tab), or null when none. */
function target(name: RegionName, root: ParentNode): HTMLElement | null {
  const region = Array.from(root.querySelectorAll<HTMLElement>(SELECTORS[name])).find(shown);
  if (region === undefined) return null;
  switch (name) {
    case "menubar":
      return first(region, '[role="menuitem"][tabindex="0"]') ?? first(region, '[role="menuitem"]');
    case "toolbar":
      return first(region, '[data-toolbar-item][tabindex="0"]') ?? first(region, "[data-toolbar-item]");
    case "namebox":
      return first(region, '[data-name="sheet-cell-address"]');
    case "grid":
      // Anything focusable in the grid area that is not the formula bar drawn inside it, else the area itself.
      return Array.from(region.querySelectorAll<HTMLElement>(TABBABLE)).find(el => usable(el) && el.closest(FORMULA_BAR) === null) ?? region;
    case "sidepanel":
      return Array.from(region.querySelectorAll<HTMLElement>(TABBABLE)).find(el => usable(el) && el.getAttribute("role") !== "separator") ?? null;
    case "tabs":
      return first(region, '[role="tab"][aria-selected="true"]') ?? first(region, '[role="tab"]');
  }
}

/** Focus on the menu bar's own tab stop (the menu last used), for a dialog opened from a menu; false when there is none. */
export function focusMenuBar(root: ParentNode = document): boolean {
  const el = target("menubar", root);
  el?.focus();
  return el !== null;
}

export interface StepOptions {
  root?: ParentNode;
  /** The shell's own way to focus the grid (it keeps the active cell); true when it did. */
  focusGrid?: () => boolean;
  mac?: boolean;
}

/** An editor whose half-typed text F6 must not drop or commit: the cell editor and the formula bar's editor. */
function inEditor(el: Element): boolean {
  if (el.closest('[data-name="cell-editor"]') !== null) return true;
  return el.closest(FORMULA_BAR) !== null && el.tagName === "TEXTAREA";
}

/**
 * F6 and Shift+F6 from the shell's window listener. True when the shell took the key (and prevented it): focus moved
 * to the next region on screen, or the key was held inside an editor. False leaves the key to the browser.
 */
export function stepRegion(event: KeyboardEvent, { root = document, focusGrid, mac = isMacPlatform() }: StepOptions = {}): boolean {
  if (event.defaultPrevented) return false;
  const step = pressed(event, "shell.region-next", mac) ? 1 : pressed(event, "shell.region-prev", mac) ? -1 : 0;
  if (step === 0) return false;
  const from = event.target instanceof Element ? event.target : null;
  // A dialog keeps its own focus; F6 there is the browser's.
  if (from?.closest('[role="dialog"], [role="alertdialog"]')) return false;
  // Inside an editor the key is held: Enter commits, Esc cancels, then F6 moves on. Nothing is lost by surprise.
  if (from !== null && inEditor(from)) {
    event.preventDefault();
    return true;
  }
  // An open menu's items are drawn in a portal: they count as the menu bar.
  const at = from?.closest('[role="menu"]') ? "menubar" : regionOf(from);
  const order = step > 0 ? REGION_ORDER : [...REGION_ORDER].reverse();
  const start = at === null ? 0 : order.indexOf(at) + 1;
  for (const name of order.slice(start)) {
    const el = target(name, root);
    if (el === null) continue;
    event.preventDefault();
    if (name !== "grid" || focusGrid?.() !== true) el.focus();
    return true;
  }
  return false;
}
