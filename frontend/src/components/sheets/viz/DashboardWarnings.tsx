import { queryOptions, useQuery } from "@tanstack/react-query";
import { useParams } from "react-router-dom";

import type { SheetTab, WorkbookDashboards } from "@/api/generated/model";
import { sheetsListWorkbookDashboards } from "@/api/generated/sheets/sheets";
import { dashboardWarnings } from "./linking";

/** The dashboards the viewer may read that show a chart of this workbook. They change elsewhere, so each question asks again. */
export const workbookDashboards = (ws: string, workbookId: string) =>
  queryOptions({
    queryKey: ["sheetsWorkbookDashboards", ws, workbookId],
    retry: false,
    staleTime: 0,
    gcTime: 0,
    queryFn: async () => (await sheetsListWorkbookDashboards(ws, workbookId)).data as WorkbookDashboards,
  });

/**
 * "Revenue chart is on 2 dashboards: Board A and Board B" for the charts in `going` (spec §8). Only dashboards the viewer may read are
 * listed. A lookup that fails says nothing: the delete is still asked for, without this line.
 */
export function DashboardWarnings({ workbookId, going }: { workbookId: string; going: readonly Pick<SheetTab, "key" | "name" | "kind">[] }) {
  const ws = useParams().workspace ?? "";
  const hasChart = going.some(t => t.kind === "chart");
  const lookup = useQuery({ ...workbookDashboards(ws, workbookId), enabled: hasChart && ws !== "" });
  const lines = lookup.data ? dashboardWarnings(lookup.data.items, going) : [];
  if (lines.length === 0) return null;
  return (
    <ul className="list-disc space-y-0.5 pl-5 text-foreground" aria-label="Dashboards">
      {lines.map(l => <li key={l}>{l}</li>)}
    </ul>
  );
}
