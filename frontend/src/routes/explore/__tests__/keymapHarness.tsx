import { act, createEvent, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { MemoryRouter, Route, Routes } from "react-router-dom";
import { afterEach, beforeEach, expect, vi } from "vitest";
import { AuthContext } from "@/auth/useAuth";
import { ThemeProvider } from "@/components/theme-provider";
import { TooltipProvider } from "@/components/ui/tooltip";
import { FakeSheetsServer, WORKBOOK, WS } from "@/components/sheets/grid/__tests__/fakeSheetsServer";
import { KEYMAP, type Chord } from "@/components/sheets/shell/keymap";
import { regionOf } from "@/components/sheets/shell/regions";
import SheetView from "../SheetView";

// G6 T8 step 4: the harness that presses one chord of the keyboard map on the real workbook screen (a sheet tab, its
// grid focused) and says what it did. SheetView.keymap.*.test.tsx hold the expected answers per platform.

/** The permissions the screen sees; each test file mocks `useWorkspaceFeatures` to read this. */
export const perms = { current: new Set<string>() };

export let server: FakeSheetsServer;

export function renderScreen() {
  server.installFetch(vi.stubGlobal);
  return render(
    <AuthContext.Provider value={{ me: { user_id: "u1", email: "me@example.com", platform_roles: [], permissions: [] }, isLoading: false }}>
      <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
        <ThemeProvider defaultTheme="light">
          <TooltipProvider>
            <MemoryRouter initialEntries={[`/explore/${WS}/sheets/${WORKBOOK}`]}>
              <Routes>
                <Route path="/explore/:workspace/sheets/:id" element={<SheetView />} />
              </Routes>
            </MemoryRouter>
          </TooltipProvider>
        </ThemeProvider>
      </QueryClientProvider>
    </AuthContext.Provider>,
  );
}

/** What a US layout reports for a physical key, so `key` and `code` agree as a real browser's would. */
const SHIFTED_DIGITS = ["!", "@", "#", "$", "%", "^"];
export function eventFor(chord: Chord, mac: boolean) {
  const ctrlKey = mac ? chord.ctrl === true : chord.ctrl === true || chord.mod === true;
  const metaKey = mac && chord.mod === true;
  const altKey = chord.alt === true;
  const shiftKey = chord.shift === true;
  let key: string;
  let code: string;
  if (chord.code !== undefined) {
    code = chord.code;
    const digit = /^Digit(\d)$/.exec(code);
    const letter = /^Key([A-Z])$/.exec(code);
    if (digit !== null) key = shiftKey ? SHIFTED_DIGITS[Number(digit[1]) - 1]! : digit[1]!;
    else if (letter !== null) key = mac && altKey ? "µ" : shiftKey ? letter[1]! : letter[1]!.toLowerCase();
    else key = code === "Backslash" ? "\\" : code === "Slash" ? "/" : code;
  } else {
    const raw = chord.key!;
    key = raw.length === 1 ? (shiftKey ? raw.toUpperCase() : raw.toLowerCase()) : raw;
    code = raw.length === 1 ? `Key${raw.toUpperCase()}` : raw;
  }
  return { key, code, ctrlKey, metaKey, altKey, shiftKey };
}

function fakeClipboard(text = "", html?: string) {
  const data = new Map<string, string>(html === undefined ? [["text/plain", text]] : [["text/plain", text], ["text/html", html]]);
  return { getData: (t: string) => data.get(t) ?? "", setData: (t: string, v: string) => void data.set(t, v), types: [...data.keys()], data };
}

const canvas = () => document.querySelector<HTMLElement>("canvas[data-testid='data-grid-canvas']");
export const opsSent = () => server.sheetOps.flatMap(o => (o.body as { ops: unknown[] }).ops);
const activeTab = () => screen.getAllByRole("tab", { hidden: true }).find(t => t.getAttribute("aria-selected") === "true")?.textContent ?? "";
const nameBox = () => (screen.getByRole("textbox", { name: "Name box", hidden: true }) as HTMLInputElement).value;

/** Opens the screen on the "Plan" sheet tab (between "Before" and the data tab) and selects A1:B2 by keyboard. */
export async function openPlan() {
  const doc = server.workbook.doc;
  server.workbook = {
    ...server.workbook,
    doc: {
      ...doc,
      active_tab: "t9",
      tabs: [{ key: "t8", name: "Before", kind: "sheet", content: "c-before" }, { key: "t9", name: "Plan", kind: "sheet", content: "c-plan" }, ...doc.tabs!],
    },
  };
  server.sheetOpsInverse = [{ op: "clear", range: { r0: 0, c0: 0, r1: 0, c1: 0 }, what: "contents" }];
  renderScreen();
  const grid = await waitFor(() => {
    const el = canvas();
    expect(el).not.toBeNull();
    return el!;
  });
  act(() => grid.focus());
  fireEvent.keyDown(grid, { key: "ArrowDown", code: "ArrowDown", shiftKey: true });
  fireEvent.keyDown(grid, { key: "ArrowRight", code: "ArrowRight", shiftKey: true });
  await waitFor(() => expect(nameBox()).toBe("A1:B2"));
  return grid;
}

export interface PressOptions {
  /** Where the key lands: the grid (default), the open cell editor, the formula bar or the name box. */
  target?: "grid" | "editor" | "formula-bar" | "name-box";
  /** Added to the event: `isComposing`, `keyCode` 229, a different `key` (AltGr's "µ"). */
  init?: Record<string, unknown>;
  /** AltGr named by the browser: `getModifierState("AltGraph")` is true. */
  altGraph?: boolean;
}

async function targetFor(grid: HTMLElement, target: PressOptions["target"]): Promise<HTMLElement> {
  if (target === "editor") {
    fireEvent.keyDown(grid, { key: "q", code: "KeyQ" });
    const box = await screen.findByRole("textbox", { name: "Formula" });
    await waitFor(() => expect(box).toHaveFocus());
    return box;
  }
  if (target === "formula-bar" || target === "name-box") {
    const box = screen.getByRole("textbox", { name: target === "name-box" ? "Name box" : "Formula bar" });
    act(() => box.focus());
    return box;
  }
  return grid;
}

/** Presses one chord on the focused grid (or another target) and says what it did, in a few words. */
export async function pressAndRecord(chord: Chord, mac: boolean, id: string, options: PressOptions = {}): Promise<string> {
  const grid = await openPlan();
  // An undo needs a step: one typed value first.
  if (id === "edit.undo" || id === "edit.redo") {
    fireEvent.keyDown(grid, { key: "x", code: "KeyX" });
    const box = await screen.findByRole("textbox", { name: "Formula" });
    fireEvent.keyDown(box, { key: "Enter", code: "Enter" });
    await waitFor(() => expect(opsSent()).toHaveLength(1));
    act(() => grid.focus());
    if (id === "edit.redo") {
      fireEvent.keyDown(grid, eventFor({ key: "z", mod: true }, mac));
      await waitFor(() => expect(opsSent()).toHaveLength(2));
    }
  }
  const at = await targetFor(grid, options.target);
  const before = { ops: opsSent().length, tab: activeTab(), cell: nameBox(), editor: document.activeElement?.getAttribute("aria-label") === "Formula", region: regionOf(document.activeElement) };
  const event = createEvent.keyDown(at, { ...eventFor(chord, mac), ...options.init });
  if (options.altGraph === true) Object.defineProperty(event, "getModifierState", { value: (k: string) => k === "AltGraph" });
  fireEvent(at, event);
  const notes: string[] = [];
  if (event.defaultPrevented) notes.push("prevented");
  if (/^edit\.(copy|cut|paste|paste-values)$/.test(id)) {
    const kind = id === "edit.copy" ? "copy" : id === "edit.cut" ? "cut" : "paste";
    // A "7" with a number format from Excel: a plain paste also sends the format, a values-only paste does not.
    const clip = kind === "paste" ? fakeClipboard("7", `<table><tr><td x:num="7" style="mso-number-format:'0\\.0'">7.0</td></tr></table>`) : fakeClipboard("7");
    const clipEvent = createEvent[kind](document.activeElement ?? grid, { clipboardData: clip });
    fireEvent(document.activeElement ?? grid, clipEvent);
    if (kind !== "paste") notes.push(`clipboard ${JSON.stringify(clip.data.get("text/plain"))}`);
  }
  await act(async () => void (await new Promise(resolve => setTimeout(resolve, 30))));
  const sent = opsSent().slice(before.ops);
  if (sent.length > 0) notes.push(`ops ${JSON.stringify(sent)}`);
  if (activeTab() !== before.tab) notes.push(`tab ${activeTab()}`);
  const editorNow = screen.queryByRole("textbox", { name: "Formula" }) !== null && document.activeElement?.getAttribute("aria-label") === "Formula";
  if (editorNow !== before.editor) notes.push(editorNow ? "editor" : "editor closed");
  if (nameBox() !== before.cell && !editorNow && options.target !== "name-box") notes.push(`cell ${nameBox()}`);
  const region = screen.queryByRole("menu") === null ? regionOf(document.activeElement) : before.region;
  if (region !== null && region !== before.region) notes.push(`focus ${region}`);
  const dialog = screen.queryByRole("dialog");
  if (dialog !== null) notes.push(`dialog ${dialog.getAttribute("aria-labelledby") === null ? "" : (document.getElementById(dialog.getAttribute("aria-labelledby")!)?.textContent ?? "")}`);
  const menu = screen.queryByRole("menu");
  if (menu !== null) notes.push(`menu ${menu.getAttribute("aria-label") ?? (document.getElementById(menu.getAttribute("aria-labelledby") ?? "")?.textContent ?? "")}`);
  return notes.length === 0 ? "nothing" : notes.join("; ");
}

/** Installs the jsdom stand-ins and a fresh fake server around every test of the calling file. */
export function installKeymapScreen() {
beforeEach(() => {
  Element.prototype.scrollTo = vi.fn() as unknown as typeof Element.prototype.scrollTo;
  vi.stubGlobal(
    "ResizeObserver",
    class {
      constructor(private readonly cb: ResizeObserverCallback) {}
      observe(target: Element) {
        this.cb([{ target, contentRect: { width: 900, height: 400 } } as ResizeObserverEntry], this as unknown as ResizeObserver);
      }
      unobserve() {}
      disconnect() {}
    },
  );
  HTMLElement.prototype.getBoundingClientRect = () =>
    ({ x: 0, y: 0, left: 0, top: 0, right: 900, bottom: 400, width: 900, height: 400, toJSON: () => ({}) }) as DOMRect;
  perms.current = new Set(["sheet:read", "sheet:write", "sheet:manage", "sheet:export"]);
  server = new FakeSheetsServer();
});
afterEach(async () => {
  await act(async () => void (await new Promise(resolve => setTimeout(resolve, 20))));
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});
}

/** Every chord of the map for one platform, named `id#n` (n: the chord's place in the binding). */
export function chordsFor(mac: boolean) {
  return KEYMAP.flatMap(b => (mac ? b.mac : b.win).map((chord, n) => ({ name: `${b.id}#${n}`, id: b.id, chord })));
}

