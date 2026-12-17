import { describe, it, expect } from "vitest";
import { render, screen } from "@testing-library/react";
import { BoxplotDisplaySection } from "../BoxplotDisplaySection";

describe("BoxplotDisplaySection on a server-aggregated result", () => {
  it("disables All points and explains why", () => {
    render(<BoxplotDisplaySection aggregated config={{ category: "g", value: "v" }} onChange={() => {}} />);
    expect(screen.getByRole("radio", { name: "All points" })).toBeDisabled();
    expect(screen.getByText("Only outliers are available for server-computed box plots")).toBeInTheDocument();
  });

  it("shows the effective outliers selection when a stored All points cannot be drawn", () => {
    render(<BoxplotDisplaySection aggregated config={{ category: "g", value: "v", points: "all" }} onChange={() => {}} />);
    expect(screen.getByRole("radio", { name: "Outliers only" })).toBeChecked();
    expect(screen.getByRole("radio", { name: "All points" })).toBeDisabled();
  });

  it("leaves All points available on a raw-row result", () => {
    render(<BoxplotDisplaySection config={{ category: "g", value: "v" }} onChange={() => {}} />);
    expect(screen.getByRole("radio", { name: "All points" })).toBeEnabled();
    expect(screen.queryByText("Only outliers are available for server-computed box plots")).toBeNull();
  });
});
