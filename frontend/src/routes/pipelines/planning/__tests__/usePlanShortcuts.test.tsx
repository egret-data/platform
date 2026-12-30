import { act, cleanup, render, screen } from "@testing-library/react";
import type { ReactNode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  PLAN_SHORTCUTS_KEY,
  readPlanShortcuts,
  usePlanShortcuts,
  writePlanShortcuts,
  type PlanShortcutHandlers,
} from "../usePlanShortcuts";

function Harness({ handlers, children }: { handlers: PlanShortcutHandlers; children?: ReactNode }) {
  usePlanShortcuts(handlers);
  return (
    <div>
      {children}
      <input aria-label="Text field" />
      <textarea aria-label="Text area" />
    </div>
  );
}

function press(init: KeyboardEventInit, target: EventTarget = window) {
  const event = new KeyboardEvent("keydown", { bubbles: true, cancelable: true, ...init });
  target.dispatchEvent(event);
  return event;
}

beforeEach(() => {
  localStorage.clear();
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("Plan shortcuts", () => {
  it("c opens New issue and / focuses search; handled keys default are prevented", () => {
    const newIssue = vi.fn();
    const search = vi.fn();
    render(<Harness handlers={{ newIssue, search }} />);
    expect(press({ key: "c" }).defaultPrevented).toBe(true);
    expect(newIssue).toHaveBeenCalledTimes(1);
    expect(search).not.toHaveBeenCalled();
    expect(press({ key: "/" }).defaultPrevented).toBe(true);
    expect(search).toHaveBeenCalledTimes(1);
    expect(newIssue).toHaveBeenCalledTimes(1);
  });

  it("ignores Ctrl, Cmd and Alt combinations", () => {
    const newIssue = vi.fn();
    const search = vi.fn();
    render(<Harness handlers={{ newIssue, search }} />);
    for (const modifier of [{ ctrlKey: true }, { metaKey: true }, { altKey: true }]) {
      expect(press({ key: "c", ...modifier }).defaultPrevented).toBe(false);
      expect(press({ key: "/", ...modifier }).defaultPrevented).toBe(false);
    }
    expect(newIssue).not.toHaveBeenCalled();
    expect(search).not.toHaveBeenCalled();
  });

  it("ignores key repeat and IME composition", () => {
    const newIssue = vi.fn();
    const search = vi.fn();
    render(<Harness handlers={{ newIssue, search }} />);
    press({ key: "c", repeat: true });
    press({ key: "/", repeat: true });
    press({ key: "c", isComposing: true });
    press({ key: "/", keyCode: 229 });
    expect(newIssue).not.toHaveBeenCalled();
    expect(search).not.toHaveBeenCalled();
  });

  it("does nothing while a field has the focus", () => {
    const newIssue = vi.fn();
    const search = vi.fn();
    render(<Harness handlers={{ newIssue, search }} />);
    const input = screen.getByLabelText("Text field");
    const area = screen.getByLabelText("Text area");
    input.focus();
    press({ key: "c" }, input);
    press({ key: "/" });
    area.focus();
    press({ key: "c" }, area);
    expect(newIssue).not.toHaveBeenCalled();
    expect(search).not.toHaveBeenCalled();
  });

  it("does nothing while a menu or dialog has the focus", () => {
    const newIssue = vi.fn();
    const search = vi.fn();
    render(
      <Harness handlers={{ newIssue, search }}>
        <div role="menu" tabIndex={-1}>
          <button type="button">Menu item</button>
        </div>
        <div role="dialog" aria-label="A dialog" tabIndex={-1}>
          <button type="button">Dialog action</button>
        </div>
      </Harness>,
    );
    const menuItem = screen.getByRole("button", { name: "Menu item" });
    menuItem.focus();
    press({ key: "c" }, menuItem);
    press({ key: "/" }, menuItem);
    const dialogAction = screen.getByRole("button", { name: "Dialog action" });
    dialogAction.focus();
    press({ key: "c" }, dialogAction);
    press({ key: "/" }, dialogAction);
    expect(newIssue).not.toHaveBeenCalled();
    expect(search).not.toHaveBeenCalled();
  });

  it("a contenteditable field is a field too", () => {
    const newIssue = vi.fn();
    render(
      <Harness handlers={{ newIssue }}>
        <div contentEditable suppressContentEditableWarning>
          edit me
        </div>
      </Harness>,
    );
    const editable = screen.getByText("edit me");
    press({ key: "c" }, editable);
    expect(newIssue).not.toHaveBeenCalled();
  });

  it("does not run a key whose handler the page did not supply", () => {
    const newIssue = vi.fn();
    render(<Harness handlers={{ newIssue }} />);
    expect(press({ key: "/" }).defaultPrevented).toBe(false);
    expect(newIssue).not.toHaveBeenCalled();
    cleanup();
    const search = vi.fn();
    render(<Harness handlers={{ search }} />);
    expect(press({ key: "c" }).defaultPrevented).toBe(false);
    expect(search).not.toHaveBeenCalled();
  });

  it("can be switched off and back on (WCAG 2.1.4)", () => {
    const newIssue = vi.fn();
    const search = vi.fn();
    render(<Harness handlers={{ newIssue, search }} />);
    act(() => writePlanShortcuts(false));
    expect(localStorage.getItem(PLAN_SHORTCUTS_KEY)).toBe("off");
    expect(readPlanShortcuts()).toBe(false);
    press({ key: "c" });
    press({ key: "/" });
    expect(newIssue).not.toHaveBeenCalled();
    expect(search).not.toHaveBeenCalled();
    act(() => writePlanShortcuts(true));
    expect(localStorage.getItem(PLAN_SHORTCUTS_KEY)).toBe("on");
    press({ key: "c" });
    expect(newIssue).toHaveBeenCalledTimes(1);
  });

  it("starts switched off when the stored preference is off", () => {
    localStorage.setItem(PLAN_SHORTCUTS_KEY, "off");
    const newIssue = vi.fn();
    render(<Harness handlers={{ newIssue }} />);
    press({ key: "c" });
    expect(newIssue).not.toHaveBeenCalled();
  });

  it("removes its listener on unmount (nothing on other pages)", () => {
    const newIssue = vi.fn();
    const { unmount } = render(<Harness handlers={{ newIssue }} />);
    press({ key: "c" });
    expect(newIssue).toHaveBeenCalledTimes(1);
    unmount();
    press({ key: "c" });
    expect(newIssue).toHaveBeenCalledTimes(1);
  });
});
