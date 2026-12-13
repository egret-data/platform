import { Button } from "@/components/ui/button";
import { Link, useParams } from "react-router-dom";
import { useQuery } from "@tanstack/react-query";
import { Skeleton } from "@/components/ui/skeleton";
import { dbtHealthSummary } from "@/api/generated/dbt/dbt";
import type { DbtHealthSummary } from "@/api/generated/model";
import { ApiError } from "@/api/client";
import { changeText, secondsText } from "@/routes/dbt/observability/obsModel";

export const summaryKey = (ws: string, day: string | undefined) => ["dbt", ws, "health-summary", day ?? "today"] as const;

/** The workspace summary of production, for Home and Health. A refusal is an error the caller shows in its own words. */
export function useHealthSummary(ws: string, day?: string) {
  return useQuery({
    queryKey: summaryKey(ws, day),
    retry: false,
    refetchInterval: 60_000,
    queryFn: async (): Promise<DbtHealthSummary> => {
      const r = await dbtHealthSummary(ws, { env_kind: "production", ...(day ? { day } : {}) });
      if (r.status !== 200) throw new ApiError(r.status, "Could not load the health summary.");
      return r.data;
    },
  });
}

type Tile = { id: string; label: string; value: string; hint: string; section: string; bad: boolean };

function tiles(s: DbtHealthSummary): Tile[] {
  const late = s.freshness.error + s.freshness.warn;
  return [
    { id: "pipelines", label: "Pipelines", value: `${s.pipelines.failing} failing`, hint: `of ${s.pipelines.total} in production`, section: "partitions", bad: s.pipelines.failing > 0 },
    { id: "tests", label: "Tests", value: `${s.tests.failing} failing`, hint: `${s.tests.warn} warning · ${s.tests.total} run today`, section: "failures", bad: s.tests.failing > 0 },
    { id: "freshness", label: "Freshness", value: `${late} late`, hint: `${s.freshness.error} error · ${s.freshness.warn} warn · ${s.freshness.configured} with a policy`, section: "freshness", bad: late > 0 },
    {
      id: "build",
      label: "Build time",
      value: s.build_time.change_pct === null || s.build_time.change_pct === undefined ? secondsText(s.build_time.today_s) : changeText(s.build_time.change_pct),
      hint: s.build_time.median_14d_s ? `today ${secondsText(s.build_time.today_s)} · 14-day median ${secondsText(s.build_time.median_14d_s)}` : `today ${secondsText(s.build_time.today_s)}`,
      section: "slowest",
      bad: (s.build_time.change_pct ?? 0) > 50,
    },
  ];
}

/** Four cards, one per morning question. Each opens Health at its own region. Loads and fails on its own. */
export function HealthCards({
  summary,
  isLoading,
  isError,
  errorText,
  onRetry,
  hide = [],
}: {
  summary: DbtHealthSummary | undefined;
  isLoading: boolean;
  isError: boolean;
  errorText?: string;
  onRetry?: () => void;
  /** Card ids to leave out, for a page that already shows them (Home has its own pipeline cards). */
  hide?: string[];
}) {
  const ws = useParams().workspace!;
  const to = (section: string) => `/explore/${ws}/dbt/health?section=${section}`;
  if (isLoading) {
    return (
      <ul className={`grid gap-3 sm:grid-cols-2 ${hide.length === 1 ? "lg:grid-cols-3" : "lg:grid-cols-4"}`} data-testid="health-cards-loading">
        {[0, 1, 2, 3].slice(hide.length).map((i) => (
          <li key={i} className="rounded-lg border bg-card p-4">
            <Skeleton className="h-4 w-20" />
            <Skeleton className="mt-2 h-8 w-24" />
          </li>
        ))}
      </ul>
    );
  }
  if (isError || !summary) {
    return (
      <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border bg-card p-4 text-sm text-muted-foreground" data-testid="health-cards-error">
        <p>{errorText ?? "Health is not available right now."}</p>
        {onRetry ? (
          <Button variant="outline" size="sm" onClick={onRetry}>
            Retry
          </Button>
        ) : null}
      </div>
    );
  }
  if (summary.projects.length === 0) {
    return (
      <p className="rounded-lg border bg-card p-4 text-sm text-muted-foreground" data-testid="health-cards-empty">
        Health appears after a release runs in an environment.{" "}
        <Link to={`/explore/${ws}/dbt/deploy`} className="underline underline-offset-2">
          Open Deploy
        </Link>
      </p>
    );
  }
  const shown = tiles(summary).filter((t) => !hide.includes(t.id));
  return (
    <ul className={`grid gap-3 sm:grid-cols-2 ${shown.length === 3 ? "lg:grid-cols-3" : "lg:grid-cols-4"}`} data-testid="health-cards">
      {shown.map((t) => (
        <li key={t.id} className="rounded-lg border bg-card p-4" data-testid={`health-card-${t.id}`}>
          <Link to={to(t.section)} className="rounded-sm text-sm font-medium underline-offset-2 hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring">
            {t.label}
          </Link>
          <p className={`mt-1 text-2xl font-semibold tabular-nums ${t.bad ? "text-destructive" : ""}`} data-testid={`health-card-${t.id}-value`}>
            {t.value}
          </p>
          <p className="text-xs text-muted-foreground">{t.hint}</p>
        </li>
      ))}
    </ul>
  );
}
