import { createElement, useId, useMemo, useState } from "react";
import { DndContext, KeyboardSensor, PointerSensor, useDroppable, useSensor, useSensors, type DragEndEvent } from "@dnd-kit/core";
import { Plus, Sigma, X } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Popover, PopoverContent, PopoverTrigger } from "@/components/ui/popover";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { cn } from "@/lib/utils";
import { pivotDescriptor, type PivotConfig } from "@/components/chart/viz/pivot";
import type { VizControlProps } from "@/components/chart/viz/types";
import type { FilterSpec, SheetColumnMeta, SheetFilterOp, SheetTab, SheetViz, VizWarning } from "@/api/generated/model";
import { FILTER_OPS, chipOpLabel, filterOpsFor } from "../ColumnsPanel";
import { READ_ONLY_WHY } from "../shell/menuModel";
import { DateGroupMenu } from "./DateGroupMenu";
import { FieldList } from "./FieldList";
import { COUNT_ROWS, vizFields, type VizAggregate } from "./fields";
import {
  PIVOT_LIMITS, addFilterTo, addToZone, patchPivot, pivotConfigOf, removeFilterFrom, removeFromZone, setAggregate,
  setDateUnit, setShowAs, type OpResult, type PivotField, type Zone,
} from "./pivotOps";
import { ValueMenu } from "./ValueMenu";

const ZONE_LABEL: Record<Zone, string> = { rows: "Rows", cols: "Columns", values: "Values", filters: "Filters" };
const totalsControl = pivotDescriptor().controls.find((c) => c.id === "totals")!;

/** The source tab's columns as pivot fields: the tab's own label, and its hidden and masked marks. */
export function pivotFieldsOf(columns: readonly SheetColumnMeta[], sourceTab: SheetTab): PivotField[] {
  const settings = new Map((sourceTab.columns ?? []).map((c) => [c.id, c]));
  return columns.map((c) => ({
    id: c.id, type: c.type, label: settings.get(c.id)?.label || c.title,
    hidden: settings.get(c.id)?.hidden === true, masked: c.masked === true,
  }));
}

/** What the last run said about the pivot: the server's warnings and the fields masked for this viewer. */
export interface PivotEditorStatus {
  warnings?: readonly (VizWarning | string)[];
  /** Field ids masked for this viewer (`masked_fields`). */
  maskedFields?: readonly string[];
}

/** The run's warnings, with masked fields named once in the pane's own sentence. Nothing when there is nothing to say. */
export function PivotWarnings({ status, fields }: { status: PivotEditorStatus; fields: readonly PivotField[] }) {
  const labelOf = (id: string) => fields.find((f) => f.id === id)?.label ?? id;
  const masked = (status.maskedFields ?? []).map(labelOf);
  // The server may send both the `masked` warning and `masked_fields`; the pane's own sentence names them once.
  const warnings = (status.warnings ?? []).map((w) => (typeof w === "string" ? { code: w, field: null, message: w } : w)).filter((w) => !(w.code === "masked" && masked.length > 0));
  if (warnings.length === 0 && masked.length === 0) return null;
  return (
    <ul role="status" aria-label="Pivot warnings" className="flex flex-col gap-1 rounded-md border border-warning/40 bg-warning/10 px-3 py-2 text-sm">
      {warnings.map((w) => <li key={`${w.code}:${w.field ?? ""}`}>{w.message}</li>)}
      {masked.length > 0 && <li>{masked.join(", ")} {masked.length > 1 ? "are" : "is"} masked for you, so totals use the masked values.</li>}
    </ul>
  );
}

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

/**
 * Operator + value for one Filters-zone field; applies to `viz.filters`, never `spec.filters` (spec S3-5). A reader
 * sees the filter, read only, with Apply disabled and the read-only reason.
 */
