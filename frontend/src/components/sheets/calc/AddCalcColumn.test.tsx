import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { FUNCTIONS } from "../formula/fixtures";
import { AddCalcColumn, type AddCalcColumnProps } from "./AddCalcColumn";

function setup(over: Partial<AddCalcColumnProps> = {}) {
  const props: AddCalcColumnProps = {
    tab: "t1",
    functions: FUNCTIONS,
    afterTitle: "Revenue",
    nameError: name => (name.trim().toLowerCase() === "revenue" ? "A column named “Revenue” already exists." : name.trim() === "" ? "Enter a name for the column." : null),
    onSubmit: vi.fn(),
    onClose: vi.fn(),
    ...over,
  };
  const u = userEvent.setup();
  render(<AddCalcColumn {...props} />);
  return { props, u };
}

describe("AddCalcColumn", () => {
  it("names where the column goes and starts the formula with =", () => {
    setup();
    expect(screen.getByRole("dialog", { name: "Add calculated column" })).toBeVisible();
    expect(screen.getByText(/after Revenue/i)).toBeVisible();
    expect(screen.getByRole("textbox", { name: "Formula" })).toHaveValue("=");
  });

  it("Add column submits the typed name and formula and closes", async () => {
    const { props, u } = setup();
    await u.type(screen.getByRole("textbox", { name: "Column name" }), "Net");
    await u.type(screen.getByRole("textbox", { name: "Formula" }), "[[@Revenue]-[[@Cost]");
    await u.click(screen.getByRole("button", { name: "Add column" }));
    expect(props.onSubmit).toHaveBeenCalledWith({ name: "Net", formula: "=[@Revenue]-[@Cost]" });
  });

  it("puts the autocomplete list in the dialog's layout, not floating, so the dialog's edge cannot clip it", async () => {
    const { u } = setup();
    await u.click(screen.getByRole("textbox", { name: "Formula" }));
    await u.keyboard("SU");
    const list = await screen.findByRole("listbox", { name: "Functions" });
    expect(screen.getByRole("dialog").contains(list)).toBe(true);
    // The wrapper that holds the list (and the argument help) must not be absolutely positioned inside the scrolling body.
    expect(list.parentElement!.parentElement!.className).not.toMatch(/\babsolute\b/);
  });

  it("Enter in the formula submits too", async () => {
    const { props, u } = setup();
    await u.type(screen.getByRole("textbox", { name: "Column name" }), "Net");
    await u.click(screen.getByRole("textbox", { name: "Formula" }));
    await u.keyboard("1+1{Enter}");
    expect(props.onSubmit).toHaveBeenCalledWith({ name: "Net", formula: "=1+1" });
  });

  it("refuses a duplicate name, an empty name and an empty formula, saying why", async () => {
    const { props, u } = setup();
    await u.type(screen.getByRole("textbox", { name: "Column name" }), "revenue");
    await u.click(screen.getByRole("textbox", { name: "Formula" }));
    await u.keyboard("1");
    await u.click(screen.getByRole("button", { name: "Add column" }));
    expect(props.onSubmit).not.toHaveBeenCalled();
    expect(screen.getByRole("alert")).toHaveTextContent("already exists");
    await u.clear(screen.getByRole("textbox", { name: "Column name" }));
    await u.click(screen.getByRole("button", { name: "Add column" }));
    expect(screen.getByRole("alert")).toHaveTextContent("Enter a name");
    await u.type(screen.getByRole("textbox", { name: "Column name" }), "Net");
    await u.clear(screen.getByRole("textbox", { name: "Formula" }));
    await u.click(screen.getByRole("button", { name: "Add column" }));
    expect(props.onSubmit).not.toHaveBeenCalled();
    expect(screen.getByRole("alert")).toHaveTextContent(/formula/i);
  });

  it("Cancel closes without submitting", async () => {
    const { props, u } = setup();
    await u.click(screen.getByRole("button", { name: "Cancel" }));
    expect(props.onClose).toHaveBeenCalled();
    expect(props.onSubmit).not.toHaveBeenCalled();
  });

  it("says formula checking is not available yet when the endpoints answer 503", () => {
    setup({ unavailable: true });
    expect(screen.getByText(/Formula help is not available yet/i)).toBeVisible();
  });
});
