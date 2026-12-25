import { VizResultHeader } from "./VizResultHeader";
import { createElement, useEffect, useMemo, useState } from "react";
import { createPortal } from "react-dom";
import { DndContext, KeyboardSensor, PointerSensor, useDroppable, useSensor, useSensors, type DragEndEvent } from "@dnd-kit/core";
import { useParams } from "react-router-dom";
import { AlertTriangle, Plus, Sigma, X } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Popover, PopoverContent, PopoverTrigger } from "@/components/ui/popover";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { cn } from "@/lib/utils";
import { PivotTable } from "@/components/chart/pivot/PivotTable";
import { pivotDescriptor, type PivotConfig } from "@/components/chart/viz/pivot";
import type { VizControlProps } from "@/components/chart/viz/types";
import type { ColumnFormat } from "@/components/chart/format-types";
import type { FilterSpec, SheetColumnMeta, SheetFilterOp, SheetTab, SheetViz } from "@/api/generated/model";
import { FILTER_OPS, chipOpLabel, filterOpsFor } from "../ColumnsPanel";
import { SourceForbidden } from "../SourceForbidden";
import { DateGroupMenu } from "./DateGroupMenu";
import { FieldList } from "./FieldList";
import { COUNT_ROWS, vizFields, type VizAggregate } from "./fields";
import {
  PIVOT_LIMITS, addFilterTo, addToZone, patchPivot, pivotConfigOf, removeFilterFrom, removeFromZone, setAggregate,
  setDateUnit, setShowAs, type OpResult, type PivotField, type Zone,
} from "./pivotOps";
import { pivotCellKeys } from "./linking";
import { WAITING_FOR_SAVE_TEXT, useSheetViz } from "./useSheetViz";
import { ValueMenu } from "./ValueMenu";

const SHOW_PROGRESS_AFTER_MS = 1000;
const ZONE_LABEL: Record<Zone, string> = { rows: "Rows", cols: "Columns", values: "Values", filters: "Filters" };
const totalsControl = pivotDescriptor().controls.find((c) => c.id === "totals")!;

function ZoneBox({ zone, children, hint }: { zone: Zone; children: React.ReactNode; hint?: string }) {
  const { setNodeRef, isOver } = useDroppable({ id: `zone:${zone}` });
  const id = `pivot-zone-${zone}`;
  return (
    <div ref={setNodeRef} role="group" aria-labelledby={id}
      className={cn("min-h-[5.5rem] space-y-1.5 rounded-lg border border-dashed bg-muted/20 p-2 transition-colors", isOver && "border-primary bg-primary/10")}>
      <div id={id} className="text-xs font-semibold uppercase tracking-wider text-muted-foreground">{ZONE_LABEL[zone]}</div>
      {children}
      {hint && <p className="text-xs text-muted-foreground/80">{hint}</p>}
    </div>
  );
}

function Chip({ label, children, removeLabel, onRemove, canWrite }: {
  label?: string; children?: React.ReactNode; removeLabel: string; onRemove: () => void; canWrite: boolean;
}) {
  return (
    <div className="flex min-h-9 items-center gap-1 rounded-md border bg-card pl-2 pr-0.5 text-sm shadow-sm">
      {/* Delete on the focused name removes the field from its zone: the keyboard path next to the × button. */}
      {label !== undefined && (
        <button type="button" aria-label={`${label}, press Delete to remove`} title={label}
          onKeyDown={(e) => { if (canWrite && e.key === "Delete") onRemove(); }}
          className="min-w-0 flex-1 truncate rounded text-left focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring">
          {label}
        </button>
      )}
      {children}
      {canWrite && (
        <button type="button" aria-label={removeLabel} onClick={onRemove}
          className="flex size-6 shrink-0 items-center justify-center rounded text-muted-foreground hover:bg-muted hover:text-destructive focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring">
          <X aria-hidden className="h-3.5 w-3.5" />
        </button>
      )}
    </div>
  );
}

