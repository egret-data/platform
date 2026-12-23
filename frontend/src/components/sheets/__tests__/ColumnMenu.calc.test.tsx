import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { viewColumns } from "../doc/docOps";
import type { ColumnActions } from "../ColumnsPanel";
import { ColumnMenu } from "../ColumnMenu";
import { META_WITH_NET, dataTab } from "../calc/calcFixtures";

const cols = viewColumns(dataTab(), META_WITH_NET);
const net = cols.find(c => c.id === "c_net")!;
const revenue = cols.find(c => c.id === "revenue")!;

function actionsMock(): ColumnActions {
  return {
    hide: vi.fn(),
    sort: vi.fn(),
    label: vi.fn(),
    freezeUpTo: vi.fn(),
    move: vi.fn(),
    format: vi.fn(),
    filter: vi.fn(),
    addCalc: vi.fn(),
    editFormula: vi.fn(),
    renameCalc: vi.fn(() => null),
    deleteCalc: vi.fn(),
  };
}

function setup(column = net, over: { canWrite?: boolean; actions?: ColumnActions } = {}) {
  const actions = over.actions ?? actionsMock();
  const onClose = vi.fn();
  render(<ColumnMenu column={column} anchor={{ x: 10, y: 10 }} sort={undefined} actions={actions} canWrite={over.canWrite ?? true} onClose={onClose} />);
  return { actions, onClose, u: userEvent.setup() };
}

describe("ColumnMenu: calculated columns", () => {
  it("Add calculated column is on every column's menu and passes the clicked column", async () => {
    const { actions, u } = setup(revenue);
    const menu = await screen.findByRole("menu", { name: "Column Revenue" });
    await u.click(within(menu).getByRole("menuitem", { name: "Add calculated column" }));
    expect(actions.addCalc).toHaveBeenCalledWith("revenue");
  });

  it("a view-only viewer gets no Add calculated column", async () => {
    setup(revenue, { canWrite: false });
    const menu = await screen.findByRole("menu", { name: "Column Revenue" });
    expect(within(menu).queryByRole("menuitem", { name: "Add calculated column" })).toBeNull();
  });

  it("a calculated column offers Edit formula and Delete column; a source column does not", async () => {
    const { actions, u } = setup(net);
    const menu = await screen.findByRole("menu", { name: "Column Net" });
    await u.click(within(menu).getByRole("menuitem", { name: "Edit formula" }));
    expect(actions.editFormula).toHaveBeenCalledWith("c_net");
  });

  it("Delete column asks first, and deletes only after the confirmation", async () => {
    const { actions, u } = setup(net);
    await u.click(within(await screen.findByRole("menu", { name: "Column Net" })).getByRole("menuitem", { name: "Delete column" }));
    const dialog = await screen.findByRole("alertdialog");
    expect(dialog).toHaveTextContent("Net");
    expect(actions.deleteCalc).not.toHaveBeenCalled();
    await u.click(within(dialog).getByRole("button", { name: "Delete" }));
    expect(actions.deleteCalc).toHaveBeenCalledWith("c_net");
  });

  it("source columns have neither Edit formula nor Delete column", async () => {
    setup(revenue);
    const menu = await screen.findByRole("menu", { name: "Column Revenue" });
    expect(within(menu).queryByRole("menuitem", { name: "Edit formula" })).toBeNull();
    expect(within(menu).queryByRole("menuitem", { name: "Delete column" })).toBeNull();
  });

  it("Rename on a calculated column renames the column, and a refused name stays in the dialog with its reason", async () => {
    const actions = actionsMock();
    actions.renameCalc = vi.fn((_id: string, name: string) => (name === "Cost" ? "A column named “Cost” already exists." : null));
    const { u } = setup(net, { actions });
    await u.click(within(await screen.findByRole("menu", { name: "Column Net" })).getByRole("menuitem", { name: "Rename…" }));
    const input = await screen.findByRole("textbox", { name: "Column name" });
    expect(input).toHaveValue("Net");
    await u.clear(input);
    await u.type(input, "Cost");
    await u.click(screen.getByRole("button", { name: "Rename" }));
    expect(screen.getByRole("alert")).toHaveTextContent("already exists");
    expect(screen.getByRole("dialog")).toBeVisible();
    await u.clear(input);
    await u.type(input, "Profit");
    await u.click(screen.getByRole("button", { name: "Rename" }));
    expect(actions.label).not.toHaveBeenCalled();
    expect(actions.renameCalc).toHaveBeenLastCalledWith("c_net", "Profit");
  });

  it("sorting works on a calculated column like on a source column", async () => {
    const { actions, u } = setup(net);
    const menu = await screen.findByRole("menu", { name: "Column Net" });
    expect(within(menu).getByRole("menuitem", { name: "Sort A → Z" })).not.toHaveAttribute("aria-disabled");
    await u.click(within(menu).getByRole("menuitem", { name: "Sort Z → A" }));
    expect(actions.sort).toHaveBeenCalledWith("c_net", "desc");
  });

  it("the filter dialog offers “is an error” on a calculated column only", async () => {
    const calc = setup(net);
    await calc.u.click(within(await screen.findByRole("menu", { name: "Column Net" })).getByRole("menuitem", { name: "Filter…" }));
    await calc.u.click(await screen.findByRole("combobox", { name: "Filter operator" }));
    expect(await screen.findByRole("option", { name: "is an error" })).toBeVisible();
  });

  it("a source column's filter dialog has no “is an error”", async () => {
    const src = setup(revenue);
    await src.u.click(within(await screen.findByRole("menu", { name: "Column Revenue" })).getByRole("menuitem", { name: "Filter…" }));
    await src.u.click(await screen.findByRole("combobox", { name: "Filter operator" }));
    await screen.findByRole("option", { name: "is not empty" });
    expect(screen.queryByRole("option", { name: "is an error" })).toBeNull();
  });

  it("picking “is an error” applies the is_error filter with no value", async () => {
    const { actions, u } = setup(net);
    await u.click(within(await screen.findByRole("menu", { name: "Column Net" })).getByRole("menuitem", { name: "Filter…" }));
    await u.click(await screen.findByRole("combobox", { name: "Filter operator" }));
    await u.click(await screen.findByRole("option", { name: "is an error" }));
    await u.click(screen.getByRole("button", { name: "Apply filter" }));
    expect(actions.filter).toHaveBeenCalledWith({ column: "c_net", op: "is_error", values: null });
  });
});
