import { ArrowDown, ArrowLeft, ArrowRight, ArrowUp, Eye, EyeOff, Filter, Plus, Snowflake, X } from "lucide-react";
import { useState } from "react";

import type { FilterSpec, SheetFilterOp, SortSpec } from "@/api/generated/model";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { cn } from "@/lib/utils";

import { columnTitle, type ViewColumn } from "./doc/docOps";
import { FORMAT_CHOICES } from "./doc/formatCell";

export interface ColumnActions {
  hide: (id: string, hidden: boolean) => void;
  sort: (id: string, dir: "asc" | "desc" | null) => void;
  label: (id: string, label: string | null) => void;
  freezeUpTo: (id: string) => void;
  move: (id: string, delta: -1 | 1) => void;
  format: (id: string, choice: number) => void;
  filter: (filter: FilterSpec) => void;
  /** Calculated columns (S2). Opens the Add dialog; `afterId` is the column the new one goes after, `null` for last. */
  addCalc?: (afterId: string | null) => void;
  /** Puts the calculated column's formula in the formula bar and focuses it. */
  editFormula?: (id: string) => void;
  /** Renames a calculated column; returns the reason when the name is not allowed, `null` when it was applied. */
  renameCalc?: (id: string, name: string) => string | null;
  deleteCalc?: (id: string) => void;
}

export const FILTER_OPS: readonly { op: SheetFilterOp; label: string; needsValue: boolean }[] = [
  { op: "eq", label: "is", needsValue: true },
  { op: "ne", label: "is not", needsValue: true },
  { op: "contains", label: "contains", needsValue: true },
  { op: "starts_with", label: "starts with", needsValue: true },
  { op: "gt", label: "is greater than", needsValue: true },
  { op: "lt", label: "is less than", needsValue: true },
  { op: "is_null", label: "is empty", needsValue: false },
  { op: "not_null", label: "is not empty", needsValue: false },
  { op: "is_error", label: "is an error", needsValue: false },
];

/**
 * Chip wording for operators the filter menu does not offer but a document can hold: a drill-through into the
 * (blank) group of a calculated column filters with `is_blank` (empty or error, docs: Pivots).
 */
const CHIP_ONLY_LABELS: Partial<Record<SheetFilterOp, string>> = {
  is_blank: "is empty or an error",
  le: "is at most",
  ge: "is at least",
  in: "is one of",
  not_in: "is none of",
  between: "is between",
};

export function chipOpLabel(op: SheetFilterOp): string {
  return FILTER_OPS.find(o => o.op === op)?.label ?? CHIP_ONLY_LABELS[op] ?? op;
}

/** The filter operators a column offers: “is an error” exists only where a formula can fail. */
export function filterOpsFor(column: Pick<ViewColumn, "calc">): typeof FILTER_OPS {
  return FILTER_OPS.filter(o => o.op !== "is_error" || column.calc);
}

interface ColumnOptionsProps {
  column: ViewColumn;
  sort: SortSpec | undefined;
  actions: ColumnActions;
}

