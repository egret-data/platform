import { useMemo, useRef } from "react";
import { useQuery } from "@tanstack/react-query";
import { Link } from "react-router-dom";
import { MoreHorizontal, ShieldAlert, Table2 } from "lucide-react";
import type { DashboardCard } from "@/api/dashboards";
import type { ChartRunResponse, SheetChartInfo } from "@/api/generated/model";
import { dashboardsDbCardRun } from "@/api/generated/dashboards/dashboards";
import { sourceForbiddenObject } from "@/api/sheets";
import { ChartErrorBoundary } from "@/components/chart/ChartErrorBoundary";
import { ChartExportMenu } from "@/components/chart/ChartExportMenu";
import { ChartRenderer } from "@/components/chart/ChartRenderer";
import { shellSettings } from "@/components/chart/viz/renderConfig";
import type { AnyChartParams, VizType } from "@/api/charts";
import { labelBlankDimensions } from "@/components/sheets/viz/blank";
import { withMetricTitles } from "@/components/sheets/viz/fields";
import { SourceForbidden } from "@/components/sheets/SourceForbidden";
import { Button } from "@/components/ui/button";
import {
  DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuLabel, DropdownMenuSeparator, DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { errorStatus, errorCode } from "@/lib/httpStatus";
import { errorText } from "@/lib/errorText";

export const SHEET_CHART_GONE_TEXT = "This chart's workbook or tab was deleted.";
export const SHEET_CHART_FORBIDDEN_TEXT = "You do not have access to the data behind this chart.";
export const SHEET_CHART_NO_INFO_TEXT = "This chart could not be drawn. Try again.";
/** 422 `viz_too_heavy`: fixed words, so an engine memory message never reaches the tile. */
export const SHEET_CHART_TOO_HEAVY_TEXT = "This chart needs more memory than the engine allows. Remove a count distinct or add a filter.";
export const SHEET_CHART_NEUTRAL_TITLE = "Chart from Sheets";
export const NOT_LINKED_TEXT = "Not linked to dashboard filters";

function asString(v: unknown): string | undefined {
  return typeof v === "string" ? v : undefined;
}

/**
 * A `sheet_chart` dashboard tile (spec §6.6, S3-12/13). It has no Explore `Chart`: the card data endpoint runs the
 * workbook's chart tab as the dashboard viewer and answers with the rows plus `sheet_chart` (viz type, params, names),
 * which this tile draws with Explore's `ChartRenderer`. Dashboard filters and temporal overrides are never sent (O6);
 * the menu says so.
 */
export function SheetChartTile({ ws, dashboardId, card, refreshNonce, blocked, editing }: {
  ws: string; dashboardId: string; card: DashboardCard; refreshNonce?: number; blocked?: boolean; editing?: boolean;
}) {
  const chartRef = useRef<HTMLDivElement>(null);
  const workbookId = asString(card.options.workbook_id) ?? "";
  const q = useQuery({
    queryKey: ["dashboardsDbCardRun", ws, dashboardId, card.id, refreshNonce, "sheet_chart"],
    queryFn: ({ signal }) =>
      dashboardsDbCardRun(ws, dashboardId, card.id, { filters: [], temporal_units: {} }, { signal })
        .then((r) => r.data as ChartRunResponse),
    enabled: !blocked && ws !== "" && dashboardId !== "" && card.id !== "",
    retry: false,
  });
  const info: SheetChartInfo | null | undefined = q.data?.sheet_chart;
  const titleOverride = asString(card.options.title);
  // A viewer who cannot read the workbook gets no names (null or absent): a neutral title, no link (it would 403).
  const workbookName = info?.workbook_name ?? "";
  const tabName = info?.tab_name ?? "";
  const canOpen = workbookName !== "";
  const title = titleOverride || tabName || (info ? SHEET_CHART_NEUTRAL_TITLE : "");
  const tabKey = asString(card.options.tab_key) ?? "";
  // To the chart itself: without a tab the workbook opens where this person left it.
  const sheetHref = canOpen && workbookId !== "" ? `/explore/${ws}/sheets/${workbookId}${tabKey === "" ? "" : `?tab=${encodeURIComponent(tabKey)}`}` : undefined;
  const columns = q.data?.columns ?? [];
  const params = (info?.params ?? {}) as unknown as AnyChartParams;
  // A NULL category is drawn as the (blank) bar, as on the sheet's own chart tab (bug J); memoised on the answer so
  // the renderer's option is not rebuilt on every render.
  const answer = q.data;
  const rows = useMemo(
    () => labelBlankDimensions(
      (answer?.sheet_chart?.params ?? {}) as unknown as AnyChartParams, answer?.columns ?? [], (answer?.rows ?? []) as unknown[][],
    ),
    [answer],
  );
  const titledParams = withMetricTitles(params, columns);
  const canExport = !editing && !!info && columns.length > 0;

  let body: React.ReactNode;
  if (q.error) {
    const status = errorStatus(q.error);
    const forbiddenObject = sourceForbiddenObject(q.error);
    if (status === 410 || errorCode(q.error) === "sheet_chart_gone") {
      body = <p className="text-sm text-muted-foreground">{SHEET_CHART_GONE_TEXT}</p>;
    } else if (errorCode(q.error) === "viz_too_heavy") {
      body = <p role="alert" className="text-sm text-destructive">{SHEET_CHART_TOO_HEAVY_TEXT}</p>;
    } else if (forbiddenObject !== null) {
      body = <SourceForbidden ws={ws} object={forbiddenObject} />;
    } else if (status === 403) {
      body = (
        <div role="alert" className="flex items-start gap-2 rounded-md border border-destructive/40 bg-destructive/5 px-3 py-2 text-sm">
          <ShieldAlert aria-hidden className="mt-0.5 h-4 w-4 shrink-0 text-destructive" />
          <p>
            {SHEET_CHART_FORBIDDEN_TEXT}{" "}
            <Link className="font-medium text-primary underline-offset-2 hover:underline" to={`/explore/${ws}/settings/requests`}>
              Access requests
            </Link>{" "}
            lets you ask for it.
          </p>
        </div>
      );
    } else {
      body = <p className="text-sm text-destructive">{errorText(q.error, "The chart data could not be loaded.")}</p>;
    }
  } else if (blocked) {
    body = <p className="text-sm text-muted-foreground">Set the required filters to load this card</p>;
  } else if (q.isLoading) {
    body = <p className="text-sm text-muted-foreground">Loading…</p>;
  } else if (!info) {
    body = <p className="text-sm text-muted-foreground">{SHEET_CHART_NO_INFO_TEXT}</p>;
  } else {
    body = (
      <ChartErrorBoundary resetKey={`${card.id}:${info.viz_type}:${columns.length}:${rows.length}`}>
        <ChartRenderer vizType={info.viz_type as VizType} params={titledParams} columns={columns} rows={rows} gridCols={card.size_x} />
      </ChartErrorBoundary>
    );
  }

  return (
    <div className="group relative flex h-full flex-col" data-card-type="sheet_chart">
      <div className="dash-nodrag absolute right-1 top-1 z-10 flex items-center gap-0.5 opacity-0 transition-opacity focus-within:opacity-100 group-hover:opacity-100">
        {canExport && (
          <ChartExportMenu title={title} columns={columns} rows={rows}
            columnSettings={shellSettings(params).columnSettings} containerRef={chartRef} />
        )}
        <DropdownMenu>
          <DropdownMenuTrigger asChild>
            <Button size="sm" variant="ghost" aria-label="Card menu"><MoreHorizontal className="h-4 w-4" /></Button>
          </DropdownMenuTrigger>
          <DropdownMenuContent align="end">
            {sheetHref !== undefined && (
              <DropdownMenuItem asChild>
                <Link to={sheetHref}>Open in Sheets</Link>
              </DropdownMenuItem>
            )}
            <DropdownMenuSeparator />
            <DropdownMenuLabel className="font-normal text-muted-foreground">{NOT_LINKED_TEXT}</DropdownMenuLabel>
          </DropdownMenuContent>
        </DropdownMenu>
      </div>
      {(title !== "" || info) && titleOverride !== "" && (
        <div className="min-w-0 px-3 pb-1 pr-20 pt-2">
          {title !== "" && <h3 className="truncate text-sm font-semibold text-foreground">{title}</h3>}
          {info && (
            <p className="flex min-w-0 items-center gap-1 text-xs text-muted-foreground">
              {workbookName !== "" && (
                <>
                  <Table2 aria-hidden className="h-3 w-3 shrink-0" />
                  <span className="truncate">{workbookName}</span>
                </>
              )}
              {sheetHref !== undefined && (
                <>
                  {workbookName !== "" && <span aria-hidden>·</span>}
                  <Link className="shrink-0 font-medium text-primary underline-offset-2 hover:underline" to={sheetHref}>Open in Sheets</Link>
                </>
              )}
            </p>
          )}
        </div>
      )}
      <div ref={chartRef} className="min-h-0 flex-1 overflow-auto px-2 pb-2">{body}</div>
    </div>
  );
}
