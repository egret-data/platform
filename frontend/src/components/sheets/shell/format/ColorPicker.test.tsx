import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { ColorPicker } from "./ColorPicker";

function setup(value: string | null = null) {
  const onPick = vi.fn();
  const u = userEvent.setup();
  render(<ColorPicker label="Fill colour" value={value} onPick={onPick} />);
  return { onPick, u };
}

describe("ColorPicker", () => {
  it("has a 10 by 6 palette whose swatches are named and pick on click", async () => {
    const { onPick, u } = setup();
    const swatches = screen.getAllByRole("gridcell");
    expect(swatches).toHaveLength(60);
    await u.click(swatches[0]!);
    expect(onPick).toHaveBeenCalledWith(expect.stringMatching(/^#[0-9a-f]{6}$/));
  });

  it("walks the palette with the arrows, ten to a row, and Enter picks", async () => {
    const { onPick, u } = setup();
    const swatches = screen.getAllByRole("gridcell");
    swatches[0]!.focus();
    await u.keyboard("{ArrowRight}{ArrowDown}");
    expect(document.activeElement).toBe(swatches[11]);
    await u.keyboard("{Enter}");
    expect(onPick).toHaveBeenCalledTimes(1);
    expect(onPick.mock.calls[0]![0]).toBe(swatches[11]!.getAttribute("data-color"));
  });

  it("a custom colour typed char by char is invalid until it is #rrggbb", async () => {
    const { onPick, u } = setup();
    const input = screen.getByRole("textbox", { name: "Custom colour" });
    const apply = screen.getByRole("button", { name: "Apply colour" });
    await u.type(input, "#12g");
    expect(input).toHaveAttribute("aria-invalid", "true");
    expect(apply).toBeDisabled();
    await u.clear(input);
    await u.type(input, "#12ab9");
    expect(input).toHaveAttribute("aria-invalid", "true");
    expect(apply).toBeDisabled();
    await u.type(input, "f");
    expect(input).not.toHaveAttribute("aria-invalid", "true");
    expect(apply).toBeEnabled();
    await u.click(apply);
    expect(onPick).toHaveBeenCalledWith("#12ab9f");
  });

  it("a custom colour typed in capitals is picked in lowercase", async () => {
    const { onPick, u } = setup();
    await u.type(screen.getByRole("textbox", { name: "Custom colour" }), "#12AB9F");
    await u.click(screen.getByRole("button", { name: "Apply colour" }));
    expect(onPick).toHaveBeenCalledTimes(1);
    expect(onPick).toHaveBeenCalledWith("#12ab9f");
  });

  it("Reset picks null", async () => {
    const { onPick, u } = setup("#ff0000");
    await u.click(screen.getByRole("button", { name: "Reset" }));
    expect(onPick).toHaveBeenCalledWith(null);
  });
});
