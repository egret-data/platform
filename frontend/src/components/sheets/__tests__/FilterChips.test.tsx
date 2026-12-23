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

  it("is_null, not_null and is_error keep their labels", () => {
    chips([{ column: "region", op: "is_null" }, { column: "margin", op: "not_null" }, { column: "region2", op: "is_error" }]);
    const text = screen.getAllByRole("listitem").map(li => li.textContent);
    expect(text[0]).toContain("Region is empty");
    expect(text[1]).toContain("Margin is not empty");
    expect(text[2]).toContain("region2 is an error");
  });
});
