import { act, fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { FormulaEditor, type FormulaEditorProps } from "./FormulaEditor";
import { FUNCTIONS } from "./fixtures";
import type { FormulaCheckResponse } from "./types";

const OK: FormulaCheckResponse = { ok: true, kind: "row", type: "n", refs: [], error: null };

function setup(over: Partial<FormulaEditorProps> = {}) {
  const props: FormulaEditorProps = {
    initialValue: "",
    startMode: "edit",
    tab: "Sales",
    at: { r: 2, c: 2 },
    grid: { rows: 100, cols: 26, row: 2, col: 2 },
    functions: FUNCTIONS,
    onCommit: vi.fn(),
    onCancel: vi.fn(),
    ...over,
  };
  const u = userEvent.setup({ advanceTimers: (ms) => void vi.advanceTimersByTime(ms) });
  render(<FormulaEditor {...props} />);
  return { props, u, box: screen.getByRole("textbox", { name: "Formula" }) as HTMLTextAreaElement };
}

// Testing Library only advances fake timers for `jest`; this shim lets it do the same for vitest's clock, so
// `userEvent` and `waitFor` do not hang while the 250 ms check debounce is under test.
beforeEach(() => {
  vi.useFakeTimers();
  (globalThis as { jest?: unknown }).jest = { advanceTimersByTime: (ms: number) => vi.advanceTimersByTime(ms) };
});
afterEach(() => {
  vi.useRealTimers();
  delete (globalThis as { jest?: unknown }).jest;
});

describe("FormulaEditor: autocomplete", () => {
  it("typing =vl lists VLOOKUP first; Tab inserts VLOOKUP(", async () => {
    const { u, box, props } = setup();
    await u.type(box, "=vl");
    const list = screen.getByRole("listbox", { name: "Functions" });
    const options = screen.getAllByRole("option");
    expect(list).toBeVisible();
    expect(options[0]).toHaveTextContent("VLOOKUP");
    expect(options[0]).toHaveAttribute("aria-selected", "true");
    await u.keyboard("{Tab}");
    expect(box.value).toBe("=VLOOKUP(");
    expect(screen.queryByRole("listbox")).toBeNull();
    expect(props.onCommit).not.toHaveBeenCalled();
  });

  it("arrow keys move the highlight and Tab takes the highlighted one", async () => {
    const { u, box } = setup();
    await u.type(box, "=sum");
    const names = screen.getAllByRole("option").map((o) => o.textContent ?? "");
    expect(names[0]).toMatch(/^SUM/);
    expect(names[1]).toMatch(/^SUMIF/);
    await u.keyboard("{ArrowDown}{Tab}");
    expect(box.value).toBe("=SUMIF(");
  });

  it("does not open inside a string or on a plain value", async () => {
    const { u, box } = setup();
    await u.type(box, '="vl');
    expect(screen.queryByRole("listbox")).toBeNull();
  });

  it("Esc closes the list first, then cancels", async () => {
    const { u, box, props } = setup();
    await u.type(box, "=vl");
    await u.keyboard("{Escape}");
    expect(screen.queryByRole("listbox")).toBeNull();
    expect(props.onCancel).not.toHaveBeenCalled();
    expect(box.value).toBe("=vl");
    await u.keyboard("{Escape}");
    expect(props.onCancel).toHaveBeenCalledTimes(1);
  });

  it("Enter commits with the typed text when the list is open and nothing was highlighted by arrows", async () => {
    const { u, box, props } = setup();
    await u.type(box, "=vl{Enter}");
    expect(props.onCommit).toHaveBeenCalledWith("=vl", { dRow: 1, dCol: 0 });
  });
});

describe("FormulaEditor: argument tooltip", () => {
  it("bolds the current argument as commas are typed", async () => {
    const { u, box } = setup();
    await u.type(box, "=VLOOKUP(");
    const tip = screen.getByRole("tooltip");
    expect(tip).toHaveTextContent("VLOOKUP(lookup_value, table_array, col_index, [approximate])");
    expect(tip.querySelector("strong")).toHaveTextContent("lookup_value");
    await u.type(box, "A1,");
    expect(screen.getByRole("tooltip").querySelector("strong")).toHaveTextContent("table_array");
    await u.type(box, "B:C,");
    expect(screen.getByRole("tooltip").querySelector("strong")).toHaveTextContent("col_index");
    expect(screen.getByRole("tooltip")).toHaveTextContent("The col index");
  });

  it("a comma inside a nested call or a string does not advance the outer argument", async () => {
    const { u, box } = setup();
    await u.type(box, '=IF(ROUND(A1,2),"a,b",');
    expect(screen.getByRole("tooltip").querySelector("strong")).toHaveTextContent("else");
  });

  it("repeating arguments keep the last one bold", async () => {
    const { u, box } = setup();
    await u.type(box, "=SUM(1,2,3,4");
    expect(screen.getByRole("tooltip").querySelector("strong")).toHaveTextContent("value2");
  });

  it("goes away after the closing paren", async () => {
    const { u, box } = setup();
    await u.type(box, "=SUM(1)");
    expect(screen.queryByRole("tooltip")).toBeNull();
  });
});

describe("FormulaEditor: live check", () => {
  it("debounces 250 ms and underlines the error span with its message", async () => {
    const check = vi.fn(async () => ({
      ...OK,
      ok: false,
      kind: null,
      type: null,
      error: { code: "unknown_column", message: "There is no column Cost on Sales", start: 3, end: 9 },
    }));
    const { u, box } = setup({ check });
    await u.type(box, "=1+Cost");
    expect(check).not.toHaveBeenCalled();
    await act(() => vi.advanceTimersByTimeAsync(249));
    expect(check).not.toHaveBeenCalled();
    await act(() => vi.advanceTimersByTimeAsync(1));
    expect(check).toHaveBeenCalledTimes(1);
    expect(check).toHaveBeenCalledWith({ tab: "Sales", formula: "=1+Cost", at: { r: 2, c: 2 } });
    const bad = document.querySelector("[data-formula-error]");
    expect(bad).toHaveTextContent("Cost");
    expect(screen.getByRole("status")).toHaveTextContent("There is no column Cost on Sales");
  });

  it("the error span is a UTF-16 offset into the text with its leading =, so an emoji before it counts for two", async () => {
    const text = '="\u{1F600}"+Cost';
    const start = text.indexOf("Cost");
    expect(start).toBe(6);
    const check = vi.fn(async () => ({ ...OK, ok: false, kind: null, type: null, error: { code: "unknown_column", message: "There is no column Cost on Sales", start, end: start + 4 } }));
    const { u, box } = setup({ check });
    await u.type(box, text);
    await act(() => vi.advanceTimersByTimeAsync(250));
    expect(document.querySelector("[data-formula-error]")).toHaveTextContent(/^Cost$/);
  });

  it("a stale answer never overwrites a newer one", async () => {
    let first!: (r: FormulaCheckResponse) => void;
    const check = vi
      .fn()
      .mockImplementationOnce(() => new Promise<FormulaCheckResponse>((res) => (first = res)))
      .mockResolvedValueOnce(OK);
    const { u, box } = setup({ check });
    await u.type(box, "=1+");
    await act(() => vi.advanceTimersByTimeAsync(250));
    await u.type(box, "2");
    await act(() => vi.advanceTimersByTimeAsync(250));
    await act(async () => first({ ...OK, ok: false, error: { code: "x", message: "old error", start: 1, end: 2 } }));
    expect(screen.queryByText("old error")).toBeNull();
    expect(document.querySelector("[data-formula-error]")).toBeNull();
  });

  it("an old answer arriving after the newer one does not replace it", async () => {
    let first!: (r: FormulaCheckResponse) => void;
    const check = vi
      .fn()
      .mockImplementationOnce(() => new Promise<FormulaCheckResponse>((res) => (first = res)))
      .mockResolvedValueOnce({ ...OK, ok: false, error: { code: "x", message: "new error", start: 1, end: 2 } });
    const { u, box } = setup({ check });
    await u.type(box, "=1+");
    await act(() => vi.advanceTimersByTimeAsync(250));
    await u.type(box, "2");
    await act(() => vi.advanceTimersByTimeAsync(250));
    expect(screen.getByRole("status")).toHaveTextContent("new error");
    await act(async () => first(OK));
    expect(screen.getByRole("status")).toHaveTextContent("new error");
  });

  it("an answer is hidden as soon as the text it was for changes", async () => {
    const check = vi.fn(async () => ({ ...OK, ok: false, error: { code: "x", message: "bad", start: 1, end: 2 } }));
    const { u, box } = setup({ check });
    await u.type(box, "=1+");
    await act(() => vi.advanceTimersByTimeAsync(250));
    expect(screen.getByRole("status")).toHaveTextContent("bad");
    await u.type(box, "2");
    expect(screen.queryByRole("status")).toBeNull();
  });

  it("a host re-rendering with a new `at` object does not reset the debounce", async () => {
    const check = vi.fn(async (_req: unknown) => OK);
    const props: FormulaEditorProps = {
      initialValue: "",
      startMode: "edit",
      tab: "Sales",
      at: { r: 2, c: 2 },
      grid: { rows: 100, cols: 26, row: 2, col: 2 },
      functions: FUNCTIONS,
      onCommit: vi.fn(),
      onCancel: vi.fn(),
      check: async (req) => check(req),
    };
    const u = userEvent.setup({ advanceTimers: (ms) => void vi.advanceTimersByTime(ms) });
    const { rerender } = render(<FormulaEditor {...props} />);
    await u.type(screen.getByRole("textbox", { name: "Formula" }), "=1+");
    for (let i = 0; i < 4; i++) {
      await act(() => vi.advanceTimersByTimeAsync(100));
      rerender(<FormulaEditor {...props} at={{ r: 2, c: 2 }} check={async (req) => check(req)} />);
    }
    expect(check).toHaveBeenCalledTimes(1);
  });

  it("shows a server message through errorText, never the raw string", async () => {
    const check = vi.fn(async () => ({ ...OK, ok: false, error: { code: "x", message: "<html>502 upstream</html>", start: 1, end: 2 } }));
    const { u, box } = setup({ check });
    await u.type(box, "=1+");
    await act(() => vi.advanceTimersByTimeAsync(250));
    expect(screen.getByRole("status")).not.toHaveTextContent("<html>");
  });

  it("does not check a plain value or an empty box", async () => {
    const check = vi.fn(async () => OK);
    const { u, box } = setup({ check });
    await u.type(box, "hello");
    await act(() => vi.advanceTimersByTimeAsync(500));
    expect(check).not.toHaveBeenCalled();
  });

  it("a failed check call leaves the editor usable and shows nothing", async () => {
    const check = vi.fn(async () => {
      throw new Error("503");
    });
    const { u, box } = setup({ check });
    await u.type(box, "=1+");
    await act(() => vi.advanceTimersByTimeAsync(250));
    expect(document.querySelector("[data-formula-error]")).toBeNull();
    expect(screen.queryByRole("alert")).toBeNull();
  });
});

describe("FormulaEditor: Vietnamese IME", () => {
  it("no autocomplete mid-composition; it appears when the composition ends", async () => {
    const { box } = setup();
    box.focus();
    fireEvent.compositionStart(box);
    fireEvent.change(box, { target: { value: "=v", selectionStart: 2, selectionEnd: 2 } });
    fireEvent.change(box, { target: { value: "=vl", selectionStart: 3, selectionEnd: 3 } });
    expect(screen.queryByRole("listbox")).toBeNull();
    fireEvent.compositionEnd(box, { data: "=vl" });
    expect(screen.getByRole("listbox", { name: "Functions" })).toBeVisible();
    expect(screen.getAllByRole("option")[0]).toHaveTextContent("VLOOKUP");
  });

  it("Enter and Tab that belong to the composition neither commit nor accept", () => {
    const { box, props } = setup({ initialValue: "=vl" });
    box.focus();
    fireEvent.compositionStart(box);
    fireEvent.keyDown(box, { key: "Enter", keyCode: 229, isComposing: true });
    fireEvent.keyDown(box, { key: "Tab", keyCode: 229, isComposing: true });
    expect(props.onCommit).not.toHaveBeenCalled();
    expect(box.value).toBe("=vl");
  });

  it("composed Vietnamese text inside a string is kept intact", async () => {
    const { box } = setup();
    box.focus();
    fireEvent.compositionStart(box);
    fireEvent.change(box, { target: { value: '="tổng', selectionStart: 6, selectionEnd: 6 } });
    fireEvent.compositionEnd(box, { data: "tổng" });
    expect(box.value).toBe('="tổng');
    expect(screen.queryByRole("listbox")).toBeNull();
  });
});

describe("FormulaEditor: reference colours and keys", () => {
  it("reports refs with palette colours in order of first appearance; the same ref keeps its colour", async () => {
    const onRefsChange = vi.fn();
    const { u, box } = setup({ onRefsChange });
    await u.type(box, "=A1+B2:C3+A1");
    const refs = onRefsChange.mock.calls.at(-1)![0];
    expect(refs.map((r: { text: string; color: number }) => [r.text, r.color])).toEqual([
      ["A1", 0],
      ["B2:C3", 1],
      ["A1", 0],
    ]);
  });

  it("F4 cycles the ref under the caret", async () => {
    const { u, box } = setup();
    await u.type(box, "=A1+1");
    await u.keyboard("{ArrowLeft}{ArrowLeft}{F4}");
    expect(box.value).toBe("=$A$1+1");
    await u.keyboard("{F4}");
    expect(box.value).toBe("=A$1+1");
    await u.keyboard("{F4}{F4}");
    expect(box.value).toBe("=A1+1");
  });

  it("ArrowDown after an operator points at a cell; F2 stops pointing", async () => {
    const { u, box } = setup();
    await u.type(box, "=1+");
    await u.keyboard("{ArrowDown}");
    expect(box.value).toBe("=1+C4");
    expect(box).toHaveAttribute("data-mode", "point");
    await u.keyboard("{F2}");
    expect(box).toHaveAttribute("data-mode", "edit");
  });

  it("in Enter mode ArrowRight after an operator points; in Edit mode it moves the caret", async () => {
    const enter = setup({ startMode: "enter" });
    await enter.u.type(enter.box, "=1+");
    await enter.u.keyboard("{ArrowRight}");
    expect(enter.box.value).toBe("=1+D3");
  });

  it("Edit mode ArrowLeft after an operator moves the caret and inserts nothing", async () => {
    const { u, box } = setup();
    await u.type(box, "=1+2");
    await u.keyboard("{ArrowLeft}{ArrowLeft}");
    expect(box.value).toBe("=1+2");
  });

  it("Tab with no list commits and moves right", async () => {
    const { u, box, props } = setup();
    await u.type(box, "5{Tab}");
    expect(props.onCommit).toHaveBeenCalledWith("5", { dRow: 0, dCol: 1 });
  });
});

describe("FormulaEditor: cell editor keys", () => {
  it("Ctrl+Enter and Cmd+Enter hand the text to onFill and do not commit or move", () => {
    const onFill = vi.fn();
    const { props, box } = setup({ initialValue: "x", onFill });
    fireEvent.keyDown(box, { key: "Enter", ctrlKey: true });
    fireEvent.keyDown(box, { key: "Enter", metaKey: true });
    expect(onFill).toHaveBeenCalledTimes(2);
    expect(onFill).toHaveBeenCalledWith("x");
    expect(props.onCommit).not.toHaveBeenCalled();
  });

  it("without onFill (formula bar, add dialog) Ctrl+Enter does nothing", () => {
    const { props, box } = setup({ initialValue: "x" });
    fireEvent.keyDown(box, { key: "Enter", ctrlKey: true });
    expect(props.onCommit).not.toHaveBeenCalled();
  });

  it("Alt+Enter inserts a newline at the caret when the editor is multiline, and does not commit", () => {
    const { props, box } = setup({ initialValue: "ab", multiline: true });
    box.setSelectionRange(1, 1);
    // jsdom raises the `select` event for that call as a task: let it run before the key, or it reads the old text afterwards.
    act(() => void vi.advanceTimersByTime(1));
    fireEvent.keyDown(box, { key: "Enter", altKey: true });
    expect(box.value).toBe("a\nb");
    expect(props.onCommit).not.toHaveBeenCalled();
  });

  it("Alt+Enter is ignored when the editor is not multiline", () => {
    const { box } = setup({ initialValue: "ab" });
    fireEvent.keyDown(box, { key: "Enter", altKey: true });
    expect(box.value).toBe("ab");
  });
});
