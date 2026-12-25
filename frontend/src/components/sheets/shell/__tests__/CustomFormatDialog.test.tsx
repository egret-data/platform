import { fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { CustomFormatDialog } from "../ShellDialogs";

function setup() {
  const onApply = vi.fn();
  render(<CustomFormatDialog open initial="" onApply={onApply} onOpenChange={vi.fn()} />);
  const field = screen.getByRole("textbox", { name: "Custom number format" });
  const type = (value: string) => fireEvent.change(field, { target: { value } });
  return { onApply, field, type };
}

describe("CustomFormatDialog", () => {
  it("applies 100 characters; at 101 it says the limit and Apply is off", async () => {
    const { onApply, field, type } = setup();
    type("0".repeat(100));
    expect(screen.queryByRole("alert")).toBeNull();
    await userEvent.setup().click(screen.getByRole("button", { name: "Apply" }));
    expect(onApply).toHaveBeenCalledWith("0".repeat(100));
    type("0".repeat(101));
    expect(screen.getByRole("alert")).toHaveTextContent("A format code can have at most 100 characters.");
    expect(field).toHaveAttribute("aria-invalid", "true");
    expect(screen.getByRole("button", { name: "Apply" })).toBeDisabled();
  });

  it("counts an emoji as one character and leaves out the spaces it trims", () => {
    const { type } = setup();
    type(`"${"😀".repeat(98)}"`);
    expect(screen.queryByRole("alert")).toBeNull();
    type(`   ${"0".repeat(100)}   `);
    expect(screen.queryByRole("alert")).toBeNull();
    expect(screen.getByRole("button", { name: "Apply" })).toBeEnabled();
  });
});
