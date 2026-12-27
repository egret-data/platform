import { useState } from "react";
import { act, fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";

import { WorkbookTitle } from "../WorkbookTitle";

function setup(canRename = true) {
  const changes = vi.fn();
  /** The name as somebody else saved it. */
  let colleague: (name: string) => void = () => {};
  function Host() {
    const [name, setName] = useState("Budget 2027");
    colleague = setName;
    return <WorkbookTitle name={name} canRename={canRename} onChange={next => { changes(next); setName(next); }} />;
  }
  render(<Host />);
  return { u: userEvent.setup(), changes, colleague: (name: string) => act(() => colleague(name)), field: screen.getByRole("textbox", { name: "Workbook name" }) };
}

describe("workbook title", () => {
  it("has no visible border until it is edited", async () => {
    const { u, field } = setup();
    expect(field).toHaveClass("border-transparent", "bg-transparent", "focus-visible:border-ring", "focus-visible:ring-2");
    await u.click(field);
    expect(field).toHaveFocus();
  });

  it("tells each typed character, and Enter ends the edit", async () => {
    const { u, field, changes } = setup();
    await u.click(field);
    await u.keyboard(" v2");
    expect(changes.mock.calls.map(c => c[0])).toEqual(["Budget 2027 ", "Budget 2027 v", "Budget 2027 v2"]);
    await u.keyboard("{Enter}");
    expect(field).not.toHaveFocus();
    expect(field).toHaveValue("Budget 2027 v2");
    expect(changes).toHaveBeenCalledTimes(3);
  });

  it("Escape puts back the name from before this edit, not from an earlier one", async () => {
    const { u, field } = setup();
    await u.click(field);
    await u.keyboard("a{Enter}");
    await u.click(field);
    await u.keyboard("bc{Escape}");
    expect(field).toHaveValue("Budget 2027a");
    expect(field).not.toHaveFocus();
  });

  it("Escape without a change tells nothing", async () => {
    const { u, field, changes } = setup();
    await u.click(field);
    await u.keyboard("{Escape}");
    expect(changes).not.toHaveBeenCalled();
    expect(field).not.toHaveFocus();
  });

  it("Escape does not take back a colleague's rename, before or after something was typed", async () => {
    const { u, field, changes, colleague } = setup();
    await u.click(field);
    colleague("Budget 2028");
    await u.keyboard("{Escape}");
    expect(changes).not.toHaveBeenCalled();
    expect(field).toHaveValue("Budget 2028");
    await u.click(field);
    await u.keyboard("x");
    colleague("Budget 2029");
    await u.keyboard("y{Escape}");
    expect(field).toHaveValue("Budget 2029");
    expect(changes).toHaveBeenLastCalledWith("Budget 2029");
  });

  it("a blank name gives way to the one a colleague saved", async () => {
    const { u, field, colleague } = setup();
    await u.click(field);
    colleague("Budget 2028");
    await u.clear(field);
    await u.tab();
    expect(field).toHaveValue("Budget 2028");
  });

  it("a name left blank comes back", async () => {
    const { u, field } = setup();
    await u.clear(field);
    await u.keyboard("  ");
    await u.tab();
    expect(field).toHaveValue("Budget 2027");
  });

  it("leaves Enter and Escape to an IME that is composing", async () => {
    const { u, field, changes } = setup();
    await u.click(field);
    fireEvent.keyDown(field, { key: "Enter", isComposing: true });
    fireEvent.keyDown(field, { key: "Escape", isComposing: true });
    // Safari ends the composition first, then sends the key that ended it.
    fireEvent.keyDown(field, { key: "Enter", keyCode: 229 });
    expect(field).toHaveFocus();
    expect(changes).not.toHaveBeenCalled();
  });

  it("is only text for a person who may not rename", async () => {
    const { u, field, changes } = setup(false);
    expect(field).toHaveAttribute("readonly");
    expect(field).not.toHaveClass("hover:bg-muted");
    await u.click(field);
    await u.keyboard("x{Escape}");
    expect(changes).not.toHaveBeenCalled();
    expect(field).toHaveValue("Budget 2027");
  });
});
