import { render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import type { ExportJob } from "@/api/generated/model";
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
