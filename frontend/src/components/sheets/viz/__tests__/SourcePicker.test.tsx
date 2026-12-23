import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import type { VizSource } from "@/api/generated/model";
import { SourcePicker } from "../SourcePicker";

const tabs = [
  { key: "t1", name: "Sales", kind: "data" },
  { key: "t2", name: "Customers", kind: "data" },
  { key: "p1", name: "Revenue by region", kind: "pivot" },
  { key: "s1", name: "Plan", kind: "sheet" },
  { key: "c1", name: "Revenue chart", kind: "chart" },
  { key: "c2", name: "Other chart", kind: "chart" },
];

function setup(source: VizSource, over: Partial<React.ComponentProps<typeof SourcePicker>> = {}) {
  const onChange = vi.fn();
  render(<SourcePicker tabs={tabs} source={source} writable onChange={onChange} {...over} />);
  return { onChange, u: userEvent.setup() };
}

describe("SourcePicker", () => {
  it("lists data tabs, pivots and sheets, never chart tabs", async () => {
    const { u } = setup({ tab: "t1" });
    const picker = screen.getByRole("combobox", { name: "Chart source" });
    expect(picker).toHaveTextContent("Sales");
    await u.click(picker);
    const names = (await screen.findAllByRole("option")).map(o => o.textContent);
    expect(names).toEqual(["Sales", "Customers", "Revenue by region", "Plan (a range)"]);
  });

  it("picking a pivot sends the pivot source", async () => {
    const { u, onChange } = setup({ tab: "t1" });
    await u.click(screen.getByRole("combobox", { name: "Chart source" }));
    await u.click(await screen.findByRole("option", { name: "Revenue by region" }));
    expect(onChange).toHaveBeenCalledWith({ pivot: "p1" });
  });

  it("picking a sheet asks for a range, typed as A1:D13, with headers on", async () => {
    const { u, onChange } = setup({ tab: "t1" });
    await u.click(screen.getByRole("combobox", { name: "Chart source" }));
    await u.click(await screen.findByRole("option", { name: "Plan (a range)" }));
    expect(onChange).not.toHaveBeenCalled();
    const field = screen.getByRole("textbox", { name: "Range" });
    await u.type(field, "A1:D13{Enter}");
    expect(onChange).toHaveBeenCalledWith({ range: { tab: "s1", range: { r0: 0, c0: 0, r1: 12, c1: 3 }, headers: true } });
  });

  it("refuses text that is not a range, and a range over 10,000 cells, beside the field", async () => {
    const { u, onChange } = setup({ range: { tab: "s1", range: { r0: 0, c0: 0, r1: 1, c1: 1 }, headers: true } });
    const field = screen.getByRole("textbox", { name: "Range" });
    expect(field).toHaveValue("A1:B2");
    await u.clear(field);
    await u.type(field, "A1{Enter}");
    expect(screen.getByText("Type a range such as A1:D13.")).toBeInTheDocument();
    expect(field).toHaveAttribute("aria-invalid", "true");
    await u.clear(field);
    await u.type(field, "A1:A10001{Enter}");
    expect(screen.getByText("A chart can read at most 10,000 cells; this range has 10,001.")).toBeInTheDocument();
    expect(onChange).not.toHaveBeenCalled();
  });

  it("the headers switch keeps the range and flips headers", async () => {
    const range = { r0: 0, c0: 0, r1: 4, c1: 1 };
    const { u, onChange } = setup({ range: { tab: "s1", range, headers: true } });
    await u.click(screen.getByRole("checkbox", { name: "First row is headers" }));
    expect(onChange).toHaveBeenCalledWith({ range: { tab: "s1", range, headers: false } });
  });

  it("a source tab that is gone shows as unpicked", () => {
    setup({ tab: "gone" });
    expect(screen.getByRole("combobox", { name: "Chart source" })).toHaveTextContent("Pick a source");
  });

  it("is read-only for a viewer", () => {
    setup({ tab: "t1" }, { writable: false });
    expect(screen.getByRole("combobox", { name: "Chart source" })).toBeDisabled();
    expect(within(document.body).queryByRole("textbox", { name: "Range" })).toBeNull();
  });
});
