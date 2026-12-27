import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { ApiError } from "@/api/client";
import type { ExtractPreview, ExtractPreviewRequest } from "@/api/generated/model";
import { AUDIENCE_TEXT, EXPLODE_TEXT, HISTORY_TEXT, UPDATE_COLUMNS_TEXT, UPDATE_TEXT } from "../extractModel";
import { ExtractDialog, type ExtractDialogProps } from "../ExtractDialog";
import { NO_ANSWER_TEXT } from "../extractErrors";
import { column, link, preview, reply, table } from "./fixtures";

const openTab = vi.fn();
const previewExtract = vi.fn();
const said = vi.fn();
vi.mock("@/api/generated/sheets/sheets", () => ({ sheetsOpenTab: (...a: unknown[]) => openTab(...a), sheetsPreviewExtract: (...a: unknown[]) => previewExtract(...a) }));
vi.mock("sonner", () => ({ toast: { success: (t: string) => said(t) } }));

const ok = (data: unknown) => ({ status: 200, data, headers: new Headers() });
const CHANGED = "Masked columns changed since you opened this dialog. Review them again.";
const NOT_EMPTY = "F3:K1203 is not empty. Choose another cell or clear it first.";
const refuse = (status: number, code: string, message: string, details?: object) => new ApiError(status, message, code, { error: message, code, details });

let answers: (ExtractPreview | Error)[];
const asked = () => previewExtract.mock.calls.map(c => c[3] as ExtractPreviewRequest);
beforeEach(() => {
  openTab.mockReset();
  previewExtract.mockReset();
  said.mockReset();
  answers = [];
  let session = 0;
  openTab.mockImplementation(async () => ok({ session: `sess${++session}`, columns: [column("order_id"), column("salary", { title: "Salary" })] }));
  // The last answer stands for every later question.
  previewExtract.mockImplementation(async () => {
    const next = answers.length > 1 ? answers.shift()! : answers[0]!;
    if (next instanceof Error) throw next;
    return ok(next);
  });
});

function setup(over: Partial<ExtractDialogProps> = {}) {
  const run = vi.fn<ExtractDialogProps["run"]>(async () => reply());
  const focusGrid = vi.fn();
  const onClose = vi.fn(() => view.rerender(<></>));
  const props: ExtractDialogProps = { ws: "acme", workbookId: "wb1", tab: "s1", mode: "extract", tables: [table()], tableId: "o1", link: null, active: null, run, onClose, focusGrid, ...over };
  const view = render(<ExtractDialog {...props} />);
  return { run: props.run as typeof run, onClose, focusGrid, u: userEvent.setup() };
}
const go = (name = "Extract") => screen.getByRole("button", { name });
const target = () => screen.getByRole("textbox", { name: "First cell" });
const ready = (name?: string) => waitFor(() => expect(go(name)).toBeEnabled());

