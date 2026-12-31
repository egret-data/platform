import { act, fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useRef, useState } from "react";
import { describe, expect, it, vi } from "vitest";
import type { MentionCandidate } from "@/api/generated/model";
import { CommentBox } from "@/components/sheets/collab/comments/CommentBox";
import { narrow, useMentionPicker, type FindPeople } from "../MentionPicker";
import { encodeMentions, type MentionDraft } from "../mentionText";

const LAN: MentionCandidate = { id: "11111111-1111-4111-8111-111111111111", name: "Lan Pham", hint: null };
const LAM: MentionCandidate = { id: "22222222-2222-4222-8222-222222222222", name: "Lam Do", hint: null };
const MINH: MentionCandidate = { id: "33333333-3333-4333-8333-333333333333", name: "Minh", hint: "minh.t" };

/** Answers from a fixed list, filtered by the start of the name, at once. */
const fromList =
  (people: MentionCandidate[]): FindPeople =>
  async q =>
    people.filter(p => p.name.toLowerCase().startsWith(q.toLowerCase()));

/** The draft the box last handed up. */
const seen: { last: MentionDraft } = { last: { text: "", spans: [] } };

function Host({ find, onShare, onSubmit = async () => null, onCancel }: { find: FindPeople | null; onShare?: () => void; onSubmit?: (t: string) => Promise<string | null>; onCancel?: () => void }) {
  const [draft, setDraft] = useState<MentionDraft>({ text: "", spans: [] });
  return (
    <CommentBox
      target="Plan!C6"
      value={draft.text}
      spans={draft.spans}
      onChange={text => {
        seen.last = text === "" ? { text: "", spans: [] } : { text, spans: draft.spans };
        setDraft(seen.last);
      }}
      onDraft={d => {
        seen.last = d;
        setDraft(d);
      }}
      findPeople={find}
      onShare={onShare}
      onSubmit={onSubmit}
      onCancel={onCancel}
    />
  );
}

const box = () => screen.getByRole("textbox", { name: "Comment on Plan!C6" });
const options = () => screen.queryAllByRole("option").map(o => o.textContent);

