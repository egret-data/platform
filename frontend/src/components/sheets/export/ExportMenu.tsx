import { FileDown } from "lucide-react";
import type { ExportFormat } from "@/api/generated/model";
import { DropdownMenuItem } from "@/components/ui/dropdown-menu";

/** The formats offered, in menu order. */
export const DOWNLOAD_CHOICES: readonly { format: ExportFormat; label: string }[] = [
  { format: "csv", label: "Download as CSV" },
  { format: "xlsx", label: "Download as Excel (.xlsx)" },
];

/** "Download as CSV / Excel" in a tab's menu (S4 F3); the caller renders it only for a holder of `sheet:export`. */
export function DownloadItems({ onDownload }: { onDownload: (format: ExportFormat) => void }) {
  return (
    <>
      {DOWNLOAD_CHOICES.map(c => (
        <DropdownMenuItem key={c.format} onSelect={() => onDownload(c.format)}>
          <FileDown aria-hidden className="mr-2 h-4 w-4" />
          {c.label}
        </DropdownMenuItem>
      ))}
    </>
  );
}
