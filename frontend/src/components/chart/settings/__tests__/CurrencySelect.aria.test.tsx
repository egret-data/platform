import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { CurrencySelect } from "../CurrencySelect";

// #1280: the combobox trigger carries the state its role requires, and it names the
// listbox it opens.
describe("CurrencySelect combobox ARIA", () => {
  it("toggles aria-expanded with the popover and controls the currency listbox", async () => {
    const user = userEvent.setup();
    render(<CurrencySelect value="USD" onChange={vi.fn()} />);
    const trigger = screen.getByRole("combobox", { name: "Currency" });
    expect(trigger).toHaveAttribute("aria-expanded", "false");

    await user.click(trigger);
    expect(trigger).toHaveAttribute("aria-expanded", "true");
    const controlled = document.getElementById(trigger.getAttribute("aria-controls") ?? "");
    expect(controlled).not.toBeNull();
    expect(controlled).toHaveAttribute("role", "listbox");

    await user.keyboard("{Escape}");
    expect(trigger).toHaveAttribute("aria-expanded", "false");
  });

  it("gives each picker its own listbox id, and each trigger controls its own listbox", async () => {
    const user = userEvent.setup();
    render(
      <>
        <CurrencySelect value="USD" onChange={vi.fn()} />
        <CurrencySelect value="EUR" onChange={vi.fn()} />
      </>,
    );
    const [first, second] = screen.getAllByRole("combobox", { name: "Currency" });
    const firstId = first.getAttribute("aria-controls");
    const secondId = second.getAttribute("aria-controls");
    expect(firstId).toBeTruthy();
    expect(secondId).toBeTruthy();
    expect(firstId).not.toBe(secondId);

    for (const [trigger, listboxId] of [[first, firstId], [second, secondId]] as const) {
      await user.click(trigger);
      const listbox = screen.getByRole("listbox", { name: "Currency" });
      expect(listbox.id).toBe(listboxId);
      await user.keyboard("{Escape}");
    }
  });
});
