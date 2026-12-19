import { describe, expect, it, vi } from "vitest";
import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { DatasetColumn } from "@/api/datasets";
import { Button } from "@/components/ui/button";
import { fromFilters } from "../filterBuilder";
import { FilterEditor } from "../FilterEditor";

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
  col("name", "string"),
  col("country", "string"),
  col("amount", "numeric"),
  col("active", "boolean"),
  col("created_at", "temporal", true),
];

function mount(onApply = vi.fn(), initial?: ReturnType<typeof fromFilters>[number]) {
  render(
    <FilterEditor columns={COLUMNS} initial={initial} onApply={onApply}>
      <Button type="button">{initial ? "Edit" : "Add filter"}</Button>
    </FilterEditor>,
  );
  return onApply;
}

async function pick(name: string, option: string) {
  await userEvent.click(screen.getByRole("combobox", { name }));
  await userEvent.click(await screen.findByRole("option", { name: option }));
}

describe("FilterEditor", () => {
  it("adds a numeric between by typing the bounds character by character", async () => {
    const onApply = mount();
    await userEvent.click(screen.getByRole("button", { name: "Add filter" }));
    await pick("Column", "amount");
    await pick("Operator", "between");
    await userEvent.type(screen.getByLabelText("Minimum"), "10");
    await userEvent.type(screen.getByLabelText("Maximum"), "20");
    await userEvent.click(screen.getByRole("button", { name: "Apply" }));
    expect(onApply).toHaveBeenCalledWith([
      { col: "amount", op: "ge", value: 10 },
      { col: "amount", op: "le", value: 20 },
    ]);
  });

  it("disables Apply while the form is invalid and explains why", async () => {
    const onApply = mount();
    await userEvent.click(screen.getByRole("button", { name: "Add filter" }));
    expect(screen.getByRole("button", { name: "Apply" })).toBeDisabled();
    expect(screen.getByText("Pick a column.")).toBeInTheDocument();

    await pick("Column", "amount");
    expect(screen.getByRole("button", { name: "Apply" })).toBeDisabled();
    expect(screen.getByText("Enter a number.")).toBeInTheDocument();

    await pick("Operator", "between");
    await userEvent.type(screen.getByLabelText("Minimum"), "20");
    await userEvent.type(screen.getByLabelText("Maximum"), "10");
    expect(screen.getByText("The lower bound must be at most the upper bound.")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Apply" })).toBeDisabled();

    const max = screen.getByLabelText("Maximum");
    await userEvent.clear(max);
    await userEvent.type(max, "30");
    expect(screen.getByRole("button", { name: "Apply" })).toBeEnabled();
    await userEvent.click(screen.getByRole("button", { name: "Apply" }));
    expect(onApply).toHaveBeenCalledWith([
      { col: "amount", op: "ge", value: 20 },
      { col: "amount", op: "le", value: 30 },
    ]);
  });

  it("adds a string contains filter, says % and _ are wildcards, and types char by char", async () => {
    const onApply = mount();
    await userEvent.click(screen.getByRole("button", { name: "Add filter" }));
    await pick("Column", "name");
    await pick("Operator", "contains");
    const value = screen.getByLabelText("Value");
    await userEvent.type(value, "acme");
    expect(screen.getByText("% and _ are SQL wildcards.")).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Apply" }));
    expect(onApply).toHaveBeenCalledWith([{ col: "name", op: "like", value: "%acme%" }]);
  });

  it("trims and dedupes a typed in list", async () => {
    const onApply = mount();
    await userEvent.click(screen.getByRole("button", { name: "Add filter" }));
    await pick("Column", "country");
    await pick("Operator", "is one of");
    await userEvent.type(screen.getByLabelText("Values"), " , DE, DE ");
    await userEvent.click(screen.getByRole("button", { name: "Apply" }));
    expect(onApply).toHaveBeenCalledWith([{ col: "country", op: "in", value: ["DE"] }]);
  });

  it("prefills an edited chip, and Cancel discards the edit", async () => {
    const initial = fromFilters([{ col: "country", op: "in", value: ["DE", "FR"] }], COLUMNS)[0];
    const onApply = mount(vi.fn(), initial);
    const edit = screen.getByRole("button", { name: "Edit" });
    await userEvent.click(edit);
    expect(screen.getByRole("combobox", { name: "Column" })).toHaveTextContent("country");
    expect(screen.getByRole("combobox", { name: "Operator" })).toHaveTextContent("is one of");
    const values = screen.getByLabelText("Values");
    expect(values).toHaveValue("DE, FR");

    await userEvent.clear(values);
    await userEvent.type(values, "DE, FR, IT");
    await userEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(onApply).not.toHaveBeenCalled();

    await userEvent.click(edit);
    expect(screen.getByLabelText("Values")).toHaveValue("DE, FR");
    await userEvent.click(screen.getByRole("button", { name: "Apply" }));
    expect(onApply).toHaveBeenCalledWith([{ col: "country", op: "in", value: ["DE", "FR"] }]);
  });

  it("keeps a comma inside a saved string value through edit and Apply", async () => {
    const initial = fromFilters([{ col: "name", op: "eq", value: "Smith, John" }], COLUMNS)[0];
    const onApply = mount(vi.fn(), initial);
    await userEvent.click(screen.getByRole("button", { name: "Edit" }));
    expect(screen.getByLabelText("Value")).toHaveValue("Smith, John");
    await userEvent.click(screen.getByRole("button", { name: "Apply" }));
    expect(onApply).toHaveBeenCalledWith([{ col: "name", op: "eq", value: "Smith, John" }]);
  });

  it("keeps saved in-list items containing commas as they are", async () => {
    const initial = fromFilters([{ col: "name", op: "in", value: ["Smith, John", "Doe"] }], COLUMNS)[0];
    const onApply = mount(vi.fn(), initial);
    await userEvent.click(screen.getByRole("button", { name: "Edit" }));
    expect(screen.getByLabelText("Values")).toHaveValue("Smith, John, Doe");
    await userEvent.click(screen.getByRole("button", { name: "Apply" }));
    expect(onApply).toHaveBeenCalledWith([{ col: "name", op: "in", value: ["Smith, John", "Doe"] }]);
  });

  it("offers the boolean operators and applies is true without a value", async () => {
    const onApply = mount();
    await userEvent.click(screen.getByRole("button", { name: "Add filter" }));
    await pick("Column", "active");
    await userEvent.click(screen.getByRole("combobox", { name: "Operator" }));
    for (const label of ["is true", "is false", "is empty", "is not empty"]) {
      expect(screen.getByRole("option", { name: label })).toBeInTheDocument();
    }
    await userEvent.click(screen.getByRole("option", { name: "is false" }));
    expect(screen.getByRole("button", { name: "Apply" })).toBeEnabled();
    await userEvent.click(screen.getByRole("button", { name: "Apply" }));
    expect(onApply).toHaveBeenCalledWith([{ col: "active", op: "eq", value: false }]);
  });

  it("offers the temporal operators", async () => {
    mount();
    await userEvent.click(screen.getByRole("button", { name: "Add filter" }));
    await pick("Column", "created_at");
    await userEvent.click(screen.getByRole("combobox", { name: "Operator" }));
    for (const label of ["on", "before", "after", "on or before", "on or after", "is empty", "is not empty"]) {
      expect(screen.getByRole("option", { name: label })).toBeInTheDocument();
    }
  });
});
