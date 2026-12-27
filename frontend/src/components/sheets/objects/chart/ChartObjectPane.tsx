import { useEffect, useId, useState, type ReactNode } from "react";
import { useParams } from "react-router-dom";
import type { SheetTab, VizSource } from "@/api/generated/model";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { SourceForbidden } from "../../SourceForbidden";
import { ChartEditor } from "../../viz/ChartEditor";
import { keepFields } from "../../viz/keepFields";
import type { RunQueue } from "../../viz/runQueue";
import { removeFieldsFromParams } from "../../viz/vizTabs";
import type { VizPatch } from "../useObjectEdits";
import type { ChartObjectDoc } from "./chartOps";
import { useChartFields } from "./useChartFields";
import { useChartRun } from "./useChartRun";

export interface ChartObjectPaneProps {
  workbookId: string;
  /** The chart with what was changed here and is not saved yet. */
  chart: ChartObjectDoc;
  /** Everything a chart can read (`chartSourceTabs`). */
  tabs: readonly SheetTab[];
  queue: RunQueue | null;
  savedRev: number | null;
  canWrite: boolean;
  /** Why the last change was taken back. */
  problem: string | null;
  onChange: (patch: VizPatch) => void;
}

const Note = ({ children }: { children: ReactNode }) => (
  <div role="alert" className="rounded-md border border-destructive/40 bg-destructive/5 px-3 py-2 text-sm">
    {children}
  </div>
);

const listed = (names: readonly string[]) => (names.length < 2 ? names.join("") : `${names.slice(0, -1).join(", ")} and ${names.at(-1)}`);

/** The editor of a chart that floats on a sheet, in the side panel. The chart itself is on the sheet; this reads the same answer. */
export function ChartObjectPane({ workbookId, chart, tabs, queue, savedRev, canWrite, problem, onChange }: ChartObjectPaneProps) {
  const ws = useParams().workspace ?? "";
  const { viz } = chart;
  const run = useChartRun({ workbookId, chart, tabs, queue, visible: true, editing: true, savedRev });
  const own = useChartFields({ workbookId, chartId: chart.id, source: viz.source, tabs, queue, savedRev });
  /** The source picked a moment ago: the chart moves to it once it is known which of its fields are there. */
  const [next, setNext] = useState<VizSource | null>(null);
  const other = useChartFields({ workbookId, chartId: chart.id, source: next, tabs, queue, savedRev });
  const [notice, setNotice] = useState<string | null>(null);
  const { fields: found } = other;
  const refused = other.forbidden !== null ? `You do not have access to ${other.forbidden}, so the chart keeps its source.` : other.problem;
  const { fields: had } = own;
  useEffect(() => {
    if (next === null) return;
    if (found !== null) {
      const { params, lost } = keepFields(viz.params, had, found);
      onChange({ viz: { ...viz, source: next, params } });
      setNotice(lost.length === 0 ? null : `${listed(lost)} ${lost.length === 1 ? "is not in" : "are not in"} ${other.name}, so ${lost.length === 1 ? "it was" : "they were"} taken out of the chart.`);
      setNext(null);
    } else if (refused !== null) {
      setNotice(refused);
      setNext(null);
    }
  }, [found, had, next, onChange, other.name, refused, viz]);

  return (
    <div className="flex flex-col gap-3 p-3" data-name="chart-editor">
      <TitleField name={chart.name} canWrite={canWrite} onChange={name => onChange({ name })} />
      {problem !== null && <Note>{problem}</Note>}
      {notice !== null && (
        <p role="status" className="rounded-md border bg-muted/40 px-3 py-2 text-sm">
          {notice}
        </p>
      )}
      {own.forbidden !== null && <SourceForbidden ws={ws} object={own.forbidden} />}
      {own.problem !== null && (
        <Note>
          <p>{own.problem}</p>
          <Button type="button" size="sm" variant="outline" className="mt-2" onClick={own.retry}>
            Try again
          </Button>
        </Note>
      )}
      {run.missing.length > 0 && run.status.kind === "error" && (
        <Note>
          <p>{run.status.message}</p>
          {canWrite && (
            <Button type="button" size="sm" variant="outline" className="mt-2" onClick={() => onChange({ viz: { ...viz, params: removeFieldsFromParams(viz.params, run.missing) } })}>
              Take out of the chart
            </Button>
          )}
        </Note>
      )}
      <ChartEditor
        viz={viz}
        tabs={tabs}
        fields={own.fields}
        answer={run.answer}
        canWrite={canWrite}
        onChange={changed => {
          setNotice(null);
          onChange({ viz: changed });
        }}
        source={next ?? viz.source}
        onSource={setNext}
      />
      {(next !== null || (own.fields === null && own.problem === null && own.forbidden === null)) && (
        <p role="status" className="text-sm text-muted-foreground">
          Reading the columns…
        </p>
      )}
    </div>
  );
}

/** The chart's name. Each letter is a change, saved when the person rests; a blank one is not, and the old name is back on leaving. */
function TitleField({ name, canWrite, onChange }: { name: string; canWrite: boolean; onChange: (name: string) => void }) {
  const id = useId();
  const [text, setText] = useState<string | null>(null);
  const blank = text !== null && text.trim() === "";
  return (
    <div className="flex flex-col gap-1">
      <Label htmlFor={id} className="text-xs text-muted-foreground">
        Title
      </Label>
      <Input
        id={id}
        value={text ?? name}
        readOnly={!canWrite}
        aria-invalid={blank}
        aria-describedby={blank ? `${id}-note` : undefined}
        className="h-8"
        onChange={event => {
          const typed = event.target.value;
          setText(typed);
          if (typed.trim() !== "") onChange(typed.trim());
        }}
        onBlur={() => setText(null)}
      />
      {blank && (
        <p id={`${id}-note`} role="alert" className="text-xs text-destructive">
          Type a title for the chart.
        </p>
      )}
    </div>
  );
}
