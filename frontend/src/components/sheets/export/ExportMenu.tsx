import { FileDown } from "lucide-react";
import type { ExportFormat } from "@/api/generated/model";
import { DropdownMenuItem } from "@/components/ui/dropdown-menu";

/** The formats offered, in menu order. */
export const DOWNLOAD_CHOICES: readonly { format: ExportFormat; label: string }[] = [
  { format: "csv", label: "Download as CSV" },
  { format: "xlsx", label: "Download as Excel (.xlsx)" },
];

/**
 * "Download as CSV / Excel" in a tab's menu (S4 F3); `data` words it "Download data as …" for a chart tab, which exports
 * the result it draws. The caller renders it only for a holder of `sheet:export`.
 */
export function DownloadItems({ onDownload, data = false }: { onDownload: (format: ExportFormat) => void; data?: boolean }) {
  return (
    <>
      {DOWNLOAD_CHOICES.map(c => (
        <DropdownMenuItem key={c.format} onSelect={() => onDownload(c.format)}>
          <FileDown aria-hidden className="mr-2 h-4 w-4" />
          {data ? c.label.replace("Download as", "Download data as") : c.label}
        </DropdownMenuItem>
      ))}
    </>
  );
}
