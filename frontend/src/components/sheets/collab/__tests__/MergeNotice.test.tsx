import { fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { MergeNotice } from "../MergeNotice";

describe("MergeNotice", () => {
  it("shows nothing without lines", () => {
    const { container } = render(<MergeNotice lines={[]} dismiss={() => undefined} />);
    expect(container).toBeEmptyDOMElement();
  });
  it("lists each line and closes on Dismiss", () => {
    const dismiss = vi.fn();
    render(<MergeNotice lines={["One.", "Two."]} dismiss={dismiss} />);
    expect(screen.getByRole("status")).toHaveTextContent("2 places to check");
    expect(screen.getAllByRole("listitem").map(li => li.textContent)).toEqual(["One.", "Two."]);
    fireEvent.click(screen.getByRole("button", { name: "Dismiss" }));
    expect(dismiss).toHaveBeenCalled();
  });
});
