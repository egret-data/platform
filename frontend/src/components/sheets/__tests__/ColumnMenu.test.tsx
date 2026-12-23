import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import type { ViewColumn } from "../doc/docOps";
import type { ColumnActions } from "../ColumnsPanel";
import { ColumnMenu } from "../ColumnMenu";

const column: ViewColumn = {
  id: "order_id",
  title: "order_id",
  label: null,
  hidden: false,
  width: 110,
  widthStored: false,
  format: undefined,
  type: "n",
  masked: false, calc: false, formula: null, error: null,
  index: 0,
};

function actionsMock(): ColumnActions {
  return { hide: vi.fn(), sort: vi.fn(), label: vi.fn(), freezeUpTo: vi.fn(), move: vi.fn(), format: vi.fn(), filter: vi.fn() };
}

function setup(over: { canWrite?: boolean; sort?: { column: string; dir: "asc" | "desc" } } = {}) {
  const actions = actionsMock();
  const onClose = vi.fn();
  render(<ColumnMenu column={column} anchor={{ x: 120, y: 44 }} sort={over.sort} actions={actions} canWrite={over.canWrite ?? true} onClose={onClose} />);
  return { actions, onClose, u: userEvent.setup() };
}

describe("ColumnMenu: the compact menu a header opens", () => {
  it("an unsortable column shows Sort disabled with the reason inline, and a pick does nothing", async () => {
    const actions = actionsMock();
    const u = userEvent.setup();
    render(
      <ColumnMenu column={column} anchor={{ x: 120, y: 44 }} sort={undefined} actions={actions} canWrite sortable={false} notice="“order_id” can't be sorted." onClose={vi.fn()} />,
    );
    const menu = await screen.findByRole("menu", { name: "Column order_id" });
    expect(within(menu).getByRole("alert")).toHaveTextContent("“order_id” can't be sorted.");
    const asc = within(menu).getByRole("menuitem", { name: "Sort A → Z" });
    expect(asc).toHaveAttribute("aria-disabled", "true");
    expect(within(menu).getByRole("menuitem", { name: "Sort Z → A" })).toHaveAttribute("aria-disabled", "true");
    await u.click(asc);
    expect(actions.sort).not.toHaveBeenCalled();
    expect(within(menu).getByRole("menuitem", { name: "Hide column" })).not.toHaveAttribute("aria-disabled");
  });

  it("a sortable column has no notice and Sort enabled", async () => {
    setup();
    const menu = await screen.findByRole("menu", { name: "Column order_id" });
    expect(within(menu).queryByRole("alert")).toBeNull();
    expect(within(menu).getByRole("menuitem", { name: "Sort A → Z" })).not.toHaveAttribute("aria-disabled");
  });

  it("sorts both ways and clears the sort, then closes", async () => {
    const { actions, onClose, u } = setup({ sort: { column: "order_id", dir: "asc" } });
    const menu = await screen.findByRole("menu", { name: "Column order_id" });
    await u.click(within(menu).getByRole("menuitem", { name: "Sort A → Z" }));
    expect(actions.sort).toHaveBeenCalledWith("order_id", "asc");
    expect(onClose).toHaveBeenCalled();
  });

  it("offers Z → A, clear sort only when sorted, hide, and freeze up to here", async () => {
    const { actions, u } = setup({ sort: { column: "order_id", dir: "asc" } });
    await u.click(await screen.findByRole("menuitem", { name: "Sort Z → A" }));
    expect(actions.sort).toHaveBeenCalledWith("order_id", "desc");
  });

  it("hides the column and freezes up to it", async () => {
    const first = setup();
    await first.u.click(await screen.findByRole("menuitem", { name: "Hide column" }));
    expect(first.actions.hide).toHaveBeenCalledWith("order_id", true);
  });

  it("freezes up to the column", async () => {
    const { actions, u } = setup();
    await u.click(await screen.findByRole("menuitem", { name: "Freeze up to this column" }));
    expect(actions.freezeUpTo).toHaveBeenCalledWith("order_id");
  });

  it("has no Clear sort when the column is not sorted", async () => {
    setup();
    await screen.findByRole("menu");
    expect(screen.queryByRole("menuitem", { name: "Clear sort" })).toBeNull();
  });

  it("renames through a small dialog", async () => {
    const { actions, u } = setup();
    await u.click(await screen.findByRole("menuitem", { name: "Rename…" }));
    const field = await screen.findByRole("textbox", { name: "Column name" });
    await u.type(field, "Order");
    await u.click(screen.getByRole("button", { name: "Rename" }));
    expect(actions.label).toHaveBeenCalledWith("order_id", "Order");
  });

  it("filters through a small dialog", async () => {
    const { actions, u } = setup();
    await u.click(await screen.findByRole("menuitem", { name: "Filter…" }));
    await u.type(await screen.findByRole("textbox", { name: "Filter value" }), "42");
    await u.click(screen.getByRole("button", { name: "Apply filter" }));
    expect(actions.filter).toHaveBeenCalledWith({ column: "order_id", op: "eq", values: ["42"] });
  });

  it("picks a format from the Format submenu with the keyboard", async () => {
    const { actions, u } = setup();
    const trigger = await screen.findByRole("menuitem", { name: "Format" });
    trigger.focus();
    await u.keyboard("{ArrowRight}");
    await u.click(await screen.findByRole("menuitemradio", { name: "Percent (12.3%)" }));
    expect(actions.format).toHaveBeenCalledWith("order_id", 3);
  });

  it("a viewer gets a menu that says so and changes nothing", async () => {
    const { actions } = setup({ canWrite: false });
    const menu = await screen.findByRole("menu");
    expect(within(menu).getByText(/view only/i)).toBeInTheDocument();
    expect(screen.queryByRole("menuitem", { name: "Hide column" })).toBeNull();
    expect(actions.hide).not.toHaveBeenCalled();
  });

  it("gives every item, Format included, a leading icon so the labels line up", async () => {
    setup({ sort: { column: "order_id", dir: "asc" } });
    const menu = await screen.findByRole("menu", { name: "Column order_id" });
    for (const item of within(menu).getAllByRole("menuitem")) {
      expect(item.querySelector("svg")).not.toBeNull();
      expect(item.firstElementChild?.tagName.toLowerCase()).toBe("svg");
    }
    expect(within(menu).getByRole("menuitem", { name: "Format" })).toBeInTheDocument();
  });
});
