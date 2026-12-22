import { render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { Progress } from "../progress";

describe("Progress", () => {
  it("with no value is indeterminate: no aria-valuenow and a sliding segment, not a 0 % fill", () => {
    render(<Progress aria-label="Loading" value={null} />);
    const bar = screen.getByRole("progressbar", { name: "Loading" });
    expect(bar).not.toHaveAttribute("aria-valuenow");
    expect(bar).toHaveAttribute("data-state", "indeterminate");
    const indicator = screen.getByTestId("progress-indicator");
    expect(indicator).toHaveClass("progress-indeterminate");
    expect(indicator.style.transform).not.toBe("translateX(-100%)");
  });

  it("an omitted value is indeterminate too", () => {
    render(<Progress aria-label="Loading" />);
    expect(screen.getByRole("progressbar")).not.toHaveAttribute("aria-valuenow");
    expect(screen.getByTestId("progress-indicator")).toHaveClass("progress-indeterminate");
  });

  it("a value fills to that percent; 0 stays a determinate empty bar", () => {
    const { rerender } = render(<Progress aria-label="Loading" value={40} />);
    expect(screen.getByRole("progressbar")).toHaveAttribute("aria-valuenow", "40");
    expect(screen.getByTestId("progress-indicator").style.transform).toBe("translateX(-60%)");
    rerender(<Progress aria-label="Loading" value={0} />);
    expect(screen.getByRole("progressbar")).toHaveAttribute("aria-valuenow", "0");
    expect(screen.getByTestId("progress-indicator")).not.toHaveClass("progress-indeterminate");
  });
});
