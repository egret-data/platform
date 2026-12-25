import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { ApiError } from "@/api/client";
import type { ImportColumn, ImportPreview, ImportResult, SheetTab } from "@/api/generated/model";
import { ImportPreviewDialog } from "../ImportPreviewDialog";
import { useImport } from "../useImport";

const api = vi.hoisted(() => ({
  sheetsUploadImport: vi.fn(),
  sheetsGetImport: vi.fn(),
  sheetsCommitImport: vi.fn(),
  sheetsDeleteImport: vi.fn(),
}));
vi.mock("@/api/generated/sheets/sheets", async orig => ({ ...(await orig<object>()), ...api }));

const reply = (data: unknown, status = 200) => ({ status, data, headers: new Headers() });

const CSV: ImportPreview = {
  id: "imp1",
  format: "csv",
  bytes: 120,
  sheets: [],
  sheet: null,
  encoding: "UTF-8",
  delimiter: ",",
  header: true,
  date_order: "dmy",
  decimal_sep: ".",
  columns: [
    { index: 0, name: "Mã KH", detected: "text", samples: ["00123", "00456"], mismatches: 0 },
    { index: 1, name: "Doanh thu", detected: "number", samples: ["1200.5", "n/a"], mismatches: 2 },
    { index: 2, name: "Ngày", detected: "date", samples: ["01/12/2026"], mismatches: 0 },
  ],
  rows: [
    [
      { t: "s", v: "00123" },
      { t: "n", v: "1200.5" },
      { t: "d", v: "2026-12-01" },
    ],
    [
      { t: "s", v: "00456" },
      { t: "s", v: "n/a" },
      { t: "d", v: "2026-12-02" },
    ],
  ],
  total_rows: 2,
  cells: 6,
  warnings: [{ code: "import_type_mismatch", message: "2 cells in Doanh thu are not numbers; they import as text.", column: 1, count: 2 }],
  expires_at: "2026-12-24T01:00:00Z",
};

const XLSX: ImportPreview = {
  ...CSV,
  format: "xlsx",
  sheets: [
    { name: "Q4", rows: 3, cols: 3, hidden: false },
    { name: "Q3", rows: 2, cols: 1, hidden: false },
    { name: "Old", rows: 1, cols: 1, hidden: true },
  ],
  sheet: "Q4",
  encoding: null,
  delimiter: null,
  warnings: [],
};

const TAB: SheetTab = { key: "t-imp", name: "khách hàng", kind: "sheet", content: "c-imp" };
const RESULT: ImportResult = { tab: TAB, rows: 2, cols: 3, cells: 6, warnings: [] };

let onImported: ReturnType<typeof vi.fn<(tab: SheetTab) => void>>;

function Host() {
  const flow = useImport("acme", "wb1", { maxMb: 1, onImported });
  return (
    <>
      <input
        type="file"
        aria-label="Pick a file"
        onChange={event => {
          const file = event.target.files?.[0];
          if (file) flow.upload(file);
        }}
      />
      <ImportPreviewDialog flow={flow} tabs={[{ key: "t1", name: "Orders" }]} />
    </>
  );
}

const file = (name = "khách hàng.csv") => new File(["a,b\n1,2\n"], name, { type: "text/csv" });

async function openPreview(preview: ImportPreview = CSV, name?: string) {
  api.sheetsUploadImport.mockResolvedValue(reply(preview, 201));
  const u = userEvent.setup();
  render(<Host />);
  await u.upload(screen.getByLabelText("Pick a file"), file(name));
  const dialog = await screen.findByRole("dialog", { name: `Import ${name ?? "khách hàng.csv"}` });
  await within(dialog).findByRole("region", { name: "Preview" });
  return { u, dialog };
}

async function pick(u: ReturnType<typeof userEvent.setup>, name: string, option: string) {
  await u.click(screen.getByRole("combobox", { name }));
  await u.click(await screen.findByRole("option", { name: option }));
}

