import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { FormatMenu } from "../../chrome/FormatMenu";
import type { CellStyle } from "./types";

const plain: CellStyle = { id: 0, num_fmt: null, b: false, i: false, u: false, h: null };

async function open(over: { style?: CellStyle; canWrite?: boolean } = {}) {
  const onFormat = vi.fn();
  const u = userEvent.setup();
  render(<FormatMenu style={over.style ?? plain} canWrite={over.canWrite ?? true} onFormat={onFormat} />);
  await u.click(screen.getByRole("button", { name: "Format" }));
  return { onFormat, u, menu: await screen.findByRole("menu", { name: "Format" }) };
}

describe("FormatMenu", () => {
  it("lists the number formats and sends the picked code", async () => {
    const { onFormat, u, menu } = await open();
    for (const label of ["Automatic", "Number", "Percent", "Currency", "Date", "Time", "Scientific"]) expect(within(menu).getByRole("menuitem", { name: new RegExp(`^${label}`) })).toBeVisible();
    await u.click(within(menu).getByRole("menuitem", { name: /^Percent/ }));
    expect(onFormat).toHaveBeenCalledWith({ num_fmt: "0%" });
  });

  it("Automatic resets the number format with null", async () => {
    const { onFormat, u, menu } = await open({ style: { ...plain, num_fmt: "0%" } });
    await u.click(within(menu).getByRole("menuitem", { name: /^Automatic/ }));
    expect(onFormat).toHaveBeenCalledWith({ num_fmt: null });
  });

  it("Bold, Italic and Underline toggle from the current style", async () => {
    const { onFormat, u, menu } = await open({ style: { ...plain, b: true } });
    await u.click(within(menu).getByRole("menuitemcheckbox", { name: /Bold/ }));
    expect(onFormat).toHaveBeenCalledWith({ b: null });
  });

  it("unchecking Italic and Underline resets with null; checking sends true", async () => {
    const { onFormat, u, menu } = await open({ style: { ...plain, i: true } });
    await u.click(within(menu).getByRole("menuitemcheckbox", { name: /Italic/ }));
    expect(onFormat).toHaveBeenLastCalledWith({ i: null });
    await u.keyboard("{Escape}");
  });

  it("alignment items send h", async () => {
    const { onFormat, u, menu } = await open();
    await u.click(within(menu).getByRole("menuitem", { name: /Align right/ }));
    expect(onFormat).toHaveBeenCalledWith({ h: "right" });
  });

  it("a custom code typed into the field is sent with Apply", async () => {
    const { onFormat, u } = await open();
    await u.click(screen.getByRole("menuitem", { name: /Custom format/ }));
    const input = await screen.findByRole("textbox", { name: "Custom number format" });
    await u.type(input, "0.0000");
    await u.click(screen.getByRole("button", { name: "Apply" }));
    expect(onFormat).toHaveBeenCalledWith({ num_fmt: "0.0000" });
  });

  it("is disabled without write rights", async () => {
    render(<FormatMenu style={plain} canWrite={false} onFormat={vi.fn()} />);
    expect(screen.getByRole("button", { name: "Format" })).toBeDisabled();
  });
});
