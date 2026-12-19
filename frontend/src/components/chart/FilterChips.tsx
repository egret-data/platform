import type { ChartFilter } from "@/api/charts";
import type { DatasetColumn } from "@/api/datasets";
import { FilterEditor } from "./FilterEditor";
import { chipLabel, fromFilters } from "./filterBuilder";

interface Props {
  filters: ChartFilter[];
  columns: DatasetColumn[];
  onRemove: (indices: number[]) => void;
  onReplace?: (indices: number[], next: ChartFilter[]) => void;
}

const CHIP_CLASS = "inline-flex items-center gap-1 rounded-full border bg-muted/50 px-2.5 py-0.5 text-xs";
const LABEL_CLASS = "font-medium";

export function FilterChips({ filters, columns, onRemove, onReplace }: Props) {
  const chips = fromFilters(filters, columns);
  if (chips.length === 0) return null;
  return (
    <div className="flex flex-wrap items-center gap-1.5">
      {chips.map((chip) => {
        const label = chipLabel(chip);
        const key = chip.indices.join(",");
        const remove = (
          <button
            type="button"
            aria-label={`Remove filter ${chip.col}`}
            className="ml-0.5 text-muted-foreground hover:text-destructive"
            onClick={() => onRemove(chip.indices)}
          >
            ×
          </button>
        );
        if (chip.missing) {
          return (
            <span
              key={key}
              title="Column no longer in dataset — remove this filter"
              className={`${CHIP_CLASS} border-destructive bg-destructive/10`}
            >
              <span className={LABEL_CLASS}>{label}</span>
              {remove}
            </span>
          );
        }
        if (onReplace) {
          return (
            <span key={key} className={CHIP_CLASS}>
              <FilterEditor
                columns={columns}
                initial={chip}
                onApply={(next) => onReplace(chip.indices, next)}
              >
                <button
                  type="button"
                  aria-label={`Edit filter: ${label}`}
                  title="Edit filter"
                  className="inline-flex items-center gap-1 rounded focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                >
                  <span className={LABEL_CLASS}>{label}</span>
                </button>
              </FilterEditor>
              {remove}
            </span>
          );
        }
        return (
          <span key={key} className={CHIP_CLASS}>
            <span className={LABEL_CLASS}>{label}</span>
            {remove}
          </span>
        );
      })}
    </div>
  );
}
