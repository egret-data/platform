import { render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { ShortcutsDialog } from "../ShellDialogs";

afterEach(() => vi.restoreAllMocks());

/** The keys the dialog shows next to `label`. */
const keysOf = (label: string) => [...screen.getByRole("rowheader", { name: label }).closest("tr")!.querySelectorAll("kbd")].map(k => k.textContent);

describe("ShortcutsDialog", () => {
  it.each([
    ["Win32", ["Ctrl+B"], ["Ctrl+Y", "Ctrl+Shift+Z"], ["Ctrl+Alt+M"]],
    ["MacIntel", ["⌘B"], ["⇧⌘Z"], ["⌥⌘M"]],
  ])("on %s shows that platform's keys, and Add comment only when this person can comment", (platform, bold, redo, comment) => {
    vi.spyOn(navigator, "platform", "get").mockReturnValue(platform);
    const view = render(<ShortcutsDialog open onOpenChange={vi.fn()} />);
    expect(keysOf("Bold")).toEqual(bold);
    expect(keysOf("Redo")).toEqual(redo);
    expect(screen.queryByRole("rowheader", { name: "Add comment" })).toBeNull();
    view.rerender(<ShortcutsDialog open onOpenChange={vi.fn()} comments />);
    expect(keysOf("Add comment")).toEqual(comment);
  });
});
