import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { SheetOpsBanner } from "./SheetOpsBanner";
import type { SheetOps } from "./useSheetOps";

const base = { problem: null, kept: null, keepFailed: false, reload: vi.fn(), dismissProblem: vi.fn(), reapplyKept: vi.fn(), discardKept: vi.fn() };
const row = (cell: string, text: string, now: string) => ({ tab: "", cell, text, now });
const kept = (over: Partial<NonNullable<SheetOps["kept"]>>): NonNullable<SheetOps["kept"]> => ({ rows: [], total: over.rows?.length ?? 0, canReapply: false, why: null, copyText: (over.rows ?? []).map(r => `${r.cell}\t${r.text}`).join("\n"), ...over });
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

  it("lists what was kept with Copy all, and offers Reapply only when it is safe", async () => {
    const reapplyKept = vi.fn();
    const writeText = vi.fn(async () => {});
    Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
    render(<SheetOpsBanner ops={ops({ reapplyKept, kept: kept({ rows: [row("A1", "hello", "old"), row("C5", "=1+1", "")], canReapply: true }) })} />);
    const region = screen.getByRole("region", { name: "Unsaved changes" });
    expect(region).toHaveTextContent("A1");
    expect(region).toHaveTextContent("hello");
    expect(region).toHaveTextContent("old");
    expect(region).toHaveTextContent("C5");
    await userEvent.click(screen.getByRole("button", { name: "Reapply" }));
    expect(reapplyKept).toHaveBeenCalledTimes(1);
    await userEvent.click(screen.getByRole("button", { name: "Copy all" }));
    expect(writeText).toHaveBeenCalledWith("A1\thello\nC5\t=1+1");
    expect(await screen.findByRole("status")).toHaveTextContent("Copied");
  });

  it("when reapplying is not safe the list and Copy all stay, there is no Reapply, and the reason is said", () => {
    render(<SheetOpsBanner ops={ops({ kept: kept({ rows: [row("B7", "text", "")], canReapply: false, why: "Rows, columns or tabs changed since, so B7 may be another cell now." }) })} />);
    expect(screen.queryByRole("button", { name: "Reapply" })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Copy all" })).toBeVisible();
    expect(screen.getByRole("region", { name: "Unsaved changes" })).toHaveTextContent("Rows, columns or tabs changed since");
  });

  it("Discard asks first and only the second step drops the list", async () => {
    const discardKept = vi.fn();
    render(<SheetOpsBanner ops={ops({ discardKept, kept: kept({ rows: [row("A1", "x", "")], canReapply: true }) })} />);
    await userEvent.click(screen.getByRole("button", { name: "Discard" }));
    expect(discardKept).not.toHaveBeenCalled();
    expect(screen.getByRole("alertdialog")).toHaveTextContent(/discard 1 unsaved change/i);
    await userEvent.click(screen.getByRole("button", { name: "Keep them" }));
    expect(discardKept).not.toHaveBeenCalled();
    expect(screen.getByRole("region", { name: "Unsaved changes" })).toBeVisible();
    await userEvent.click(screen.getByRole("button", { name: "Discard" }));
    await userEvent.click(screen.getByRole("button", { name: "Yes, discard" }));
    expect(discardKept).toHaveBeenCalledTimes(1);
  });

  it("says that edits are not kept when the storage cannot hold them", () => {
    render(<SheetOpsBanner ops={ops({ keepFailed: true })} />);
    expect(screen.getByRole("status")).toHaveTextContent(/not kept/i);
    expect(screen.getByRole("status")).toHaveTextContent(/keep typing/i);
  });

  it("long lists scroll and the count says how many there are", () => {
    const rows = Array.from({ length: 40 }, (_, i) => row(`A${i + 1}`, `v${i}`, ""));
    render(<SheetOpsBanner ops={ops({ kept: kept({ rows, canReapply: true }) })} />);
    expect(screen.getByRole("region", { name: "Unsaved changes" })).toHaveTextContent("40 unsaved changes");
  });

  describe("Copy all", () => {
    const withClipboard = (writeText: () => Promise<void>) => Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
    const list = (text: string) => kept({ rows: [row("A1", text, "")], copyText: `A1\t${text}` });

    it("when the browser refuses, says so and never says Copied; Discard then warns that nothing was copied", async () => {
      withClipboard(() => Promise.reject(new DOMException("denied", "NotAllowedError")));
      render(<SheetOpsBanner ops={ops({ kept: list("x") })} />);
      await userEvent.click(screen.getByRole("button", { name: "Copy all" }));
      expect(await screen.findByRole("alert")).toHaveTextContent(/could not copy/i);
      expect(screen.queryByText("Copied")).toBeNull();
      await userEvent.click(screen.getByRole("button", { name: "Discard" }));
      expect(screen.getByRole("alertdialog")).toHaveTextContent(/not copied/i);
    });

    it("Copied goes away when the list changes", async () => {
      withClipboard(() => Promise.resolve());
      const { rerender } = render(<SheetOpsBanner ops={ops({ kept: list("x") })} />);
      await userEvent.click(screen.getByRole("button", { name: "Copy all" }));
      expect(await screen.findByRole("status")).toHaveTextContent("Copied");
      rerender(<SheetOpsBanner ops={ops({ kept: list("y") })} />);
      expect(screen.queryByText("Copied")).toBeNull();
    });
  });
});
