import { BarChart3, ChevronDown, TableProperties } from "lucide-react";

import { DEFAULT_MAX_TABS } from "@/api/sheets";
import type { CellRange, VizSource } from "@/api/generated/model";
import { tabKind } from "@/components/sheets/doc/docOps";
import { ExplainedItem } from "@/components/sheets/TabStrip";
import { MAX_RANGE_CELLS } from "@/components/sheets/viz/vizTabs";
import { Button } from "@/components/ui/button";
import { DropdownMenu, DropdownMenuContent, DropdownMenuTrigger } from "@/components/ui/dropdown-menu";

export interface InsertChoices {
  pivot: { why: string | null; sourceKey: string | null };
  chart: { why: string | null; source: VizSource | null };
}

const cellCount = (r: CellRange) => (Math.abs(r.r1 - r.r0) + 1) * (Math.abs(r.c1 - r.c0) + 1);

/**
 * What Insert can make from the active tab (spec §8): a pivot from a data tab; a chart from a data tab, a pivot, or the
 * range selected on a sheet tab (first row = headers). Each choice that is off carries the reason in plain words.
 */
export function insertChoices(
  tabs: readonly { key: string; kind?: string }[],
  activeKey: string,
  range: CellRange | null,
  maxTabs: number,
): InsertChoices {
  const active = tabs.find(t => t.key === activeKey);
  const kind = active === undefined ? null : tabKind(active);
  const limit = tabs.length >= maxTabs ? `This workbook already has the most tabs allowed (${maxTabs}).` : null;

  const pivot: InsertChoices["pivot"] =
    limit !== null ? { why: limit, sourceKey: null }
    : kind === "data" ? { why: null, sourceKey: activeKey }
    : { why: "Open a data tab to make a pivot from it.", sourceKey: null };

  let chart: InsertChoices["chart"];
  if (limit !== null) chart = { why: limit, source: null };
  else if (kind === "data") chart = { why: null, source: { tab: activeKey } };
  else if (kind === "pivot") chart = { why: null, source: { pivot: activeKey } };
  else if (kind === "sheet") {
    if (range === null) chart = { why: "Select cells on this sheet to chart them.", source: null };
    else if (cellCount(range) < 2) chart = { why: "Select at least two cells on this sheet to chart them.", source: null };
    else if (cellCount(range) > MAX_RANGE_CELLS) {
      chart = {
        why: `A chart can read at most ${MAX_RANGE_CELLS.toLocaleString("en-US")} cells; this selection has ${cellCount(range).toLocaleString("en-US")}.`,
        source: null,
      };
    } else chart = { why: null, source: { range: { tab: activeKey, range, headers: true } } };
  } else chart = { why: "Open a data tab, a pivot or a sheet to make a chart from it.", source: null };

  return { pivot, chart };
}

interface InsertMenuProps {
  tabs: readonly { key: string; kind?: string }[];
  activeKey: string;
  /** The range selected on the active sheet tab, if any. */
  range: CellRange | null;
  writable: boolean;
  maxTabs?: number;
  onInsertPivot: (sourceKey: string) => void;
  onInsertChart: (source: VizSource) => void;
}

/** The toolbar's Insert menu: Pivot table and Chart, each off with the reason when the active tab cannot feed it. */
export function InsertMenu({ tabs, activeKey, range, writable, maxTabs = DEFAULT_MAX_TABS, onInsertPivot, onInsertChart }: InsertMenuProps) {
  if (!writable) return null;
  const choices = insertChoices(tabs, activeKey, range, maxTabs);
  return (
    <DropdownMenu modal={false}>
      <DropdownMenuTrigger asChild>
        <Button type="button" variant="outline" size="sm" aria-label="Insert">
          Insert <ChevronDown aria-hidden className="ml-1 h-4 w-4" />
        </Button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end">
        <ExplainedItem
          icon={<TableProperties aria-hidden className="mr-2 mt-0.5 h-4 w-4" />}
          label="Pivot table"
          why={choices.pivot.why}
          onSelect={() => choices.pivot.sourceKey !== null && onInsertPivot(choices.pivot.sourceKey)}
        />
        <ExplainedItem
          icon={<BarChart3 aria-hidden className="mr-2 mt-0.5 h-4 w-4" />}
          label="Chart"
          why={choices.chart.why}
          onSelect={() => choices.chart.source !== null && onInsertChart(choices.chart.source)}
        />
      </DropdownMenuContent>
    </DropdownMenu>
  );
}
