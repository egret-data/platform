import { act, render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { canShowThread, CommentThreadView, linkParts, placeText, type ThreadActions } from "../CommentThreadView";
import { comment, place, thread } from "./fixtures";

function actions(): ThreadActions {
  return { reply: vi.fn(async () => null), resolve: vi.fn(async () => null), edit: vi.fn(async () => null), remove: vi.fn(async () => null), show: vi.fn() };
}
const tabName = (key: string) => (key === "s1" ? "Sales" : undefined);

describe("CommentThreadView: text stays text", () => {
  it("an <img onerror> is shown as its characters, never as an element", () => {
    const { container } = render(<CommentThreadView thread={thread({ comments: [comment({ body: '<img src=x onerror="alert(1)">' })] })} tabName={tabName} actions={actions()} />);
    expect(container.querySelector("img")).toBeNull();
    expect(screen.getByText('<img src=x onerror="alert(1)">')).toBeInTheDocument();
  });

  it("a javascript: link is not a link; an https one opens in a new tab without the opener", () => {
    render(<CommentThreadView thread={thread({ comments: [comment({ body: "see javascript:alert(1) and https://egret.example/a?b=1." })] })} tabName={tabName} actions={actions()} />);
    const links = screen.getAllByRole("link");
    expect(links).toHaveLength(1);
    expect(links[0]).toHaveAttribute("href", "https://egret.example/a?b=1");
    expect(links[0]).toHaveAttribute("target", "_blank");
    expect(links[0]).toHaveAttribute("rel", "noopener noreferrer");
    expect(screen.getByText(/javascript:alert\(1\)/)).toBeInTheDocument();
  });

  it("a very long word wraps inside the pane", () => {
    const word = "x".repeat(600);
    render(<CommentThreadView thread={thread({ comments: [comment({ body: word })] })} tabName={tabName} actions={actions()} />);
    expect(screen.getByText(word).className).toMatch(/break-words/);
    expect(screen.getByText(word).className).toMatch(/whitespace-pre-wrap/);
  });

  it("linkParts keeps http and https only, and leaves the trailing stop out of the link", () => {
    expect(linkParts("a http://x.y/b), c")).toEqual([{ text: "a " }, { text: "http://x.y/b", href: "http://x.y/b" }, { text: "), c" }]);
    expect(linkParts("ftp://x.y data:text/html,hi JAVASCRIPT:void(0)")).toEqual([{ text: "ftp://x.y data:text/html,hi JAVASCRIPT:void(0)" }]);
    expect(linkParts("HTTPS://X.Y")).toEqual([{ text: "HTTPS://X.Y", href: "HTTPS://X.Y" }]);
  });
});

describe("CommentThreadView: people and places", () => {
  it("shows the tombstone and the former user", () => {
    render(
      <CommentThreadView
        thread={thread({ comments: [comment({ deleted: true, body: "", can: { edit: false, delete: false } }), comment({ author: { id: "gone", name: "Former user" }, body: "still here" })] })}
        tabName={tabName}
        actions={actions()}
      />,
    );
    expect(screen.getByText("Comment deleted")).toBeInTheDocument();
    expect(screen.getByText("Former user")).toBeInTheDocument();
  });

  it.each([
    [place({ r: 11, c: 1 }), "Sales!B12"],
    [place({ kind: "row", r: 3, c: null }), "Sales, row 4"],
    [place({ r: 11, c: 1, detached: "line_deleted" }), "Cell deleted (was B12)"],
    [place({ kind: "row", r: 3, c: null, detached: "line_deleted" }), "Row deleted (was row 4)"],
    [place({ r: 11, c: 1, detached: "overwritten" }), "Cell overwritten (was B12)"],
    [place({ r: 11, c: 1, detached: "tab_deleted", tab: "gone" }), "Tab deleted (was B12)"],
    [place({ r: 11, c: 1, detached: "restored" }), "Not in this version (was B12)"],
  ])("names the place %#", (p, text) => {
    expect(placeText(p, tabName)).toBe(text);
  });

  it("an attached thread's place is a button that shows the cell", async () => {
    const a = actions();
    const t = thread();
    render(<CommentThreadView thread={t} tabName={tabName} actions={a} />);
    await userEvent.click(screen.getByRole("button", { name: "Show Sales!B12" }));
    expect(a.show).toHaveBeenCalledWith(t);
  });
});

describe("CommentThreadView: buttons follow can.* only", () => {
  it("no reply, resolve, edit or delete when the server says no", () => {
    render(<CommentThreadView thread={thread({ can: { reply: false, resolve: false }, comments: [comment({ can: { edit: false, delete: false } })] })} tabName={tabName} actions={actions()} />);
    expect(screen.queryByRole("button", { name: /reply|resolve|edit|delete/i })).toBeNull();
    expect(screen.queryByRole("textbox")).toBeNull();
  });

  it("each allowed button is there and runs", async () => {
    const a = actions();
    const t = thread();
    render(<CommentThreadView thread={t} tabName={tabName} actions={a} />);
    await userEvent.click(screen.getByRole("button", { name: /^Resolve thread at / }));
    expect(a.resolve).toHaveBeenCalledWith(t.id, true);
    await userEvent.click(screen.getByRole("button", { name: "Delete comment by Lan" }));
    expect(a.remove).not.toHaveBeenCalled();
    await userEvent.click(screen.getByRole("button", { name: "Delete" }));
    expect(a.remove).toHaveBeenCalledWith(t.id, t.comments[0]!.id);
  });

  it("a resolved thread offers Reopen and says who resolved it", async () => {
    const a = actions();
    const t = thread({ resolved: { by: { id: "u", name: "Minh" }, at: "2026-12-25T10:00:00Z" } });
    render(<CommentThreadView thread={t} tabName={tabName} actions={a} />);
    expect(screen.getByText(/Resolved by Minh/)).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: /^Reopen thread at / }));
    expect(a.resolve).toHaveBeenCalledWith(t.id, false);
  });

  it("a reply that fails keeps its text and shows the sentence", async () => {
    const a = actions();
    a.reply = vi.fn(async () => "This thread is full.");
    render(<CommentThreadView thread={thread()} tabName={tabName} actions={a} />);
    const reply = screen.getByRole("textbox", { name: "Reply" });
    await userEvent.type(reply, "me too");
    await userEvent.click(screen.getByRole("button", { name: /^Reply to thread at / }));
    expect(await screen.findByRole("alert")).toHaveTextContent("This thread is full.");
    expect(reply).toHaveValue("me too");
  });

  it("editing puts the text in a box and saves the change", async () => {
    const a = actions();
    const t = thread({ comments: [comment({ body: "old" })] });
    render(<CommentThreadView thread={t} tabName={tabName} actions={a} />);
    await userEvent.click(screen.getByRole("button", { name: "Edit comment by Lan" }));
    const box = screen.getByRole("textbox", { name: "Edit comment" });
    await userEvent.clear(box);
    await userEvent.type(box, "new");
    await userEvent.click(within(screen.getByRole("group", { name: "Edit comment" })).getByRole("button", { name: "Save" }));
    expect(a.edit).toHaveBeenCalledWith(t.id, t.comments[0]!.id, "new", []);
  });

  it("the edit and reply boxes do not stop emoji at half the limit", async () => {
    const t = thread({ comments: [comment({ body: "😀".repeat(3000) })] });
    render(<CommentThreadView thread={t} tabName={tabName} actions={actions()} />);
    expect(screen.getByRole("textbox", { name: /reply/i })).not.toHaveAttribute("maxLength");
    await userEvent.click(screen.getByRole("button", { name: "Edit comment by Lan" }));
    expect(screen.getByRole("textbox", { name: "Edit comment" })).not.toHaveAttribute("maxLength");
  });
});

