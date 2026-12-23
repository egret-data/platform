import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { FUNCTIONS } from "../../formula/fixtures";
import type { FormulaCheckFn } from "../../formula/types";
import { viewColumns } from "../../doc/docOps";
import { META_WITH_NET, dataTab } from "../../calc/calcFixtures";
import { WorkbookFormulaBar, type ColumnBarProps } from "../WorkbookFormulaBar";

type FormulaBarProps = Omit<ColumnBarProps, "mode">;
const FormulaBar = (props: FormulaBarProps) => <WorkbookFormulaBar mode="column" {...props} />;

const cols = viewColumns(dataTab(), META_WITH_NET);
const net = cols.find(c => c.id === "c_net")!;
const revenue = cols.find(c => c.id === "revenue")!;

function setup(over: Partial<FormulaBarProps> = {}) {
  const props: FormulaBarProps = { column: net, tab: "t1", functions: FUNCTIONS, canWrite: true, onSave: vi.fn(), ...over };
  const u = userEvent.setup();
  const view = render(<FormulaBar {...props} />);
  return { props, u, view };
}

describe("FormulaBar", () => {
  it("selecting a calculated header puts its formula in the bar", () => {
    setup();
    expect(screen.getByRole("textbox", { name: "Formula" })).toHaveValue("=[@Revenue]-[@Cost]");
    expect(screen.getByText("Net")).toBeVisible();
  });

  it("Enter saves the edited formula for that column id; Esc puts the old one back and saves nothing", async () => {
    const { props, u } = setup();
    const box = screen.getByRole("textbox", { name: "Formula" });
    await u.click(box);
    await u.keyboard("{End}*2{Enter}");
    expect(props.onSave).toHaveBeenCalledTimes(1);
    expect(props.onSave).toHaveBeenCalledWith("c_net", "=[@Revenue]-[@Cost]*2");
    await u.type(box, "9{Escape}");
    expect(props.onSave).toHaveBeenCalledTimes(1);
    // Esc remounts the box with the saved formula, so the old element is gone.
    expect(screen.getByRole("textbox", { name: "Formula" })).toHaveValue("=[@Revenue]-[@Cost]");
  });

  it("does not save an unchanged formula, nor one that no longer starts with =", async () => {
    const { props, u } = setup();
    const box = screen.getByRole("textbox", { name: "Formula" });
    await u.click(box);
    await u.keyboard("{Enter}");
    expect(props.onSave).not.toHaveBeenCalled();
    await u.clear(box);
    await u.type(box, "12{Enter}");
    expect(props.onSave).not.toHaveBeenCalled();
    expect(screen.getByRole("alert")).toHaveTextContent(/start with =/i);
  });

  it("switching to another calculated column shows its formula, not the previous buffer", () => {
    const other = { ...net, id: "c_two", title: "Two", formula: "=1+1" };
    const { view, props } = setup();
    view.rerender(<FormulaBar {...props} column={other} />);
    expect(screen.getByRole("textbox", { name: "Formula" })).toHaveValue("=1+1");
  });

  it("a source column shows a read-only hint, not an editor", () => {
    setup({ column: revenue });
    expect(screen.queryByRole("textbox", { name: "Formula" })).toBeNull();
    expect(screen.getByText(/Select a calculated column/i)).toBeVisible();
  });

  it("no column selected shows the same hint", () => {
    setup({ column: null });
    expect(screen.queryByRole("textbox")).toBeNull();
  });

  it("a viewer who cannot write reads the formula but cannot edit it", () => {
    setup({ canWrite: false });
    expect(screen.queryByRole("textbox", { name: "Formula" })).toBeNull();
    expect(screen.getByText("=[@Revenue]-[@Cost]")).toBeVisible();
  });

  it("checks the formula against its tab key while it is edited", async () => {
    const check: FormulaCheckFn = vi.fn(async () => ({ ok: true, kind: "row" as const, type: "n" as const, refs: [], error: null }));
    const { u } = setup({ check });
    await u.click(screen.getByRole("textbox", { name: "Formula" }));
    await u.keyboard("+1");
    await waitFor(() => expect(check).toHaveBeenCalledWith({ tab: "t1", formula: "=[@Revenue]-[@Cost]+1", at: null }));
    expect(screen.queryByText(/not available yet/i)).toBeNull();
  });

  it("shows a clear state when formula checking and function help are unavailable (503)", () => {
    setup({ unavailable: true });
    expect(screen.getByText(/Formula help is not available yet/i)).toBeVisible();
    expect(screen.getByRole("textbox", { name: "Formula" })).toBeEnabled();
  });

  it("focusKey focuses the formula box (Fix on a broken column)", () => {
    const { view, props } = setup({ focusKey: 0 });
    view.rerender(<FormulaBar {...props} focusKey={1} />);
    expect(screen.getByRole("textbox", { name: "Formula" })).toHaveFocus();
  });
});

describe("WorkbookFormulaBar: sheet cell mode", () => {
  const cell = (over: Partial<Extract<React.ComponentProps<typeof WorkbookFormulaBar>, { mode: "cell" }>> = {}) => {
    const props = { onCommit: vi.fn(), onDone: vi.fn(), ...over };
    render(<WorkbookFormulaBar mode="cell" row={4} col={2} rows={100} cols={26} input="=1+2" tab="Sheet 1" functions={FUNCTIONS} canWrite {...props} />);
    return { props, u: userEvent.setup() };
  };

  it("shows the active cell's input and commits a changed one with the move", async () => {
    const { props, u } = cell();
    const box = screen.getByRole("textbox", { name: "Formula bar" });
    expect(box).toHaveValue("=1+2");
    await u.click(box);
    await u.keyboard("{End}3{Enter}");
    expect(props.onCommit).toHaveBeenCalledWith("=1+23", expect.objectContaining({ dRow: expect.any(Number) }));
  });

  it("Enter on an unchanged input commits nothing and hands focus back", async () => {
    const { props, u } = cell();
    await u.click(screen.getByRole("textbox", { name: "Formula bar" }));
    await u.keyboard("{Enter}");
    expect(props.onCommit).not.toHaveBeenCalled();
    expect(props.onDone).toHaveBeenCalled();
  });

  it("a viewer sees the input as text, with no editor", () => {
    cell({ canWrite: false });
    expect(screen.queryByRole("textbox", { name: "Formula bar" })).toBeNull();
    expect(screen.getByText("=1+2")).toBeVisible();
  });

  it("holds the name box when given one", () => {
    cell({ nameBox: { address: "C5", tabNames: ["Sheet 1"], limits: { rows: 100, cols: 26 }, onJump: vi.fn(), onDone: vi.fn() } });
    expect(screen.getByRole("textbox", { name: "Name box" })).toHaveValue("C5");
  });
});

describe("WorkbookFormulaBar: pivot and chart mode", () => {
  it("names the tab and has no editor", () => {
    render(<WorkbookFormulaBar mode="viz" kind="Pivot table" />);
    expect(screen.getByText("Pivot table")).toBeVisible();
    expect(screen.queryByRole("textbox")).toBeNull();
  });
});
