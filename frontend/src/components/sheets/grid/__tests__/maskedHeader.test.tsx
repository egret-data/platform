import { render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import type { ViewColumn } from "../../doc/docOps";
import { MASKED_NOTE, MaskedColumnsA11y, MaskedHeaderTip, maskedHeaderNote } from "../maskedHeader";

const column = (masked: boolean | null): ViewColumn => ({
  id: "email", title: "email", label: null, hidden: false, width: 100, widthStored: false,
  format: undefined, type: "s", masked, calc: false, formula: null, error: null, index: 1,
});

describe("the masked indicator in a column header", () => {
  it("explains a masked column", () => {
    expect(maskedHeaderNote(column(true))).toBe("Values in this column are masked by a policy");
    expect(MASKED_NOTE).toBe("Values in this column are masked by a policy");
  });

  it("shows nothing for an unmasked column (false) and nothing for an unknown one (null): it never guesses", () => {
    expect(maskedHeaderNote(column(false))).toBeNull();
    expect(maskedHeaderNote(column(null))).toBeNull();
  });

  it("renders the tooltip only for a masked column", () => {
    const { rerender } = render(<MaskedHeaderTip column={column(true)} x={10} y={20} />);
    expect(screen.getByRole("tooltip")).toHaveTextContent("Values in this column are masked by a policy");
    for (const masked of [false, null]) {
      rerender(<MaskedHeaderTip column={column(masked)} x={10} y={20} />);
      expect(screen.queryByRole("tooltip")).toBeNull();
    }
    rerender(<MaskedHeaderTip column={undefined} x={10} y={20} />);
    expect(screen.queryByRole("tooltip")).toBeNull();
  });

  it("names each masked column for assistive tech (the canvas icon has no DOM); unmasked and unknown are not listed", () => {
    const cols = [{ ...column(true), id: "ssn", title: "ssn" }, { ...column(false), id: "a", title: "a" }, { ...column(null), id: "b", title: "b" }];
    render(<MaskedColumnsA11y columns={cols} />);
    const items = screen.getAllByRole("listitem");
    expect(items).toHaveLength(1);
    expect(items[0]).toHaveTextContent(/ssn.*masked/i);
    expect(screen.getByRole("list")).toHaveClass("sr-only");
  });
});
