import { useMemo, useState } from "react";

import type { AnyChartParams, ChartOrderBy, VizType } from "@/api/charts";
import type { SheetTab, SheetViz, VizRunResponse, VizSource } from "@/api/generated/model";
import { CHART_TYPES } from "@/components/chart/chartTypes";
import { ChartTypeGallery } from "@/components/chart/ChartTypeGallery";
import { StudioPanel } from "@/components/chart/StudioPanel";
import { getDescriptor } from "@/components/chart/viz/registry";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { labelBlankDimensions } from "./blank";
import { SourcePicker } from "./SourcePicker";
import { SHEET_CHART_TYPES, VIZ_ROW_LIMIT, chartEditorFields, emptyVizParams, isSheetChartType } from "./vizTabs";
import { inRowOrder } from "./rangeChart";

/** The columns and metrics the editor offers, as `chartEditorFields` builds them. */
export type ChartEditorFields = ReturnType<typeof chartEditorFields>;

interface Props {
  /** The chart as it is now; `undefined` draws only the type chip. */
  viz: SheetViz | undefined;
  /** Every tab of the workbook, for the source picker. */
  tabs: readonly SheetTab[];
  /** The source's fields; `null` while they load, so the editor never offers an empty list that then fills in. */
  fields: ChartEditorFields | null;
  /** The last run's answer, for the field panel's previews. The editor runs nothing itself. */
  answer?: VizRunResponse;
  canWrite: boolean;
  /** A new viz for the chart (the caller writes it into the doc). */
  onChange: (viz: SheetViz) => void;
  /** Whoever takes a picked source over: it may keep the fields the new source has. Without it the chart starts empty on the new one. */
  onSource?: (source: VizSource) => void;
  /** The source shown as picked; the chart's own unless one is on its way. */
  source?: VizSource;
}

const NO_UNITS: Record<string, string> = {};
const NO_SETTINGS = {};
const noUnitRow = () => null;

/**
 * The chart editor (G5 T4): the source picker, Explore's chart type gallery and `StudioPanel`. It only turns edits into
 * a new viz; the run and the drawing belong to `ChartView`, so the same editor serves a chart tab and a chart object.
 */
export function ChartEditor({ viz, tabs, fields, answer, canWrite, onChange, onSource, source }: Props) {
  const vizType = viz?.viz_type ?? "";
  const supported = isSheetChartType(vizType);
  const descriptor = supported ? getDescriptor(vizType) : undefined;
  const params = useMemo(() => (viz?.params ?? {}) as unknown as AnyChartParams, [viz?.params]);
  const config = useMemo(() => (descriptor ? descriptor.fromParams(params) : undefined), [descriptor, params]);
  const rows = useMemo(
    () => labelBlankDimensions(params, answer?.columns ?? [], (answer?.rows ?? []) as unknown[][]),
    [params, answer],
  );

  if (!canWrite) return null;

  const write = (next: Partial<SheetViz>) => {
    if (viz === undefined) return;
    onChange({ ...viz, ...next });
  };

  const onConfigChange = (patch: object) => {
    if (descriptor === undefined || config === undefined) return;
    const nextConfig = { ...(config as object), ...patch } as typeof config;
    const old = params as { spec?: { temporal_units?: Record<string, string>; orderby?: ChartOrderBy[] }; settings?: Record<string, unknown> };
    const spec = descriptor.buildSpec(nextConfig, {
      filters: [], rowLimit: VIZ_ROW_LIMIT, temporalUnits: old.spec?.temporal_units ?? {}, orderby: old.spec?.orderby ?? [],
    });
    if (viz === undefined) return;
    onChange(inRowOrder({ ...viz, params: { version: 2, spec: { ...spec, filters: [] }, settings: { ...(old.settings ?? {}), ...descriptor.toSettings(nextConfig) } } }));
  };

  const onPickType = (next: VizType) => {
    if (viz === undefined || next === vizType) return;
    const same = descriptor !== undefined && getDescriptor(next)?.prefix === descriptor.prefix;
    write({ viz_type: next, params: same ? viz.params : emptyVizParams(next) });
  };

  const onPickSource = (source: VizSource) => {
    const type = supported ? (vizType as VizType) : SHEET_CHART_TYPES[0]!;
    onChange({ source, viz_type: type, params: emptyVizParams(type), filters: [] });
  };

  return (
    <>
      {viz !== undefined && <SourcePicker tabs={tabs as SheetTab[]} source={source ?? viz.source} writable={canWrite} onChange={onSource ?? onPickSource} />}
      <ChartTypeButton viz={vizType} onPick={onPickType} />
      {descriptor !== undefined && config !== undefined && fields !== null && (
        <StudioPanel
          descriptor={descriptor}
          config={config}
          onConfigChange={onConfigChange}
          columns={fields.columns}
          metrics={fields.metrics}
          resultColumns={answer?.columns ?? []}
          rows={rows}
          temporalUnits={NO_UNITS}
          columnSettings={NO_SETTINGS}
          unitRow={noUnitRow}
          tab="data"
        />
      )}
    </>
  );
}

/** The chart type chip and Explore's gallery, narrowed to the types Sheets offers. */
function ChartTypeButton({ viz, onPick }: { viz: string; onPick: (next: VizType) => void }) {
  const [open, setOpen] = useState(false);
  const meta = CHART_TYPES.find(t => t.key === viz);
  const Icon = meta?.icon;
  return (
    <>
      <Button variant="outline" size="sm" className="justify-start gap-2" onClick={() => setOpen(true)}>
        {Icon && <Icon aria-hidden className="h-4 w-4 text-primary" />}
        <span>Chart type: {meta?.name ?? viz}</span>
      </Button>
      <Dialog open={open} onOpenChange={setOpen}>
        <DialogContent bodyClassName="flex flex-col">
          <DialogHeader className="shrink-0"><DialogTitle>Chart type</DialogTitle></DialogHeader>
          <ChartTypeGallery
            types={SHEET_CHART_TYPES}
            selected={isSheetChartType(viz) ? viz : undefined}
            onSelect={k => { onPick(k); setOpen(false); }}
          />
        </DialogContent>
      </Dialog>
    </>
  );
}
