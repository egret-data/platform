import { createElement, useRef, useState, type KeyboardEvent } from "react";
import { ChevronDown } from "lucide-react";
import { Popover, PopoverContent, PopoverTrigger } from "@/components/ui/popover";
import { Label } from "@/components/ui/label";
import { pivotDescriptor, type PivotConfig } from "@/components/chart/viz/pivot";
import type { VizControlProps } from "@/components/chart/viz/types";
import type { DatasetColumn, DatasetMetric } from "@/api/datasets";
import type { ShowValuesAs } from "@/components/chart/pivot/engine";
import { ALLOWED_AGGREGATES, COUNT_ROWS, type VizAggregate } from "./fields";
import type { PivotField } from "./pivotOps";

const AGG_LABEL: Record<VizAggregate, string> = {
  sum: "Sum", avg: "Average", min: "Min", max: "Max", count: "Count", count_distinct: "Count distinct",
};

// Explore's own "Show values as" control (F2), reused so both screens word and store it the same way.
const showAsControl = pivotDescriptor().controls.find((c) => c.id === "showValuesAs")!;

/**
 * The menu of one value in the Values zone: which aggregate (only those the field type allows, spec §4.1) and
 * how it is shown (Explore's "Show values as"). `Count of rows` has no aggregate to pick.
 */
export function ValueMenu({ metric, label, field, config, columns, metrics, canWrite, onAggregate, onShowAs }: {
  metric: string;
  label: string;
  /** The source field of the metric; null for `count:*`. */
  field: PivotField | null;
  config: PivotConfig;
  columns: DatasetColumn[];
  metrics: DatasetMetric[];
  canWrite: boolean;
  onAggregate: (agg: VizAggregate) => void;
  onShowAs: (mode: ShowValuesAs) => void;
}) {
  const current = metric.slice(0, metric.indexOf(":")) as VizAggregate;
  // The aggregate the arrow keys have reached but not applied yet: each applied step re-runs the pivot (one of the
  // viewer's runs), so the arrows only move the choice and Enter/Space applies it, as a listbox would. A click applies
  // at once. Closing the menu (Escape) drops it.
  const [pending, setPending] = useState<VizAggregate | null>(null);
  const arrowing = useRef(false);
  const chosen = pending ?? current;
  const onRadioKeyDown = (e: KeyboardEvent<HTMLInputElement>) => {
    if (e.key.startsWith("Arrow")) {
      arrowing.current = true;
    } else if (e.key === "Enter" || e.key === " ") {
      e.preventDefault();
      if (pending !== null && pending !== current) onAggregate(pending);
      setPending(null);
    }
  };
  const onRadioChange = (agg: VizAggregate) => {
    if (arrowing.current) {
      arrowing.current = false;
      setPending(agg);
      return;
    }
    setPending(null);
    if (agg !== current) onAggregate(agg);
  };
  return (
    <Popover onOpenChange={() => { setPending(null); arrowing.current = false; }}>
      <PopoverTrigger asChild>
        <button type="button" aria-label={`Options for ${label}`}
          className="flex min-w-0 flex-1 items-center gap-1 truncate rounded px-1 text-left text-sm hover:bg-muted focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring">
          <span className="truncate">{label}</span>
          <ChevronDown aria-hidden className="h-3.5 w-3.5 shrink-0 text-muted-foreground" />
        </button>
      </PopoverTrigger>
      <PopoverContent align="start" className="w-64 space-y-3 p-3">
        {metric !== COUNT_ROWS && field !== null && (
          <fieldset className="space-y-1" disabled={!canWrite}>
            <legend className="mb-1 text-xs font-medium text-muted-foreground">Summarize by</legend>
            {ALLOWED_AGGREGATES[field.type].map((agg) => (
              <div key={agg} className="flex items-center gap-2">
                <input type="radio" id={`agg-${metric}-${agg}`} name={`agg-${metric}`} checked={chosen === agg}
                  onKeyDown={onRadioKeyDown} onChange={() => onRadioChange(agg)} />
                <Label htmlFor={`agg-${metric}-${agg}`} className="text-sm font-normal">{AGG_LABEL[agg]}</Label>
              </div>
            ))}
          </fieldset>
        )}
        {createElement(showAsControl.render, {
          config: { ...config, metrics: [metric] },
          onChange: (patch: Partial<PivotConfig>) => {
            const next = patch.showValuesAs?.[metric] ?? "value";
            onShowAs(next);
          },
          columns, metrics, resultColumns: [], rows: [], temporalUnits: {}, unitRow: () => null,
        } as unknown as VizControlProps<PivotConfig>)}
      </PopoverContent>
    </Popover>
  );
}
