import { useCallback, useMemo, useState } from "react";
import type { AnyChartParams } from "@/api/charts";
import { formatDimensionValue, formatValue } from "@/components/chart/format";
import { isNumericType } from "@/components/chart/format-types";
import { shellSettings } from "@/components/chart/viz/renderConfig";
import { Dialog, DialogContent, DialogDescription, DialogTitle } from "@/components/ui/dialog";
import { cn } from "@/lib/utils";
import { labelBlankDimensions } from "../../viz/blank";
import { ChartView } from "../../viz/ChartView";
import { withMetricTitles } from "../../viz/fields";
import type { ChartObjectDoc } from "./chartOps";
import type { ChartRun } from "./useChartRun";

/** More rows than this are no help to read, and slow to draw. */
export const DATA_ROWS = 1000;
const closed = (then: () => void) => (event: Event) => {
  event.preventDefault();
  then();
};
const count = (n: number) => n.toLocaleString("en-US");

interface ChartDialogProps {
  chart: ChartObjectDoc;
  run: ChartRun;
  /** What stands in for the drawing now; null while it is drawn. */
  sentence: string | null;
  onClose: () => void;
  /** The focus goes back to the chart: the menu it was opened from is gone. */
  onCloseFocus: () => void;
}

/** "Show data": the rows a chart is drawn from, as this person gets them, in a table. It asks for nothing: the chart's own answer is shown. */
export function ChartDataDialog({ chart, run, sentence, onClose, onCloseFocus }: ChartDialogProps) {
  const { answer, metrics, columns: known } = run;
  const table = useMemo(() => {
    if (sentence !== null || answer === undefined) return null;
    const params = withMetricTitles((chart.viz.params ?? {}) as unknown as AnyChartParams, answer.columns, metrics);
    const formats = shellSettings(params).columnSettings;
    const hidden = new Set(answer.masked_fields);
    const columns = answer.columns.map(({ name, type }) => {
      const format = formats[name];
      const field = name.slice(name.indexOf(":") + 1);
      return {
        name,
        title: format?.column_title || known.find(c => c.column_name === name)?.verbose_name || name,
        masked: hidden.has(name) || hidden.has(field),
        number: isNumericType(type),
        text: (value: unknown) => (isNumericType(type) ? formatValue(value, type, format) : formatDimensionValue(value, name, type, format)),
      };
    });
    const rows = labelBlankDimensions(params, answer.columns, answer.rows.slice(0, DATA_ROWS) as unknown[][]);
    return { columns, rows, total: answer.rows.length };
  }, [answer, chart.viz.params, known, metrics, sentence]);
  const some = table !== null && table.total > DATA_ROWS;
  return (
    <Dialog open onOpenChange={open => !open && onClose()}>
      <DialogContent onCloseAutoFocus={closed(onCloseFocus)} className="max-w-3xl" bodyClassName="flex flex-col overflow-hidden">
        <DialogTitle className="pr-8 [overflow-wrap:anywhere]">Data of {chart.name}</DialogTitle>
        <DialogDescription>{table === null ? sentence : some ? `The first ${count(DATA_ROWS)} of ${count(table.total)} rows.` : `${count(table.total)} ${table.total === 1 ? "row" : "rows"}.`}</DialogDescription>
        {table !== null && (
          // It scrolls, so it takes the focus: the arrows scroll it.
          // eslint-disable-next-line jsx-a11y/no-noninteractive-tabindex
          <div role="region" aria-label={`Rows of ${chart.name}`} tabIndex={0} className="min-h-0 flex-1 overflow-auto rounded-md border focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none">
            <table aria-label={chart.name} className="w-full text-sm">
              <thead className="sticky top-0 bg-muted">
                <tr>
                  {table.columns.map(c => (
                    <th key={c.name} scope="col" className={cn("px-3 py-2 font-medium whitespace-nowrap", c.number ? "text-right" : "text-left")}>
                      {c.title}
                      {c.masked && " (masked)"}
                    </th>
                  ))}
                </tr>
              </thead>
              <tbody>
                {table.rows.map((row, r) => (
                  <tr key={r} className="border-t">
                    {table.columns.map((c, i) => (
                      <td key={c.name} className={cn("px-3 py-1.5", c.number && "text-right tabular-nums")}>
                        {c.text(row[i])}
                      </td>
                    ))}
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </DialogContent>
    </Dialog>
  );
}

/** A chart over the whole of a phone's screen, from the same answer. */
export function ChartFullScreen({ chart, run, sentence, onClose, onCloseFocus }: ChartDialogProps) {
  const [size, setSize] = useState({ width: 0, height: 0 });
  const watch = useCallback((node: HTMLDivElement | null) => {
    if (node === null) return;
    const observer = new ResizeObserver(entries => {
      const box = entries.at(-1)!.contentRect;
      setSize({ width: Math.floor(box.width), height: Math.floor(box.height) });
    });
    observer.observe(node);
    return () => observer.disconnect();
  }, []);
  return (
    <Dialog open onOpenChange={open => !open && onClose()}>
      <DialogContent onCloseAutoFocus={closed(onCloseFocus)} className="top-0 left-0 h-dvh max-h-dvh max-w-none translate-x-0 translate-y-0 rounded-none border-0 p-4" bodyClassName="flex flex-col overflow-hidden" aria-describedby={undefined}>
        <DialogTitle className="shrink-0 pr-8 text-base [overflow-wrap:anywhere]">{chart.name}</DialogTitle>
        <div ref={watch} className="min-h-0 flex-1 [&>[data-testid=chart-view]]:border-0">
          {size.width > 0 && (run.blank ? <p className="text-sm text-muted-foreground">{sentence}</p> : <ChartView viz={chart.viz} answer={run.answer} status={run.status} running={run.running} metrics={run.metrics} width={size.width} height={size.height} onRetry={run.retry} onCancel={run.cancel} />)}
        </div>
      </DialogContent>
    </Dialog>
  );
}
