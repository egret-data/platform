import { render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { ShortcutsDialog } from "../ShellDialogs";

afterEach(() => vi.restoreAllMocks());

/** The keys the dialog shows next to `label`. */
const keysOf = (label: string) => [...screen.getByRole("rowheader", { name: label }).closest("tr")!.querySelectorAll("kbd")].map(k => k.textContent);

describe("ShortcutsDialog", () => {
  it.each([
    ["Win32", ["Ctrl+B"], ["Ctrl+Y", "Ctrl+Shift+Z"]],
    ["MacIntel", ["⌘B"], ["⇧⌘Z"]],
  ])("on %s shows that platform's keys, and not Add comment, which this build does not have", (platform, bold, redo) => {
    vi.spyOn(navigator, "platform", "get").mockReturnValue(platform);
    render(<ShortcutsDialog open onOpenChange={vi.fn()} />);
    expect(keysOf("Bold")).toEqual(bold);
    expect(keysOf("Redo")).toEqual(redo);
    expect(screen.queryByRole("rowheader", { name: "Add comment" })).toBeNull();
  });
});