describe("Extract to cells", () => {
  it("dialog names the audience before the button is enabled", async () => {
    let answer = (_: unknown) => {};
    previewExtract.mockImplementation(() => new Promise(resolve => (answer = resolve)));
    setup();
    expect(screen.getByRole("dialog", { name: "Extract Orders to cells" })).toBeInTheDocument();
    expect(screen.getByText(AUDIENCE_TEXT)).toBeInTheDocument();
    await waitFor(() => expect(previewExtract).toHaveBeenCalled());
    expect(go()).toBeDisabled();
    await act(async () => answer(ok(preview())));
    expect(go()).toBeEnabled();
    expect(screen.getByText(AUDIENCE_TEXT)).toBeVisible();
    expect(screen.getByText("1,200 rows and 6 columns. Rows you cannot see are not included.")).toBeInTheDocument();
    expect(screen.getByText(HISTORY_TEXT)).toBeInTheDocument();
  });

  it("names the audience also when the preview is refused, and offers nothing to press", async () => {
    answers = [refuse(403, "extract_blocked", "This workspace does not allow copying table data into cells.")];
    setup();
    expect(await screen.findByRole("alert")).toHaveTextContent("This workspace does not allow copying table data into cells.");
    expect(screen.getByText(AUDIENCE_TEXT)).toBeInTheDocument();
    expect(go()).toBeDisabled();
  });

  it("masked columns are named and sent as skipped", async () => {
    answers = [preview({ masked: ["salary"] })];
    const { run, u } = setup();
    await ready();
    expect(screen.getByText("Left out because they are masked for you: Salary.")).toBeInTheDocument();
    await u.click(go());
    expect(run.mock.calls[0]![0]).toMatchObject({ op: "extract", object: "o1", source_session: "sess1", review: "rv1", header: true, link: false, skip_columns: ["salary"], accept_unknown: [] });
  });

  it("unknown columns need the tick", async () => {
    answers = [preview({ unknown: ["order_id", "salary"] })];
    const { run, u } = setup();
    const tick = await screen.findByRole("checkbox", { name: "Egret cannot tell whether these columns are masked: order_id, Salary. Include them." });
    expect(go()).toBeDisabled();
    await u.click(tick);
    expect(go()).toBeEnabled();
    await u.click(go());
    expect(run.mock.calls[0]![0]).toMatchObject({ skip_columns: [], accept_unknown: ["order_id", "salary"] });
  });

  it("a changed review reloads the preview and keeps the target cell, and the ticks are asked again", async () => {
    answers = [preview({ unknown: ["salary"] }), preview({ unknown: ["salary"] }), preview({ review: "rv2", unknown: ["salary"], masked: ["order_id"], rows: 7 })];
    const { run, u, onClose } = setup();
    run.mockRejectedValueOnce(refuse(409, "extract_review_changed", CHANGED));
    await screen.findByRole("checkbox", { name: /cannot tell/ });
    await u.clear(target());
    await u.type(target(), "H5");
    await waitFor(() => expect(asked().at(-1)?.at).toEqual({ r: 4, c: 7 }));
    await waitFor(() => expect(screen.getByRole("checkbox", { name: /cannot tell/ })).toBeInTheDocument());
    await u.click(screen.getByRole("checkbox", { name: /cannot tell/ }));
    await u.click(go());
    expect(await screen.findByRole("alert")).toHaveTextContent(CHANGED);
    expect(await screen.findByText("Left out because they are masked for you: order_id.")).toBeInTheDocument();
    expect(target()).toHaveValue("H5");
    expect(asked().at(-1)?.at).toEqual({ r: 4, c: 7 });
    expect(screen.getByRole("checkbox", { name: /cannot tell/ })).not.toBeChecked();
    expect(go()).toBeDisabled();
    expect(run).toHaveBeenCalledTimes(1);
    expect(onClose).not.toHaveBeenCalled();
  });

  it("the server sentence is shown beside the target field", async () => {
    answers = [preview()];
    const { run, u } = setup();
    run.mockRejectedValueOnce(refuse(409, "extract_target_not_empty", NOT_EMPTY));
    await ready();
    await u.click(go());
    await waitFor(() => expect(target()).toHaveAccessibleDescription(NOT_EMPTY));
    expect(target()).toHaveAttribute("aria-invalid", "true");
    expect(target()).toHaveFocus();
  });

  it("a target in the way is said beside the field before anything is sent", async () => {
    answers = [preview({ blocked_by: { kind: "cells", range: { r0: 4, c0: 5, r1: 4, c1: 5 }, name: null } })];
    setup();
    await waitFor(() => expect(target()).toHaveAccessibleDescription("F5 is not empty. Choose another cell or clear it first."));
    expect(go()).toBeDisabled();
  });

  it("a block past the edge of the sheet is said beside the field", async () => {
    answers = [preview({ blocked_by: { kind: "sheet_edge", range: { r0: 0, c0: 700, r1: 9, c1: 710 }, name: null } })];
    setup();
    await waitFor(() => expect(target()).toHaveAccessibleDescription("ZY1:AAI10 does not fit on this sheet."));
    expect(go()).toBeDisabled();
  });

  it("over the limit: the server's sentence, and nothing to press", async () => {
    answers = [preview({ cells: 123_456 })];
    setup();
    expect(await screen.findByRole("alert")).toHaveTextContent("This table has 123,456 cells. You can extract up to 100,000; add a filter or hide columns.");
    expect(go()).toBeDisabled();
  });

  it("while a new target is being read, the numbers of the one before cannot be sent", async () => {
    answers = [preview()];
    const { u, run } = setup();
    await ready();
    previewExtract.mockImplementation(() => new Promise(() => {}));
    await u.type(target(), "0");
    expect(go()).toBeDisabled();
    await u.keyboard("{Enter}");
    expect(run).not.toHaveBeenCalled();
  });

  it("text that is no cell is said beside the field and not asked", async () => {
    answers = [preview()];
    const { u } = setup();
    await ready();
    const before = previewExtract.mock.calls.length;
    await u.clear(target());
    await u.type(target(), "A1:B2");
    expect(target()).toHaveAccessibleDescription("Type one cell of this sheet, such as F1.");
    expect(go()).toBeDisabled();
    await new Promise(r => setTimeout(r, 400));
    expect(previewExtract.mock.calls.slice(before).every(c => (c[3] as ExtractPreviewRequest).at !== null)).toBe(true);
    expect(asked().at(-1)?.at).not.toEqual({ r: 1, c: 1 });
  });

  it("double click sends one request", async () => {
    answers = [preview()];
    let answer = (_: unknown) => {};
    const run = vi.fn(() => new Promise<never>(resolve => (answer = resolve as typeof answer)));
    const { u, onClose } = setup({ run });
    await ready();
    await u.dblClick(go());
    expect(run).toHaveBeenCalledTimes(1);
    await act(async () => answer(reply({ long_numbers: 3, truncated: 1 })));
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(said).toHaveBeenCalledWith("Wrote 1,200 rows and 6 columns. 3 long numbers are text, so no digit is lost. 1 text lost characters a cell cannot hold.");
  });

  it("two submits in the same moment, before the button can go off, send one request", async () => {
    answers = [preview()];
    const run = vi.fn(() => new Promise<never>(() => {}));
    setup({ run });
    await ready();
    const form = go().closest("form")!;
    act(() => {
      fireEvent.submit(form);
      fireEvent.submit(form);
    });
    expect(run).toHaveBeenCalledTimes(1);
  });

  for (const [name, error] of [
    ["the workbook moved on", refuse(409, "version_conflict", "The workbook changed")],
    ["the target is filled", refuse(409, "extract_target_not_empty", NOT_EMPTY)],
    ["the review changed", refuse(409, "extract_review_changed", CHANGED)],
  ] as const) {
    it(`a 409 is not retried: ${name}`, async () => {
      answers = [preview()];
      const run = vi.fn(async () => Promise.reject(error));
      const { u, onClose } = setup({ run });
      await ready();
      await u.click(go());
      await waitFor(() => expect(screen.getAllByRole("alert").length).toBeGreaterThan(0));
      await new Promise(r => setTimeout(r, 500));
      expect(run).toHaveBeenCalledTimes(1);
      expect(onClose).not.toHaveBeenCalled();
    });
  }

  it("a lost answer says the cells may be there, and cannot be sent again from here", async () => {
    answers = [preview()];
    const run = vi.fn(async () => Promise.reject(new TypeError("Failed to fetch")));
    const { u } = setup({ run });
    await ready();
    await u.click(go());
    expect(await screen.findByRole("alert")).toHaveTextContent(NO_ANSWER_TEXT);
    expect(go()).toBeDisabled();
  });

  it("an expired session opens the table again, reads the numbers again and waits for the person", async () => {
    answers = [preview(), preview({ review: "rv2" })];
    const { run, u } = setup();
    run.mockRejectedValueOnce(refuse(410, "session_expired", "expired"));
    await ready();
    await u.click(go());
    await waitFor(() => expect(asked().at(-1)?.source_session).toBe("sess2"));
    await ready();
    expect(run).toHaveBeenCalledTimes(1);
    await u.click(go());
    expect(run.mock.calls[1]![0]).toMatchObject({ source_session: "sess2", review: "rv2" });
  });

  it("the link and the header are what the person ticked", async () => {
    answers = [preview()];
    const { run, u } = setup();
    await ready();
    await u.click(screen.getByRole("checkbox", { name: "Keep a link so I can update it" }));
    await u.click(screen.getByRole("checkbox", { name: "Column names in the first row" }));
    await waitFor(() => expect(asked().at(-1)?.header).toBe(false));
    await ready();
    await u.click(go());
    expect(run.mock.calls[0]![0]).toMatchObject({ link: true, header: false });
  });

  it("with several tables on the sheet the person picks one, and its own session is used", async () => {
    answers = [preview()];
    const { u } = setup({ tables: [table(), table({ id: "o2", name: "Items", anchor: { r: 20, c: 1 } })] });
    await ready();
    await u.click(screen.getByRole("combobox", { name: "Table" }));
    await u.click(await screen.findByRole("option", { name: "Items" }));
    await waitFor(() => expect(asked().at(-1)).toMatchObject({ object: "o2", source_session: "sess2" }));
    expect(openTab.mock.calls.at(-1)?.slice(0, 3)).toEqual(["acme", "wb1", "o2"]);
    expect(screen.getByRole("dialog", { name: "Extract Items to cells" })).toBeInTheDocument();
  });

  it("focus returns to the grid", async () => {
    answers = [preview()];
    const { u, onClose, focusGrid } = setup();
    await ready();
    await u.keyboard("{Escape}");
    expect(onClose).toHaveBeenCalled();
    await waitFor(() => expect(focusGrid).toHaveBeenCalled());
  });
});

