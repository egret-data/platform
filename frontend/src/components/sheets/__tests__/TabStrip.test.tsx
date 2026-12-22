import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { TabStrip } from "../TabStrip";

const tabs = [
  { key: "t1", name: "Orders" },
  { key: "t2", name: "Customers" },
];

function setup(over: Partial<React.ComponentProps<typeof TabStrip>> = {}) {
  const props = { tabs, activeKey: "t1", writable: true, ...over, onSelect: vi.fn(), onRename: vi.fn(), onDelete: vi.fn() };
  render(<TabStrip {...props} />);
  return { ...props, u: userEvent.setup() };
}

describe("TabStrip", () => {
  it("has no button that looks like a tab and says Rename", () => {
    setup();
    expect(screen.queryByRole("button", { name: /rename/i })).toBeNull();
    expect(screen.getAllByRole("tab")).toHaveLength(2);
  });

  it("renames on double-click: Enter commits, Escape cancels", async () => {
    const { u, onRename } = setup();
    await u.dblClick(screen.getByRole("tab", { name: "Customers" }));
    const field = screen.getByRole("textbox", { name: "Tab name" });
    await u.clear(field);
    await u.type(field, "Clients{Enter}");
    expect(onRename).toHaveBeenCalledWith("t2", "Clients");

    onRename.mockClear();
    await u.dblClick(screen.getByRole("tab", { name: "Orders" }));
    await u.type(screen.getByRole("textbox", { name: "Tab name" }), "zzz{Escape}");
    expect(onRename).not.toHaveBeenCalled();
  });

  it("right-click opens a menu with Rename and Delete", async () => {
    const { u, onDelete, onRename } = setup();
    await u.pointer({ keys: "[MouseRight]", target: screen.getByRole("tab", { name: "Customers" }) });
    const menu = await screen.findByRole("menu", { name: "Tab Customers" });
    await u.click(within(menu).getByRole("menuitem", { name: "Rename" }));
    const field = await screen.findByRole("textbox", { name: "Tab name" });
    await u.clear(field);
    await u.type(field, "C2{Enter}");
    expect(onRename).toHaveBeenCalledWith("t2", "C2");

    await u.pointer({ keys: "[MouseRight]", target: screen.getByRole("tab", { name: "Orders" }) });
    await u.click(await screen.findByRole("menuitem", { name: "Delete" }));
    await u.click(await screen.findByRole("button", { name: "Delete tab" }));
    expect(onDelete).toHaveBeenCalledWith("t1");
  });

  it("cannot delete the only tab", async () => {
    const { u } = setup({ tabs: [tabs[0]!] });
    await u.pointer({ keys: "[MouseRight]", target: screen.getByRole("tab", { name: "Orders" }) });
    expect(await screen.findByRole("menuitem", { name: "Delete" })).toHaveAttribute("aria-disabled", "true");
  });

  it("a viewer can switch tabs but not rename or delete", async () => {
    const { u, onSelect, onRename } = setup({ writable: false });
    await u.dblClick(screen.getByRole("tab", { name: "Customers" }));
    expect(screen.queryByRole("textbox", { name: "Tab name" })).toBeNull();
    expect(onSelect).toHaveBeenCalledWith("t2");
    await u.pointer({ keys: "[MouseRight]", target: screen.getByRole("tab", { name: "Orders" }) });
    expect(screen.queryByRole("menuitem", { name: "Rename" })).toBeNull();
    expect(onRename).not.toHaveBeenCalled();
  });
});
