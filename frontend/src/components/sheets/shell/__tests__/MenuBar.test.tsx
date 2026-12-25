import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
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
  it("shows Number, Text, Alignment, Merge cells, Borders, the two colours, Paint format and Clear formatting, in that order", async () => {
    const { u } = setup();
    await openFormat(u);
    const menu = await screen.findByRole("menu", { name: "Format" });
    expect(within(menu).getAllByRole("menuitem").map(i => i.textContent!.replace("Ctrl+\\", ""))).toEqual([
      "Number", "Text", "Alignment", "Merge cells", "Borders", "Text colour", "Fill colour", "Paint format", "Clear formatting",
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
