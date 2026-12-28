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

  it("lists the keys of a selected chart where a sheet can have charts", () => {
    vi.spyOn(navigator, "platform", "get").mockReturnValue("MacIntel");
    const view = render(<ShortcutsDialog open onOpenChange={vi.fn()} />);
    expect(screen.queryByRole("table", { name: "On a selected chart" })).toBeNull();
    view.rerender(<ShortcutsDialog open onOpenChange={vi.fn()} charts />);
    expect(screen.getByRole("table", { name: "On a selected chart" })).toBeInTheDocument();
    expect(keysOf("Move by one cell")).toEqual(["↑", "↓", "←", "→"]);
    expect(keysOf("Resize by one cell")).toEqual(["⇧↑", "⇧↓", "⇧←", "⇧→"]);
    expect(keysOf("Duplicate the chart")).toEqual(["⌘D"]);
    view.unmount();
    vi.spyOn(navigator, "platform", "get").mockReturnValue("Win32");
    render(<ShortcutsDialog open onOpenChange={vi.fn()} charts />);
    expect(keysOf("Duplicate the chart")).toEqual(["Ctrl+D"]);
    expect(keysOf("Previous chart")).toEqual(["Shift+Tab"]);
  });
});
