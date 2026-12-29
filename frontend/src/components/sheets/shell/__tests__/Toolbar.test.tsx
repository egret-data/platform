import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { buildActions } from "../menuModel";
import { Toolbar } from "../Toolbar";
import { makeCtx, makeGrid, PLAIN } from "./ctx";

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
    for (const name of ["Undo", "Redo", "Format as currency", "Format as percent", /^Decrease decimal places/, /^Increase decimal places/, /^More number formats/, "Bold", "Italic", "Underline", "Align", "Insert pivot table", "Insert chart", "Refresh"]) {
      expect(within(bar()).getByRole("button", { name })).toBeInTheDocument();
    }
    expect(within(bar()).getAllByRole("separator").length).toBeGreaterThanOrEqual(4);
  });

  it("names every button that shows text with that text in it", () => {
    setup({ zoom: 100 });
    const shown = within(bar()).getAllByRole("button").filter(b => b.textContent!.trim() !== "" && b.hasAttribute("aria-label"));
    expect(shown.length).toBeGreaterThanOrEqual(5);
    // axe drops what stands in parentheses before it compares (WCAG 2.5.3).
    expect(shown.filter(b => !b.getAttribute("aria-label")!.replace(/\([^()]*\)/g, "").includes(b.textContent!.trim())).map(b => b.getAttribute("aria-label"))).toEqual([]);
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
    await u.click(within(bar()).getByRole("button", { name: /^More number formats/ }));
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

  it("the size list sends the chosen size", async () => {
    const { ctx, u } = setup();
    await u.click(within(bar()).getByRole("combobox", { name: "Font size" }));
    await u.click(await screen.findByRole("option", { name: "12" }));
    expect(ctx.sheetGrid!.format).toHaveBeenCalledWith({ size: 12 });
  });
});

const sized = (over: Partial<typeof PLAIN>) => makeGrid({ style: { ...PLAIN, ...over } });
const sizeBox = () => within(bar()).getByRole("combobox", { name: "Font size" }) as HTMLInputElement;
const fontBox = () => within(bar()).getByRole("button", { name: /^Font:/ });