function FilterEditor({ field, initial, readOnly, onApply, onCancel }: {
  field: PivotField; initial?: FilterSpec; readOnly: boolean; onApply: (f: FilterSpec) => void; onCancel: () => void;
}) {
  const [op, setOp] = useState<SheetFilterOp>(initial?.op ?? "eq");
  const [value, setValue] = useState(initial?.values?.[0] ?? "");
  const whyId = useId();
  const needsValue = FILTER_OPS.find((o) => o.op === op)?.needsValue ?? true;
  return (
    <form className="space-y-2 rounded-md border bg-background p-2" aria-label={`Filter ${field.label}`}
      onSubmit={(e) => {
        e.preventDefault();
        if (readOnly) return;
        if (needsValue && value.trim() === "") return;
        onApply({ column: field.id, op, values: needsValue ? [value.trim()] : null });
      }}>
      <Label htmlFor={`pf-op-${field.id}`} className="text-xs">Filter {field.label}</Label>
      <Select value={op} onValueChange={(v) => setOp(v as SheetFilterOp)} disabled={readOnly}>
        <SelectTrigger id={`pf-op-${field.id}`} aria-label="Filter operator"><SelectValue /></SelectTrigger>
        <SelectContent>
          {filterOpsFor({ calc: false }).map((o) => <SelectItem key={o.op} value={o.op}>{o.label}</SelectItem>)}
        </SelectContent>
      </Select>
      {needsValue && <Input aria-label="Filter value" value={value} readOnly={readOnly} onChange={(e) => setValue(e.target.value)} />}
      {readOnly && <p id={whyId} className="text-xs text-muted-foreground">{READ_ONLY_WHY}</p>}
      <div className="flex justify-end gap-2">
        <Button type="button" size="sm" variant="ghost" onClick={onCancel}>Cancel</Button>
        <Button type="submit" size="sm" aria-disabled={readOnly ? true : undefined} title={readOnly ? READ_ONLY_WHY : undefined}
          aria-describedby={readOnly ? whyId : undefined} className="aria-disabled:cursor-not-allowed aria-disabled:opacity-50">
          Apply filter
        </Button>
      </div>
    </form>
  );
}

export interface PivotEditorProps {
  /** The pivot's viz, controlled by the host. */
  viz: SheetViz;
  /** The data tab the pivot reads: its name and its column labels and hidden marks. */
  sourceTab: SheetTab;
  /** The source tab's columns as the viewer sees them; empty while they load. */
  columns: readonly SheetColumnMeta[];
  canWrite: boolean;
  /** Warnings from the last run, listed under the problems. Omitted: the host shows them elsewhere. */
  status?: PivotEditorStatus;
  /** Every accepted edit, as a whole new viz. Never called when `canWrite` is false. */
  onChange: (viz: SheetViz) => void;
  /** Drawn beside the result, which gives the zones room for two columns from `sm`. Default false (a side panel). */
  inline?: boolean;
}

/**
 * The pivot's editor (spec §8): field list, Rows / Columns / Values / Filters zones, value menu, date grouping,
 * totals and the problems an edit runs into. It runs no query: the host owns the result, here `PivotPane` and, in
 * G4, the pivot cells in the grid.
 */
export function PivotEditor({ viz, sourceTab, columns, canWrite, status, onChange, inline = false }: PivotEditorProps) {
  const cfg = useMemo(() => pivotConfigOf(viz), [viz]);
  const { columns: dsColumns, metrics: dsMetrics } = useMemo(() => vizFields(columns, sourceTab), [columns, sourceTab]);
  const fields = useMemo(() => pivotFieldsOf(columns, sourceTab), [columns, sourceTab]);
  const fieldOf = (id: string) => fields.find((f) => f.id === id);
  const labelOf = (id: string) => fieldOf(id)?.label ?? id;
  const metricLabel = (m: string) => dsMetrics.find((x) => x.metric_name === m)?.verbose_name ?? m;
  const unitsNow = (viz.params as { spec?: { temporal_units?: Record<string, string> } }).spec?.temporal_units ?? {};
  const emit = (next: SheetViz) => { if (canWrite) onChange(next); };

  const [problem, setProblem] = useState<string | null>(null);
  const [editing, setEditing] = useState<string | null>(null);
  const apply = (r: OpResult) => {
    if ("problem" in r) { setProblem(r.problem); return false; }
    setProblem(null);
    if (r.viz !== viz) emit(r.viz);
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

  return (
    <DndContext sensors={sensors} onDragEnd={onDragEnd}>
      <FieldList fields={fields} sourceName={sourceTab.name} canWrite={canWrite} onAdd={addField} />
      <div className="min-w-0 space-y-3">
        {problem && <p role="alert" className="rounded-md border border-destructive/40 bg-destructive/5 px-3 py-2 text-sm">{problem}</p>}
        {status && <PivotWarnings status={status} fields={fields} />}
        <div className={cn("grid gap-3", inline && "sm:grid-cols-2")}>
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
              <FilterEditor field={fieldOf(editing)!} initial={(viz.filters ?? []).find((f) => f.column === editing)} readOnly={!canWrite}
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
                  config: cfg, onChange: (patch: Partial<PivotConfig>) => emit(patchPivot(viz, patch)),
                  columns: dsColumns, metrics: dsMetrics, resultColumns: [], rows: [], temporalUnits: unitsNow, unitRow: () => null,
                } as unknown as VizControlProps<PivotConfig>)}
              </PopoverContent>
            </Popover>
          )}
        </div>
      </div>
    </DndContext>
  );
}
