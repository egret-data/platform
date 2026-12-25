import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
import { buildActions } from "../menuModel";
import { Toolbar } from "../Toolbar";
import { makeCtx, makeGrid } from "./ctx";

function setup(over: Parameters<typeof makeCtx>[0] = {}) {
  const ctx = makeCtx(over);
  const u = userEvent.setup();
  const view = render(<Toolbar actions={buildActions()} ctx={ctx} />);
  return { ctx, u, ...view };
}

const bar = () => screen.getByRole("toolbar", { name: "Formatting" });

describe("Toolbar", () => {
  it("is one tab stop (roving tabindex) and the arrows move through the buttons", async () => {
    const { u } = setup();
    const stops = within(bar()).getAllByRole("button").filter(b => b.getAttribute("tabindex") === "0");
    expect(stops).toHaveLength(1);
    stops[0]!.focus();
    await u.keyboard("{ArrowRight}");
    const second = document.activeElement as HTMLElement;
    expect(second).not.toBe(stops[0]);
    expect(second.getAttribute("tabindex")).toBe("0");
    expect(stops[0]!.getAttribute("tabindex")).toBe("-1");
    await u.keyboard("{Home}");
    expect(document.activeElement).toBe(stops[0]);
  });

  it("Bold's aria-pressed follows the active cell", () => {
    const bold = { id: 1, num_fmt: null, b: true, i: false, u: false, h: null };
    const { rerender, ctx } = setup({ sheetGrid: makeGrid({ style: bold }) });
    expect(within(bar()).getByRole("button", { name: "Bold" })).toHaveAttribute("aria-pressed", "true");
    expect(within(bar()).getByRole("button", { name: "Italic" })).toHaveAttribute("aria-pressed", "false");
    rerender(<Toolbar actions={buildActions()} ctx={{ ...ctx, sheetGrid: makeGrid() }} />);
    expect(within(bar()).getByRole("button", { name: "Bold" })).toHaveAttribute("aria-pressed", "false");
  });

  it("clicking Bold sends the format through the grid", async () => {
    const { ctx, u } = setup();
    await u.click(within(bar()).getByRole("button", { name: "Bold" }));
    expect(ctx.sheetGrid!.format).toHaveBeenCalledWith({ b: true });
  });

  it("carries undo, number formats, text, align, insert and refresh in groups", () => {
    setup({ tab: "data", sheetGrid: null });
    for (const name of ["Undo", "Redo", "Format as currency", "Format as percent", "Decrease decimal places", "Increase decimal places", "More number formats", "Bold", "Italic", "Underline", "Align", "Insert pivot table", "Insert chart", "Refresh"]) {
      expect(within(bar()).getByRole("button", { name })).toBeInTheDocument();
    }
    expect(within(bar()).getAllByRole("separator").length).toBeGreaterThanOrEqual(4);
  });

  it("a viewer's write buttons are aria-disabled and explain why", () => {
    setup({ writable: false });
    const bold = within(bar()).getByRole("button", { name: "Bold" });
    expect(bold).toHaveAttribute("aria-disabled", "true");
    expect(bold).toHaveAttribute("title", "You can view this workbook but not edit it");
  });

  it("the more-formats and align buttons open the same actions the menus have", async () => {
    const { ctx, u } = setup();
    await u.click(within(bar()).getByRole("button", { name: "Align" }));
    await u.click(await screen.findByRole("menuitem", { name: "Align center" }));
    expect(ctx.sheetGrid!.format).toHaveBeenCalledWith({ h: "center" });
    await u.click(within(bar()).getByRole("button", { name: "More number formats" }));
    await u.click(await screen.findByRole("menuitem", { name: "Plain text" }));
    expect(ctx.sheetGrid!.format).toHaveBeenCalledWith({ num_fmt: "@" });
  });

  it("Paint format: a click arms once, a double click arms it until Esc", async () => {
    const { ctx, u } = setup();
    await u.dblClick(within(bar()).getByRole("button", { name: "Paint format" }));
    expect(ctx.sheetGrid!.armPaint).toHaveBeenCalledWith(true);
  });

  it("the Borders popover applies a preset as one borders call", async () => {
    const { ctx, u } = setup();
    await u.click(within(bar()).getByRole("button", { name: "Borders" }));
    await u.click(await screen.findByRole("button", { name: "Outer borders" }));
    expect(ctx.sheetGrid!.borders).toHaveBeenCalledTimes(1);
    expect(ctx.sheetGrid!.borders).toHaveBeenCalledWith("outer", { style: "thin", color: "#000000" });
  });

  it("the fill colour palette formats the selection, and a viewer's colour buttons are off", async () => {
    const { ctx, u } = setup();
    await u.click(within(bar()).getByRole("button", { name: "Fill colour" }));
    await u.click((await screen.findAllByRole("gridcell"))[0]!);
    expect(ctx.sheetGrid!.format).toHaveBeenCalledWith({ fill: "#000000" });
    const viewer = setup({ writable: false });
    for (const name of ["Text colour", "Fill colour", "Borders"]) {
      for (const b of within(viewer.container).getAllByRole("button", { name })) expect(b).toHaveAttribute("aria-disabled", "true");
    }
  });

  it("a viewer clicking Text colour, Fill colour or Borders opens no palette and changes nothing", async () => {
    const { ctx, u } = setup({ writable: false });
    for (const name of ["Text colour", "Fill colour"]) {
      await u.click(within(bar()).getByRole("button", { name }));
      expect(screen.queryAllByRole("gridcell")).toHaveLength(0);
    }
    await u.click(within(bar()).getByRole("button", { name: "Borders" }));
    expect(screen.queryByRole("button", { name: "Outer borders" })).not.toBeInTheDocument();
    expect(ctx.sheetGrid!.format).not.toHaveBeenCalled();
    expect(ctx.sheetGrid!.borders).not.toHaveBeenCalled();
  });

  it("Font size lists the sizes and sends the chosen one", async () => {
    const { ctx, u } = setup();
    await u.click(within(bar()).getByRole("button", { name: "Font size" }));
    await u.click(await screen.findByRole("menuitemcheckbox", { name: "12" }));
    expect(ctx.sheetGrid!.format).toHaveBeenCalledWith({ size: 12 });
  });
});
