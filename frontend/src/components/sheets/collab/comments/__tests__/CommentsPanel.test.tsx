import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useState } from "react";
import { describe, expect, it, vi } from "vitest";
import CommentsPanel, { type CommentsPanelProps } from "../CommentsPanel";
import type { Comments } from "../useComments";
import { thread } from "./fixtures";

function comments(over: Partial<Comments> = {}): Comments {
  return {
    status: "ready",
    error: null,
    visible: true,
    canComment: true,
    open: [],
    openNext: null,
    openCount: 0,
    resolved: null,
    resolvedNext: null,
    draft: "",
    setDraft: vi.fn(),
    loadResolved: vi.fn(async () => undefined),
    loadMore: vi.fn(async () => undefined),
    refresh: vi.fn(),
    create: vi.fn(async () => null),
    reply: vi.fn(async () => null),
    edit: vi.fn(async () => null),
    remove: vi.fn(async () => null),
    resolve: vi.fn(async () => null),
    ...over,
  };
}

const tabName = (key: string) => (key === "s1" ? "Sales" : undefined);
const cellTarget = { anchor: { kind: "cell" as const, tab: "s1", r: 11, c: 1 }, label: "B12" };

function Host(props: Partial<CommentsPanelProps> & { c?: Comments }) {
  const [draft, setDraft] = useState("");
  const c = { ...(props.c ?? comments()), draft, setDraft };
  return <CommentsPanel comments={c} target={cellTarget} tabName={tabName} onShow={vi.fn()} {...props} />;
}

describe("CommentsPanel", () => {
  it("creates a thread on the selected cell with the typed text", async () => {
    const c = comments();
    render(<Host c={c} />);
    await userEvent.type(screen.getByRole("textbox", { name: "Comment on B12" }), "Why?");
    await userEvent.click(screen.getByRole("button", { name: "Comment" }));
    expect(c.create).toHaveBeenCalledWith(cellTarget.anchor, "Why?");
  });

  it("keeps the typed text when the selection changes and sends to the new cell", async () => {
    const c = comments();
    const { rerender } = render(<Host c={c} />);
    await userEvent.type(screen.getByRole("textbox", { name: "Comment on B12" }), "Moved");
    const next = { anchor: { kind: "cell" as const, tab: "s1", r: 2, c: 2 }, label: "C3" };
    rerender(<Host c={c} target={next} />);
    const box = screen.getByRole("textbox", { name: "Comment on C3" });
    expect(box).toHaveValue("Moved");
    await userEvent.click(screen.getByRole("button", { name: "Comment" }));
    expect(c.create).toHaveBeenCalledWith(next.anchor, "Moved");
  });

  it("a reader who cannot comment gets the threads and no box", () => {
    render(<Host c={comments({ canComment: false, open: [thread()], openCount: 1 })} />);
    expect(screen.queryByRole("textbox", { name: /Comment on/ })).toBeNull();
    expect(screen.getByText("Check this total")).toBeInTheDocument();
  });

  it("filters Open, Resolved and Detached", async () => {
    const attached = thread({ comments: [{ ...thread().comments[0]!, body: "attached one" }] });
    const loose = thread({ place: { detached: "line_deleted" }, comments: [{ ...thread().comments[0]!, body: "loose one" }] });
    const done = thread({ resolved: { by: { id: "u", name: "Minh" }, at: "2026-12-25T10:00:00Z" }, comments: [{ ...thread().comments[0]!, body: "done one" }] });
    const c = comments({ open: [attached, loose], openCount: 2, resolved: [done] });
    render(<Host c={c} />);
    const filters = screen.getByRole("group", { name: "Show" });
    expect(within(filters).getByRole("button", { name: "Open (1)" })).toHaveAttribute("aria-pressed", "true");
    expect(screen.getByText("attached one")).toBeInTheDocument();
    expect(screen.queryByText("loose one")).toBeNull();
    await userEvent.click(within(filters).getByRole("button", { name: "Detached (1)" }));
    expect(screen.getByText("loose one")).toBeInTheDocument();
    expect(screen.getByText("Cell deleted (was B12)")).toBeInTheDocument();
    await userEvent.click(within(filters).getByRole("button", { name: "Resolved" }));
    expect(c.loadResolved).toHaveBeenCalled();
    expect(screen.getByText("done one")).toBeInTheDocument();
  });

  it("loads the next page with Load more", async () => {
    const c = comments({ open: [thread()], openCount: 250, openNext: "p2" });
    render(<Host c={c} />);
    await userEvent.click(screen.getByRole("button", { name: "Load more" }));
    expect(c.loadMore).toHaveBeenCalledWith("open");
  });

  it("says when there is nothing to show", () => {
    render(<Host />);
    expect(screen.getByText("No open comments.")).toBeInTheDocument();
  });

  it("shows a load error as text, not the server's words", () => {
    render(<Host c={comments({ status: "error", error: "The comments could not be loaded." })} />);
    expect(screen.getByRole("alert")).toHaveTextContent("The comments could not be loaded.");
  });

  it("can be used with the keyboard alone", async () => {
    const c = comments({ open: [thread()], openCount: 1 });
    render(<Host c={c} />);
    await userEvent.tab();
    expect(screen.getByRole("textbox", { name: "Comment on B12" })).toHaveFocus();
    await userEvent.keyboard("Hi{Control>}{Enter}{/Control}");
    expect(c.create).toHaveBeenCalledWith(cellTarget.anchor, "Hi");
  });
});
