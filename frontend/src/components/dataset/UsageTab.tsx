import { useMemo } from "react";
import { Link } from "react-router-dom";
import { BarChart3, ExternalLink, LayoutDashboard } from "lucide-react";
import { Skeleton } from "@/components/ui/skeleton";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { EmptyState } from "@/components/explore/EmptyState";
import { useDatasetDashboardUsage, useDatasetUsage } from "@/api/datasets";
import { ChartTypeIcon } from "@/components/dataset/ChartList";

interface Props {
  ws: string;
  datasetId: string;
}

// Lists the charts built on this dataset and the dashboards that contain them — the "where is
// this used?" view (Superset's Charts tab / Metabase's usage panel). Read-only.
export function UsageTab({ ws, datasetId }: Props) {
  const { data, isLoading, isError, error } = useDatasetUsage(ws, datasetId);
  const chartIds = useMemo(() => (data ?? []).map((c) => c.id), [data]);
  const dashboardUsage = useDatasetDashboardUsage(ws, chartIds);

  if (isLoading) {
    return <div className="space-y-2">{[0, 1, 2].map((i) => <Skeleton key={i} className="h-10 w-full" />)}</div>;
  }
  if (isError) {
    return (
      <Alert variant="destructive">
        <AlertDescription>{(error as Error)?.message ?? "Failed to load usage."}</AlertDescription>
      </Alert>
    );
  }

  const charts = data ?? [];

  return (
    <div className="space-y-6">
      <section>
        <h3 className="mb-2 text-sm font-medium">Charts</h3>
        {charts.length === 0 ? (
          <EmptyState
            variant="dashed"
            icon={BarChart3}
            title="No charts use this dataset yet."
            action={
              <Button asChild size="sm" variant="outline">
                <Link to={`/explore/${ws}/charts/new?dataset=${datasetId}`}>Create a chart</Link>
              </Button>
            }
          />
        ) : (
          <>
            <p className="mb-3 text-xs text-muted-foreground">
              {charts.length} chart{charts.length === 1 ? "" : "s"} built on this dataset
            </p>
            <ul className="divide-y rounded-md border">
              {charts.map((c) => (
                <li key={c.id}>
                  <Link
                    to={`/explore/${ws}/charts/${c.id}`}
                    className="flex items-center gap-2 px-3 py-2.5 text-sm hover:bg-accent/40"
                  >
                    <ChartTypeIcon vizType={c.viz_type} className="h-4 w-4 shrink-0 text-muted-foreground" />
                    <span className="min-w-0 flex-1 truncate">{c.name}</span>
                    <ExternalLink className="h-3.5 w-3.5 shrink-0 text-muted-foreground" />
                  </Link>
                </li>
              ))}
            </ul>
          </>
        )}
      </section>

      <section>
        <h3 className="mb-2 text-sm font-medium">Dashboards</h3>
        {dashboardUsage.isLoading ? (
          <div className="space-y-2">{[0, 1].map((i) => <Skeleton key={i} className="h-10 w-full" />)}</div>
        ) : dashboardUsage.isError ? (
          <p className="text-xs text-muted-foreground">Dashboards could not be loaded.</p>
        ) : dashboardUsage.dashboards.length === 0 ? (
          <EmptyState variant="dashed" icon={LayoutDashboard} title="No dashboards use this dataset yet." />
        ) : (
          <>
            <p className="mb-3 text-xs text-muted-foreground">
              {dashboardUsage.dashboards.length} dashboard{dashboardUsage.dashboards.length === 1 ? " uses" : "s use"} this dataset
            </p>
            <ul className="divide-y rounded-md border">
              {dashboardUsage.dashboards.map((d) => (
                <li key={d.id}>
                  <Link
                    to={`/explore/${ws}/dashboards/${d.id}`}
                    className="flex items-center gap-2 px-3 py-2.5 text-sm hover:bg-accent/40"
                  >
                    <LayoutDashboard className="h-4 w-4 shrink-0 text-muted-foreground" />
                    <span className="min-w-0 flex-1 truncate">{d.name}</span>
                    <ExternalLink className="h-3.5 w-3.5 shrink-0 text-muted-foreground" />
                  </Link>
                </li>
              ))}
            </ul>
          </>
        )}
      </section>
    </div>
  );
}
