import { act, fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "./select";

const later = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 20)); });
function setup() {
  render(
    <>
      <Select defaultValue="a">
        <SelectTrigger aria-label="Operator">
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          <SelectItem value="a">is</SelectItem>
          <SelectItem value="b">is greater than</SelectItem>
        </SelectContent>
      </Select>
      <input aria-label="Value" />
    </>,
  );
}

describe("where the focus is once a select's list is closed", () => {
  it("a field gone into right after the pick keeps it", async () => {
    setup();
    await userEvent.click(screen.getByRole("combobox"));
    const option = await screen.findByRole("option", { name: "is greater than" });
    // A busy page hears the next press before its own timers: nothing passes between the pick and the field.
    fireEvent.keyDown(option, { key: "Enter" });
    expect(screen.queryByRole("listbox")).toBeNull();
    act(() => screen.getByRole("textbox").focus());
    await later();
    expect(screen.getByRole("textbox")).toHaveFocus();
  });

  it("it is on the select again when nobody took it", async () => {
    setup();
    await userEvent.click(screen.getByRole("combobox"));
    await userEvent.click(await screen.findByRole("option", { name: "is greater than" }));
    await later();
    expect(screen.getByRole("combobox")).toHaveFocus();
    await userEvent.keyboard("{Enter}");
    await screen.findByRole("listbox");
    await userEvent.keyboard("{Escape}");
    await later();
    expect(screen.getByRole("combobox")).toHaveFocus();
  });
});