describe("Update extract", () => {
  it("says what is lost and that the block keeps its own columns, and asks for the link", async () => {
    answers = [preview()];
    const { run, u } = setup({ mode: "update", link: link() });
    await ready("Update");
    for (const text of [UPDATE_TEXT, UPDATE_COLUMNS_TEXT, AUDIENCE_TEXT, HISTORY_TEXT]) expect(screen.getByText(text)).toBeInTheDocument();
    expect(asked()[0]).toMatchObject({ mode: "update", extract_id: "x1", source_session: "sess1" });
    expect(screen.queryByRole("textbox")).toBeNull();
    await u.click(go("Update"));
    expect(run.mock.calls[0]![0]).toMatchObject({ op: "extract_update", id: "x1", review: "rv1" });
  });

  it("columns that will stand empty are named; a masked one is named once, with its reason", async () => {
    answers = [preview({ masked: ["salary"], blank: ["salary", "order_id"] })];
    setup({ mode: "update", link: link() });
    expect(await screen.findByText("Empty after this update: order_id.")).toBeInTheDocument();
    expect(screen.getByText("Left out because they are masked for you: Salary.")).toBeInTheDocument();
    await ready("Update");
  });

  it("a table that is gone: nothing is opened, and the server says so", async () => {
    answers = [refuse(409, "extract_source_gone", "The table this block came from is no longer in the workbook.")];
    setup({ mode: "update", link: link({ object: "gone" }) });
    expect(await screen.findByRole("alert")).toHaveTextContent("The table this block came from is no longer in the workbook.");
    expect(openTab).not.toHaveBeenCalled();
    expect(asked()[0]?.source_session).toBeNull();
  });
});

