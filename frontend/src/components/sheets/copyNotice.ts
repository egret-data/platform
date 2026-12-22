import { errorText } from "@/lib/errorText";

import type { CopyOutcome } from "./grid/clipboard/copySelection";

export interface CopyNotice {
  /** `status` is said politely (Copying…); `alert` is a refusal or failure. */
  tone: "status" | "alert";
  text: string;
}

const mb = (bytes: number) => `${Number((bytes / 1_000_000).toFixed(1)).toLocaleString("en-US")} MB`;

/** What the line under the toolbar says after a Ctrl+C; `null` clears it. */
export function copyNotice(outcome: CopyOutcome): CopyNotice | null {
  switch (outcome.kind) {
    case "copying":
      return { tone: "status", text: "Copying…" };
    case "copied":
      return null;
    case "no_row_count":
      return { tone: "alert", text: "Row count is still loading. Try copying again in a moment." };
    case "too_large": {
      const cells = outcome.cells.toLocaleString("en-US");
      const max = outcome.max.toLocaleString("en-US");
      return { tone: "alert", text: `This selection has ${cells} cells. Copy takes up to ${max}: select fewer cells.` };
    }
    case "too_many_bytes":
      return { tone: "alert", text: `This selection is ${mb(outcome.bytes)} as text. Copy takes up to ${mb(outcome.max)}: select fewer cells or columns.` };
    case "failed":
      return { tone: "alert", text: errorText(outcome.error, "Failed to copy the selection.") };
  }
}
