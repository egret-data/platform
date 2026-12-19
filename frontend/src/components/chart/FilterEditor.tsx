import { useId, useMemo, useState, type ReactNode } from "react";
import type { ChartFilter } from "@/api/charts";
import type { DatasetColumn } from "@/api/datasets";
import { pickableColumns } from "@/components/dataset/pickableColumns";
import { columnLabels, displayName, fieldTitle } from "@/components/chart/config/field-names";
import { FIELD_LABEL } from "@/components/chart/settings/FieldLabel";
import { Button } from "@/components/ui/button";
import { DateField } from "@/components/ui/date-time-picker";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Popover, PopoverContent, PopoverTrigger } from "@/components/ui/popover";
import {
  Select, SelectContent, SelectItem, SelectTrigger, SelectValue,
} from "@/components/ui/select";
import {
  OPERATORS, filterColumnType, operatorLabel, toFilters, validateFilter,
  type FilterColumnType, type FilterOperator, type FilterUi,
} from "./filterBuilder";

interface Props {
  columns: DatasetColumn[];
  initial?: FilterUi;
  onApply: (filters: ChartFilter[]) => void;
  children: ReactNode;
}

export function FilterEditor({ columns, initial, onApply, children }: Props) {
  const [open, setOpen] = useState(false);
  const [col, setCol] = useState(initial?.col ?? "");
  const [op, setOp] = useState<FilterOperator>(initial?.op ?? "eq");
  const [value, setValue] = useState(initial?.value ?? "");
  const [value2, setValue2] = useState(initial?.value2 ?? "");
  const [items, setItems] = useState<string[] | undefined>(initial?.items);

  const baseId = useId();
  const colId = `${baseId}-column`;
  const opId = `${baseId}-operator`;
  const valueId = `${baseId}-value`;
  const value2Id = `${baseId}-value2`;
  const errorId = `${baseId}-error`;
  const hintId = `${baseId}-hint`;

  const filterColumns = useMemo(
    () => pickableColumns(columns, { recordsView: true, inUse: [] }),
    [columns],
  );
  const labels = useMemo(() => columnLabels(filterColumns), [filterColumns]);
  const selectedColumn = filterColumns.find((c) => c.column_name === col);
  const type: FilterColumnType = selectedColumn
    ? filterColumnType(selectedColumn)
    : initial?.type ?? "string";

  const options = useMemo(() => {
    const base = OPERATORS[type];
    if (base.some((o) => o.op === op)) return base;
    return [...base, { op, label: operatorLabel(type, op) }];
  }, [type, op]);

  const form: FilterUi = { col, type, op, value, value2, indices: [], items };
  const error = validateFilter(form);
  const needsValue = op !== "is_null" && op !== "is_not_null" && op !== "is_true" && op !== "is_false";
  const isBetween = op === "between";
  const isList = op === "in" || op === "not_in";
  const isPattern = op === "contains" || op === "not_contains" || op === "starts_with" || op === "ends_with" || op === "matches" || op === "not_matches";
  const temporal = type === "temporal";

  function reset() {
    setCol(initial?.col ?? "");
    setOp(initial?.op ?? "eq");
    setValue(initial?.value ?? "");
    setValue2(initial?.value2 ?? "");
    setItems(initial?.items);
  }

  function changeValue(next: string) {
    setValue(next);
    setItems(undefined);
  }

  function handleOpenChange(next: boolean) {
    if (next) reset();
    setOpen(next);
  }

  function chooseColumn(nextCol: string) {
    const nextColumn = filterColumns.find((c) => c.column_name === nextCol);
    const nextType = nextColumn ? filterColumnType(nextColumn) : "string";
    setCol(nextCol);
    setOp(OPERATORS[nextType][0].op);
    setValue("");
    setValue2("");
    setItems(undefined);
  }

  const describedBy = (extra?: string) =>
    [error ? errorId : null, extra ?? null].filter(Boolean).join(" ") || undefined;

  function apply() {
    if (error) return;
    onApply(toFilters(form));
    setOpen(false);
  }

  const inputType = type === "numeric" && !isList ? "number" : "text";

  function valueFields() {
    if (!needsValue) return null;
    if (isBetween) {
      if (temporal) {
        return (
          <div className="grid grid-cols-2 gap-2">
            <div className="space-y-1">
              <Label htmlFor={valueId} className={FIELD_LABEL}>Start date</Label>
              <DateField
                id={valueId}
                value={value}
                onChange={setValue}
                aria-invalid={!!error || undefined}
                aria-describedby={describedBy()}
                className="h-8 w-full text-sm"
              />
            </div>
            <div className="space-y-1">
              <Label htmlFor={value2Id} className={FIELD_LABEL}>End date</Label>
              <DateField
                id={value2Id}
                value={value2}
                onChange={setValue2}
                aria-invalid={!!error || undefined}
                aria-describedby={describedBy()}
                className="h-8 w-full text-sm"
              />
            </div>
          </div>
        );
      }
      return (
        <div className="grid grid-cols-2 gap-2">
          <div className="space-y-1">
            <Label htmlFor={valueId} className={FIELD_LABEL}>Minimum</Label>
            <Input
              id={valueId}
              type="number"
              value={value}
              disabled={!col}
              aria-invalid={!!error || undefined}
              aria-describedby={describedBy()}
              onChange={(e) => setValue(e.target.value)}
              className="h-8 w-full text-sm"
            />
          </div>
          <div className="space-y-1">
            <Label htmlFor={value2Id} className={FIELD_LABEL}>Maximum</Label>
            <Input
              id={value2Id}
              type="number"
              value={value2}
              disabled={!col}
              aria-invalid={!!error || undefined}
              aria-describedby={describedBy()}
              onChange={(e) => setValue2(e.target.value)}
              className="h-8 w-full text-sm"
            />
          </div>
        </div>
      );
    }
    if (temporal) {
      return (
        <div className="space-y-1">
          <Label htmlFor={valueId} className={FIELD_LABEL}>Date</Label>
          <DateField
            id={valueId}
            value={value}
            onChange={setValue}
            aria-invalid={!!error || undefined}
            aria-describedby={describedBy()}
            className="h-8 w-full text-sm"
          />
        </div>
      );
    }
    return (
      <div className="space-y-1">
        <Label htmlFor={valueId} className={FIELD_LABEL}>{isList ? "Values" : "Value"}</Label>
        <Input
          id={valueId}
          type={inputType}
          value={value}
          disabled={!col}
          inputMode={type === "numeric" ? "decimal" : undefined}
          placeholder={isList ? (type === "numeric" ? "1, 2, 3" : "DE, FR") : isPattern ? "a%b" : undefined}
          aria-invalid={!!error || undefined}
          aria-describedby={describedBy(isPattern ? hintId : undefined)}
          onChange={(e) => changeValue(e.target.value)}
          className="h-8 w-full text-sm"
        />
      </div>
    );
  }

  return (
    <Popover open={open} onOpenChange={handleOpenChange}>
      <PopoverTrigger asChild>{children}</PopoverTrigger>
      <PopoverContent align="start" side="right" className="w-80 space-y-3">
        <div className="border-b pb-2 text-sm font-medium">{initial ? "Edit filter" : "Add filter"}</div>
        <div className="space-y-1">
          <Label htmlFor={colId} className={FIELD_LABEL}>Column</Label>
          <Select value={col} onValueChange={chooseColumn}>
            <SelectTrigger id={colId} className="h-8 w-full text-sm">
              <SelectValue placeholder="Pick a column…" />
            </SelectTrigger>
            <SelectContent>
              {filterColumns.map((c) => (
                <SelectItem key={c.column_name} value={c.column_name} title={fieldTitle(c.column_name, labels)}>
                  {displayName(c.column_name, labels)}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </div>
        <div className="space-y-1">
          <Label htmlFor={opId} className={FIELD_LABEL}>Operator</Label>
          <Select value={op} onValueChange={(v) => { if (v !== op) setItems(undefined); setOp(v as FilterOperator); }}>
            <SelectTrigger id={opId} disabled={!col} className="h-8 w-full text-sm">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {options.map((o) => (
                <SelectItem key={o.op} value={o.op}>{o.label}</SelectItem>
              ))}
            </SelectContent>
          </Select>
        </div>
        {valueFields()}
        {error && (
          <p id={errorId} className="text-xs text-destructive">{error}</p>
        )}
        {isPattern && (
          <p id={hintId} className="text-xs text-muted-foreground">% and _ are SQL wildcards.</p>
        )}
        <div className="flex justify-end gap-2 pt-1">
          <Button type="button" variant="outline" size="sm" onClick={() => setOpen(false)}>Cancel</Button>
          <Button type="button" size="sm" disabled={!!error} onClick={apply}>Apply</Button>
        </div>
      </PopoverContent>
    </Popover>
  );
}