describe("Explode table", () => {
  it("says the table goes and what stops working", async () => {
    answers = [preview({ used_by: ["Sheet2!B4", "Chart 1"] })];
    const { run, u } = setup({ mode: "explode" });
    expect(screen.getByRole("dialog", { name: "Explode Orders" })).toBeInTheDocument();
    await ready("Explode table");
    expect(screen.getByText(EXPLODE_TEXT)).toBeInTheDocument();
    expect(screen.getByText("These will stop working: Sheet2!B4, Chart 1.")).toBeInTheDocument();
    await u.click(go("Explode table"));
    expect(run.mock.calls[0]![0]).toMatchObject({ op: "explode", object: "o1", header: true });
  });

  it("losing masked columns with the table needs a tick of its own", async () => {
    answers = [preview({ masked: ["salary"] })];
    const { u } = setup({ mode: "explode" });
    const tick = await screen.findByRole("checkbox", { name: "Remove the table although these columns are left out" });
    expect(go("Explode table")).toBeDisabled();
    await u.click(tick);
    expect(go("Explode table")).toBeEnabled();
  });

  it("a chart that uses the table: the server's own reason is shown", async () => {
    answers = [preview()];
    const run = vi.fn(async () => Promise.reject(refuse(400, "invalid_op", "bad op", { index: 0, reason: "the chart \"Sales\" uses this table" })));
    const { u } = setup({ mode: "explode", run });
    await ready("Explode table");
    await u.click(go("Explode table"));
    expect(await screen.findByRole("alert")).toHaveTextContent('the chart "Sales" uses this table.');
  });
});
