import type { WorkbookSummary } from "@/api/generated/model";

export function workbook(over: Partial<WorkbookSummary> = {}): WorkbookSummary {
  return {
    id: "w1",
    name: "Revenue 2026",
    folder_id: null,
    bookmarked: false,
    created_by: "u-test",
    created_by_name: null,
    created_at: "2026-12-20T08:00:00Z",
    updated_at: "2026-12-21T09:30:00Z",
    version: 3,
    deleted_at: null,
    ...over,
  };
}