describe("mention picker", () => {
  it("opens on @ and asks again with each typed character", async () => {
    const find = vi.fn(fromList([LAN, LAM, MINH]));
    render(<Host find={find} />);
    await userEvent.type(box(), "Ask @");
    expect(await screen.findByRole("listbox", { name: "People to mention" })).toBeInTheDocument();
    await vi.waitFor(() => expect(options()).toEqual(["Lan Pham", "Lam Do", "Minhminh.t"]));
    await userEvent.type(box(), "la");
    await vi.waitFor(() => expect(options()).toEqual(["Lan Pham", "Lam Do"]));
    expect(find.mock.calls.map(c => c[0])).toEqual(["", "l", "la"]);
    expect(box()).toHaveAttribute("aria-autocomplete", "list");
    expect(box()).toHaveAttribute("aria-controls", screen.getByRole("listbox").id);
  });

  it("ignores an older answer that arrives after a newer one", async () => {
    const waiting = new Map<string, (p: MentionCandidate[]) => void>();
    const find: FindPeople = q => new Promise(r => waiting.set(q, r));
    render(<Host find={find} />);
    await userEvent.type(box(), "@la");
    await act(async () => waiting.get("la")!([LAN]));
    await vi.waitFor(() => expect(options()).toEqual(["Lan Pham"]));
    await act(async () => waiting.get("l")!([LAN, LAM, MINH]));
    await act(async () => waiting.get("")!([MINH]));
    expect(options()).toEqual(["Lan Pham"]);
  });

  it("moves with the arrows, picks with Enter and closes with Esc", async () => {
    const onCancel = vi.fn();
    render(<Host find={fromList([LAN, LAM])} onCancel={onCancel} />);
    await userEvent.type(box(), "Hi @la");
    await vi.waitFor(() => expect(options()).toHaveLength(2));
    expect(screen.getByRole("option", { name: "Lan Pham" })).toHaveAttribute("aria-selected", "true");
    await userEvent.keyboard("{ArrowDown}");
    expect(screen.getByRole("option", { name: "Lam Do" })).toHaveAttribute("aria-selected", "true");
    expect(box()).toHaveAttribute("aria-activedescendant", screen.getByRole("option", { name: "Lam Do" }).id);
    await userEvent.keyboard("{ArrowDown}");
    expect(screen.getByRole("option", { name: "Lan Pham" })).toHaveAttribute("aria-selected", "true");
    await userEvent.keyboard("{ArrowUp}{Enter}");
    expect(box()).toHaveValue("Hi @Lam Do ");
    expect(screen.queryByRole("listbox")).toBeNull();
    expect(seen.last.spans).toEqual([{ start: 3, end: 10, id: LAM.id, name: "Lam Do" }]);
    await userEvent.type(box(), "and @l");
    await vi.waitFor(() => expect(options()).toHaveLength(2));
    await userEvent.keyboard("{Escape}");
    expect(screen.queryByRole("listbox")).toBeNull();
    expect(onCancel).not.toHaveBeenCalled();
    expect(box()).toHaveValue("Hi @Lam Do and @l");
  });

  it("sends the mention as its id", async () => {
    const onSubmit = vi.fn(async () => null);
    render(<Host find={fromList([LAN])} onSubmit={onSubmit} />);
    await userEvent.type(box(), "@la");
    await vi.waitFor(() => expect(options()).toHaveLength(1));
    await userEvent.keyboard("{Enter}");
    await userEvent.type(box(), "look");
    expect(encodeMentions(seen.last)).toEqual({ body: `@[${LAN.id}] look`, mentions: [LAN.id] });
  });

  it("opens nothing inside a mail address", async () => {
    const find = vi.fn(fromList([LAN]));
    render(<Host find={find} />);
    await userEvent.type(box(), "mail a@b.com");
    expect(find).not.toHaveBeenCalled();
    expect(screen.queryByRole("listbox")).toBeNull();
  });

  it("removes a mention whole when part of it is deleted", async () => {
    render(<Host find={fromList([LAN])} />);
    await userEvent.type(box(), "Hi @la");
    await vi.waitFor(() => expect(options()).toHaveLength(1));
    await userEvent.keyboard("{Enter}");
    expect(box()).toHaveValue("Hi @Lan Pham ");
    await userEvent.keyboard("{Backspace}");
    expect(box()).toHaveValue("Hi @Lan Pham");
    expect(seen.last.spans).toHaveLength(1);
    await userEvent.keyboard("{Backspace}");
    expect(box()).toHaveValue("Hi ");
    expect(seen.last.spans).toEqual([]);
    await userEvent.type(box(), "ok");
    expect(box()).toHaveValue("Hi ok");
  });

  it("waits for a Vietnamese input method to finish composing", async () => {
    const find = vi.fn(fromList([{ id: "44444444-4444-4444-8444-444444444444", name: "Ngưng Hà", hint: null }]));
    const onSubmit = vi.fn(async () => null);
    render(<Host find={find} onSubmit={onSubmit} />);
    await userEvent.type(box(), "@ng");
    await vi.waitFor(() => expect(options()).toEqual(["Ngưng Hà"]));
    find.mockClear();
    // Telex: "u" then "w" composes "ư"; the box shows the part being composed.
    fireEvent.compositionStart(box());
    fireEvent.change(box(), { target: { value: "@ngu", selectionStart: 4 } });
    fireEvent.change(box(), { target: { value: "@ngư", selectionStart: 4 } });
    fireEvent.keyDown(box(), { key: "Enter", keyCode: 229, isComposing: true });
    expect(find).not.toHaveBeenCalled();
    expect(box()).toHaveValue("@ngư");
    fireEvent.compositionEnd(box(), { data: "ư" });
    await vi.waitFor(() => expect(find.mock.calls.map(c => c[0])).toEqual(["ngư"]));
    await vi.waitFor(() => expect(options()).toEqual(["Ngưng Hà"]));
    expect(onSubmit).not.toHaveBeenCalled();
  });

  it("shows names as text, never as markup", async () => {
    render(<Host find={async () => [{ id: LAN.id, name: "<img src=x onerror=alert(1)>", hint: "<b>x</b>" }]} />);
    await userEvent.type(box(), "@");
    await vi.waitFor(() => expect(options()).toEqual(["<img src=x onerror=alert(1)><b>x</b>"]));
    expect(screen.getByRole("listbox").querySelector("img, b")).toBeNull();
  });

  it("shows at most ten people, each once", async () => {
    const many = Array.from({ length: 14 }, (_, i) => ({ id: `00000000-0000-4000-8000-0000000000${String(i).padStart(2, "0")}`, name: `P${i}`, hint: null }));
    render(<Host find={async () => [many[0]!, ...many]} />);
    await userEvent.type(box(), "@");
    await vi.waitFor(() => expect(options()).toEqual(many.slice(0, 10).map(p => p.name)));
  });

  it('offers "Not here? Share the workbook" only to people who may share', async () => {
    const onShare = vi.fn();
    const { unmount } = render(<Host find={fromList([LAN])} onShare={onShare} />);
    await userEvent.type(box(), "@zz");
    expect(await screen.findByText("No one found who can open this workbook.")).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Not here? Share the workbook" }));
    expect(onShare).toHaveBeenCalledTimes(1);
    unmount();
    render(<Host find={fromList([LAN])} />);
    await userEvent.type(box(), "@zz");
    await screen.findByText("No one found who can open this workbook.");
    expect(screen.queryByRole("button", { name: /share the workbook/i })).toBeNull();
  });

  it("reaches the share link with Tab", async () => {
    const onShare = vi.fn();
    render(<Host find={fromList([LAN])} onShare={onShare} />);
    await userEvent.type(box(), "@la");
    await vi.waitFor(() => expect(options()).toHaveLength(1));
    await userEvent.tab();
    expect(screen.getByRole("button", { name: "Not here? Share the workbook" })).toHaveFocus();
    await userEvent.keyboard("{Enter}");
    expect(onShare).toHaveBeenCalledTimes(1);
  });

  it("turns itself off when the server has no mentions", async () => {
    const find = vi.fn(async () => null);
    render(<Host find={find} />);
    await userEvent.type(box(), "@la");
    expect(screen.queryByRole("listbox")).toBeNull();
    expect(find).toHaveBeenCalledTimes(1);
    await userEvent.type(box(), " @m");
    expect(find).toHaveBeenCalledTimes(1);
    expect(box()).not.toHaveAttribute("aria-autocomplete");
    expect(box()).toHaveValue("@la @m");
  });

  it("says so when people could not be loaded, and keeps the text", async () => {
    render(<Host find={async () => Promise.reject(new Error("down"))} />);
    await userEvent.type(box(), "@la");
    expect(await screen.findByText("People could not be loaded.")).toBeInTheDocument();
    expect(box()).toHaveValue("@la");
  });

  it("has no picker without a way to find people", async () => {
    render(<Host find={null} />);
    await userEvent.type(box(), "@la");
    expect(screen.queryByRole("listbox")).toBeNull();
    expect(box()).toHaveValue("@la");
  });
});