/** Operator + value for one Filters-zone field; applies to `viz.filters`, never `spec.filters` (spec S3-5). */
function FilterEditor({ field, initial, onApply, onCancel }: {
  field: PivotField; initial?: FilterSpec; onApply: (f: FilterSpec) => void; onCancel: () => void;
}) {
  const [op, setOp] = useState<SheetFilterOp>(initial?.op ?? "eq");
  const [value, setValue] = useState(initial?.values?.[0] ?? "");
  const needsValue = FILTER_OPS.find((o) => o.op === op)?.needsValue ?? true;
  return (
    <form className="space-y-2 rounded-md border bg-background p-2" aria-label={`Filter ${field.label}`}
      onSubmit={(e) => {
        e.preventDefault();
        if (needsValue && value.trim() === "") return;
        onApply({ column: field.id, op, values: needsValue ? [value.trim()] : null });
      }}>
      <Label htmlFor={`pf-op-${field.id}`} className="text-xs">Filter {field.label}</Label>
      <Select value={op} onValueChange={(v) => setOp(v as SheetFilterOp)}>
        <SelectTrigger id={`pf-op-${field.id}`} aria-label="Filter operator"><SelectValue /></SelectTrigger>
        <SelectContent>
          {filterOpsFor({ calc: false }).map((o) => <SelectItem key={o.op} value={o.op}>{o.label}</SelectItem>)}
        </SelectContent>
      </Select>
      {needsValue && <Input aria-label="Filter value" value={value} onChange={(e) => setValue(e.target.value)} />}
      <div className="flex justify-end gap-2">
        <Button type="button" size="sm" variant="ghost" onClick={onCancel}>Cancel</Button>
        <Button type="submit" size="sm">Apply filter</Button>
      </div>
    </form>
  );
}

export interface PivotPaneProps {
  workbookId: string;
  /** The pivot tab (`kind: pivot`, `viz` set). */
  tab: SheetTab;
  /** The data tab it reads: names the "hidden in …" marks and the access panel. */
  sourceTab: SheetTab;
  /** The source tab's columns as the viewer sees them (open response). */
  columns: readonly SheetColumnMeta[];
  /** The source tab's session; `null` until it is open. */
  session: string | null;
  canWrite: boolean;
  /** Every accepted edit, as a whole new viz: the host commits it to doc history (undo/redo) and autosaves. */
  onChange: (viz: SheetViz) => void;
  /** Double-click on a value or total: the cell's dimension values by field id (`null` = blank). Omitted: no drill. */
  onDrill?: (cell: Record<string, string | null>) => void;
  /** The server holds this tab in the saved document (it runs a viz from there); `false` holds the run. Default true. */
  persisted?: boolean;
  /** Changes with each save: a "tab not found" answer that came before it is run again once. */
  savedRev?: number | null;
  /**
   * Where the editor (field list and zones) is drawn: the workbook's side panel. `null` = the panel is closed, so no
   * editor; the result and the viz state stay here. Omitted: the editor is drawn inline beside the result.
   */
  editorHost?: HTMLElement | null;
  /** Reopens the editor in the side panel; given only while it is closed. */
  onOpenEditor?: () => void;
}

/**
 * Pivot tab (spec §8): field list, Rows / Columns / Values / Filters zones, value menu, date grouping, totals, and
 * the result as Explore's `PivotTable`. The viz is controlled by the host; every edit goes up whole, so doc history
 * gives undo/redo and the S1 autosave saves it. The run uses the current viz as a draft, so edits are live before
 * they are saved.
 */
