import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { DATE_UNITS } from "./pivotOps";

const LABEL: Record<(typeof DATE_UNITS)[number], string> = {
  day: "Day", week: "Week", month: "Month", quarter: "Quarter", year: "Year",
};

/** Date grouping of a date field in Rows or Columns: day … year, month by default (spec §4.1). */
export function DateGroupMenu({ field, unit, disabled, onChange }: {
  field: string;
  unit: string;
  disabled?: boolean;
  onChange: (unit: string) => void;
}) {
  return (
    <Select value={unit} onValueChange={onChange} disabled={disabled}>
      <SelectTrigger aria-label={`Group ${field} by`} className="h-7 w-[6.5rem] gap-1 border-0 bg-muted/60 px-2 text-xs shadow-none hover:bg-muted">
        <SelectValue />
      </SelectTrigger>
      <SelectContent>
        {DATE_UNITS.map((u) => <SelectItem key={u} value={u}>{LABEL[u]}</SelectItem>)}
      </SelectContent>
    </Select>
  );
}
