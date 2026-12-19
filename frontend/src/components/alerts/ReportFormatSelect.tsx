import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";

/**
 * A report's Format picker. A dashboard has no single table, so it can only be
 * rendered (PNG/PDF); CSV and text come from one chart's query. The server
 * refuses the other combination with `report_format_invalid` (KI-186), so the
 * picker never offers it.
 */
export function reportFormatsFor(targetKind: "dashboard" | "chart"): string[] {
  return targetKind === "dashboard" ? ["png", "pdf"] : ["png", "pdf", "csv", "text"];
}

/** The format a dashboard target must fall back to when it holds csv/text. */
export function formatForTarget(targetKind: "dashboard" | "chart", format: string): string {
  return reportFormatsFor(targetKind).includes(format) ? format : "pdf";
}

const LABELS: Record<string, string> = {
  png: "PNG image",
  pdf: "PDF",
  csv: "CSV data",
  text: "Text",
};

export function ReportFormatSelect({
  id,
  targetKind,
  value,
  onValueChange,
}: {
  id?: string;
  targetKind: "dashboard" | "chart";
  value: string;
  onValueChange: (v: string) => void;
}) {
  return (
    <Select value={value} onValueChange={onValueChange}>
      <SelectTrigger id={id} className="w-full">
        <SelectValue />
      </SelectTrigger>
      <SelectContent>
        {reportFormatsFor(targetKind).map((f) => (
          <SelectItem key={f} value={f}>
            {LABELS[f]}
          </SelectItem>
        ))}
      </SelectContent>
    </Select>
  );
}
