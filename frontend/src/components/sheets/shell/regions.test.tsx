import { fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { GRID_TEST_ID } from "./panels";
import { REGION_ORDER, regionOf, stepRegion } from "./regions";

interface Layout {
  toolbar?: boolean | "hidden";
  nameBox?: boolean;
  formulaEditor?: boolean;
  cellEditor?: boolean;
  sidePanel?: boolean;
  dialog?: boolean;
}

/** The shell's regions as SheetView draws them, reduced to what F6 looks for. */
function Shell({ toolbar = true, nameBox = true, formulaEditor = true, cellEditor = false, sidePanel = true, dialog = false }: Layout) {
  return (
    <div>
      <input aria-label="Workbook name" />
      <div role="menubar" aria-label="Workbook menu">
        <button type="button" role="menuitem" tabIndex={-1}>
          File
        </button>
        <button type="button" role="menuitem" tabIndex={0}>
          Edit
        </button>
      </div>
      {toolbar !== false && (
        <div role="toolbar" aria-label="Formatting" hidden={toolbar === "hidden"}>
          <button type="button" data-toolbar-item tabIndex={-1} aria-label="Undo" />
          <button type="button" data-toolbar-item tabIndex={0} aria-label="Bold" aria-disabled="true" />
        </div>
      )}
      <div data-testid={GRID_TEST_ID} tabIndex={-1}>
        <div data-name="sheet-formula-bar">
          {nameBox && <input aria-label="Name box" data-name="sheet-cell-address" defaultValue="B2" />}
          {formulaEditor ? <textarea aria-label="Formula bar" defaultValue="=SUM(" /> : <code>=1</code>}
        </div>
        <div data-name="sheet-tab-grid">
          <canvas tabIndex={0} aria-label="Cells" />
          {cellEditor && (
            <div data-name="cell-editor">
              <textarea aria-label="Cell editor" defaultValue="half typ" />
            </div>
          )}
        </div>
      </div>
      {sidePanel && (
        <aside aria-label="Version history" data-name="side-panel">
          <div role="separator" aria-label="Resize panel" tabIndex={0} />
          <button type="button">Close panel</button>
        </aside>
      )}
      <div role="tablist" aria-label="Workbook tabs">
        <button type="button" role="tab" aria-selected="false" tabIndex={-1}>
          Data 1
        </button>
        <button type="button" role="tab" aria-selected="true" tabIndex={0}>
          Sheet 1
        </button>
      </div>
      {dialog && (
        <div role="dialog" aria-label="Keyboard shortcuts">
          <button type="button">Close</button>
        </div>
      )}
    </div>
  );
}

/** Presses F6 (or Shift+F6) where focus is, as the shell's window listener sees it; true when the shell took it. */
function f6(shift = false, extra: Partial<KeyboardEventInit> = {}, focusGrid?: () => boolean) {
  const target = (document.activeElement ?? document.body) as HTMLElement;
  let took = false;
  const listener = (event: KeyboardEvent) => {
    took = stepRegion(event, { mac: false, focusGrid });
  };
  window.addEventListener("keydown", listener);
  const notPrevented = fireEvent.keyDown(target, { key: "F6", code: "F6", shiftKey: shift, ...extra });
  window.removeEventListener("keydown", listener);
  expect(took).toBe(!notPrevented);
  return took;
}

const focused = () => document.activeElement as HTMLElement;
const name = (el: Element) => el.getAttribute("aria-label") ?? el.textContent;

afterEach(() => vi.restoreAllMocks());

describe("F6 regions", () => {
  it("names the six regions in the order F6 visits them", () => {
    expect(REGION_ORDER).toEqual(["menubar", "toolbar", "namebox", "grid", "sidepanel", "tabs"]);
  });

  it("F6 visits menu bar, toolbar, name box, grid, side panel and sheet tabs, each at its tab stop", () => {
    render(<Shell />);
    screen.getByRole("menuitem", { name: "Edit" }).focus();
    const seen = [name(focused())];
    for (let i = 0; i < 5; i++) {
      expect(f6()).toBe(true);
      seen.push(name(focused()));
    }
    expect(seen).toEqual(["Edit", "Bold", "Name box", "Cells", "Close panel", "Sheet 1"]);
  });

  it("F6 from the sheet tabs, the last region, is left to the browser", () => {
    render(<Shell />);
    screen.getByRole("tab", { name: "Sheet 1" }).focus();
    expect(f6()).toBe(false);
    expect(name(focused())).toBe("Sheet 1");
  });

  it("Shift+F6 goes back, and from the menu bar, the first region, is left to the browser", () => {
    render(<Shell />);
    screen.getByRole("tab", { name: "Sheet 1" }).focus();
    const seen = [];
    for (let i = 0; i < 5; i++) {
      expect(f6(true)).toBe(true);
      seen.push(name(focused()));
    }
    expect(seen).toEqual(["Close panel", "Cells", "Name box", "Bold", "Edit"]);
    expect(f6(true)).toBe(false);
    expect(name(focused())).toBe("Edit");
  });

  it("skips a closed side panel, a missing name box and a hidden toolbar", () => {
    render(<Shell sidePanel={false} nameBox={false} toolbar="hidden" />);
    screen.getByRole("menuitem", { name: "Edit" }).focus();
    f6();
    expect(name(focused())).toBe("Cells");
    f6();
    expect(name(focused())).toBe("Sheet 1");
    f6(true);
    expect(name(focused())).toBe("Cells");
    f6(true);
    expect(name(focused())).toBe("Edit");
  });

  it("a viewer (no formula editor, disabled toolbar buttons) still reaches every region", () => {
    render(<Shell formulaEditor={false} sidePanel={false} />);
    screen.getByRole("menuitem", { name: "Edit" }).focus();
    const seen = [];
    while (f6()) seen.push(name(focused()));
    expect(seen).toEqual(["Bold", "Name box", "Cells", "Sheet 1"]);
  });

  it("the grid region takes focus through the shell's own grid focus when it has one", () => {
    render(<Shell />);
    screen.getByRole("textbox", { name: "Name box" }).focus();
    const focusGrid = vi.fn(() => true);
    f6(false, {}, focusGrid);
    expect(focusGrid).toHaveBeenCalledOnce();
  });

  it("from outside every region, F6 starts at the menu bar and Shift+F6 at the sheet tabs", () => {
    render(<Shell />);
    screen.getByRole("textbox", { name: "Workbook name" }).focus();
    f6();
    expect(name(focused())).toBe("Edit");
    screen.getByRole("textbox", { name: "Workbook name" }).focus();
    f6(true);
    expect(name(focused())).toBe("Sheet 1");
  });

  it("the name box is left with F6 and its typed address is the box's to drop", () => {
    render(<Shell />);
    screen.getByRole("textbox", { name: "Name box" }).focus();
    expect(f6()).toBe(true);
    expect(name(focused())).toBe("Cells");
  });

  it("F6 in the formula bar's editor is held: focus and the half-typed formula stay, nothing commits", () => {
    render(<Shell />);
    const bar = screen.getByRole("textbox", { name: "Formula bar" });
    bar.focus();
    expect(f6()).toBe(true);
    expect(focused()).toBe(bar);
    expect((bar as HTMLTextAreaElement).value).toBe("=SUM(");
    expect(f6(true)).toBe(true);
    expect(focused()).toBe(bar);
  });

  it("F6 in the cell editor is held: focus and the half-typed text stay", () => {
    render(<Shell cellEditor />);
    const box = screen.getByRole("textbox", { name: "Cell editor" });
    box.focus();
    expect(f6()).toBe(true);
    expect(focused()).toBe(box);
    expect((box as HTMLTextAreaElement).value).toBe("half typ");
  });

  it("leaves F6 alone inside a dialog, with a modifier, or once something else took it", () => {
    render(<Shell dialog />);
    screen.getByRole("button", { name: "Close" }).focus();
    expect(f6()).toBe(false);
    screen.getByRole("menuitem", { name: "Edit" }).focus();
    expect(f6(false, { ctrlKey: true })).toBe(false);
    expect(f6(false, { altKey: true })).toBe(false);
    const target = focused();
    const event = new KeyboardEvent("keydown", { key: "F6", cancelable: true, bubbles: true });
    event.preventDefault();
    target.dispatchEvent(event);
    expect(stepRegion(event, { mac: false })).toBe(false);
  });

  it("knows which region holds a node: the formula bar belongs to the name box, not the grid around it", () => {
    render(<Shell />);
    expect(regionOf(screen.getByRole("textbox", { name: "Formula bar" }))).toBe("namebox");
    expect(regionOf(screen.getByLabelText("Cells"))).toBe("grid");
    expect(regionOf(screen.getByRole("button", { name: "Close panel" }))).toBe("sidepanel");
    expect(regionOf(screen.getByRole("textbox", { name: "Workbook name" }))).toBeNull();
  });
});
