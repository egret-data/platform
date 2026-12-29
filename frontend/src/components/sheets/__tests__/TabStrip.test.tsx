import { act, fireEvent, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { TabStrip } from "../TabStrip";

const tabs = [
  { key: "t1", name: "Orders", kind: "data" as const },
  { key: "t2", name: "Customers", kind: "data" as const },
];

function setup(over: Partial<React.ComponentProps<typeof TabStrip>> = {}) {
  const props = {
    tabs,
    activeKey: "t1",
    writable: true,
    ...over,
    onSelect: vi.fn(),
    onRename: vi.fn(),
    onDelete: vi.fn(),
    onDuplicate: vi.fn(),
    onMove: vi.fn(),
    onNewSheetTab: vi.fn(),
    onNewDataTab: vi.fn(),
  };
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

  it("marks a tab somebody else is on with a dot and a name as text, never colour alone", () => {
    setup({ presenceDots: new Map([["t2", { names: ["Lan"], color: 4 }]]) });
    expect(screen.getByRole("tab", { name: "Orders" }).querySelector('[data-name="tab-presence"]')).toBeNull();
    const customers = screen.getByRole("tab", { name: /Customers/ });
    expect(customers).toHaveAccessibleName("Customers — Lan is on this sheet");
    expect(customers).toHaveAttribute("title", "Customers — Lan is on this sheet");
    const wrap = customers.querySelector<HTMLElement>('[data-name="tab-presence"]')!;
    expect(within(wrap).getByText("Lan is on this sheet")).toHaveClass("sr-only");
    const dot = wrap.querySelector<HTMLElement>("span[aria-hidden='true']")!;
    expect(dot.style.backgroundColor).toBe("var(--presence-4)");
  });

  it("names several people on one tab as words, and a name stays text", () => {
    setup({
      presenceDots: new Map([
        ["t1", { names: ["Lan", "Minh"], color: 2 }],
        ["t2", { names: ['<img src=x onerror="x">'], color: 3 }],
      ]),
    });
    expect(screen.getByRole("tab", { name: /Orders/ })).toHaveAccessibleName("Orders — Lan, Minh are on this sheet");
    expect(screen.getByRole("tab", { name: /Customers/ }).querySelector("img")).toBeNull();
  });

  it("keeps one tab in the tab order and moves focus between tabs with the arrow keys", async () => {
    const { u, onSelect } = setup();
    const [orders, customers] = screen.getAllByRole("tab");
    expect(orders).toHaveAttribute("tabindex", "0");
    expect(customers).toHaveAttribute("tabindex", "-1");
    orders!.focus();
    await u.keyboard("{ArrowRight}");
    expect(customers).toHaveFocus();
    await u.keyboard("{ArrowRight}");
    expect(orders).toHaveFocus();
    await u.keyboard("{ArrowLeft}");
    expect(customers).toHaveFocus();
    await u.keyboard("{Home}");
    expect(orders).toHaveFocus();
    await u.keyboard("{End}");
    expect(customers).toHaveFocus();
    expect(onSelect).not.toHaveBeenCalled();
    await u.keyboard("{Enter}");
    expect(onSelect).toHaveBeenCalledWith("t2");
  });

  it("F2 renames the focused tab and focus returns to it afterwards", async () => {
    const { u, onRename } = setup();
    screen.getByRole("tab", { name: "Customers" }).focus();
    await u.keyboard("{F2}");
    const field = screen.getByRole("textbox", { name: "Tab name" });
    expect(field).toHaveFocus();
    await u.clear(field);
    await u.type(field, "Clients{Enter}");
    expect(onRename).toHaveBeenCalledWith("t2", "Clients");
    expect(screen.getByRole("tab", { name: "Customers" })).toHaveFocus();
  });

  it("F2 does nothing in a read-only workbook", async () => {
    const { u } = setup({ writable: false });
    screen.getByRole("tab", { name: "Orders" }).focus();
    await u.keyboard("{F2}");
    expect(screen.queryByRole("textbox", { name: "Tab name" })).toBeNull();
  });

  it("the context-menu key opens the tab menu, and Esc returns focus to the tab", async () => {
    const { u } = setup();
    screen.getByRole("tab", { name: "Customers" }).focus();
    await u.keyboard("{ContextMenu}");
    await screen.findByRole("menu", { name: "Tab Customers" });
    await u.keyboard("{Escape}");
    expect(screen.queryByRole("menu")).toBeNull();
    expect(screen.getByRole("tab", { name: "Customers" })).toHaveFocus();
  });

  it("the + menu adds a sheet tab or opens the data-tab source picker", async () => {
    const { u, onNewSheetTab, onNewDataTab } = setup();
    await u.click(screen.getByRole("button", { name: "Add sheet" }));
    const menu = await screen.findByRole("menu");
    await u.click(within(menu).getByRole("menuitem", { name: "New sheet tab" }));
    expect(onNewSheetTab).toHaveBeenCalledTimes(1);
    expect(onNewDataTab).not.toHaveBeenCalled();
    await u.click(screen.getByRole("button", { name: "Add sheet" }));
    await u.click(await screen.findByRole("menuitem", { name: "New data tab…" }));
    expect(onNewDataTab).toHaveBeenCalledTimes(1);
  });

  it("the + button is named Add sheet", async () => {
    const { u } = setup();
    expect(screen.queryByRole("button", { name: "Add tab" })).toBeNull();
    await u.click(screen.getByRole("button", { name: "Add sheet" }));
    expect(await screen.findByRole("menuitem", { name: "New sheet tab" })).toBeInTheDocument();
  });

  it("All sheets lists every tab with the active one checked; picking one activates it", async () => {
    const { u, onSelect } = setup({ tabs: [...tabs, { key: "t3", name: "Plan", kind: "sheet" }] });
    await u.click(screen.getByRole("button", { name: "All sheets" }));
    const menu = await screen.findByRole("menu");
    const items = within(menu).getAllByRole("menuitemradio");
    expect(items.map(i => i.textContent)).toEqual(["Orders", "Customers", "Plan"]);
    expect(items[0]).toHaveAttribute("aria-checked", "true");
    expect(items[1]).toHaveAttribute("aria-checked", "false");
    await u.click(items[2]!);
    expect(onSelect).toHaveBeenCalledWith("t3");
  });

  it("a viewer still gets All sheets, but no Add sheet", () => {
    setup({ writable: false });
    expect(screen.getByRole("button", { name: "All sheets" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Add sheet" })).toBeNull();
  });

  it("a 40-character tab name is truncated with its full name as a tooltip", () => {
    const name = "A very long tab name with spaces 1234567";
    setup({ tabs: [{ key: "t1", name, kind: "sheet" }] });
    const tab = screen.getByRole("tab", { name });
    expect(tab).toHaveAttribute("title", name);
    expect(tab.className).toMatch(/max-w-/);
  });

  it("30 tabs overflow inside the tablist's own scroller, and the active tab is scrolled into view", () => {
    const many = Array.from({ length: 30 }, (_, i) => ({ key: `k${i}`, name: `Tab ${i}`, kind: "sheet" as const }));
    // vitest.setup.ts stubs HTMLElement.prototype.scrollIntoView, which shadows Element's.
    const scrollIntoView = vi.spyOn(HTMLElement.prototype, "scrollIntoView");
    setup({ tabs: many, activeKey: "k29" });
    expect(screen.getByRole("tablist").className).toMatch(/overflow-x-auto/);
    expect(scrollIntoView).toHaveBeenCalled();
    expect(scrollIntoView.mock.contexts.at(-1)).toBe(screen.getByRole("tab", { name: "Tab 29" }));
    scrollIntoView.mockRestore();
  });

  it("a viewer has no + button", () => {
    setup({ writable: false });
    expect(screen.queryByRole("button", { name: "Add sheet" })).toBeNull();
  });

  it("shows the kind of each tab with an icon a screen reader can name", () => {
    setup({ tabs: [tabs[0]!, { key: "s1", name: "Plan", kind: "sheet" }] });
    expect(screen.getByRole("tab", { name: "Orders" })).toHaveAccessibleDescription("Data tab");
    expect(screen.getByRole("tab", { name: "Plan" })).toHaveAccessibleDescription("Sheet tab");
    expect(within(screen.getByRole("tab", { name: "Orders" })).getByRole("img", { name: "Data tab" })).toHaveAttribute("data-kind", "data");
    expect(within(screen.getByRole("tab", { name: "Plan" })).getByRole("img", { name: "Sheet tab" })).toHaveAttribute("data-kind", "sheet");
  });

  describe("rename validation (spec §4.1)", () => {
    async function rename(u: ReturnType<typeof userEvent.setup>, from: string, to: string) {
      await u.dblClick(screen.getByRole("tab", { name: from }));
      const field = screen.getByRole("textbox", { name: "Tab name" });
      await u.clear(field);
      if (to !== "") await u.type(field, to);
      await u.keyboard("{Enter}");
      return field;
    }

    it("refuses another tab's name in a different case, says why, and keeps the field open", async () => {
      const { u, onRename } = setup();
      const field = await rename(u, "Customers", "orders");
      expect(onRename).not.toHaveBeenCalled();
      expect(field).toHaveFocus();
      expect(field).toHaveAttribute("aria-invalid", "true");
      expect(field).toHaveAccessibleDescription("Another tab is already called “Orders”. Choose a different name.");
      expect(screen.getByRole("alert")).toHaveTextContent("Another tab is already called “Orders”.");
      // Escape gives up: the old name stays and nothing is saved.
      await u.keyboard("{Escape}");
      expect(onRename).not.toHaveBeenCalled();
      expect(screen.getByRole("tab", { name: "Customers" })).toBeInTheDocument();
    });

    it("refuses 32 characters, forbidden characters, a __ prefix and a blank name", async () => {
      const { u, onRename } = setup();
      await rename(u, "Customers", "a".repeat(32));
      expect(screen.getByRole("alert")).toHaveTextContent("A tab name can be at most 31 characters.");
      await u.keyboard("{Escape}");
      await rename(u, "Customers", "Q1/Q2");
      expect(screen.getByRole("alert")).toHaveTextContent("can't contain any of these characters");
      await u.keyboard("{Escape}");
      await rename(u, "Customers", "__hidden");
      expect(screen.getByRole("alert")).toHaveTextContent("can't start with two underscores");
      await u.keyboard("{Escape}");
      await rename(u, "Customers", "   ");
      expect(screen.getByRole("alert")).toHaveTextContent("Type a name for the tab.");
      await u.keyboard("{Escape}");
      expect(onRename).not.toHaveBeenCalled();
    });

    it("accepts 31 characters, a Vietnamese name, and the tab's own name in another case", async () => {
      const { u, onRename } = setup();
      await rename(u, "Customers", "a".repeat(31));
      expect(onRename).toHaveBeenLastCalledWith("t2", "a".repeat(31));
      await rename(u, "Customers", "Khách hàng Đà Nẵng");
      expect(onRename).toHaveBeenLastCalledWith("t2", "Khách hàng Đà Nẵng");
      await rename(u, "Customers", "CUSTOMERS");
      expect(onRename).toHaveBeenLastCalledWith("t2", "CUSTOMERS");
      expect(screen.queryByRole("alert")).toBeNull();
    });

    it("clicking away from a refused name keeps the old name and says why it was not saved", async () => {
      const { u, onRename } = setup();
      await u.dblClick(screen.getByRole("tab", { name: "Customers" }));
      const field = screen.getByRole("textbox", { name: "Tab name" });
      await u.clear(field);
      await u.type(field, "Orders");
      await u.click(document.body);
      expect(onRename).not.toHaveBeenCalled();
      expect(screen.getByRole("tab", { name: "Customers" })).toBeInTheDocument();
      expect(screen.getByRole("status")).toHaveTextContent(
        "“Orders” was not saved: Another tab is already called “Orders”. Choose a different name.",
      );
      // The next rename starts clean.
      await u.dblClick(screen.getByRole("tab", { name: "Customers" }));
      expect(screen.queryByRole("status")).toBeNull();
    });

    it("the not-saved line clears itself after a few seconds", async () => {
      vi.useFakeTimers({ shouldAdvanceTime: true });
      try {
        const { onRename } = setup();
        const u = userEvent.setup({ advanceTimers: vi.advanceTimersByTime });
        await u.dblClick(screen.getByRole("tab", { name: "Customers" }));
        const field = screen.getByRole("textbox", { name: "Tab name" });
        await u.clear(field);
        await u.type(field, "Orders");
        await u.click(document.body);
        expect(onRename).not.toHaveBeenCalled();
        expect(screen.getByRole("status")).toHaveTextContent("was not saved");
        act(() => vi.advanceTimersByTime(7000));
        expect(screen.getByRole("status")).toHaveTextContent("was not saved");
        act(() => vi.advanceTimersByTime(1500));
        expect(screen.queryByRole("status")).toBeNull();
      } finally {
        vi.useRealTimers();
      }
    });
  });

  it("the tab menu duplicates a tab and moves it left or right", async () => {
    const { u, onDuplicate, onMove } = setup({ tabs: [...tabs, { key: "t3", name: "Plan", kind: "sheet" }] });
    await u.pointer({ keys: "[MouseRight]", target: screen.getByRole("tab", { name: "Customers" }) });
    await u.click(await screen.findByRole("menuitem", { name: "Duplicate" }));
    expect(onDuplicate).toHaveBeenCalledWith("t2");

    await u.pointer({ keys: "[MouseRight]", target: screen.getByRole("tab", { name: "Customers" }) });
    await u.click(await screen.findByRole("menuitem", { name: "Move left" }));
    expect(onMove).toHaveBeenLastCalledWith("t2", 0);
    await u.pointer({ keys: "[MouseRight]", target: screen.getByRole("tab", { name: "Customers" }) });
    await u.click(await screen.findByRole("menuitem", { name: "Move right" }));
    expect(onMove).toHaveBeenLastCalledWith("t2", 2);

    await u.pointer({ keys: "[MouseRight]", target: screen.getByRole("tab", { name: "Orders" }) });
    expect(await screen.findByRole("menuitem", { name: "Move left" })).toHaveAttribute("aria-disabled", "true");
    await u.keyboard("{Escape}");

    await u.pointer({ keys: "[MouseRight]", target: screen.getByRole("tab", { name: "Plan" }) });
    expect(await screen.findByRole("menuitem", { name: "Move right" })).toHaveAttribute("aria-disabled", "true");
    expect(screen.getByRole("menuitem", { name: "Move left" })).not.toHaveAttribute("aria-disabled");
  });

  describe("Download (S4 export)", () => {
    it("the tab menu has no Download items without sheet:export", async () => {
      const { u } = setup();
      await u.pointer({ keys: "[MouseRight]", target: screen.getByRole("tab", { name: "Customers" }) });
      await screen.findByRole("menu", { name: "Tab Customers" });
      expect(screen.queryByRole("menuitem", { name: /^Download/ })).toBeNull();
    });

    it("with sheet:export the tab menu downloads that tab as CSV or Excel", async () => {
      const onDownload = vi.fn();
      const { u } = setup({ onDownload });
      await u.pointer({ keys: "[MouseRight]", target: screen.getByRole("tab", { name: "Customers" }) });
      await u.click(await screen.findByRole("menuitem", { name: "Download as CSV" }));
      expect(onDownload).toHaveBeenLastCalledWith("t2", "csv");
      await u.pointer({ keys: "[MouseRight]", target: screen.getByRole("tab", { name: "Orders" }) });
      await u.click(await screen.findByRole("menuitem", { name: "Download as Excel (.xlsx)" }));
      expect(onDownload).toHaveBeenLastCalledWith("t1", "xlsx");
    });

    it("a viewer with sheet:export gets a menu with only the Download items", async () => {
      const onDownload = vi.fn();
      const { u } = setup({ writable: false, onDownload });
      await u.pointer({ keys: "[MouseRight]", target: screen.getByRole("tab", { name: "Orders" }) });
      const menu = await screen.findByRole("menu", { name: "Tab Orders" });
      expect(within(menu).getAllByRole("menuitem").map(i => i.textContent)).toEqual(["Download as CSV", "Download as Excel (.xlsx)"]);
    });
  });

  it("a chart tab's menu offers Download data as CSV or Excel", async () => {
    const onDownload = vi.fn();
    const { u } = setup({ onDownload, tabs: [...tabs, { key: "t3", name: "Sales chart", kind: "chart" }] });
    await u.pointer({ keys: "[MouseRight]", target: screen.getByRole("tab", { name: "Sales chart" }) });
    const menu = await screen.findByRole("menu", { name: "Tab Sales chart" });
    expect(within(menu).queryByRole("menuitem", { name: "Download as CSV" })).toBeNull();
    await u.click(within(menu).getByRole("menuitem", { name: "Download data as CSV" }));
    expect(onDownload).toHaveBeenLastCalledWith("t3", "csv");
    await u.pointer({ keys: "[MouseRight]", target: screen.getByRole("tab", { name: "Sales chart" }) });
    await u.click(await screen.findByRole("menuitem", { name: "Download data as Excel (.xlsx)" }));
    expect(onDownload).toHaveBeenLastCalledWith("t3", "xlsx");
  });

  it("a chart tab shows no Download data without sheet:export", async () => {
    const { u } = setup({ tabs: [...tabs, { key: "t3", name: "Sales chart", kind: "chart" }] });
    await u.pointer({ keys: "[MouseRight]", target: screen.getByRole("tab", { name: "Sales chart" }) });
    const menu = await screen.findByRole("menu", { name: "Tab Sales chart" });
    expect(within(menu).queryByRole("menuitem", { name: /Download/ })).toBeNull();
  });

  it("Duplicate works on a sheet tab as on a data tab", async () => {
    const { u, onDuplicate } = setup({ tabs: [...tabs, { key: "t3", name: "Plan", kind: "sheet" }] });
    await u.pointer({ keys: "[MouseRight]", target: screen.getByRole("tab", { name: "Plan" }) });
    const item = await screen.findByRole("menuitem", { name: "Duplicate" });
    expect(item).not.toHaveAttribute("aria-disabled");
    expect(item).not.toHaveAccessibleDescription();
    await u.click(item);
    expect(onDuplicate).toHaveBeenCalledWith("t3");
  });

  describe("max_tabs", () => {
    const LIMIT = "This workbook already has the most tabs allowed (2).";
    it("at the limit, New sheet tab, New data tab and Duplicate are off and say why", async () => {
      const { u, onNewSheetTab, onNewDataTab, onDuplicate } = setup({ maxTabs: 2 });
      await u.click(screen.getByRole("button", { name: "Add sheet" }));
      const sheet = await screen.findByRole("menuitem", { name: "New sheet tab" });
      const data = screen.getByRole("menuitem", { name: "New data tab…" });
      for (const item of [sheet, data]) {
        expect(item).toHaveAttribute("aria-disabled", "true");
        expect(item).toHaveAccessibleDescription(LIMIT);
      }
      await u.click(sheet);
      await u.click(data);
      expect(onNewSheetTab).not.toHaveBeenCalled();
      expect(onNewDataTab).not.toHaveBeenCalled();
      await u.keyboard("{Escape}");
      await u.pointer({ keys: "[MouseRight]", target: screen.getByRole("tab", { name: "Orders" }) });
      const duplicate = await screen.findByRole("menuitem", { name: "Duplicate" });
      expect(duplicate).toHaveAttribute("aria-disabled", "true");
      expect(duplicate).toHaveAccessibleDescription(LIMIT);
      await u.click(duplicate);
      expect(onDuplicate).not.toHaveBeenCalled();
    });

    it("below the limit, all three stay on", async () => {
      const { u } = setup({ maxTabs: 3 });
      await u.click(screen.getByRole("button", { name: "Add sheet" }));
      expect(await screen.findByRole("menuitem", { name: "New sheet tab" })).not.toHaveAttribute("aria-disabled");
      expect(screen.getByRole("menuitem", { name: "New data tab…" })).not.toHaveAttribute("aria-disabled");
    });

    it("defaults to 20 tabs when no limit is given", async () => {
      const many = Array.from({ length: 20 }, (_, i) => ({ key: `k${i}`, name: `T${i}`, kind: "data" as const }));
      const { u } = setup({ tabs: many, activeKey: "k0" });
      await u.click(screen.getByRole("button", { name: "Add sheet" }));
      expect(await screen.findByRole("menuitem", { name: "New sheet tab" })).toHaveAttribute("aria-disabled", "true");
    });
  });

  it("the tablist holds only tabs: + and All sheets sit outside it", () => {
    setup();
    const list = screen.getByRole("tablist", { name: "Workbook tabs" });
    expect(within(list).queryByRole("button", { name: "Add sheet" })).toBeNull();
    expect(within(list).queryByRole("button", { name: "All sheets" })).toBeNull();
    expect(screen.getByRole("button", { name: "Add sheet" })).toBeInTheDocument();
    for (const child of list.children) expect(child).toHaveAttribute("role", "tab");
  });

  it("dragging a tab onto another moves it to that place", () => {
    const { onMove } = setup({ tabs: [...tabs, { key: "t3", name: "Plan", kind: "sheet" }] });
    const store = new Map<string, string>();
    const dataTransfer = {
      setData: (k: string, v: string) => store.set(k, v),
      getData: (k: string) => store.get(k) ?? "",
      effectAllowed: "",
      dropEffect: "",
      types: ["text/x-egret-tab"],
    };
    const orders = screen.getByRole("tab", { name: "Orders" });
    const plan = screen.getByRole("tab", { name: "Plan" });
    expect(orders).toHaveAttribute("draggable", "true");
    fireEvent.dragStart(orders, { dataTransfer });
    fireEvent.dragOver(plan, { dataTransfer });
    fireEvent.drop(plan, { dataTransfer });
    expect(onMove).toHaveBeenCalledWith("t1", 2);
  });

  it("a viewer cannot drag tabs", () => {
    setup({ writable: false });
    expect(screen.getByRole("tab", { name: "Orders" })).toHaveAttribute("draggable", "false");
  });

  it("switches no tab behind an open dialog or menu", async () => {
    const { u, onSelect } = setup({ tabs: [...tabs, { key: "t3", name: "Plan", kind: "sheet" }], activeKey: "t2" });
    const tab = screen.getByRole("tab", { name: "Customers" });
    tab.focus();
    for (const role of ["dialog", "menu"] as const) {
      const over = document.createElement("div");
      over.setAttribute("role", role);
      document.body.append(over);
      try {
        await u.keyboard("{Alt>}{ArrowDown}{/Alt}");
        await u.keyboard("{Alt>}{ArrowUp}{/Alt}");
        await u.keyboard("{Control>}{Shift>}{PageDown}{/Shift}{/Control}");
        expect(onSelect, role).not.toHaveBeenCalled();
      } finally {
        over.remove();
      }
    }
  });

  it("Ctrl+Shift+PgDn/PgUp and Alt+Down/Up switch tabs and keep focus on the strip; plain Ctrl+PgDn/PgUp are the browser's", async () => {
    const three = [...tabs, { key: "t3", name: "Plan", kind: "sheet" as const }];
    const { u, onSelect } = setup({ tabs: three, activeKey: "t1" });
    screen.getByRole("tab", { name: "Orders" }).focus();
    await u.keyboard("{Control>}{PageDown}{/Control}");
    expect(onSelect).not.toHaveBeenCalled();
    await u.keyboard("{Control>}{Shift>}{PageDown}{/Shift}{/Control}");
    expect(onSelect).toHaveBeenLastCalledWith("t2");
    expect(screen.getByRole("tab", { name: "Customers" })).toHaveFocus();
    await u.keyboard("{Alt>}{ArrowDown}{/Alt}");
    expect(onSelect).toHaveBeenLastCalledWith("t3");
    expect(screen.getByRole("tab", { name: "Plan" })).toHaveFocus();
    await u.keyboard("{Alt>}{ArrowUp}{/Alt}");
    expect(onSelect).toHaveBeenLastCalledWith("t2");
    expect(screen.getByRole("tab", { name: "Customers" })).toHaveFocus();
    await u.keyboard("{Control>}{PageUp}{/Control}");
    expect(onSelect).toHaveBeenLastCalledWith("t2");
    await u.keyboard("{Control>}{Shift>}{PageUp}{/Shift}{/Control}");
    expect(onSelect).toHaveBeenLastCalledWith("t1");
    expect(screen.getByRole("tab", { name: "Orders" })).toHaveFocus();
  });

  it("the tab shortcuts stop at the first and the last tab", async () => {
    const { u, onSelect } = setup({ activeKey: "t2" });
    screen.getByRole("tab", { name: "Customers" }).focus();
    await u.keyboard("{Alt>}{ArrowDown}{/Alt}");
    expect(onSelect).not.toHaveBeenCalled();
    expect(screen.getByRole("tab", { name: "Customers" })).toHaveFocus();
  });

  it("draws a pivot tab and a chart tab with their own icons", () => {
    setup({ tabs: [tabs[0]!, { key: "p1", name: "Revenue by region", kind: "pivot" }, { key: "c1", name: "Revenue chart", kind: "chart" }] });
    const pivotIcon = within(screen.getByRole("tab", { name: "Revenue by region" })).getByRole("img", { name: "Pivot tab" });
    const chartIcon = within(screen.getByRole("tab", { name: "Revenue chart" })).getByRole("img", { name: "Chart tab" });
    expect(pivotIcon).toHaveAttribute("data-kind", "pivot");
    expect(chartIcon).toHaveAttribute("data-kind", "chart");
    const dataIcon = within(screen.getByRole("tab", { name: "Orders" })).getByRole("img", { name: "Data tab" });
    // Four kinds, four different drawings.
    expect(new Set([pivotIcon, chartIcon, dataIcon].map(i => i.getAttribute("class")?.match(/lucide-[a-z0-9-]+/g)?.join(" "))).size).toBe(3);
  });

  describe("deleting a tab other tabs read", () => {
    const withPivot = [...tabs, { key: "p1", name: "Revenue by region", kind: "pivot" as const }, { key: "c1", name: "Revenue chart", kind: "chart" as const }];
    const dependents = (key: string) => (key === "t1" ? [{ name: "Revenue by region", kind: "pivot", tab: true }, { name: "Revenue chart", kind: "chart", tab: true }] : []);

    it("asks 'Also delete …?', shows the extra warnings, and one confirm deletes once", async () => {
      const { u, onDelete } = setup({ tabs: withPivot, dependents, deleteExtra: () => <p>Revenue chart is on 2 dashboards</p> });
      await u.pointer({ keys: "[MouseRight]", target: screen.getByRole("tab", { name: "Orders" }) });
      await u.click(await screen.findByRole("menuitem", { name: "Delete" }));
      const dialog = await screen.findByRole("alertdialog");
      expect(dialog).toHaveTextContent("Also delete Revenue by region and Revenue chart?");
      expect(dialog).toHaveTextContent("Revenue chart is on 2 dashboards");
      await u.click(within(dialog).getByRole("button", { name: "Delete 3 tabs" }));
      expect(onDelete).toHaveBeenCalledTimes(1);
      expect(onDelete).toHaveBeenCalledWith("t1");
    });

    it.each([[["pivot"], "Delete tab and pivot"], [["pivot", "chart"], "Delete tab and 2 more"]])("readers that are objects on sheets (%s) are not counted as tabs", async (kinds, label) => {
      const { u } = setup({ tabs, dependents: () => kinds.map(kind => ({ name: `A ${kind}`, kind, tab: false })) });
      await u.pointer({ keys: "[MouseRight]", target: screen.getByRole("tab", { name: "Orders" }) });
      await u.click(await screen.findByRole("menuitem", { name: "Delete" }));
      expect(within(await screen.findByRole("alertdialog")).getByRole("button", { name: label })).toBeInTheDocument();
    });

    it("Cancel deletes nothing", async () => {
      const { u, onDelete } = setup({ tabs: withPivot, dependents });
      await u.pointer({ keys: "[MouseRight]", target: screen.getByRole("tab", { name: "Orders" }) });
      await u.click(await screen.findByRole("menuitem", { name: "Delete" }));
      await u.click(within(await screen.findByRole("alertdialog")).getByRole("button", { name: "Cancel" }));
      expect(onDelete).not.toHaveBeenCalled();
    });

    it("a tab nothing reads gets the plain dialog", async () => {
      const { u } = setup({ tabs: withPivot, dependents });
      await u.pointer({ keys: "[MouseRight]", target: screen.getByRole("tab", { name: "Customers" }) });
      await u.click(await screen.findByRole("menuitem", { name: "Delete" }));
      const dialog = await screen.findByRole("alertdialog");
      expect(dialog).not.toHaveTextContent("Also delete");
      expect(within(dialog).getByRole("button", { name: "Delete tab" })).toBeInTheDocument();
    });
  });
});