describe("CommentThreadView: mentions", () => {
  const LAN = { id: "11111111-1111-4111-8111-111111111111", name: "Lan Pham" };
  const GONE = "99999999-9999-4999-8999-999999999999";

  it("shows a mention as @Name text and a gone person as Former user", () => {
    const { container } = render(
      <CommentThreadView thread={thread({ comments: [comment({ body: `Ask @[${LAN.id}] and @[${GONE}] about @[not-an-id]`, mentions: [LAN] })] })} tabName={tabName} actions={actions()} />,
    );
    const p = container.querySelector("article p.whitespace-pre-wrap")!;
    expect(p.textContent).toBe("Ask @Lan Pham and @Former user about @[not-an-id]");
    expect(screen.getByText("@Lan Pham").tagName).toBe("SPAN");
    // A person who left is plain text inside the paragraph: no element of its own, so no chip.
    expect(screen.queryByText("@Former user")).toBeNull();
    expect(p.querySelectorAll("span")).toHaveLength(1);
  });

  it("a mentioned name is text, never markup", () => {
    const { container } = render(<CommentThreadView thread={thread({ comments: [comment({ body: `@[${LAN.id}]`, mentions: [{ id: LAN.id, name: "<img src=x onerror=alert(1)>" }] })] })} tabName={tabName} actions={actions()} />);
    expect(container.querySelector("img")).toBeNull();
    expect(screen.getByText("@<img src=x onerror=alert(1)>")).toBeInTheDocument();
  });

  it("editing keeps the mentions it had and sends them again", async () => {
    const a = actions();
    const t = thread({ comments: [comment({ body: `Ask @[${LAN.id}] now`, mentions: [LAN] })] });
    render(<CommentThreadView thread={t} tabName={tabName} actions={a} />);
    await userEvent.click(screen.getByRole("button", { name: "Edit comment by Lan" }));
    const box = screen.getByRole("textbox", { name: "Edit comment" });
    expect(box).toHaveValue("Ask @Lan Pham now");
    await userEvent.type(box, "!");
    await userEvent.click(within(screen.getByRole("group", { name: "Edit comment" })).getByRole("button", { name: "Save" }));
    expect(a.edit).toHaveBeenCalledWith(t.id, t.comments[0]!.id, `Ask @[${LAN.id}] now!`, [LAN.id]);
  });

  it("deleting part of a kept mention in an edit removes it whole", async () => {
    const a = actions();
    const t = thread({ comments: [comment({ body: `@[${LAN.id}]`, mentions: [LAN] })] });
    render(<CommentThreadView thread={t} tabName={tabName} actions={a} />);
    await userEvent.click(screen.getByRole("button", { name: "Edit comment by Lan" }));
    const box = screen.getByRole("textbox", { name: "Edit comment" });
    await userEvent.type(box, "{Backspace}hi");
    expect(box).toHaveValue("hi");
    await userEvent.click(within(screen.getByRole("group", { name: "Edit comment" })).getByRole("button", { name: "Save" }));
    expect(a.edit).toHaveBeenCalledWith(t.id, t.comments[0]!.id, "hi", []);
  });

  it("a reply can mention someone with the picker", async () => {
    const a = { ...actions(), findPeople: vi.fn(async () => [{ ...LAN, hint: null }]) };
    const t = thread();
    render(<CommentThreadView thread={t} tabName={tabName} actions={a} />);
    const reply = screen.getByRole("textbox", { name: "Reply" });
    await userEvent.type(reply, "cc @la");
    await userEvent.click(await screen.findByRole("option", { name: "Lan Pham" }));
    await userEvent.click(screen.getByRole("button", { name: /^Reply to thread at / }));
    expect(a.reply).toHaveBeenCalledWith(t.id, `cc @[${LAN.id}] `, [LAN.id]);
    expect(reply).toHaveValue("");
  });
});

