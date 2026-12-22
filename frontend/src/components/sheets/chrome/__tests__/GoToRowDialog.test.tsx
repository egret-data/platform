import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { GoToRowDialog } from "../GoToRowDialog";

function setup(total: number | null = 1_000_000) {
  const onGo = vi.fn();
  const onOpenChange = vi.fn();
  render(<GoToRowDialog open total={total} onGo={onGo} onOpenChange={onOpenChange} />);
  return { onGo, onOpenChange, u: userEvent.setup() };
}

describe("GoToRowDialog", () => {
  it("goes to the typed 1-based row as a 0-based index and closes", async () => {
    const { onGo, onOpenChange, u } = setup();
    await u.type(screen.getByRole("textbox", { name: "Row number" }), "500000{Enter}");
    expect(onGo).toHaveBeenCalledWith(499_999);
    expect(onOpenChange).toHaveBeenCalledWith(false);
  });

  it("accepts thousands separators", async () => {
    const { onGo, u } = setup();
    await u.type(screen.getByRole("textbox", { name: "Row number" }), "1,000,000");
    await u.click(screen.getByRole("button", { name: "Go" }));
    expect(onGo).toHaveBeenCalledWith(999_999);
  });

  it.each(["0", "1000001", "-3", "12.5", "abc", ""])("refuses %j with the valid range and does not go", async value => {
    const { onGo, u } = setup();
    const field = screen.getByRole("textbox", { name: "Row number" });
    if (value !== "") await u.type(field, value);
    await u.click(screen.getByRole("button", { name: "Go" }));
    expect(onGo).not.toHaveBeenCalled();
    expect(screen.getByRole("alert").textContent).toBe("Enter a row number from 1 to 1,000,000.");
  });

  it("refuses a number past 2^53 instead of rounding it", async () => {
    const { onGo, u } = setup(null);
    await u.type(screen.getByRole("textbox", { name: "Row number" }), "9007199254740993{Enter}");
    expect(onGo).not.toHaveBeenCalled();
    expect(screen.getByRole("alert")).toBeTruthy();
  });

  it("without a known total accepts any positive row", async () => {
    const { onGo, u } = setup(null);
    await u.type(screen.getByRole("textbox", { name: "Row number" }), "42{Enter}");
    expect(onGo).toHaveBeenCalledWith(41);
  });
});
