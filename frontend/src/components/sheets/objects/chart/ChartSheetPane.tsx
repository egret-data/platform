import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { ChartObjectDoc } from "./chartOps";
import { ChartObject } from "./ChartObject";
import { useChartHost, type ChartScreen } from "./useChartHost";

/** Nothing on this sheet is dragged or restacked. What changes the chart goes through the screen. */
const NO_DROP = async () => undefined;

/** The sheet a chart has to itself (plan G5 T8): the chart fills the area and follows the window. */
export function ChartSheetPane({ ws, workbookId, chart, screen, canWrite }: { ws: string; workbookId: string; chart: ChartObjectDoc; screen: ChartScreen; canWrite: boolean }) {
  const root = useRef<HTMLDivElement | null>(null);
  const [size, setSize] = useState({ width: 0, height: 0 });
  useLayoutEffect(() => {
    const observer = new ResizeObserver(entries => {
      const box = entries.at(-1)!.contentRect;
      setSize(was => (was.width === box.width && was.height === box.height ? was : { width: box.width, height: box.height }));
    });
    observer.observe(root.current!);
    return () => observer.disconnect();
  }, []);
  const objects = useMemo(() => [chart], [chart]);
  const { host, dialog } = useChartHost({ screen, ws, workbookId, objects, drop: NO_DROP });
  // It was selected on the sheet it left, so it has the keys here too.
  const wanted = screen.select?.id === chart.id ? screen.select.seq : null;
  const drawn = size.width > 0;
  useEffect(() => {
    if (wanted !== null && drawn) root.current?.querySelector<HTMLElement>("[data-name='chart-object']")?.focus({ preventScroll: true });
  }, [wanted, drawn]);
  return (
    <div ref={root} data-name="chart-sheet" data-object-id={chart.id} data-object-type="chart" className="absolute inset-0 overflow-hidden">
      {host !== undefined && drawn && <ChartObject chart={screen.shown?.(chart) ?? chart} objects={objects} width={size.width} height={size.height} selected visible canWrite={canWrite} editing={screen.editing === chart.id} host={host} filled />}
      {dialog}
    </div>
  );
}
