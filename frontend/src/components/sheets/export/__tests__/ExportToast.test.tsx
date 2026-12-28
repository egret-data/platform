import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import type { ExportJob } from "@/api/generated/model";
import type { ExportWarning } from "@/api/generated/model";
import { ExportToast } from "../ExportToast";
import type { ExportEntry } from "../useExportJob";

const LOST = 'The pivot "Sales" has no result in this file. It does not fit where it is. Open its sheet to see what is in the way.';

function entry(job: Partial<ExportJob>): ExportEntry {
  const base = { id: "j1", state: "done", format: "csv", rows_written: 3, truncated: false, file_name: "Sales.csv", error: null };
  return { key: 1, job: { ...base, ...job } as ExportJob, error: null } as ExportEntry;
}

function show(job: Partial<ExportJob>) {
  render(<ExportToast entries={[entry(job)]} onCancel={vi.fn()} onDismiss={vi.fn()} />);
}

describe("ExportToast: what the file leaves out (#1351)", () => {
  it("says every warning of a finished export", () => {
    show({
      warnings: [
        { code: "pivot_without_result", message: LOST, count: null },
        { code: "formats_not_in_csv", message: "CSV files hold values only; formatting is not included.", count: null },
      ],
    });
    expect(screen.getByText("Downloaded Sales.csv")).toBeInTheDocument();
    expect(screen.getByText(LOST)).toBeInTheDocument();
    expect(screen.getByText(/values only/)).toBeInTheDocument();
  });

  it("shows none while the export runs or when there is none", () => {
    show({ state: "running", warnings: [{ code: "pivot_without_result", message: LOST, count: null }] });
    show({ warnings: [] });
    expect(screen.queryByText(LOST)).toBeNull();
  });
});

describe("ExportToast: the tables of a sheet's file", () => {
  // The server's own sentences (`export/tables.rs`).
  const REFUSED: ExportWarning = { code: "table_not_exported", message: 'The rows of "Payroll" are not in this file: you do not have access to its source.', count: null };
  const FIRST: ExportWarning = { code: "table_rows_not_exported", message: 'The file has the first 12 rows of "Orders". For all rows, export the sheet as Excel or download the table by itself.', count: 12 };
  const LATEST: ExportWarning = { code: "table_latest_data", message: '"Items" has the latest data in this file: its data of when you opened the sheet, or of the last refresh, can no longer be read.', count: null };
  const notes = () => within(screen.getByRole("list", { name: "Notes on Sales.csv" })).getAllByRole("listitem");

  it("says what is missing before what is only different, and names each table", () => {
    show({ warnings: [LATEST, FIRST, REFUSED] });
    expect(notes().map(n => n.textContent)).toEqual([REFUSED.message, FIRST.message, LATEST.message].map(m => expect.stringContaining(m)));
  });

  it("missing rows are a warning, the latest data is only information; that is said in words too", () => {
    show({ warnings: [FIRST, LATEST] });
    const [missing, latest] = notes();
    expect(missing).toHaveTextContent(/^Missing: /);
    expect(missing).toHaveClass("text-foreground");
    expect(latest).toHaveTextContent(/^Note: /);
    expect(latest).toHaveClass("text-muted-foreground");
  });

  it("the row limit counts the sheet with its tables, and comes with the notes of the tables", () => {
    show({ truncated: true, rows_written: 1200, warnings: [REFUSED] });
    expect(screen.getByText(/Only the first 1,200 rows were exported/)).toBeInTheDocument();
    expect(notes()).toHaveLength(1);
  });

  it("many tables do not fill the screen: three notes, and the rest when asked", async () => {
    const many = Array.from({ length: 6 }, (_, i): ExportWarning => ({ ...REFUSED, message: `The rows of "T${i}" are not in this file.` }));
    show({ warnings: many });
    expect(notes()).toHaveLength(3);
    await userEvent.click(screen.getByRole("button", { name: "Show 3 more notes" }));
    expect(notes()).toHaveLength(6);
    expect(screen.queryByRole("button", { name: /more note/ })).toBeNull();
    // The button that had the focus is gone: the first note it brought has it.
    expect(notes()[3]).toHaveFocus();
  });

  it("two notes with the same words are both there", () => {
    show({ warnings: [REFUSED, REFUSED] });
    expect(notes()).toHaveLength(2);
  });

  it("the notes are announced when the export is done: their live region was there before", () => {
    const job = (more: Partial<ExportJob>) => <ExportToast entries={[entry(more)]} onCancel={vi.fn()} onDismiss={vi.fn()} />;
    const view = render(job({ state: "running" }));
    const region = document.querySelector('[data-name="export-notes"]');
    expect(region).toHaveAttribute("aria-live", "polite");
    view.rerender(job({ warnings: [REFUSED] }));
    expect(document.querySelector('[data-name="export-notes"]')).toBe(region);
    expect(region).toHaveTextContent(REFUSED.message);
  });
});
