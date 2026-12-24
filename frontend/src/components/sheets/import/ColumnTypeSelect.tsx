import type { ImportColumnType } from "@/api/generated/model";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";

/** How each import column type reads in the preview (S4 spec §5.2). */
export const IMPORT_TYPE_LABEL: Record<ImportColumnType, string> = {
  text: "Text",
  number: "Number",
  percent: "Percent",
  date: "Date",
  datetime: "Date and time",
  boolean: "True/false",
};

const ORDER: ImportColumnType[] = ["text", "number", "percent", "date", "datetime", "boolean"];

/** The types in the order the select lists them: the detected one first, then the rest as the spec lists them. */
export function typeChoices(detected: ImportColumnType): ImportColumnType[] {
  return [detected, ...ORDER.filter(t => t !== detected)];
}

/** One column's type in the import preview; its accessible name carries the column's name, so a screen reader hears which column it is. */
export function ColumnTypeSelect({
  column,
  detected,
  value,
  disabled,
  onChange,
}: {
  column: string;
  detected: ImportColumnType;
  value: ImportColumnType;
  disabled?: boolean;
  onChange: (type: ImportColumnType) => void;
}) {
  return (
    <Select value={value} disabled={disabled} onValueChange={v => onChange(v as ImportColumnType)}>
      <SelectTrigger size="sm" aria-label={`Type of column ${column}`} className="h-7 w-full min-w-28 text-xs">
        <SelectValue />
      </SelectTrigger>
      <SelectContent>
        {typeChoices(detected).map(type => (
          <SelectItem key={type} value={type}>
            {IMPORT_TYPE_LABEL[type]}
          </SelectItem>
        ))}
      </SelectContent>
    </Select>
  );
}
