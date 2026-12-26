import { vi } from "vitest";

// The suite of a data tab, over the document it becomes when `sheets.doc_schema` is 2: a sheet that one table fills.
vi.hoisted(() => {
  (globalThis as { __sheetsSchema?: number }).__sheetsSchema = 2;
});
await import("./SheetView.lease.test");
