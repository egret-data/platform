import { useId } from "react";
import { FileDown } from "lucide-react";
import { DEFAULT_EXPORT_MAX_ROWS } from "@/api/sheets";
import type { ExportFormat } from "@/api/generated/model";
import { DropdownMenuItem } from "@/components/ui/dropdown-menu";

/** The formats offered, in menu order. */
export const DOWNLOAD_CHOICES: readonly { format: ExportFormat; label: string }[] = [
  { format: "csv", label: "Download as CSV" },
  { format: "xlsx", label: "Download as Excel (.xlsx)" },
];

/** What the file of a sheet has of the connected tables over its cells. Whether a CSV runs on is known only once it is written. */
export const TABLES_IN_FILE: Record<ExportFormat, (maxRows: number) => string> = {
  xlsx: maxRows => `Its tables' rows up to the ${maxRows.toLocaleString("en-US")}-row export limit, on their own sheets when long`,
  csv: () => "Tables in place; a long one may have only its first rows",
};

/**
 * "Download as CSV / Excel" in a tab's menu (S4 F3); `data` words it "Download data as …" for a chart tab, which exports
 * the result it draws. `tables`: connected tables stand over the tab's cells. The caller renders it only for a holder of `sheet:export`.
 */
export function DownloadItems({ onDownload, data = false, tables = false, maxRows = DEFAULT_EXPORT_MAX_ROWS }: { onDownload: (format: ExportFormat) => void; data?: boolean; tables?: boolean; maxRows?: number }) {
  const id = useId();
  return (
    <>
      {DOWNLOAD_CHOICES.map(c => (
        <DropdownMenuItem key={c.format} aria-labelledby={`${id}-${c.format}`} aria-describedby={tables ? `${id}-${c.format}-has` : undefined} onSelect={() => onDownload(c.format)}>
          <FileDown aria-hidden className="mr-2 h-4 w-4" />
          <span className="flex min-w-0 flex-col">
            <span id={`${id}-${c.format}`}>{data ? c.label.replace("Download as", "Download data as") : c.label}</span>
            {tables && (
              <span id={`${id}-${c.format}-has`} className="max-w-56 text-xs text-muted-foreground">
                {TABLES_IN_FILE[c.format](maxRows)}
              </span>
            )}
          </span>
        </DropdownMenuItem>
      ))}
    </>
  );
}
