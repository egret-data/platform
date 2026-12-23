import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { SheetOpsBanner } from "./SheetOpsBanner";
import type { SheetOps } from "./useSheetOps";

const base = { problem: null, unsavedCopy: null, reload: vi.fn(), dismissProblem: vi.fn(), dismissUnsavedCopy: vi.fn() };
const ops = (over: Partial<SheetOps>) => ({ ...base, ...over }) as unknown as SheetOps;

describe("SheetOpsBanner", () => {
  it("renders nothing without a problem or an unsaved copy", () => {
    const { container } = render(<SheetOpsBanner ops={ops({})} />);
    expect(container).toBeEmptyDOMElement();
  });

  it("a conflict says someone else saved and offers Reload", async () => {
    const reload = vi.fn();
    render(<SheetOpsBanner ops={ops({ reload, problem: { kind: "conflict", message: "changed", unsent: [[{ op: "set", r: 0, c: 0, input: "a" }]] } })} />);
    expect(screen.getByRole("alert")).toHaveTextContent(/changed by someone else/i);
    await userEvent.click(screen.getByRole("button", { name: "Reload" }));
    expect(reload).toHaveBeenCalled();
  });

  it("another error shows its message with Dismiss", async () => {
    const dismissProblem = vi.fn();
    render(<SheetOpsBanner ops={ops({ dismissProblem, problem: { kind: "error", message: "The calculation took too long.", unsent: [] } })} />);
    expect(screen.getByRole("alert")).toHaveTextContent("The calculation took too long.");
    await userEvent.click(screen.getByRole("button", { name: "Dismiss" }));
    expect(dismissProblem).toHaveBeenCalled();
  });

  it("a blocked paste is not repeated here: the grid shows it once, at the bottom, so the column headers stay visible", () => {
    const { container } = render(<SheetOpsBanner ops={ops({ problem: { kind: "error", message: "Your admin has turned off pasting.", code: "paste_blocked", unsent: [] } })} />);
    expect(container).toBeEmptyDOMElement();
  });

  it("an expired session error offers Reload too", () => {
    render(<SheetOpsBanner ops={ops({ problem: { kind: "error", message: "expired", code: "session_expired", unsent: [] } })} />);
    expect(screen.getByRole("button", { name: "Reload" })).toBeVisible();
  });

  it("after Reload the unsaved copy lists what was typed and can be copied or dismissed", async () => {
    const dismissUnsavedCopy = vi.fn();
    const writeText = vi.fn(async () => {});
    Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
    render(<SheetOpsBanner ops={ops({ dismissUnsavedCopy, unsavedCopy: [[{ op: "set", r: 0, c: 0, input: "hello" }, { op: "set", r: 4, c: 2, input: "=1+1" }]] })} />);
    expect(screen.getByRole("region", { name: "Unsaved changes" })).toHaveTextContent("A1");
    expect(screen.getByRole("region", { name: "Unsaved changes" })).toHaveTextContent("C5");
    await userEvent.click(screen.getByRole("button", { name: "Copy" }));
    expect(writeText).toHaveBeenCalledWith("A1\thello\nC5\t=1+1");
    await userEvent.click(screen.getByRole("button", { name: "Dismiss" }));
    expect(dismissUnsavedCopy).toHaveBeenCalled();
  });
});