export function PivotPane({ workbookId, tab, sourceTab, columns, session, canWrite, onChange, onDrill, persisted = true, savedRev = null, editorHost, onOpenEditor }: PivotPaneProps) {
  const ws = useParams().workspace ?? "";
  const viz = tab.viz!;
  const cfg = useMemo(() => pivotConfigOf(viz), [viz]);
  const { columns: dsColumns, metrics: dsMetrics } = useMemo(() => vizFields(columns, sourceTab), [columns, sourceTab]);

  const fields: PivotField[] = useMemo(() => {
    const settings = new Map((sourceTab.columns ?? []).map((c) => [c.id, c]));
    return columns.map((c) => ({
      id: c.id, type: c.type, label: settings.get(c.id)?.label || c.title,
      hidden: settings.get(c.id)?.hidden === true, masked: c.masked === true,
    }));
  }, [columns, sourceTab]);
  const fieldOf = (id: string) => fields.find((f) => f.id === id);
  const labelOf = (id: string) => fieldOf(id)?.label ?? id;
  const metricLabel = (m: string) => dsMetrics.find((x) => x.metric_name === m)?.verbose_name ?? m;

  const [problem, setProblem] = useState<string | null>(null);
  const [editing, setEditing] = useState<string | null>(null);
  const apply = (r: OpResult) => {
    if ("problem" in r) { setProblem(r.problem); return false; }
    setProblem(null);
    if (r.viz !== viz) onChange(r.viz);
    return true;
  };

  const addField = (field: PivotField, zone: Zone) => {
    if (zone === "filters") { setProblem(null); setEditing(field.id); return; }
    apply(addToZone(viz, field, zone));
  };

  const sensors = useSensors(useSensor(PointerSensor, { activationConstraint: { distance: 6 } }), useSensor(KeyboardSensor));
  const onDragEnd = (e: DragEndEvent) => {
    const from = String(e.active.id), to = e.over ? String(e.over.id) : "";
    if (!from.startsWith("field:") || !to.startsWith("zone:") || !canWrite) return;
    const field = fieldOf(from.slice("field:".length));
    if (field) addField(field, to.slice("zone:".length) as Zone);
  };

  const ready = cfg.rows.length > 0 && cfg.metrics.length > 0;
  const run = useSheetViz({ workbookId, tabKey: tab.key, session, draft: viz, enabled: ready, persisted, savedRev });

  const [slow, setSlow] = useState(false);
  useEffect(() => {
    if (!run.running) return;
    const t = setTimeout(() => setSlow(true), SHOW_PROGRESS_AFTER_MS);
    return () => { clearTimeout(t); setSlow(false); };
  }, [run.running]);

  // The structure (which fields are Rows, Columns, Values) a result was computed for. While the next run is in
  // flight the old result is dimmed, and laying it out under the NEW fields would shuffle it into nonsense: it keeps
  // its own structure until the new answer lands. Presentation (totals, show-as, collapse) stays live.
  const [shown, setShown] = useState<{ rows: string[]; cols: string[]; metrics: string[]; units: Record<string, string> } | null>(null);
  const unitsNow = (viz.params as { spec?: { temporal_units?: Record<string, string> } }).spec?.temporal_units ?? {};
  // Set while rendering (React's "adjust state on a prop change" pattern), only when a landed answer is new.
  const [seen, setSeen] = useState<typeof run.data>(undefined);
  if (run.data !== seen && !run.running) {
    setSeen(run.data);
    if (run.data) setShown({ rows: cfg.rows, cols: cfg.cols, metrics: cfg.metrics, units: unitsNow });
  }
  const layout = shown ?? { rows: cfg.rows, cols: cfg.cols, metrics: cfg.metrics, units: unitsNow };

  const runProblem = run.error; // SheetsProblem: message is already sanitised by sheetsProblem
  const missing = runProblem?.code === "viz_field_missing" ? runProblem.fields : null;
  const removeMissing = () => {
    let next = viz;
    for (const id of runProblem?.fields ?? []) {
      for (const zone of ["rows", "cols"] as const) if (pivotConfigOf(next)[zone].includes(id)) next = removeFromZone(next, zone, id);
      for (const m of pivotConfigOf(next).metrics) if (m.slice(m.indexOf(":") + 1) === id) next = removeFromZone(next, "values", m);
      if ((next.filters ?? []).some((f) => f.column === id)) next = removeFilterFrom(next, id);
    }
    if (next !== viz) onChange(next);
  };

  const columnSettings: Record<string, ColumnFormat> = {};
  for (const c of dsColumns) columnSettings[c.column_name] = { column_title: c.verbose_name } as ColumnFormat;
  for (const m of dsMetrics) columnSettings[m.metric_name] = { column_title: m.verbose_name } as ColumnFormat;
  const units = layout.units;
  const columnTypes = Object.fromEntries(dsColumns.map((c) => [c.column_name, c.data_type]));

  const stale = run.running && run.data !== undefined;
  const masked = (run.data?.masked_fields ?? []).map(labelOf);
  // The server may send both the `masked` warning and `masked_fields`; the pane's own sentence names them once.
  const warnings = (run.data?.warnings ?? []).filter((w) => !(w.code === "masked" && masked.length > 0));

  const editor = (
    <>
      <FieldList fields={fields} sourceName={sourceTab.name} canWrite={canWrite} onAdd={addField} />
      <div className="min-w-0 space-y-3">
        {problem && <p role="alert" className="rounded-md border border-destructive/40 bg-destructive/5 px-3 py-2 text-sm">{problem}</p>}
        <div className={cn("grid gap-3", editorHost === undefined && "sm:grid-cols-2")}>
          {(["rows", "cols"] as const).map((zone) => (
            <ZoneBox key={zone} zone={zone} hint={cfg[zone].length === 0 ? `Drop a field here (up to ${PIVOT_LIMITS[zone]}).` : undefined}>
              {cfg[zone].map((id) => (
                <Chip key={id} label={labelOf(id)} canWrite={canWrite} removeLabel={`Remove ${labelOf(id)} from ${ZONE_LABEL[zone]}`}
                  onRemove={() => apply({ viz: removeFromZone(viz, zone, id) })}>
                  {unitsNow[id] !== undefined && (
                    <DateGroupMenu field={labelOf(id)} unit={unitsNow[id]} disabled={!canWrite}
                      onChange={(u) => apply(setDateUnit(viz, id, u))} />
                  )}
                </Chip>
              ))}
            </ZoneBox>
          ))}
          <ZoneBox zone="values" hint={cfg.metrics.length === 0 ? `Drop a field here (up to ${PIVOT_LIMITS.values}).` : undefined}>
            {cfg.metrics.map((m, position) => {
              const id = m.slice(m.indexOf(":") + 1);
              return (
                // keyed by position, not by the metric: changing the aggregate renames the metric, and a new key
                // would remount the chip and close its menu after one arrow press (keyboard users stuck at one step)
                <Chip key={position} canWrite={canWrite} removeLabel={`Remove ${metricLabel(m)} from Values`}
                  onRemove={() => apply({ viz: removeFromZone(viz, "values", m) })}>
                  <ValueMenu metric={m} label={metricLabel(m)} field={m === COUNT_ROWS ? null : (fieldOf(id) ?? null)}
                    config={cfg} columns={dsColumns} metrics={dsMetrics} canWrite={canWrite}
                    onAggregate={(a: VizAggregate) => apply(setAggregate(viz, m, a, fields))}
                    onShowAs={(mode) => apply(setShowAs(viz, m, mode))} />
                </Chip>
              );
            })}
            {canWrite && !cfg.metrics.includes(COUNT_ROWS) && (
              <Button type="button" size="sm" variant="ghost" onClick={() => apply(addToZone(viz, null, "values"))}>
                <Plus aria-hidden className="mr-1 h-3.5 w-3.5" /> Add Count of rows
              </Button>
            )}
          </ZoneBox>
          <ZoneBox zone="filters" hint={(viz.filters ?? []).length === 0 && editing === null ? `Drop a field here (up to ${PIVOT_LIMITS.filters}).` : undefined}>
            {(viz.filters ?? []).map((f) => (
              <Chip key={f.column} canWrite={canWrite} removeLabel={`Remove filter on ${labelOf(f.column)}`}
                onRemove={() => apply({ viz: removeFilterFrom(viz, f.column) })}>
                <button type="button" className="min-w-0 flex-1 truncate text-left" onClick={() => setEditing(f.column)}
                  onKeyDown={(e) => { if (canWrite && e.key === "Delete") apply({ viz: removeFilterFrom(viz, f.column) }); }}
                  aria-label={`Edit filter on ${labelOf(f.column)}`}>
                  {labelOf(f.column)} {chipOpLabel(f.op)} {f.values?.join(", ") ?? ""}
                </button>
              </Chip>
            ))}
            {editing !== null && fieldOf(editing) && (
              <FilterEditor field={fieldOf(editing)!} initial={(viz.filters ?? []).find((f) => f.column === editing)}
                onCancel={() => setEditing(null)}
                onApply={(f) => { if (apply(addFilterTo(viz, f))) setEditing(null); }} />
            )}
          </ZoneBox>
        </div>

        <div className="flex min-h-9 flex-wrap items-center gap-2">
          {canWrite && (
            <Popover>
              <PopoverTrigger asChild>
                <Button type="button" size="sm" variant="outline" aria-label="Totals" className="gap-1.5">
                  <Sigma aria-hidden className="h-4 w-4" /> Totals
                </Button>
              </PopoverTrigger>
              <PopoverContent align="start" className="w-80 p-3">
                {createElement(totalsControl.render, {
                  config: cfg, onChange: (patch: Partial<PivotConfig>) => onChange(patchPivot(viz, patch)),
                  columns: dsColumns, metrics: dsMetrics, resultColumns: [], rows: [], temporalUnits: unitsNow, unitRow: () => null,
                } as unknown as VizControlProps<PivotConfig>)}
              </PopoverContent>
            </Popover>
          )}
        </div>
      </div>
    </>
  );

  return (
    <DndContext sensors={sensors} onDragEnd={onDragEnd}>
      <div className="flex h-full min-h-0 flex-col gap-4 overflow-auto p-4 min-[769px]:flex-row" data-testid="pivot-pane">
        {editorHost === undefined && <aside className="w-full shrink-0 space-y-3 min-[769px]:w-72 min-[769px]:border-r min-[769px]:pr-4">{editor}</aside>}
        {editorHost != null && createPortal(<div className="space-y-3 p-3" data-name="pivot-editor">{editor}</div>, editorHost)}
        <div className="min-w-0 flex-1 space-y-3">
          <VizResultHeader name={tab.name} label="pivot table" onOpenEditor={onOpenEditor} />
          {slow && (
            <div role="status" className="flex items-center gap-2 text-sm text-muted-foreground">
              <span>Calculating the pivot…</span>
              <Button type="button" size="sm" variant="outline" onClick={run.cancel}>Cancel</Button>
            </div>
          )}
          {runProblem?.code === "source_forbidden" && <SourceForbidden ws={ws} object={sourceTab.name} />}
          {missing !== null && (
            <div role="alert" className="flex flex-wrap items-center gap-2 rounded-md border border-destructive/40 bg-destructive/5 px-3 py-2 text-sm">
              <AlertTriangle aria-hidden className="h-4 w-4 shrink-0 text-destructive" />
              <p className="min-w-0 flex-1">{runProblem!.message}</p>
              {canWrite && <Button type="button" size="sm" variant="outline" onClick={removeMissing}>Remove from pivot</Button>}
            </div>
          )}
          {runProblem && runProblem.code !== "source_forbidden" && missing === null && (
            <p role="alert" className="rounded-md border border-destructive/40 bg-destructive/5 px-3 py-2 text-sm">{runProblem.message}</p>
          )}

          {(warnings.length > 0 || masked.length > 0) && (
            <ul role="status" aria-label="Pivot warnings" className="flex flex-col gap-1 rounded-md border border-warning/40 bg-warning/10 px-3 py-2 text-sm">
              {warnings.map((w) => <li key={`${w.code}:${w.field ?? ""}`}>{w.message}</li>)}
              {masked.length > 0 && <li>{masked.join(", ")} {masked.length > 1 ? "are" : "is"} masked for you, so totals use the masked values.</li>}
            </ul>
          )}

          {!ready && <p className="text-sm text-muted-foreground">Add a field to Rows and one to Values to see the pivot.</p>}
          {ready && run.waiting && <p role="status" className="text-sm text-muted-foreground">{WAITING_FOR_SAVE_TEXT}</p>}
          {ready && run.data && (
            <div data-testid="pivot-result" data-stale={stale ? "true" : "false"} aria-busy={stale}
              className={cn("min-h-[16rem] overflow-auto transition-opacity", stale && "opacity-50")}>
              <PivotTable
                input={{
                  columns: run.data.columns.map((c) => c.name), rows: run.data.rows,
                  rowDims: layout.rows, colDims: layout.cols, metrics: layout.metrics,
                  showRowTotals: cfg.showRowTotals ?? true, showColTotals: cfg.showColTotals ?? true,
                  condense: cfg.condense ?? false, collapsed: new Set(cfg.collapsedRows ?? []),
                  sortDims: cfg.sort ?? {}, dimTotals: cfg.dimTotals, showValuesAs: cfg.showValuesAs,
                }}
                columnSettings={columnSettings} columnTypes={columnTypes} temporalUnits={units}
                onCellOpen={onDrill ? (rowPath, colPath) => onDrill(pivotCellKeys(layout.rows, rowPath, layout.cols, colPath)) : undefined}
                onToggleCollapse={canWrite ? (p) => {
                  const set = new Set(cfg.collapsedRows ?? []);
                  if (!set.delete(p)) set.add(p);
                  onChange(patchPivot(viz, { collapsedRows: [...set] }));
                } : undefined}
              />
            </div>
          )}
        </div>
      </div>
    </DndContext>
  );
}