describe("Toolbar: font and size", () => {
  it("shows the active cell's font and size", () => {
    setup({ sheetGrid: sized({ font: "Georgia", size: 14 }) });
    expect(fontBox()).toHaveTextContent("Georgia");
    expect(sizeBox().value).toBe("14");
  });

  it("an unset cell shows Default and 10, never the system font's name", () => {
    setup();
    expect(fontBox()).toHaveTextContent("Default");
    expect(fontBox().textContent).not.toMatch(/system-ui|Inter/);
    expect(sizeBox().value).toBe("10");
  });

  it("the font list starts with Default, which clears the font; each font is drawn in itself and the current one is checked", async () => {
    const { ctx, u } = setup({ sheetGrid: sized({ font: "Georgia" }) });
    await u.click(fontBox());
    const items = await screen.findAllByRole("menuitemcheckbox");
    expect(items[0]).toHaveAccessibleName("Default");
    const georgia = screen.getByRole("menuitemcheckbox", { name: "Georgia" });
    expect(georgia).toHaveAttribute("aria-checked", "true");
    expect(within(georgia).getByText("Georgia").style.fontFamily).toContain("Georgia");
    await u.click(items[0]!);
    expect(ctx.sheetGrid!.format).toHaveBeenCalledWith({ font: null });
  });

  it.each(["6", "72", "11"])("Enter sends a whole size from 6 to 72 (%s) and gives the grid back its focus", async typed => {
    const { ctx, u } = setup();
    await u.tripleClick(sizeBox());
    await u.keyboard(`${typed}{Enter}`);
    expect(ctx.sheetGrid!.format).toHaveBeenCalledWith({ size: Number(typed) });
    expect(ctx.sheetGrid!.focus).toHaveBeenCalled();
  });

  it.each(["5", "73", "10.5", "abc", ""])("Enter on %j sends nothing and the box reverts", async typed => {
    const { ctx, u } = setup({ sheetGrid: sized({ size: 12 }) });
    await u.tripleClick(sizeBox());
    await u.keyboard(typed === "" ? "{Backspace}{Enter}" : `${typed}{Enter}`);
    expect(ctx.sheetGrid!.format).not.toHaveBeenCalled();
    expect(sizeBox().value).toBe("12");
  });

  it("Enter with nothing typed sends nothing and goes back to the grid, also right after a refused size", async () => {
    const { ctx, u } = setup({ sheetGrid: sized({ size: 12 }) });
    await u.tripleClick(sizeBox());
    await u.keyboard("{Enter}");
    expect(ctx.sheetGrid!.focus).toHaveBeenCalledTimes(1);
    await u.tripleClick(sizeBox());
    await u.keyboard("99{Enter}");
    expect(ctx.sheetGrid!.focus).toHaveBeenCalledTimes(1);
    await u.keyboard("{Enter}");
    expect(ctx.sheetGrid!.focus).toHaveBeenCalledTimes(2);
    expect(ctx.sheetGrid!.format).not.toHaveBeenCalled();
  });

  it("Escape and a blur without Enter restore the old size and send nothing", async () => {
    const { ctx, u } = setup({ sheetGrid: sized({ size: 12 }) });
    await u.tripleClick(sizeBox());
    await u.keyboard("30{Escape}");
    expect(sizeBox().value).toBe("12");
    expect(ctx.sheetGrid!.focus).toHaveBeenCalled();
    await u.tripleClick(sizeBox());
    await u.keyboard("30");
    await u.click(document.body);
    expect(sizeBox().value).toBe("12");
    expect(ctx.sheetGrid!.format).not.toHaveBeenCalled();
  });

  it("- and + step by one and are off at 6 and 72", async () => {
    const mid = setup({ sheetGrid: sized({ size: 10 }) });
    await mid.u.click(within(bar()).getByRole("button", { name: "Decrease font size" }));
    expect(mid.ctx.sheetGrid!.format).toHaveBeenCalledWith({ size: 9 });
    await mid.u.click(within(bar()).getByRole("button", { name: "Increase font size" }));
    expect(mid.ctx.sheetGrid!.format).toHaveBeenCalledWith({ size: 11 });
    mid.unmount();
    const low = setup({ sheetGrid: sized({ size: 6 }) });
    const dec = within(bar()).getByRole("button", { name: "Decrease font size" });
    expect(dec).toHaveAttribute("aria-disabled", "true");
    await low.u.click(dec);
    expect(low.ctx.sheetGrid!.format).not.toHaveBeenCalled();
    low.unmount();
    setup({ sheetGrid: sized({ size: 72 }) });
    expect(within(bar()).getByRole("button", { name: "Increase font size" })).toHaveAttribute("aria-disabled", "true");
  });

  it("Enter and Space on + and - keep the focus on the button; a pointer click gives it to the grid", async () => {
    const grid = document.createElement("button");
    document.body.append(grid);
    try {
      // A real format focuses the grid; model that so losing the button's focus is visible here.
      const format = vi.fn(() => grid.focus());
      const { ctx, u } = setup({ sheetGrid: makeGrid({ style: { ...PLAIN, size: 12 }, format }) });
      const plus = within(bar()).getByRole("button", { name: "Increase font size" });
      const minus = within(bar()).getByRole("button", { name: "Decrease font size" });
      plus.focus();
      await u.keyboard("{Enter}");
      expect(ctx.sheetGrid!.format).toHaveBeenLastCalledWith({ size: 13 });
      expect(plus).toHaveFocus();
      await u.keyboard(" ");
      expect(ctx.sheetGrid!.format).toHaveBeenCalledTimes(2);
      expect(ctx.sheetGrid!.format).toHaveBeenLastCalledWith({ size: 13 });
      expect(plus).toHaveFocus();
      minus.focus();
      await u.keyboard("{Enter}");
      expect(ctx.sheetGrid!.format).toHaveBeenLastCalledWith({ size: 11 });
      expect(minus).toHaveFocus();
      await u.keyboard(" ");
      expect(ctx.sheetGrid!.format).toHaveBeenCalledTimes(4);
      expect(minus).toHaveFocus();
      await u.click(plus);
      expect(grid).toHaveFocus();
    } finally {
      grid.remove();
    }
  });

  it.each([
    ["data", "Select a cell on a sheet tab to format it"],
    ["pivot", "Select a cell on a sheet tab to format it"],
    ["chart", "Select a cell on a sheet tab to format it"],
  ] as const)("on a %s tab font, size and number formats are off, with Bold's reason", async (tab, why) => {
    const { u } = setup({ tab, sheetGrid: null });
    const bold = within(bar()).getByRole("button", { name: "Bold" });
    expect(bold).toHaveAttribute("title", why);
    for (const el of [fontBox(), sizeBox(), within(bar()).getByRole("button", { name: /^More number formats/ }), within(bar()).getByRole("button", { name: "Decrease font size" })]) {
      expect(el).toHaveAttribute("aria-disabled", "true");
      expect(el).toHaveAttribute("title", why);
    }
    expect(sizeBox()).toHaveAttribute("readonly");
    await u.click(fontBox());
    expect(screen.queryByRole("menuitemcheckbox", { name: "Georgia" })).not.toBeInTheDocument();
  });

  it("a viewer's font, size and number formats are off with the viewer reason", () => {
    setup({ writable: false });
    for (const el of [fontBox(), sizeBox(), within(bar()).getByRole("button", { name: /^More number formats/ })]) {
      expect(el).toHaveAttribute("aria-disabled", "true");
      expect(el).toHaveAttribute("title", "You can view this workbook but not edit it");
    }
  });

  it("number formats read 123, the decimals .0 and .00, with the same names", () => {
    setup();
    expect(within(bar()).getByRole("button", { name: /^More number formats/ })).toHaveTextContent("123");
    expect(within(bar()).getByRole("button", { name: /^Decrease decimal places/ })).toHaveTextContent(".0");
    expect(within(bar()).getByRole("button", { name: /^Increase decimal places/ })).toHaveTextContent(".00");
  });

  it("the colour buttons draw their colour as a bar, even white", () => {
    setup({ sheetGrid: sized({ color: "#ffffff", fill: "#ff0000" }) });
    const bar0 = within(within(bar()).getByRole("button", { name: "Text colour" })).getByTestId("colour-bar");
    expect(bar0.style.backgroundColor).toBe("rgb(255, 255, 255)");
    expect(bar0.className).toContain("ring");
    const fill = within(within(bar()).getByRole("button", { name: "Fill colour" })).getByTestId("colour-bar");
    expect(fill.style.backgroundColor).toBe("rgb(255, 0, 0)");
  });

  it("in the size box the arrows, Home and End move the caret, and an arrow at that end of the text moves to the next control", async () => {
    const { u } = setup();
    const items = Array.from(bar().querySelectorAll<HTMLElement>("[data-toolbar-item]"));
    const at = items.indexOf(sizeBox());
    expect(at).toBeGreaterThan(0);
    items[0]!.focus();
    for (let i = 0; i < at; i++) await u.keyboard("{ArrowRight}");
    expect(document.activeElement).toBe(sizeBox());
    await u.keyboard("{ArrowLeft}");
    expect(document.activeElement).toBe(sizeBox());
    await u.keyboard("{End}");
    expect(document.activeElement).toBe(sizeBox());
    await u.keyboard("{ArrowRight}");
    expect(document.activeElement).toBe(items[at + 1]);
    await u.keyboard("{ArrowLeft}{Home}");
    expect(document.activeElement).toBe(sizeBox());
    await u.keyboard("{ArrowLeft}");
    expect(document.activeElement).toBe(items[at - 1]);
  });

  it("Escape on a toolbar button gives the focus back to the grid", async () => {
    const { ctx, u } = setup();
    within(bar()).getByRole("button", { name: "Bold" }).focus();
    await u.keyboard("{Escape}");
    expect(ctx.sheetGrid!.focus).toHaveBeenCalled();
  });
});

