import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { NameBox } from "../NameBox";

function setup(address = "B5") {
  const onJump = vi.fn();
  const onDone = vi.fn();
  const utils = render(<NameBox address={address} tabNames={["Orders", "Plan"]} limits={{ rows: 100, cols: 26 }} onJump={onJump} onDone={onDone} />);
  const box = screen.getByRole("textbox", { name: "Name box" });
  return { ...utils, box, onJump, onDone, u: userEvent.setup() };
}

describe("NameBox", () => {
  it("shows the active address", () => {
    expect(setup("B5").box).toHaveValue("B5");
  });

  it("follows the active cell while it is not being typed in", () => {
    const { rerender, box } = setup("B5");
    rerender(<NameBox address="C7" tabNames={[]} limits={{ rows: 100, cols: 26 }} onJump={vi.fn()} onDone={vi.fn()} />);
    expect(box).toHaveValue("C7");
  });

  it("typing C7 and Enter jumps there and hands focus back to the grid", async () => {
    const { box, u, onJump, onDone } = setup();
    await u.click(box);
    await u.keyboard("{Control>}a{/Control}");
    await u.keyboard("C7");
    await u.keyboard("{Enter}");
    expect(onJump).toHaveBeenCalledExactlyOnceWith({ kind: "cell", r: 6, c: 2 });
    expect(onDone).toHaveBeenCalledOnce();
  });

  it("hands focus back BEFORE it jumps: the grid reselects its first cell when it takes focus, which would undo the jump", async () => {
    const { box, u, onJump, onDone } = setup();
    await u.click(box);
    await u.keyboard("{Control>}a{/Control}C7{Enter}");
    expect(onDone.mock.invocationCallOrder[0]).toBeLessThan(onJump.mock.invocationCallOrder[0]!);
  });

  it("Esc puts the old address back and hands focus back", async () => {
    const { box, u, onJump, onDone } = setup();
    await u.click(box);
    await u.keyboard("{Control>}a{/Control}");
    await u.keyboard("Z9");
    await u.keyboard("{Escape}");
    expect(box).toHaveValue("B5");
    expect(onJump).not.toHaveBeenCalled();
    expect(onDone).toHaveBeenCalledOnce();
  });

  it("an address that does not exist marks the box invalid, says why, and does not move", async () => {
    const { box, u, onJump, onDone } = setup();
    await u.click(box);
    await u.keyboard("{Control>}a{/Control}");
    await u.keyboard("A0");
    await u.keyboard("{Enter}");
    expect(box).toHaveAttribute("aria-invalid", "true");
    expect(screen.getByRole("alert")).toHaveTextContent("Rows start at 1.");
    expect(box).toHaveAccessibleDescription("Rows start at 1.");
    expect(onJump).not.toHaveBeenCalled();
    expect(onDone).not.toHaveBeenCalled();
    await u.keyboard("x");
    expect(box).not.toHaveAttribute("aria-invalid", "true");
  });

  it("the tab list jumps to a tab", async () => {
    const { u, onJump } = setup();
    await u.click(screen.getByRole("button", { name: "Go to tab" }));
    await u.click(await screen.findByRole("menuitem", { name: "Plan" }));
    expect(onJump).toHaveBeenCalledExactlyOnceWith({ kind: "tab", tab: "Plan" });
  });
});

describe("NameBox with connected tables", () => {
  const tables = [{ id: "o1", name: "Orders", tab: "s1" }, { id: "o2", name: "Q1", tab: "s1" }];
  const show = () => {
    const onJump = vi.fn();
    const onDone = vi.fn();
    render(<NameBox address="Orders" tabNames={["Plan"]} tables={tables} limits={{ rows: 100, cols: 26 }} onJump={onJump} onDone={onDone} />);
    return { onJump, onDone, u: userEvent.setup() };
  };
  it("lists tables and sheets apart; a table no address can name is reached from here", async () => {
    const { u, onJump } = show();
    await u.click(screen.getByRole("button", { name: "Go to table or tab" }));
    const group = (name: string) => within(screen.getByRole("group", { name })).getAllByRole("menuitem").map(i => i.textContent);
    expect(group("Tables")).toEqual(["Orders", "Q1"]);
    expect(group("Sheets")).toEqual(["Plan"]);
    await u.click(screen.getByRole("menuitem", { name: "Q1" }));
    expect(onJump).toHaveBeenCalledExactlyOnceWith({ kind: "table", tab: "s1", id: "o2" });
  });
  it("the table picked in the list keeps the focus; after a sheet the button has it again", async () => {
    const target = document.createElement("button");
    document.body.append(target);
    const { u, onJump } = show();
    onJump.mockImplementation((jump: { kind: string }) => {
      if (jump.kind === "table") target.focus();
    });
    const button = screen.getByRole("button", { name: "Go to table or tab" });
    await u.click(button);
    await u.click(screen.getByRole("menuitem", { name: "Q1" }));
    await waitFor(() => expect(screen.queryByRole("menu")).toBeNull());
    expect(button).not.toHaveFocus();
    await u.click(button);
    await u.click(screen.getByRole("menuitem", { name: "Plan" }));
    await waitFor(() => expect(button).toHaveFocus());
    target.remove();
  });
  it("tells a jump from Escape: only a jump gives the keys to the sheet's cells", async () => {
    const { u, onDone } = show();
    const box = screen.getByRole("textbox", { name: "Name box" });
    await u.click(box);
    await u.keyboard("{Escape}");
    expect(onDone).toHaveBeenLastCalledWith(false);
    await u.click(box);
    await u.keyboard("{Control>}a{/Control}orders{Enter}");
    expect(onDone).toHaveBeenLastCalledWith(true);
  });
});
