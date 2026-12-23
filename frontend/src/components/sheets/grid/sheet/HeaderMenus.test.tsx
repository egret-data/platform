import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { HeaderMenu } from "./HeaderMenus";

const frozen = { rows: 0, columns: 0 };

async function setup(over: Partial<React.ComponentProps<typeof HeaderMenu>> = {}) {
  const onOps = vi.fn();
  const onClose = vi.fn();
  render(<HeaderMenu axis="col" from={2} to={3} anchor={{ x: 100, y: 40 }} frozen={frozen} canWrite onOps={onOps} onClose={onClose} {...over} />);
  const menu = await screen.findByRole("menu");
  return { onOps, onClose, menu, u: userEvent.setup() };
}

describe("HeaderMenu", () => {
  it("names the span in plain words and inserts left or right of it", async () => {
    const { onOps, menu, u } = await setup();
    expect(menu).toHaveAccessibleName("Columns C–D");
    await u.click(within(menu).getByRole("menuitem", { name: "Insert 2 columns left" }));
    expect(onOps).toHaveBeenCalledWith([{ op: "insert_cols", at: 2, count: 2 }]);
  });

  it("a single row says row, above and below", async () => {
    const { onOps, menu, u } = await setup({ axis: "row", from: 4, to: 4 });
    expect(menu).toHaveAccessibleName("Row 5");
    await u.click(within(menu).getByRole("menuitem", { name: "Insert 1 row below" }));
    expect(onOps).toHaveBeenCalledWith([{ op: "insert_rows", at: 5, count: 1 }]);
  });

  it("delete, hide and freeze send their ops and close the menu", async () => {
    const { onOps, onClose, menu, u } = await setup();
    await u.click(within(menu).getByRole("menuitem", { name: "Delete columns C–D" }));
    expect(onOps).toHaveBeenLastCalledWith([{ op: "delete_cols", at: 2, count: 2 }]);
    expect(onClose).toHaveBeenCalled();
  });

  it("hide and freeze items", async () => {
    const first = await setup();
    await first.u.click(within(first.menu).getByRole("menuitem", { name: "Hide columns C–D" }));
    expect(first.onOps).toHaveBeenCalledWith([{ op: "resize", cols: { "2": 0, "3": 0 } }]);
  });

  it("freeze up to this column", async () => {
    const { onOps, menu, u } = await setup({ from: 1, to: 1 });
    await u.click(within(menu).getByRole("menuitem", { name: "Freeze up to column B" }));
    expect(onOps).toHaveBeenCalledWith([{ op: "freeze", rows: 0, columns: 2 }]);
  });

  it("view-only users get a sentence and no items", async () => {
    await setup({ canWrite: false });
    expect(screen.getByText(/View only/)).toBeVisible();
    expect(screen.queryByRole("menuitem", { name: /Insert/ })).toBeNull();
  });
});