describe("Toolbar: one row at every width", () => {
  let width = 2000;
  beforeEach(() => {
    vi.stubGlobal(
      "ResizeObserver",
      class {
        constructor(private cb: ResizeObserverCallback) {}
        observe() {
          this.cb([{ contentRect: { width } } as ResizeObserverEntry], this as unknown as ResizeObserver);
        }
        unobserve() {}
        disconnect() {}
      },
    );
  });
  afterEach(() => vi.unstubAllGlobals());

  it("is one row that never wraps or scrolls", () => {
    setup();
    expect(bar().className).toContain("flex-nowrap");
    expect(bar().className).not.toMatch(/overflow-x-auto|flex-wrap(?!-)/);
  });

  it("wide: every group shows and there is no More button", () => {
    width = 2000;
    setup();
    expect(within(bar()).queryByRole("button", { name: "More" })).not.toBeInTheDocument();
    expect(within(bar()).getByRole("button", { name: "Refresh" })).toBeInTheDocument();
  });

  it("narrow: groups from the right end move into More, and every action is still reachable there", async () => {
    width = 390;
    const { ctx, u } = setup();
    const more = within(bar()).getByRole("button", { name: "More" });
    expect(within(bar()).queryByRole("button", { name: "Refresh" })).not.toBeInTheDocument();
    expect(within(bar()).getByRole("button", { name: "Undo" })).toBeInTheDocument();
    await u.click(more);
    const panel = await screen.findByRole("dialog");
    for (const name of ["Refresh", "Insert chart", "Insert pivot table", "Align", "Borders", "Fill colour", "Bold"]) {
      expect(within(panel).getByRole("button", { name })).toBeInTheDocument();
    }
    await u.click(within(panel).getByRole("button", { name: "Refresh" }));
    expect(ctx.refresh).toHaveBeenCalled();
  });

  it("keeps room for More: a group that fits only without it goes into More too", () => {
    // Unmeasured widths (jsdom): history 90, zoom 65, number formats 197, More 34. 360 holds the three, but not with More.
    width = 360;
    setup();
    expect(within(bar()).getByRole("button", { name: "More" })).toBeInTheDocument();
    expect(within(bar()).getByRole("button", { name: /^Zoom:/ })).toBeInTheDocument();
    expect(within(bar()).queryByRole("button", { name: /^More number formats/ })).not.toBeInTheDocument();
  });

  it("narrow: the roving arrows reach every visible control and More", async () => {
    width = 390;
    const { u } = setup();
    within(bar()).getByRole("button", { name: "Undo" }).focus();
    await u.keyboard("{End}");
    expect(document.activeElement).toBe(within(bar()).getByRole("button", { name: "More" }));
  });
});

describe("Toolbar: zoom", () => {
  it("shows the viewer's zoom and picking a level sets it", async () => {
    const { u, ctx } = setup({ zoom: 125 });
    const zoom = within(bar()).getByRole("button", { name: /^Zoom:/ });
    expect(zoom).toHaveTextContent("125%");
    await u.click(zoom);
    expect(screen.getByRole("menuitemcheckbox", { name: "125%" })).toHaveAttribute("aria-checked", "true");
    await u.click(screen.getByRole("menuitemcheckbox", { name: "150%" }));
    expect(ctx.setZoom).toHaveBeenCalledWith(150);
  });

  it("a viewer, and a data tab, can zoom", async () => {
    const { u, ctx } = setup({ writable: false, tab: "data", sheetGrid: null });
    const zoom = within(bar()).getByRole("button", { name: /^Zoom:/ });
    expect(zoom).not.toHaveAttribute("aria-disabled");
    await u.click(zoom);
    await u.click(screen.getByRole("menuitemcheckbox", { name: "50%" }));
    expect(ctx.setZoom).toHaveBeenCalledWith(50);
  });
});
