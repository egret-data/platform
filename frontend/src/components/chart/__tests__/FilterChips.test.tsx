import { describe, expect, it, vi } from "vitest";
import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { ChartFilter } from "@/api/charts";
import type { DatasetColumn } from "@/api/datasets";
import { FilterChips } from "../FilterChips";

function col(name: string, type_generic: string, is_temporal = false): DatasetColumn {
  return {
    column_name: name,
    data_type: type_generic,
    type_generic,
    is_temporal,
    ordinal: 0,
    expression: null,
    verbose_name: "",
    description: "",
    is_calculated: false,
    groupby: true,
    filterable: true,
    format: "",
    semantic_type: "",
  };
}

const COLUMNS: DatasetColumn[] = [
  col("s", "string"),
  col("country", "string"),
  col("name", "string"),
  col("n", "numeric"),
  col("amount", "numeric"),
  col("d", "temporal", true),
  col("b", "boolean"),
];

describe("FilterChips", () => {
  it("renders a chip per filter and removes on ×", async () => {
    const onRemove = vi.fn();
    render(
      <FilterChips
        filters={[{ col: "region", op: "eq", value: "EU" }]}
        columns={[...COLUMNS, col("region", "string")]}
        onRemove={onRemove}
      />,
    );
    expect(screen.getByText("region is EU")).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: /remove filter/i }));
    expect(onRemove).toHaveBeenCalledWith([0]);
  });

  it("renders nothing when empty", () => {
    const { container } = render(<FilterChips filters={[]} columns={COLUMNS} onRemove={() => {}} />);
    expect(container).toBeEmptyDOMElement();
  });

  it("renders a grouped pair as one chip and removes both indices", async () => {
    const onRemove = vi.fn();
    render(
      <FilterChips
        filters={[
          { col: "amount", op: "ge", value: 10 },
          { col: "amount", op: "le", value: 20 },
        ]}
        columns={COLUMNS}
        onRemove={onRemove}
      />,
    );
    expect(screen.getByText("amount between 10 and 20")).toBeInTheDocument();
    expect(screen.getAllByRole("button", { name: /remove filter/i })).toHaveLength(1);
    await userEvent.click(screen.getByRole("button", { name: /remove filter/i }));
    expect(onRemove).toHaveBeenCalledWith([0, 1]);
  });

  const LABEL_CASES: Array<[string, ChartFilter[], string]> = [
    ["string is", [{ col: "s", op: "eq", value: "DE" }], "s is DE"],
    ["string is not", [{ col: "s", op: "ne", value: "DE" }], "s is not DE"],
    ["string contains", [{ col: "name", op: "like", value: "%acme%" }], 'name contains "acme"'],
    ["string does not contain", [{ col: "name", op: "not_like", value: "%acme%" }], 'name does not contain "acme"'],
    ["string starts with", [{ col: "name", op: "like", value: "acme%" }], 'name starts with "acme"'],
    ["string ends with", [{ col: "name", op: "like", value: "%acme" }], 'name ends with "acme"'],
    ["string is one of", [{ col: "country", op: "in", value: ["DE", "FR"] }], "country is one of DE, FR"],
    ["string is not one of", [{ col: "country", op: "not_in", value: ["DE", "FR"] }], "country is not one of DE, FR"],
    ["string is empty", [{ col: "s", op: "is_null" }], "s is empty"],
    ["string is not empty", [{ col: "s", op: "is_not_null" }], "s is not empty"],
    ["numeric =", [{ col: "amount", op: "eq", value: 5 }], "amount = 5"],
    ["numeric ≠", [{ col: "amount", op: "ne", value: 5 }], "amount ≠ 5"],
    ["numeric >", [{ col: "amount", op: "gt", value: 5 }], "amount > 5"],
    ["numeric ≥", [{ col: "amount", op: "ge", value: 100 }], "amount ≥ 100"],
    ["numeric <", [{ col: "amount", op: "lt", value: 5 }], "amount < 5"],
    ["numeric ≤", [{ col: "amount", op: "le", value: 5 }], "amount ≤ 5"],
    ["numeric between", [{ col: "amount", op: "ge", value: 10 }, { col: "amount", op: "le", value: 20 }], "amount between 10 and 20"],
    ["numeric is one of", [{ col: "n", op: "in", value: [1, 2] }], "n is one of 1, 2"],
    ["numeric is not one of", [{ col: "n", op: "not_in", value: [1, 2] }], "n is not one of 1, 2"],
    ["numeric is empty", [{ col: "n", op: "is_null" }], "n is empty"],
    ["numeric is not empty", [{ col: "n", op: "is_not_null" }], "n is not empty"],
    ["temporal on", [{ col: "d", op: "ge", value: "2026-01-15" }, { col: "d", op: "lt", value: "2026-01-16" }], "d on 2026-01-15"],
    ["temporal before", [{ col: "d", op: "lt", value: "2026-01-15" }], "d before 2026-01-15"],
    ["temporal after", [{ col: "d", op: "gt", value: "2026-01-15" }], "d after 2026-01-15"],
    ["temporal on or before", [{ col: "d", op: "le", value: "2026-01-15" }], "d on or before 2026-01-15"],
    ["temporal on or after", [{ col: "d", op: "ge", value: "2026-01-15" }], "d on or after 2026-01-15"],
    ["temporal between", [{ col: "d", op: "ge", value: "2026-01-01" }, { col: "d", op: "lt", value: "2026-02-01" }], "d between 2026-01-01 and 2026-01-31"],
    ["temporal is empty", [{ col: "d", op: "is_null" }], "d is empty"],
    ["temporal is not empty", [{ col: "d", op: "is_not_null" }], "d is not empty"],
    ["boolean is true", [{ col: "b", op: "eq", value: true }], "b is true"],
    ["boolean is false", [{ col: "b", op: "eq", value: false }], "b is false"],
    ["boolean is empty", [{ col: "b", op: "is_null" }], "b is empty"],
    ["boolean is not empty", [{ col: "b", op: "is_not_null" }], "b is not empty"],
    ["raw like pattern", [{ col: "name", op: "like", value: "a%b" }], 'name matches "a%b"'],
  ];

  it.each(LABEL_CASES)("renders the %s label from the operator table", (_name, filters, label) => {
    render(<FilterChips filters={filters} columns={COLUMNS} onRemove={() => {}} />);
    expect(screen.getByText(label)).toBeInTheDocument();
  });

  it("shows a missing column as a destructive error chip that can only be removed", async () => {
    const onRemove = vi.fn();
    const onReplace = vi.fn();
    render(
      <FilterChips
        filters={[{ col: "ghost", op: "eq", value: "x" }, { col: "s", op: "eq", value: "DE" }]}
        columns={COLUMNS}
        onRemove={onRemove}
        onReplace={onReplace}
      />,
    );
    const errorChip = screen.getByTitle("Column no longer in dataset — remove this filter");
    expect(errorChip).toHaveClass("border-destructive");
    expect(screen.getByText("ghost = x")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Edit filter: s is DE" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /Edit filter: ghost/ })).toBeNull();
    await userEvent.click(screen.getByRole("button", { name: "Remove filter ghost" }));
    expect(onRemove).toHaveBeenCalledWith([0]);
  });

  it("makes an editable chip a popover trigger when onReplace is given", async () => {
    const onReplace = vi.fn();
    render(
      <FilterChips
        filters={[{ col: "amount", op: "ge", value: 100 }]}
        columns={COLUMNS}
        onRemove={() => {}}
        onReplace={onReplace}
      />,
    );
    const edit = screen.getByRole("button", { name: "Edit filter: amount ≥ 100" });
    await userEvent.click(edit);
    expect(await screen.findByText("Edit filter")).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Apply" }));
    expect(onReplace).toHaveBeenCalledWith([0], [{ col: "amount", op: "ge", value: 100 }]);
  });
});