describe("CommentThreadView: reply box", () => {
  it("text typed while a reply is saved survives when the save succeeds", async () => {
    let answer: (v: string | null) => void = () => undefined;
    const a = actions();
    a.reply = vi.fn(() => new Promise<string | null>(r => (answer = r)));
    render(<CommentThreadView thread={thread()} tabName={tabName} actions={a} />);
    const box = screen.getByRole("textbox", { name: "Reply" });
    await userEvent.type(box, "first");
    await userEvent.click(screen.getByRole("button", { name: /^Reply to thread at / }));
    await userEvent.type(box, " second");
    await act(async () => answer(null));
    expect(a.reply).toHaveBeenCalledWith(expect.anything(), "first", []);
    expect(screen.getByRole("textbox", { name: "Reply" })).toHaveValue("first second");
  });
});

describe("CommentThreadView: names and Show", () => {
  it("Resolve and Reply say which thread they act on", () => {
    render(<CommentThreadView thread={thread({ id: "t1" })} tabName={tabName} actions={actions()} />);
    expect(screen.getByRole("button", { name: /^Resolve thread at / })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /^Reply to thread at / })).toBeInTheDocument();
  });

  it("Show only goes to a tab that is still in the workbook", () => {
    const p = place({ r: 1, c: 1, tab: "s1" });
    expect(canShowThread(p, key => key === "s1")).toBe(true);
    expect(canShowThread(p, () => false)).toBe(false);
    expect(canShowThread(place({ r: 1, c: 1, detached: "line_deleted" }), () => true)).toBe(false);
  });
});
