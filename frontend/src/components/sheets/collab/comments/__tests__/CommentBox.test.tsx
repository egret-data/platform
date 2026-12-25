import { act, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useState } from "react";
import { describe, expect, it, vi } from "vitest";
import { CommentBox, type CommentBoxProps } from "../CommentBox";

function Host(props: Omit<CommentBoxProps, "value" | "onChange"> & { initial?: string }) {
  const [value, setValue] = useState(props.initial ?? "");
  return <CommentBox {...props} value={value} onChange={setValue} />;
}

const box = () => screen.getByRole("textbox", { name: /comment/i });

describe("CommentBox", () => {
  it("tells who can read it, in a full sentence", () => {
    render(<Host target="B12" onSubmit={vi.fn(async () => null)} />);
    expect(screen.getByText("Everyone who can open this workbook can read this.")).toBeInTheDocument();
    expect(box()).toHaveAccessibleName("Comment on B12");
  });

  it("names the place above the box", () => {
    render(<Host target="Plan!C6" onSubmit={vi.fn(async () => null)} />);
    const place = screen.getByText("Plan!C6");
    expect(place.closest("[data-name=comment-place]")).not.toBeNull();
    expect(place.compareDocumentPosition(box()) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(box()).toHaveAccessibleName("Comment on Plan!C6");
  });

  it("shows no place when nothing that takes a comment is selected", () => {
    render(<Host target={null} onSubmit={vi.fn(async () => null)} />);
    expect(document.querySelector("[data-name=comment-place]")).toBeNull();
  });

  it("sends the typed text and clears the box after the answer", async () => {
    const onSubmit = vi.fn(async () => null);
    render(<Host target="B12" onSubmit={onSubmit} />);
    await userEvent.type(box(), "Check Q4");
    await userEvent.click(screen.getByRole("button", { name: "Comment" }));
    expect(onSubmit).toHaveBeenCalledWith("Check Q4");
    expect(box()).toHaveValue("");
  });

  it("keeps the text while the answer is on its way", async () => {
    let answer: (v: string | null) => void = () => undefined;
    const onSubmit = vi.fn(() => new Promise<string | null>(r => (answer = r)));
    render(<Host target="B12" onSubmit={onSubmit} />);
    await userEvent.type(box(), "Check Q4");
    await userEvent.click(screen.getByRole("button", { name: "Comment" }));
    expect(box()).toHaveValue("Check Q4");
    expect(screen.getByRole("button", { name: "Comment" })).toBeDisabled();
    answer(null);
    await vi.waitFor(() => expect(box()).toHaveValue(""));
  });

  it("text typed while the save is on its way survives when the save succeeds", async () => {
    let answer: (v: string | null) => void = () => undefined;
    const onSubmit = vi.fn(() => new Promise<string | null>(r => (answer = r)));
    render(<Host target="B12" onSubmit={onSubmit} />);
    await userEvent.type(box(), "first");
    await userEvent.click(screen.getByRole("button", { name: "Comment" }));
    await userEvent.type(box(), " second");
    await act(async () => answer(null));
    expect(onSubmit).toHaveBeenCalledWith("first");
    expect(box()).toHaveValue("first second");
  });

  it.each([
    ["place_moved", "The sheet changed while you were writing. Pick the cell again."],
    ["comment_rate", "Too many comments in a short time. Wait a minute."],
    ["a network error", "The comment was not sent. Check your connection and try again."],
  ])("keeps the typed text on %s and shows the sentence", async (_what, sentence) => {
    render(<Host target="B12" onSubmit={vi.fn(async () => sentence)} />);
    await userEvent.type(box(), "Check Q4");
    await userEvent.click(screen.getByRole("button", { name: "Comment" }));
    expect(await screen.findByRole("alert")).toHaveTextContent(sentence);
    expect(box()).toHaveValue("Check Q4");
  });

  it("keeps the text when the target changes (the selection moved)", async () => {
    const onSubmit = vi.fn(async () => null);
    function Moving() {
      const [value, setValue] = useState("");
      const [target, setTarget] = useState("B12");
      return (
        <>
          <button type="button" onClick={() => setTarget("C3")}>
            move
          </button>
          <CommentBox target={target} value={value} onChange={setValue} onSubmit={onSubmit} />
        </>
      );
    }
    render(<Moving />);
    await userEvent.type(box(), "Still here");
    await userEvent.click(screen.getByRole("button", { name: "move" }));
    expect(box()).toHaveAccessibleName("Comment on C3");
    expect(box()).toHaveValue("Still here");
  });

  it("Ctrl+Enter sends; Enter is a new line", async () => {
    const onSubmit = vi.fn(async () => null);
    render(<Host target="B12" onSubmit={onSubmit} />);
    await userEvent.type(box(), "one{Enter}two");
    expect(onSubmit).not.toHaveBeenCalled();
    await userEvent.keyboard("{Control>}{Enter}{/Control}");
    expect(onSubmit).toHaveBeenCalledWith("one\ntwo");
  });

  it("without a target it says what to pick and sends nothing", async () => {
    const onSubmit = vi.fn(async () => null);
    render(<Host target={null} onSubmit={onSubmit} />);
    expect(screen.getByText("Select a cell on a sheet tab to comment on it.")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Comment" })).toBeDisabled();
  });

  it("counts down near the end of 4,000 characters", async () => {
    render(<Host target="B12" onSubmit={vi.fn(async () => null)} initial={"a".repeat(3995)} />);
    expect(screen.getByText("5 characters left")).toBeInTheDocument();
  });

  // The server counts characters (Unicode code points), not UTF-16 units: an emoji is one character.
  it("counts an emoji as one character and does not stop typing at 2,000 emoji", async () => {
    render(<Host target="B12" onSubmit={vi.fn(async () => null)} initial={"😀".repeat(3995)} />);
    expect(screen.getByText("5 characters left")).toBeInTheDocument();
    expect(box()).not.toHaveAttribute("maxLength");
    await userEvent.type(box(), "😀😀😀😀😀");
    expect(screen.getByText("0 characters left")).toBeInTheDocument();
  });

  it("says how many characters are too many past 4,000", async () => {
    render(<Host target="B12" onSubmit={vi.fn(async () => null)} initial={"😀".repeat(4001)} />);
    expect(screen.getByText("1 character too many")).toBeInTheDocument();
  });

  it("counts a mention as the server stores it", async () => {
    const id = "11111111-1111-4111-8111-111111111111";
    // "@Lan" is stored as "@[<uuid>]": 39 characters, not 4.
    const text = `@Lan ${"a".repeat(3950)}`;
    render(<CommentBox target="B12" value={text} spans={[{ start: 0, end: 4, id, name: "Lan" }]} onChange={() => {}} onSubmit={vi.fn(async () => null)} />);
    expect(screen.getByText("10 characters left")).toBeInTheDocument();
  });

  it("Escape cancels without losing the text to the grid", async () => {
    const onCancel = vi.fn();
    render(<Host target="B12" onSubmit={vi.fn(async () => null)} onCancel={onCancel} />);
    await userEvent.type(box(), "draft{Escape}");
    expect(onCancel).toHaveBeenCalled();
    expect(box()).toHaveValue("draft");
  });
});