/** What can be done to one column; every control is a plain button, field or select so the keyboard reaches it. */
function ColumnOptions({ column, sort, actions }: ColumnOptionsProps) {
  const [label, setLabel] = useState(column.label ?? "");
  const [op, setOp] = useState<SheetFilterOp>("eq");
  const [value, setValue] = useState("");
  const needsValue = FILTER_OPS.find(o => o.op === op)?.needsValue ?? true;
  const choices = FORMAT_CHOICES.map((choice, index) => ({ choice, index })).filter(({ choice }) => choice.types.includes(column.type));
  const sorted = sort?.column === column.id ? sort.dir : null;

  return (
    <div role="group" aria-label={`Options for ${columnTitle(column)}`} className="space-y-3 border-t bg-muted/30 px-3 py-3 text-sm">
      <div className="flex flex-wrap gap-1.5">
        <Button type="button" size="sm" variant={sorted === "asc" ? "secondary" : "outline"} onClick={() => actions.sort(column.id, "asc")}>
          <ArrowUp aria-hidden className="mr-1 h-3.5 w-3.5" /> Sort ascending
        </Button>
        <Button type="button" size="sm" variant={sorted === "desc" ? "secondary" : "outline"} onClick={() => actions.sort(column.id, "desc")}>
          <ArrowDown aria-hidden className="mr-1 h-3.5 w-3.5" /> Sort descending
        </Button>
        {sorted !== null && (
          <Button type="button" size="sm" variant="ghost" onClick={() => actions.sort(column.id, null)}>
            Clear sort
          </Button>
        )}
        <Button type="button" size="sm" variant="outline" onClick={() => actions.hide(column.id, !column.hidden)}>
          {column.hidden ? <Eye aria-hidden className="mr-1 h-3.5 w-3.5" /> : <EyeOff aria-hidden className="mr-1 h-3.5 w-3.5" />}
          {column.hidden ? "Show column" : "Hide column"}
        </Button>
        <Button type="button" size="sm" variant="outline" onClick={() => actions.freezeUpTo(column.id)}>
          <Snowflake aria-hidden className="mr-1 h-3.5 w-3.5" /> Freeze up to here
        </Button>
        <Button type="button" size="sm" variant="outline" onClick={() => actions.move(column.id, -1)}>
          <ArrowLeft aria-hidden className="mr-1 h-3.5 w-3.5" /> Move left
        </Button>
        <Button type="button" size="sm" variant="outline" onClick={() => actions.move(column.id, 1)}>
          Move right <ArrowRight aria-hidden className="ml-1 h-3.5 w-3.5" />
        </Button>
      </div>

      <form
        className="flex items-end gap-2"
        onSubmit={event => {
          event.preventDefault();
          actions.label(column.id, label.trim() === "" ? null : label.trim());
        }}
      >
        <label className="flex flex-col gap-1 text-xs text-muted-foreground">
          Label
          <Input aria-label="Label" value={label} onChange={event => setLabel(event.target.value)} placeholder={column.title} className="h-8 w-48" />
        </label>
        <Button type="submit" size="sm" variant="outline">
          Apply label
        </Button>
      </form>

      <div className="flex items-center gap-2 text-xs text-muted-foreground">
        Format
        <Select
          value={String(choices.find(({ choice }) => JSON.stringify(choice.format) === JSON.stringify(column.format ?? { kind: "general" }))?.index ?? 0)}
          onValueChange={next => actions.format(column.id, Number(next))}
        >
          <SelectTrigger aria-label="Format" className="h-8 w-52">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {choices.map(({ choice, index }) => (
              <SelectItem key={choice.label} value={String(index)}>
                {choice.label}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      </div>

      <form
        className="flex flex-wrap items-center gap-2"
        onSubmit={event => {
          event.preventDefault();
          if (needsValue && value.trim() === "") return;
          actions.filter({ column: column.id, op, values: needsValue ? [value.trim()] : null });
          setValue("");
        }}
      >
        <Filter aria-hidden className="h-3.5 w-3.5 text-muted-foreground" />
        <Select value={op} onValueChange={next => setOp(next as SheetFilterOp)}>
          <SelectTrigger aria-label="Filter operator" className="h-8 w-40">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {filterOpsFor(column).map(o => (
              <SelectItem key={o.op} value={o.op}>
                {o.label}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        {needsValue && <Input aria-label="Filter value" value={value} onChange={event => setValue(event.target.value)} className="h-8 w-40" />}
        <Button type="submit" size="sm" variant="outline">
          Apply filter
        </Button>
      </form>
    </div>
  );
}

interface ColumnsPanelProps {
  columns: readonly ViewColumn[];
  sort: SortSpec | undefined;
  actions: ColumnActions;
  canWrite: boolean;
  /** The column whose options are open; the canvas header menu sets it too. */
  openId: string | null;
  onOpenChange: (id: string | null) => void;
}

/** The columns pane of the side panel: every source column (hidden ones too), each opening its own options. */
export function ColumnsPanel({ columns, sort, actions, canWrite, openId, onOpenChange }: ColumnsPanelProps) {
  return (
    <div data-name="columns-panel">
      <ul>
        {columns.map(column => {
          const open = openId === column.id;
          const title = columnTitle(column);
          return (
            <li key={column.id} className="border-b last:border-b-0">
              <button
                type="button"
                aria-expanded={open}
                aria-label={`Options for ${title}`}
                onClick={() => onOpenChange(open ? null : column.id)}
                className={cn(
                  "flex w-full items-center justify-between gap-2 px-3 py-2 text-left text-sm hover:bg-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring",
                  column.hidden && "text-muted-foreground",
                )}
              >
                <span className="truncate">{title}</span>
                {column.hidden && <EyeOff aria-label="hidden" className="h-3.5 w-3.5 shrink-0" />}
              </button>
              {open &&
                (canWrite ? (
                  <ColumnOptions column={column} sort={sort} actions={actions} />
                ) : (
                  <p className="border-t bg-muted/30 px-3 py-3 text-sm text-muted-foreground">View only: you can read this workbook but not change it.</p>
                ))}
            </li>
          );
        })}
      </ul>
      {canWrite && actions.addCalc !== undefined && (
        <div className="border-t px-3 py-2">
          <Button type="button" size="sm" variant="outline" onClick={() => actions.addCalc?.(null)}>
            <Plus aria-hidden className="mr-1 h-3.5 w-3.5" /> Add calculated column
          </Button>
        </div>
      )}
    </div>
  );
}

/** A filter without its column: "is greater than 5", "is between 1 and 9". */
export function filterWords({ op, values }: Pick<FilterSpec, "op" | "values">): string {
  return `${chipOpLabel(op)} ${(values ?? []).join(op === "between" ? " and " : ", ")}`;
}

/** What a filter's chip says: "Amount is greater than 5". */
export function chipText(filter: FilterSpec, titles: ReadonlyMap<string, string>): string {
  return `${titles.get(filter.column) ?? filter.column} ${filterWords(filter)}`;
}

/** One chip per filter, each removable. */
export function FilterChips({ filters, titles, onRemove, canWrite }: { filters: readonly FilterSpec[]; titles: ReadonlyMap<string, string>; onRemove: (column: string) => void; canWrite: boolean }) {
  if (filters.length === 0) return null;
  return (
    <ul className="flex flex-wrap items-center gap-1.5" aria-label="Filters">
      {filters.map(filter => {
        return (
          <li key={filter.column} className="inline-flex items-center gap-1 rounded-full border bg-muted px-2 py-0.5 text-xs">
            <span>{chipText(filter, titles)}</span>
            {canWrite && (
              <button
                type="button"
                aria-label={`Remove filter on ${filter.column}`}
                onClick={() => onRemove(filter.column)}
                className="rounded-full p-0.5 hover:bg-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
              >
                <X aria-hidden className="h-3 w-3" />
              </button>
            )}
          </li>
        );
      })}
    </ul>
  );
}
