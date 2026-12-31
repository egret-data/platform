import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useState } from "react";
import { describe, expect, it, vi } from "vitest";
import CommentsPanel, { type CommentsPanelProps } from "../CommentsPanel";
import { commentErrorText, type Comments } from "../useComments";
import { ApiError } from "@/api/client";
import type { MentionDraft } from "@/components/mentions/mentionText";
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
    draftDoc: { text: "", spans: [] },
    setDraftDoc: vi.fn(),
    findPeople: null,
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
const c3 = { anchor: { kind: "cell" as const, tab: "s1", r: 2, c: 2 }, label: "C3" };

function Host(props: Partial<CommentsPanelProps> & { c?: Comments }) {
  const [draftDoc, setDraftDoc] = useState<MentionDraft>({ text: "", spans: [] });
  const setDraft = (text: string) => setDraftDoc(d => (text === "" ? { text: "", spans: [] } : { text, spans: d.spans }));
  const c = { ...(props.c ?? comments()), draft: draftDoc.text, setDraft, draftDoc, setDraftDoc };
  return <CommentsPanel comments={c} target={cellTarget} tabName={tabName} onShow={vi.fn()} {...props} />;
}

describe("CommentsPanel", () => {
  it("creates a thread on the selected cell with the typed text", async () => {
    const c = comments();
    render(<Host c={c} />);
    await userEvent.type(screen.getByRole("textbox", { name: "Comment on Sales!B12" }), "Why?");
    await userEvent.click(screen.getByRole("button", { name: "Comment" }));
    expect(c.create).toHaveBeenCalledWith(cellTarget.anchor, "Why?", []);
  });

  it("names the cell with its tab above the box", () => {
    render(<Host />);
    expect(screen.getByText("Sales!B12")).toBeInTheDocument();
  });

  it("quotes a tab name that a formula would quote", () => {
    render(<Host tabName={() => "It's Q1"} />);
    expect(screen.getByRole("textbox", { name: "Comment on 'It''s Q1'!B12" })).toBeInTheDocument();
  });

  it("names a row with its tab", () => {
    render(<Host target={{ anchor: { kind: "row", tab: "s1", r: 6 }, label: "Row 7" }} />);
    expect(screen.getByText("Sales, row 7")).toBeInTheDocument();
  });

  it("follows the selection while the box is empty", () => {
    const c = comments();
    const { rerender } = render(<Host c={c} />);
    rerender(<Host c={c} target={c3} />);
    expect(screen.getByRole("textbox", { name: "Comment on Sales!C3" })).toBeInTheDocument();
  });

  it("keeps the typed text on the cell it was typed for when the selection changes", async () => {
    const c = comments();
    const { rerender } = render(<Host c={c} />);
    await userEvent.type(screen.getByRole("textbox", { name: "Comment on Sales!B12" }), "Moved");
    rerender(<Host c={c} target={c3} />);
    const box = screen.getByRole("textbox", { name: "Comment on Sales!B12" });
    expect(box).toHaveValue("Moved");
    expect(screen.getByText("Sales!B12")).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Comment" }));
    expect(c.create).toHaveBeenCalledWith(cellTarget.anchor, "Moved", []);
  });

  it("follows the selection again once the comment is sent", async () => {
    const c = comments();
    const { rerender } = render(<Host c={c} />);
    await userEvent.type(screen.getByRole("textbox", { name: "Comment on Sales!B12" }), "Sent");
    await userEvent.click(screen.getByRole("button", { name: "Comment" }));
    rerender(<Host c={c} target={c3} />);
    expect(screen.getByRole("textbox", { name: "Comment on Sales!C3" })).toHaveValue("");
  });

  it("after the sheet moved, the next cell picked takes the kept text (pick the cell again)", async () => {
    const c = comments({ create: vi.fn(async () => commentErrorText(new ApiError(409, "moved", "place_moved", { code: "place_moved" }), "create")) });
    const { rerender } = render(<Host c={c} />);
    await userEvent.type(screen.getByRole("textbox", { name: "Comment on Sales!B12" }), "Again");
    await userEvent.click(screen.getByRole("button", { name: "Comment" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("Pick the cell again.");
    rerender(<Host c={c} target={c3} />);
    const box = screen.getByRole("textbox", { name: "Comment on Sales!C3" });
    expect(box).toHaveValue("Again");
    (c.create as ReturnType<typeof vi.fn>).mockResolvedValueOnce(null);
    await userEvent.click(screen.getByRole("button", { name: "Comment" }));
    expect(c.create).toHaveBeenLastCalledWith(c3.anchor, "Again", []);
  });

  it("another error keeps the text on its cell", async () => {
    const c = comments({ create: vi.fn(async () => "Too many comments in a short time. Wait a minute.") });
    const { rerender } = render(<Host c={c} />);
    await userEvent.type(screen.getByRole("textbox", { name: "Comment on Sales!B12" }), "Later");
    await userEvent.click(screen.getByRole("button", { name: "Comment" }));
    await screen.findByRole("alert");
    rerender(<Host c={c} target={c3} />);
    expect(screen.getByRole("textbox", { name: "Comment on Sales!B12" })).toHaveValue("Later");
  });

  it("Add comment on another cell moves the kept text there", async () => {
    const c = comments();
    const { rerender } = render(<Host c={c} focusKey={1} />);
    await userEvent.type(screen.getByRole("textbox", { name: "Comment on Sales!B12" }), "Here");
    rerender(<Host c={c} target={c3} focusKey={2} />);
    expect(screen.getByRole("textbox", { name: "Comment on Sales!C3" })).toHaveValue("Here");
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
    expect(screen.getByRole("textbox", { name: "Comment on Sales!B12" })).toHaveFocus();
    await userEvent.keyboard("Hi{Control>}{Enter}{/Control}");
    expect(c.create).toHaveBeenCalledWith(cellTarget.anchor, "Hi", []);
  });
});

describe("CommentsPanel: mentions", () => {
  const LAN = { id: "11111111-1111-4111-8111-111111111111", name: "Lan", hint: null };

  it("sends a picked person as @[id] with the mentions list", async () => {
    const c = comments({ findPeople: async () => [LAN] });
    render(<Host c={c} />);
    const box = screen.getByRole("textbox", { name: "Comment on Sales!B12" });
    await userEvent.type(box, "Ask @la");
    await userEvent.click(await screen.findByRole("option", { name: "Lan" }));
    await userEvent.type(box, "why");
    expect(box).toHaveValue("Ask @Lan why");
    await userEvent.click(screen.getByRole("button", { name: "Comment" }));
    expect(c.create).toHaveBeenCalledWith(cellTarget.anchor, `Ask @[${LAN.id}] why`, [LAN.id]);
  });

  it("mention_no_access keeps the text and the mention", async () => {
    const c = comments({ findPeople: async () => [LAN], create: vi.fn(async () => commentErrorText(new ApiError(400, "x", "mention_no_access"), "create")) });
    render(<Host c={c} />);
    const box = screen.getByRole("textbox", { name: "Comment on Sales!B12" });
    await userEvent.type(box, "@la");
    await userEvent.keyboard("{Enter}");
    await userEvent.click(screen.getByRole("button", { name: "Comment" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("Someone you mentioned cannot open this workbook.");
    expect(box).toHaveValue("@Lan ");
    await userEvent.click(screen.getByRole("button", { name: "Comment" }));
    expect(c.create).toHaveBeenLastCalledWith(cellTarget.anchor, `@[${LAN.id}] `, [LAN.id]);
  });

  it('passes "Not here? Share the workbook" through only when given', async () => {
    const onShare = vi.fn();
    render(<Host c={comments({ findPeople: async () => [] })} onShare={onShare} />);
    await userEvent.type(screen.getByRole("textbox", { name: "Comment on Sales!B12" }), "@x");
    await userEvent.click(await screen.findByRole("button", { name: "Not here? Share the workbook" }));
    expect(onShare).toHaveBeenCalledTimes(1);
  });
});