describe("the people of one row of a connected table", () => {
  const people = [{ id: "1", name: "Lan Trần", hint: null }, { id: "2", name: "Lâm Phạm", hint: null }, { id: "3", name: "Đỗ Minh", hint: "minh.do" }];
  function RowBox({ find }: { find: FindPeople }) {
    const [draft, setDraft] = useState<MentionDraft>({ text: "", spans: [] });
    const box = useRef<HTMLTextAreaElement>(null);
    const picker = useMentionPicker({ draft, onDraft: setDraft, find, box });
    return (
      <>
        <textarea aria-label="Box" ref={box} value={draft.text} {...picker.inputProps} onKeyDown={picker.onKeyDown} />
        {picker.list}
      </>
    );
  }
  it("the list there is stays, narrowed to what is typed, while the next answer is waited for; nothing is said of the wait", async () => {
    const asked: string[] = [];
    const find: FindPeople = Object.assign((q: string) => {
      asked.push(q);
      return q === "" ? Promise.resolve(people) : new Promise<never>(() => undefined);
    }, { row: true as const });
    render(<RowBox find={find} />);
    const box = screen.getByRole("textbox", { name: "Box" });
    await userEvent.type(box, "@");
    expect(await screen.findAllByRole("option")).toHaveLength(3);
    await userEvent.type(box, "la");
    expect(screen.getAllByRole("option").map(o => o.textContent)).toEqual(["Lan Trần", "Lâm Phạm"]);
    expect(screen.queryByRole("status")).toBeNull();
    await userEvent.type(box, "m{Enter}");
    expect(box).toHaveValue("@Lâm Phạm ");
    expect(asked).toEqual(["", "l", "la", "lam"]);
  });

  it("an empty answer does not say who can open the workbook", async () => {
    render(<RowBox find={Object.assign(async () => [], { row: true as const })} />);
    await userEvent.type(screen.getByRole("textbox", { name: "Box" }), "@z");
    expect(await screen.findByText("No one found.")).toBeInTheDocument();
  });

  it("đ and accents are looked past", () => {
    expect(narrow(people, "do").map(p => p.id)).toEqual(["3"]);
    expect(narrow(people, "TRAN").map(p => p.id)).toEqual(["1"]);
  });
});
