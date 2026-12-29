import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import { MenuBar } from "../MenuBar";
import { buildActions } from "../menuModel";
import { makeCtx } from "./ctx";

function setup(over: Parameters<typeof makeCtx>[0] = {}) {
  const ctx = makeCtx(over);
  const u = userEvent.setup();
  render(<MenuBar actions={buildActions()} ctx={ctx} />);
  return { ctx, u };
}

const bar = () => screen.getByRole("menubar", { name: "Workbook menu" });

/** Opens Format, then each named submenu in turn; returns after the last one is showing. */
async function openFormat(u: ReturnType<typeof userEvent.setup>, ...path: string[]) {
  await u.click(within(bar()).getByRole("menuitem", { name: "Format" }));
  for (const name of path) fireEvent.click(await screen.findByRole("menuitem", { name }));
}

/**
 * Clicks an item inside a submenu. jsdom has no layout, so Radix's pointer-grace logic closes a submenu as soon as a
 * pointer moves into it; the click event itself is what an item listens to, and the Playwright test covers the pointer.
 */
async function pick(name: string, role: "menuitem" | "menuitemcheckbox" | "button" | "gridcell" = "menuitem") {
  fireEvent.click(await screen.findByRole(role, { name }));
}

describe("MenuBar", () => {
  it("lists the seven menus in the mock's order", () => {
    setup();
    expect(within(bar()).getAllByRole("menuitem").map(i => i.textContent)).toEqual(["File", "Edit", "View", "Insert", "Format", "Data", "Help"]);
  });

  it("shows presence after the menus without adding a tab stop to the menubar", () => {
    render(<MenuBar actions={buildActions()} ctx={makeCtx()} trailing={<span>3 people here</span>} />);
    expect(screen.getByText("3 people here")).toBeInTheDocument();
    expect(within(bar()).queryByText("3 people here")).toBeNull();
    const tabbable = within(bar()).getAllByRole("menuitem").filter(i => i.getAttribute("tabindex") === "0");
    expect(tabbable).toHaveLength(1);
  });

  it("every_former_header_action_is_reachable", async () => {
    const { ctx, u } = setup({ tab: "data", sheetGrid: null });
    const reach = async (menu: string, item: string) => {
      await u.click(within(bar()).getByRole("menuitem", { name: menu }));
      const entry = await screen.findByRole("menuitem", { name: item });
      expect(entry).not.toHaveAttribute("aria-disabled", "true");
      await u.click(entry);
    };
    await reach("Edit", "Undo");
    expect(ctx.undo).toHaveBeenCalledOnce();
    await reach("Edit", "Redo");
    expect(ctx.redo).toHaveBeenCalledOnce();
    expect(screen.queryByRole("menu")).toBeNull();
    await reach("Data", "Columns…");
    expect(ctx.togglePanel).toHaveBeenCalledWith("columns");
    await reach("Insert", "Pivot table");
    expect(ctx.insertPivot).toHaveBeenCalledOnce();
    await reach("Insert", "Chart");
    expect(ctx.insertChart).toHaveBeenCalledOnce();
    await reach("File", "Version history");
    expect(ctx.togglePanel).toHaveBeenCalledWith("history");
    await reach("File", "Move to trash");
    expect(ctx.moveToTrash).toHaveBeenCalledOnce();
  });

  it("Refresh is reachable on a data tab", async () => {
    const { ctx, u } = setup({ tab: "data", sheetGrid: null });
    await u.click(within(bar()).getByRole("menuitem", { name: "Data" }));
    await u.click(await screen.findByRole("menuitem", { name: "Refresh" }));
    expect(ctx.refresh).toHaveBeenCalledOnce();
  });

  it("ArrowRight moves File to Edit, ArrowDown opens, Esc closes and focus returns to Edit", async () => {
    const { u } = setup();
    within(bar()).getByRole("menuitem", { name: "File" }).focus();
    await u.keyboard("{ArrowRight}");
    expect(within(bar()).getByRole("menuitem", { name: "Edit" })).toHaveFocus();
    await u.keyboard("{ArrowDown}");
    expect(await screen.findByRole("menu", { name: "Edit" })).toBeInTheDocument();
    await u.keyboard("{Escape}");
    expect(screen.queryByRole("menu")).toBeNull();
    expect(within(bar()).getByRole("menuitem", { name: "Edit" })).toHaveFocus();
  });

  it("ArrowRight inside an open menu opens the next menu", async () => {
    const { u } = setup();
    await u.click(within(bar()).getByRole("menuitem", { name: "File" }));
    await screen.findByRole("menu", { name: "File" });
    await u.keyboard("{ArrowRight}");
    expect(await screen.findByRole("menu", { name: "Edit" })).toBeInTheDocument();
  });

  it("is one tab stop: only the current menu is tabbable", () => {
    setup();
    const tabbable = within(bar()).getAllByRole("menuitem").filter(i => i.getAttribute("tabindex") === "0");
    expect(tabbable).toHaveLength(1);
    expect(tabbable[0]).toHaveTextContent("File");
  });

  it("a read-only workbook disables every write item and says why", async () => {
    const { ctx, u } = setup({ writable: false });
    for (const [menu, item, role, sub] of [["Edit", "Undo", "menuitem", []], ["Edit", "Delete values", "menuitem", []], ["Insert", "Pivot table", "menuitem", []], ["Format", "Bold", "menuitemcheckbox", ["Text"]], ["Format", "Merge all", "menuitem", ["Merge cells"]]] as const) {
      await u.click(within(bar()).getByRole("menuitem", { name: menu }));
      for (const name of sub) fireEvent.click(await screen.findByRole("menuitem", { name }));
      const entry = await screen.findByRole(role, { name: item });
      expect(entry).toHaveAttribute("aria-disabled", "true");
      expect(entry).toHaveAccessibleDescription("You can view this workbook but not edit it");
      await u.keyboard("{Escape}");
    }
    expect(ctx.moveToTrash).not.toHaveBeenCalled();
  });

  it("Move to trash follows canTrash (owner or manage), not write access: a read-only owner can use it", async () => {
    const { ctx, u } = setup({ writable: false, canTrash: true });
    await u.click(within(bar()).getByRole("menuitem", { name: "File" }));
    await u.click(await screen.findByRole("menuitem", { name: "Move to trash" }));
    expect(ctx.moveToTrash).toHaveBeenCalledOnce();
  });

  it("Move to trash is disabled with its reason when the user cannot trash", async () => {
    const { u } = setup({ canTrash: false });
    await u.click(within(bar()).getByRole("menuitem", { name: "File" }));
    const entry = await screen.findByRole("menuitem", { name: "Move to trash" });
    expect(entry).toHaveAttribute("aria-disabled", "true");
    expect(entry).toHaveAccessibleDescription("Only the owner can move this workbook to trash");
  });

  it("File > Import file… opens the file picker", async () => {
    const { ctx, u } = setup({ canImport: true });
    await u.click(within(bar()).getByRole("menuitem", { name: "File" }));
    await u.click(await screen.findByRole("menuitem", { name: "Import file…" }));
    expect(ctx.importFile).toHaveBeenCalledTimes(1);
  });

  it("the export items are not in the File menu without sheet:export", async () => {
    const { u } = setup({ canExport: false });
    await u.click(within(bar()).getByRole("menuitem", { name: "File" }));
    await screen.findByRole("menuitem", { name: "Version history" });
    expect(screen.queryByRole("menuitem", { name: /^Export/ })).toBeNull();
  });

  it("File > Export tab as CSV runs the export with sheet:export", async () => {
    const { ctx, u } = setup({ canExport: true, tab: "data", sheetGrid: null });
    await u.click(within(bar()).getByRole("menuitem", { name: "File" }));
    await u.click(await screen.findByRole("menuitem", { name: "Export tab as CSV" }));
    expect(ctx.exportAs).toHaveBeenCalledWith("csv", "tab");
  });

  it("Gridlines is a checked item that follows the setting", async () => {
    const { ctx, u } = setup({ gridlines: true });
    await u.click(within(bar()).getByRole("menuitem", { name: "View" }));
    const item = await screen.findByRole("menuitemcheckbox", { name: "Gridlines" });
    expect(item).toHaveAttribute("aria-checked", "true");
    await u.click(item);
    expect(ctx.setGridlines).toHaveBeenCalledWith(false);
  });

  it("View > Zoom lists the levels, checks the viewer's, and a viewer can pick one", async () => {
    const { ctx, u } = setup({ writable: false, zoom: 90 });
    await u.click(within(bar()).getByRole("menuitem", { name: "View" }));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Zoom" }));
    const levels = await screen.findAllByRole("menuitemcheckbox", { name: /%$/ });
    expect(levels.map(l => l.textContent)).toEqual(["50%", "75%", "90%", "100%", "125%", "150%", "200%"]);
    expect(screen.getByRole("menuitemcheckbox", { name: "90%" })).toHaveAttribute("aria-checked", "true");
    await pick("200%", "menuitemcheckbox");
    expect(ctx.setZoom).toHaveBeenCalledWith(200);
  });

  it("Bold in the Format menu is checked from the active cell and sends the toggle", async () => {
    const { ctx, u } = setup();
    await openFormat(u, "Text");
    await pick("Bold", "menuitemcheckbox");
    expect(ctx.sheetGrid!.format).toHaveBeenCalledWith({ b: true });
  });

  it("a menu closed by clicking elsewhere leaves focus where the click put it", async () => {
    const ctx = makeCtx();
    const u = userEvent.setup();
    render(
      <>
        <MenuBar actions={buildActions()} ctx={ctx} />
        <button type="button">grid</button>
      </>,
    );
    await u.click(within(bar()).getByRole("menuitem", { name: "File" }));
    await screen.findByRole("menu", { name: "File" });
    await u.click(screen.getByRole("button", { name: "grid" }));
    expect(screen.queryByRole("menu")).toBeNull();
    expect(screen.getByRole("button", { name: "grid" })).toHaveFocus();
  });

  it("a grid action hands focus back to the grid, not to the menu", async () => {
    const { ctx, u } = setup();
    await openFormat(u, "Text");
    await pick("Italic", "menuitemcheckbox");
    await waitFor(() => expect(ctx.sheetGrid!.focus).toHaveBeenCalled());
  });
describe("MenuBar: the Format menu is grouped", () => {
  it("shows Number, Text, Alignment, Merge cells, Borders, the two colours, Paint format, Alternating colours and Clear formatting, in that order", async () => {
    const { u } = setup();
    await openFormat(u);
    const menu = await screen.findByRole("menu", { name: "Format" });
    expect(within(menu).getAllByRole("menuitem").map(i => i.textContent!.replace("Ctrl+\\", ""))).toEqual([
      "Number", "Text", "Alignment", "Merge cells", "Borders", "Text colour", "Fill colour", "Paint format", "Alternating colours…", "Clear formatting",
    ]);
    expect(within(menu).queryByRole("menuitemcheckbox", { name: "Bold" })).toBeNull();
  });

  it("Number holds the number formats and the custom one", async () => {
    const { ctx, u } = setup();
    await openFormat(u, "Number");
    await screen.findAllByRole("menuitem");
    for (const name of ["Currency", "Percent", "Plain text", "Custom format…"]) expect(screen.getByRole("menuitem", { name })).toBeInTheDocument();
    expect(screen.getByRole("menuitem", { name: "Currency" })).toHaveTextContent("Ctrl+Shift+4");
    expect(screen.getByRole("menuitem", { name: "Currency" })).toHaveAttribute("aria-keyshortcuts", "Control+Shift+4");
    expect(screen.getByRole("menuitem", { name: "Plain text" })).not.toHaveAttribute("aria-keyshortcuts");
    await pick("Percent");
    expect(ctx.sheetGrid!.format).toHaveBeenCalledWith(expect.objectContaining({ num_fmt: expect.any(String) }));
  });

  it("Text holds the four styles, then Font and Font size submenus", async () => {
    const { ctx, u } = setup();
    await openFormat(u, "Text");
    expect(await screen.findByRole("menuitemcheckbox", { name: "Strikethrough" })).toBeInTheDocument();
    expect(screen.getByRole("menuitemcheckbox", { name: "Underline" })).toBeInTheDocument();
    await pick("Font size");
    await pick("14", "menuitemcheckbox");
    expect(ctx.sheetGrid!.format).toHaveBeenCalledWith({ size: 14 });
  });

  it("Alignment holds left, centre and right, then Vertical align and Wrapping", async () => {
    const { ctx, u } = setup();
    await openFormat(u, "Alignment");
    await pick("Align center");
    expect(ctx.sheetGrid!.format).toHaveBeenCalledWith({ h: "center" });
    await openFormat(u, "Alignment", "Wrapping");
    await pick("Wrap", "menuitemcheckbox");
    expect(ctx.sheetGrid!.format).toHaveBeenCalledWith({ wrap: "wrap" });
  });

  it("Merge cells and Borders keep their items", async () => {
    const { ctx, u } = setup();
    await openFormat(u, "Merge cells");
    await pick("Merge all");
    expect(ctx.sheetGrid!.merge).toHaveBeenCalledWith("all");
    await openFormat(u, "Borders");
    await pick("Outer borders");
    expect(ctx.sheetGrid!.borders).toHaveBeenCalled();
  });

  it("Text colour and Fill colour open a palette; a swatch, a custom hex and Reset each send one format", async () => {
    const { ctx, u } = setup();
    await openFormat(u, "Text colour");
    await pick("#ff0000", "gridcell");
    expect(ctx.sheetGrid!.format).toHaveBeenLastCalledWith({ color: "#ff0000" });
    await openFormat(u, "Fill colour");
    await pick("#ffff00", "gridcell");
    expect(ctx.sheetGrid!.format).toHaveBeenLastCalledWith({ fill: "#ffff00" });
    await openFormat(u, "Fill colour");
    await pick("Reset", "button");
    expect(ctx.sheetGrid!.format).toHaveBeenLastCalledWith({ fill: null });
    expect(ctx.sheetGrid!.focus).toHaveBeenCalled();
  });

  it("typing a custom colour and walking the palette with arrows stay inside the palette", async () => {
    const { u } = setup();
    await openFormat(u, "Fill colour");
    const field = await screen.findByRole("textbox", { name: "Custom colour" });
    await u.click(field);
    await u.keyboard("#ab");
    expect(field).toHaveValue("#ab");
    expect(field).toHaveFocus();
    const first = screen.getAllByRole("gridcell")[1]!;
    first.focus();
    await u.keyboard("{ArrowRight}");
    expect(screen.getAllByRole("gridcell")[2]).toHaveFocus();
    await u.keyboard("{ArrowLeft}");
    expect(screen.getByRole("group", { name: "Fill colour" })).toBeInTheDocument();
  });

  it("the colour items are off for a viewer and, with no sheet open, say why", async () => {
    const viewer = setup({ writable: false });
    await openFormat(viewer.u);
    for (const name of ["Text colour", "Fill colour"]) {
      const entry = await screen.findByRole("menuitem", { name });
      expect(entry).toHaveAttribute("aria-disabled", "true");
      expect(entry).toHaveAccessibleDescription("You can view this workbook but not edit it");
    }
  });

  it("with no sheet tab open the colours are off and ask for a cell", async () => {
    const { u } = setup({ sheetGrid: null, tab: "data" });
    await openFormat(u);
    const entry = await screen.findByRole("menuitem", { name: "Fill colour" });
    expect(entry).toHaveAttribute("aria-disabled", "true");
    expect(entry).toHaveAccessibleDescription("Select a cell on a sheet tab to format it");
  });
});
});

