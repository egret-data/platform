import { render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import type { SheetOps } from "../grid/sheet/useSheetOps";
import { CoeditBanner, CoeditWorkbookBanner } from "./CoeditBanner";

const ops = (over: Partial<SheetOps> = {}): SheetOps =>
  ({
    kept: null,
    keepFailed: false,
    problem: null,
    readOnly: null,
    reload: vi.fn(),
    dismissProblem: vi.fn(),
    discardKept: vi.fn(),
    ...over,
  }) as unknown as SheetOps;

const kept = {
  rows: [{ tab: "", cell: "A1", text: "hello", now: "" }],
  total: 1,
  copyText: "A1\thello",
  canReapply: false,
  why: "You can no longer edit this workbook. Your last changes are kept for you to copy.",
};

describe("CoeditBanner", () => {
  it("says nothing when there is no problem and nothing kept", () => {
    const { container } = render(<CoeditBanner ops={ops()} />);
    expect(container).toBeEmptyDOMElement();
  });

  it("shows the read-only sentence and the kept rows to copy", () => {
    render(
      <CoeditBanner
        ops={ops({
          readOnly: "20 people are editing. You can read along; editing opens when someone stops.",
          problem: { kind: "error", message: "20 people are editing. You can read along; editing opens when someone stops.", unsent: [], uncertain: false },
          kept,
        })}
      />,
    );
    expect(screen.getByRole("alert")).toHaveTextContent("20 people are editing.");
    expect(screen.getByLabelText("Unsaved changes")).toBeInTheDocument();
    expect(screen.getByText(/hello/)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Copy all" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Discard" })).toBeInTheDocument();
  });

  it("offers Reload for a base that is too old and nothing for the offline sentence", () => {
    const reload = vi.fn();
    const { rerender } = render(<CoeditBanner ops={ops({ problem: { kind: "error", message: "old", code: "version_too_old", unsent: [], uncertain: false }, reload })} />);
    expect(screen.getByRole("button", { name: "Reload" })).toBeInTheDocument();
    rerender(<CoeditBanner ops={ops({ problem: { kind: "error", message: "Offline. Your changes will be sent when you reconnect.", code: "offline", unsent: [], uncertain: true }, reload })} />);
    expect(screen.queryByRole("button", { name: "Reload" })).toBeNull();
    expect(screen.getByRole("alert")).toHaveTextContent("Offline.");
  });
});

describe("CoeditWorkbookBanner", () => {
  it("labels a deleted sheet by its remembered name, not its key", () => {
    render(
      <CoeditWorkbookBanner
        state={{
          kept: [{ tab: "s1", name: "Old sheet", kept }],
          problems: [{ tab: "s1", name: "Old sheet", message: "The sheet is gone.", readOnly: null }],
        }}
        tabNames={{}}
        onDiscard={vi.fn()}
      />,
    );
    expect(screen.getByRole("alert")).toHaveTextContent("Old sheet: The sheet is gone.");
    expect(screen.getByLabelText("Unsaved changes")).toHaveTextContent("Old sheet!A1: hello");
    expect(screen.queryByText(/s1:/)).toBeNull();
  });

  it("prefers the sheet's live name over the name cached with its queue entry", () => {
    render(
      <CoeditWorkbookBanner
        state={{
          kept: [{ tab: "s1", name: "Old name", kept }],
          problems: [{ tab: "s1", name: "Old name", message: "This change is based on an old state of the workbook. Reload and enter it again.", readOnly: null }],
        }}
        tabNames={{ s1: "Sales" }}
        onDiscard={vi.fn()}
      />,
    );
    expect(screen.getByRole("alert")).toHaveTextContent("Sales: This change is based on an old state");
    expect(screen.getByLabelText("Unsaved changes")).toHaveTextContent("Sales!A1: hello");
    expect(screen.queryByText(/Old name/)).toBeNull();
  });

  it("says a sheet that is not open could not keep its copy in storage", () => {
    render(
      <CoeditWorkbookBanner
        state={{
          kept: [],
          problems: [],
          trimmed: [{ tab: "s2", name: "Budget" }],
        }}
        excludeTab="s1"
        tabNames={{ s1: "Plan", s2: "Budget" }}
        onDiscard={vi.fn()}
      />,
    );
    expect(screen.getByRole("status")).toHaveTextContent("Budget: Some of your changes are only in this tab");
    expect(screen.getByRole("status")).toHaveTextContent("not kept if this page reloads or closes");
  });

  it("shows no trimmed warning for the open sheet, whose own pane banner carries it", () => {
    const { container } = render(
      <CoeditWorkbookBanner
        state={{ kept: [], problems: [], trimmed: [{ tab: "s1", name: "Plan" }] }}
        excludeTab="s1"
        tabNames={{ s1: "Plan" }}
        onDiscard={vi.fn()}
      />,
    );
    expect(container).toBeEmptyDOMElement();
  });
});
