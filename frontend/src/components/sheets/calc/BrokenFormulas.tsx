import { AlertTriangle } from "lucide-react";

import { Button } from "@/components/ui/button";

import { columnTitle, type ViewColumn } from "../doc/docOps";
import { columnProblemText } from "./formulaTools";

interface BrokenFormulasProps {
  columns: readonly ViewColumn[];
  /** Selects the column and puts the caret in the formula bar. */
  onFix: (id: string) => void;
  canWrite?: boolean;
  /** The last save the server refused, mapped to its calculated column: that row says why the change was not saved. */
  rejected?: { columnId: string; part: "id" | "name" | "formula"; message: string } | null;
}

/** Calculated columns the server cannot compute (every cell shows an error): each with its reason and a Fix button. */
export function BrokenFormulas({ columns, onFix, canWrite = true, rejected = null }: BrokenFormulasProps) {
  const broken = columns.filter(c => c.calc && (c.error !== null || c.id === rejected?.columnId));
  if (broken.length === 0) return null;
  return (
    <section aria-label="Broken formulas" className="mb-2 rounded-md border border-destructive/40 bg-destructive/5 px-3 py-2 text-sm" data-name="broken-formulas">
      <h2 className="flex items-center gap-1.5 text-sm font-medium text-destructive">
        <AlertTriangle aria-hidden className="h-4 w-4" />
        {broken.length === 1 ? "1 column has a broken formula" : `${broken.length} columns have a broken formula`}
      </h2>
      <ul className="mt-1 space-y-1">
        {broken.map(column => (
          <li key={column.id} className="flex flex-wrap items-center gap-2">
            <span className="font-medium">{columnTitle(column)}</span>
            {column.error !== null && <span className="text-muted-foreground">{columnProblemText(column.error)}</span>}
            {column.id === rejected?.columnId && (
              <span role="alert" data-name="calc-rejected" data-part={rejected.part} className="text-destructive">
                Not saved: {rejected.message}
              </span>
            )}
            {canWrite && (
              <Button type="button" size="sm" variant="outline" aria-label={`Fix ${columnTitle(column)}`} onClick={() => onFix(column.id)}>
                Fix
              </Button>
            )}
          </li>
        ))}
      </ul>
    </section>
  );
}