beforeEach(() => {
  onImported = vi.fn();
  for (const fn of Object.values(api)) fn.mockReset();
  api.sheetsDeleteImport.mockResolvedValue(reply(undefined, 204));
});

describe("import preview (S4 F4)", () => {
  it("says it is uploading, then previews the columns with the detected type, the mismatch count and the Vietnamese names", async () => {
    let answer: (v: unknown) => void = () => undefined;
    api.sheetsUploadImport.mockImplementation(() => new Promise(resolve => (answer = resolve)));
    const u = userEvent.setup();
    render(<Host />);
    await u.upload(screen.getByLabelText("Pick a file"), file());
    expect(api.sheetsUploadImport).toHaveBeenCalledWith("acme", "wb1", { file: expect.any(File) });
    expect(await screen.findByRole("status")).toHaveTextContent("Uploading khách hàng.csv…");
    answer(reply(CSV, 201));
    const preview = await screen.findByRole("region", { name: "Preview" });
    expect(screen.getByRole("combobox", { name: "Type of column Mã KH" })).toHaveTextContent("Text");
    expect(screen.getByRole("combobox", { name: "Type of column Doanh thu" })).toHaveTextContent("Number");
    expect(screen.getByRole("combobox", { name: "Type of column Ngày" })).toHaveTextContent("Date");
    expect(within(preview).getByText("2 cells do not fit")).toBeInTheDocument();
    expect(within(preview).getByText("n/a")).toHaveAttribute("data-mismatch", "true");
    expect(within(preview).getByText("1200.5")).not.toHaveAttribute("data-mismatch");
    expect(within(preview).getByText("00123")).toBeInTheDocument();
    expect(screen.getByText("2 rows · 6 filled cells")).toBeInTheDocument();
    expect(screen.getByText("2 cells in Doanh thu are not numbers; they import as text.")).toBeInTheDocument();
  });

  it("the type list puts the detected type first", async () => {
    const { u } = await openPreview();
    await u.click(screen.getByRole("combobox", { name: "Type of column Ngày" }));
    const options = (await screen.findAllByRole("option")).map(o => o.textContent);
    expect(options).toEqual(["Date", "Text", "Number", "Percent", "Date and time", "True/false"]);
  });

  it("Import commits the confirmed choices and hands the tab over only after the server answers", async () => {
    let answer: (v: unknown) => void = () => undefined;
    api.sheetsCommitImport.mockImplementation(() => new Promise(resolve => (answer = resolve)));
    const { u } = await openPreview();
    await pick(u, "Type of column Doanh thu", "Text");
    await pick(u, "Date order", "Month/Day/Year");
    await pick(u, "Decimal separator", "Comma (1.234,5)");
    await u.click(screen.getByRole("button", { name: "Import" }));
    expect(api.sheetsCommitImport).toHaveBeenCalledWith("acme", "wb1", "imp1", {
      sheet: null,
      header: true,
      columns: [
        { index: 0, type: "text", name: "Mã KH" },
        { index: 1, type: "text", name: "Doanh thu" },
        { index: 2, type: "date", name: "Ngày" },
      ],
      date_order: "mdy",
      decimal_sep: ",",
      tab_name: "khách hàng",
    });
    expect(onImported).not.toHaveBeenCalled();
    answer(reply(RESULT));
    await waitFor(() => expect(onImported).toHaveBeenCalledWith(TAB));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(api.sheetsDeleteImport).not.toHaveBeenCalled();
  });

  it("with column names off, columns are named by letter and the first row is data", async () => {
    api.sheetsCommitImport.mockResolvedValue(reply(RESULT));
    const { u } = await openPreview();
    await u.click(screen.getByRole("switch", { name: "First row is column names" }));
    expect(screen.getByText("The first row is imported as data.")).toBeInTheDocument();
    expect(screen.getByRole("combobox", { name: "Type of column A" })).toBeInTheDocument();
    await u.clear(screen.getByRole("textbox", { name: "Tab name" }));
    await u.type(screen.getByRole("textbox", { name: "Tab name" }), "Khách");
    await u.click(screen.getByRole("button", { name: "Import" }));
    expect(api.sheetsCommitImport).toHaveBeenCalledWith(
      "acme",
      "wb1",
      "imp1",
      expect.objectContaining({
        header: false,
        tab_name: "Khách",
        columns: [
          { index: 0, type: "text", name: "A" },
          { index: 1, type: "number", name: "B" },
          { index: 2, type: "date", name: "C" },
        ],
      }),
    );
  });

  it("the tab name defaults to a name no tab uses yet", async () => {
    await openPreview({ ...XLSX, sheet: "Orders" }, "sales.xlsx");
    expect(screen.getByRole("textbox", { name: "Tab name" })).toHaveValue("Orders (2)");
  });

  it("XLSX: picking another worksheet re-fetches its preview; hidden sheets say so", async () => {
    api.sheetsGetImport.mockResolvedValue(reply({ ...XLSX, sheet: "Q3", columns: [{ index: 0, name: "Vùng", detected: "text", samples: [], mismatches: 0 } satisfies ImportColumn], rows: [] }));
    const { u } = await openPreview(XLSX, "sales.xlsx");
    expect(screen.queryByRole("combobox", { name: "Delimiter" })).toBeNull();
    await u.click(screen.getByRole("combobox", { name: "Worksheet" }));
    expect((await screen.findAllByRole("option")).map(o => o.textContent)).toEqual(["Q4", "Q3", "Old (hidden)"]);
    await u.click(screen.getByRole("option", { name: "Q3" }));
    expect(api.sheetsGetImport).toHaveBeenCalledWith("acme", "wb1", "imp1", { sheet: "Q3" });
    expect(await screen.findByRole("combobox", { name: "Type of column Vùng" })).toBeInTheDocument();
    expect(screen.getByRole("textbox", { name: "Tab name" })).toHaveValue("Q3");
  });

  it("CSV: changing the delimiter re-fetches with the current encoding", async () => {
    api.sheetsGetImport.mockResolvedValue(reply({ ...CSV, delimiter: ";" }));
    const { u } = await openPreview();
    expect(screen.queryByRole("combobox", { name: "Worksheet" })).toBeNull();
    await pick(u, "Delimiter", "Semicolon ;");
    expect(api.sheetsGetImport).toHaveBeenCalledWith("acme", "wb1", "imp1", { encoding: "UTF-8", delimiter: ";" });
    await pick(u, "Encoding", "Windows-1258 (Vietnamese)");
    expect(api.sheetsGetImport).toHaveBeenLastCalledWith("acme", "wb1", "imp1", { encoding: "windows-1258", delimiter: ";" });
  });

  it("too many cells: the sentence shows in advance and Import is off", async () => {
    const sentence = "This sheet has 1,250,000 filled cells; a workbook holds 200,000. Import fewer rows or columns.";
    await openPreview({ ...CSV, cells: 1_250_000, warnings: [{ code: "too_many_cells", message: sentence, column: null, count: 1_250_000 }] });
    expect(screen.getByRole("alert")).toHaveTextContent(sentence);
    expect(screen.getByRole("button", { name: "Import" })).toBeDisabled();
  });

  it("Cancel deletes the upload and closes", async () => {
    const { u } = await openPreview();
    await u.click(screen.getByRole("button", { name: "Cancel" }));
    expect(api.sheetsDeleteImport).toHaveBeenCalledWith("acme", "wb1", "imp1");
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(api.sheetsCommitImport).not.toHaveBeenCalled();
  });

  it.each([
    [413, "import_too_large", "This file is 140 MB; the limit is 100 MB."],
    [415, "import_format", "Save the file as .xlsx or .csv and try again."],
  ])("a %i on upload shows the server's sentence; Close sends nothing", async (status, code, sentence) => {
    api.sheetsUploadImport.mockRejectedValue(new ApiError(status, sentence, code));
    const u = userEvent.setup();
    render(<Host />);
    await u.upload(screen.getByLabelText("Pick a file"), file());
    expect(await screen.findByRole("alert")).toHaveTextContent(sentence);
    await u.click(screen.getByRole("button", { name: "Close" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(api.sheetsDeleteImport).not.toHaveBeenCalled();
  });

  it("a 410 on Import shows the sentence and hands nothing over", async () => {
    const sentence = "This upload has expired. Drop the file again.";
    api.sheetsCommitImport.mockRejectedValue(new ApiError(410, sentence, "import_expired"));
    const { u } = await openPreview();
    await u.click(screen.getByRole("button", { name: "Import" }));
    expect(await screen.findByRole("alert")).toHaveTextContent(sentence);
    expect(onImported).not.toHaveBeenCalled();
    expect(screen.getByRole("dialog")).toBeInTheDocument();
  });

  it("200 columns: one labelled type select each, in a preview that scrolls sideways", async () => {
    const columns = Array.from({ length: 200 }, (_, i): ImportColumn => ({ index: i, name: `Cột ${i + 1}`, detected: "text", samples: [], mismatches: 0 }));
    await openPreview({ ...CSV, columns, rows: [], warnings: [] });
    expect(screen.getAllByRole("combobox", { name: /^Type of column / })).toHaveLength(200);
    expect(screen.getByRole("combobox", { name: "Type of column Cột 200" })).toBeInTheDocument();
    expect(screen.getByRole("region", { name: "Preview" })).toHaveClass("overflow-x-auto");
  });

  it("keyboard only: Tab reaches a column's type, arrows and Enter change it", async () => {
    api.sheetsCommitImport.mockResolvedValue(reply(RESULT));
    const { u } = await openPreview();
    const doanhThu = screen.getByRole("combobox", { name: "Type of column Doanh thu" });
    let guard = 0;
    while (document.activeElement !== doanhThu && guard++ < 40) await u.tab();
    expect(doanhThu).toHaveFocus();
    await u.keyboard("{Enter}");
    await screen.findByRole("listbox");
    await u.keyboard("{ArrowDown}{Enter}");
    await waitFor(() => expect(doanhThu).toHaveTextContent("Text"));
  });
});

describe("import preview: QA findings (S4 F4)", () => {
  it("Escape while Import is committing closes the dialog but still hands over the tab the server created", async () => {
    let answer: (v: unknown) => void = () => undefined;
    api.sheetsCommitImport.mockImplementation(() => new Promise(resolve => (answer = resolve)));
    const { u } = await openPreview();
    await u.click(screen.getByRole("button", { name: "Import" }));
    await u.keyboard("{Escape}");
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    answer(reply(RESULT));
    await waitFor(() => expect(onImported).toHaveBeenCalledWith(TAB));
    expect(onImported).toHaveBeenCalledTimes(1);
    // The upload is being stored: deleting it now would race the commit.
    expect(api.sheetsDeleteImport).not.toHaveBeenCalled();
  });

  it("a second upload while a preview is open deletes the first upload", async () => {
    await openPreview();
    api.sheetsUploadImport.mockResolvedValue(reply({ ...CSV, id: "imp2" }, 201));
    // No click: a pointer outside the dialog would close it (and Cancel deletes on its own). The file arrives as a drop would.
    fireEvent.change(screen.getByLabelText("Pick a file"), { target: { files: [file("khác.csv")] } });
    await screen.findByRole("dialog", { name: "Import khác.csv" });
    expect(api.sheetsDeleteImport).toHaveBeenCalledTimes(1);
    expect(api.sheetsDeleteImport).toHaveBeenCalledWith("acme", "wb1", "imp1");
  });

  it("Cancel while uploading: the late reply opens nothing and its upload is deleted", async () => {
    let answer: (v: unknown) => void = () => undefined;
    api.sheetsUploadImport.mockImplementation(() => new Promise(resolve => (answer = resolve)));
    const u = userEvent.setup();
    render(<Host />);
    await u.upload(screen.getByLabelText("Pick a file"), file());
    await screen.findByRole("status");
    await u.click(screen.getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    answer(reply(CSV, 201));
    await waitFor(() => expect(api.sheetsDeleteImport).toHaveBeenCalledWith("acme", "wb1", "imp1"));
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(screen.queryByRole("region", { name: "Preview" })).toBeNull();
  });

  it("changing the delimiter keeps the edited tab name and the edited types of columns that still match", async () => {
    api.sheetsGetImport.mockResolvedValue(
      reply({ ...CSV, delimiter: ";", columns: [CSV.columns[0], CSV.columns[1], { index: 2, name: "Vùng", detected: "text", samples: [], mismatches: 0 }] }),
    );
    api.sheetsCommitImport.mockResolvedValue(reply(RESULT));
    const { u } = await openPreview();
    const name = screen.getByRole("textbox", { name: "Tab name" });
    await u.clear(name);
    await u.type(name, "Khách VIP");
    await pick(u, "Type of column Doanh thu", "Text");
    await pick(u, "Type of column Ngày", "Text");
    await pick(u, "Delimiter", "Semicolon ;");
    await screen.findByRole("combobox", { name: "Type of column Vùng" });
    expect(screen.getByRole("textbox", { name: "Tab name" })).toHaveValue("Khách VIP");
    expect(screen.getByRole("combobox", { name: "Type of column Doanh thu" })).toHaveTextContent("Text");
    await u.click(screen.getByRole("button", { name: "Import" }));
    expect(api.sheetsCommitImport).toHaveBeenCalledWith(
      "acme",
      "wb1",
      "imp1",
      expect.objectContaining({
        tab_name: "Khách VIP",
        columns: [
          { index: 0, type: "text", name: "Mã KH" },
          { index: 1, type: "text", name: "Doanh thu" },
          // Column 2 is another column now: its edit does not carry over.
          { index: 2, type: "text", name: "Vùng" },
        ],
      }),
    );
  });

  it("an edited type stays off a column that changed name under the same index", async () => {
    api.sheetsGetImport.mockResolvedValue(reply({ ...CSV, delimiter: ";", columns: [CSV.columns[0], { ...CSV.columns[1], name: "Tiền" }, CSV.columns[2]] }));
    const { u } = await openPreview();
    await pick(u, "Type of column Doanh thu", "Text");
    await pick(u, "Delimiter", "Semicolon ;");
    expect(await screen.findByRole("combobox", { name: "Type of column Tiền" })).toHaveTextContent("Number");
  });

  it.each([
    ["sales.xls", 10, "Save the file as .xlsx or .csv and try again."],
    ["notes.txt", 10, "Save the file as .xlsx or .csv and try again."],
    ["big.csv", 2.5 * 1024 * 1024, "This file is 3 MB; the limit is 1 MB."],
  ])("%s is refused before upload with the server's sentence", async (name, bytes, sentence) => {
    const u = userEvent.setup({ applyAccept: false });
    render(<Host />);
    await u.upload(screen.getByLabelText("Pick a file"), new File([new Uint8Array(bytes)], name));
    expect(await screen.findByRole("alert")).toHaveTextContent(sentence);
    expect(api.sheetsUploadImport).not.toHaveBeenCalled();
  });

  it("a file of exactly the limit, and a .TSV, go up", async () => {
    api.sheetsUploadImport.mockResolvedValue(reply(CSV, 201));
    const u = userEvent.setup();
    render(<Host />);
    await u.upload(screen.getByLabelText("Pick a file"), new File([new Uint8Array(1024 * 1024)], "exact.csv"));
    await screen.findByRole("region", { name: "Preview" });
    await u.click(screen.getByRole("button", { name: "Cancel" }));
    await u.upload(screen.getByLabelText("Pick a file"), new File(["a\tb"], "TAB.TSV"));
    await waitFor(() => expect(api.sheetsUploadImport).toHaveBeenCalledTimes(2));
  });
});
