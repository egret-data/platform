import { render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { FilterChips } from "@/components/sheets/ColumnsPanel";
import type { FilterSpec } from "@/api/generated/model";

const titles = new Map([["region", "Region"], ["margin", "Margin"]]);
const chips = (filters: FilterSpec[]) => render(<FilterChips filters={filters} titles={titles} onRemove={() => {}} canWrite />);

describe("sheet FilterChips operator labels", () => {
  it("an is_blank filter (a drill into a calculated column's blank group) reads in words, not as the raw operator", () => {
    chips([{ column: "margin", op: "is_blank" }]);
    const chip = screen.getByRole("listitem");
    expect(chip).toHaveTextContent("Margin is empty or an error");
    expect(chip).not.toHaveTextContent("is_blank");
  });

  it.each([
    ["le", ["40"], "Region is at most 40"],
    ["ge", ["40"], "Region is at least 40"],
    ["in", ["a", "b"], "Region is one of a, b"],
    ["not_in", ["a", "b"], "Region is none of a, b"],
    ["between", ["1", "9"], "Region is between 1 and 9"],
  ] as const)("%s, which the menu does not offer but a document can hold, reads in words", (op, values, text) => {
    chips([{ column: "region", op, values: [...values] }]);
    expect(screen.getByRole("listitem").textContent).toBe(text);
  });

  it("is_null, not_null and is_error keep their labels", () => {
    chips([{ column: "region", op: "is_null" }, { column: "margin", op: "not_null" }, { column: "region2", op: "is_error" }]);
    const text = screen.getAllByRole("listitem").map(li => li.textContent);
    expect(text[0]).toContain("Region is empty");
    expect(text[1]).toContain("Margin is not empty");
    expect(text[2]).toContain("region2 is an error");
  });
});