describe("MenuBar keyboard access (G6 T9)", () => {
  afterEach(() => vi.restoreAllMocks());

  /** The menu bar beside a stand-in for the grid's focused cell, where a chord starts. */
  function withCell(over: Parameters<typeof makeCtx>[0] = {}) {
    const ctx = makeCtx(over);
    const u = userEvent.setup();
    render(
      <>
        <button type="button">Cell B2</button>
        <MenuBar actions={buildActions()} ctx={ctx} />
      </>,
    );
    const cell = screen.getByRole("button", { name: "Cell B2" });
    cell.focus();
    return { ctx, u, cell };
  }

  it.each([
    ["F", "File"],
    ["E", "Edit"],
    ["V", "View"],
    ["I", "Insert"],
    ["O", "Format"],
    ["D", "Data"],
    ["H", "Help"],
  ])("Alt+Shift+%s opens the %s menu with its first item focused", async (letter, menu) => {
    const { u } = withCell();
    await u.keyboard(`{Alt>}{Shift>}${letter}{/Shift}{/Alt}`);
    const open = await screen.findByRole("menu");
    expect(within(bar()).getByRole("menuitem", { name: menu })).toHaveAttribute("aria-expanded", "true");
    await waitFor(() => expect(open.contains(document.activeElement)).toBe(true));
    expect(document.activeElement).toHaveAttribute("role", expect.stringMatching(/^menuitem/));
  });

  it("on a Mac, Ctrl+Option+letter opens the menu (read from the key's place, Option changes the letter)", async () => {
    vi.spyOn(navigator, "platform", "get").mockReturnValue("MacIntel");
    const { cell } = withCell();
    fireEvent.keyDown(cell, { key: "ƒ", code: "KeyF", ctrlKey: true, altKey: true });
    await screen.findByRole("menu");
    expect(within(bar()).getByRole("menuitem", { name: "File" })).toHaveAttribute("aria-expanded", "true");
  });

  it("Alt+Shift+letter does nothing while a text field has the key", async () => {
    const ctx = makeCtx();
    const u = userEvent.setup();
    render(
      <>
        <input aria-label="Field" />
        <MenuBar actions={buildActions()} ctx={ctx} />
      </>,
    );
    await u.click(screen.getByRole("textbox", { name: "Field" }));
    await u.keyboard("{Alt>}{Shift>}F{/Shift}{/Alt}");
    expect(screen.queryByRole("menu")).toBeNull();
  });

  it("a typed letter moves to the matching item", async () => {
    const { u } = withCell({ canUndo: true, canRedo: true });
    await u.keyboard("{Alt>}{Shift>}E{/Shift}{/Alt}");
    await screen.findByRole("menu");
    await u.keyboard("r");
    await waitFor(() => expect(document.activeElement).toHaveAccessibleName("Redo"));
    await new Promise(r => setTimeout(r, 1100));
    // The same letter again moves on to the next item that starts with it (letters typed within a second add up).
    await u.keyboard("c");
    await waitFor(() => expect(document.activeElement).toHaveAccessibleName("Cut"));
    await u.keyboard("c");
    await waitFor(() => expect(document.activeElement).toHaveAccessibleName("Copy"));
  });

  it("Esc closes a menu opened by its chord and gives focus back to the same cell", async () => {
    const { u, cell } = withCell();
    await u.keyboard("{Alt>}{Shift>}O{/Shift}{/Alt}");
    await screen.findByRole("menu");
    await u.keyboard("{ArrowRight}");
    await u.keyboard("{Escape}");
    await waitFor(() => expect(screen.queryByRole("menu")).toBeNull());
    expect(cell).toHaveFocus();
  });

  it("Esc after moving to a neighbour menu still gives focus back to the cell", async () => {
    const { u, cell } = withCell();
    await u.keyboard("{Alt>}{Shift>}F{/Shift}{/Alt}");
    await screen.findByRole("menu");
    await u.keyboard("{ArrowRight}");
    await waitFor(() => expect(within(bar()).getByRole("menuitem", { name: "Edit" })).toHaveAttribute("aria-expanded", "true"));
    await u.keyboard("{Escape}");
    await waitFor(() => expect(screen.queryByRole("menu")).toBeNull());
    expect(cell).toHaveFocus();
  });

  it("ArrowRight on a submenu's row opens that submenu, not the next menu", async () => {
    const { u } = withCell();
    await u.keyboard("{Alt>}{Shift>}O{/Shift}{/Alt}");
    await screen.findByRole("menu");
    await u.keyboard("n");
    await waitFor(() => expect(document.activeElement).toHaveAccessibleName("Number"));
    await u.keyboard("{ArrowRight}");
    await waitFor(() => expect(screen.getAllByRole("menu")).toHaveLength(2));
    expect(within(bar()).getByRole("menuitem", { name: "Format" })).toHaveAttribute("aria-expanded", "true");
  });

  it("Esc returns focus through the grid's own focus when the key was pressed on the grid", async () => {
    const ctx = makeCtx();
    const u = userEvent.setup();
    render(
      <>
        <div data-name="sheet-tab-grid">
          <canvas tabIndex={0} aria-label="Cells" />
        </div>
        <MenuBar actions={buildActions()} ctx={ctx} />
      </>,
    );
    screen.getByLabelText("Cells").focus();
    await u.keyboard("{Alt>}{Shift>}F{/Shift}{/Alt}");
    await screen.findByRole("menu");
    await u.keyboard("{Escape}");
    await waitFor(() => expect(screen.queryByRole("menu")).toBeNull());
    expect(ctx.sheetGrid?.focus).toHaveBeenCalledOnce();
  });

  it("a menu opened from the bar itself still returns to its trigger on Esc", async () => {
    const { u } = setup();
    const file = within(bar()).getByRole("menuitem", { name: "File" });
    file.focus();
    await u.keyboard("{Enter}");
    await screen.findByRole("menu");
    await u.keyboard("{Escape}");
    await waitFor(() => expect(file).toHaveFocus());
  });

  it("a disabled item can be reached with the arrows and says why; Enter does not run it", async () => {
    const { ctx, u } = withCell({ writable: false });
    await u.keyboard("{Alt>}{Shift>}E{/Shift}{/Alt}");
    await screen.findByRole("menu");
    await waitFor(() => expect(document.activeElement).toHaveAccessibleName("Undo"));
    const undo = document.activeElement as HTMLElement;
    expect(undo).toHaveAttribute("aria-disabled", "true");
    expect(undo).toHaveAccessibleDescription("You can view this workbook but not edit it");
    await u.keyboard("{Enter}");
    expect(ctx.undo).not.toHaveBeenCalled();
    expect(screen.getByRole("menu")).toBeInTheDocument();
    await u.keyboard("{ArrowDown}");
    expect(document.activeElement).toHaveAccessibleName("Redo");
    expect(document.activeElement).toHaveAttribute("aria-disabled", "true");
  });

  it("a click on a disabled item neither runs it nor closes the menu", async () => {
    const { ctx, u } = withCell({ writable: false });
    await u.keyboard("{Alt>}{Shift>}E{/Shift}{/Alt}");
    await u.click(await screen.findByRole("menuitem", { name: "Delete values" }));
    expect(ctx.sheetGrid?.clear).not.toHaveBeenCalled();
    expect(screen.getByRole("menu")).toBeInTheDocument();
  });

  it("each menu names its opening chord in aria-keyshortcuts", () => {
    setup();
    expect(within(bar()).getByRole("menuitem", { name: "File" })).toHaveAttribute("aria-keyshortcuts", "Alt+Shift+F");
    expect(within(bar()).getByRole("menuitem", { name: "Format" })).toHaveAttribute("aria-keyshortcuts", "Alt+Shift+O");
  });

  it("every item with a bound key names it in aria-keyshortcuts", async () => {
    const { u } = withCell();
    await u.keyboard("{Alt>}{Shift>}E{/Shift}{/Alt}");
    await screen.findByRole("menu");
    expect(screen.getByRole("menuitem", { name: "Undo" })).toHaveAttribute("aria-keyshortcuts", "Control+Z");
    expect(screen.getByRole("menuitem", { name: "Delete values" })).toHaveAttribute("aria-keyshortcuts", "Delete");
  });
});
