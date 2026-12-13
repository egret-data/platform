import { isNetworkError, NETWORK_ERROR_TEXT } from "@/lib/errorText";
import { useEffect } from "react";
import { Link, useParams, useSearchParams } from "react-router-dom";
import { useQuery } from "@tanstack/react-query";
import { ChevronLeft, ChevronRight } from "lucide-react";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";
import { StatusBadge } from "@/components/ui/status-badge";
import { ListPageShell } from "@/components/explore/ListPageShell";
import { EmptyState } from "@/components/explore/EmptyState";
import { dbtProjectHealth } from "@/api/generated/dbt/dbt";
import type { DbtProjectHealth } from "@/api/generated/model";
import { ApiError } from "@/api/client";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { Forbidden, isForbidden, refusalReason } from "@/routes/Forbidden";
import { dbtErrorKind } from "@/components/dbt/dbtErrors";
import { ProjectPicker } from "@/routes/dbt/deploy/useProjectScope";
import { EnvPicker, useEnvScope } from "@/routes/dbt/observability/useEnvScope";
import { HealthCards, useHealthSummary } from "@/routes/dbt/observability/HealthCards";
import { FailuresRegion, FreshnessRegion, PartitionsRegion, Region, SlowestRegion } from "@/routes/dbt/observability/HealthSections";
import { PROJECT_HEALTH_VIEW, isDay, shiftDay } from "@/routes/dbt/observability/obsModel";
import { HeartPulse } from "lucide-react";

const SECTIONS = ["failures", "freshness", "partitions", "slowest"] as const;

function RegionSkeleton() {
  return (
    <div className="space-y-4" data-testid="health-loading">
      {SECTIONS.map((s) => (
        <div key={s} className="rounded-lg border bg-card p-4">
          <Skeleton className="h-5 w-40" />
          <Skeleton className="mt-3 h-16 w-full" />
        </div>
      ))}
    </div>
  );
}

/** Health (`dbt/health`): the morning check. What broke, is the data fresh, which partitions are missing, which models got slow. */
export default function HealthPage() {
  const ws = useParams().workspace!;
  const [params, setParams] = useSearchParams();
  const { projects, project, setProject, env, environments, setEnv, envLoading, isLoading: projectsLoading, isError: projectsError, error: projectsErr } = useEnvScope(ws);
  const can = useWorkspacePermission();
  const dayParam = params.get("day");
  const section = SECTIONS.find((s) => s === params.get("section"));
  const day = isDay(dayParam) ? dayParam : undefined;

  const summary = useHealthSummary(ws, day);
  const health = useQuery({
    queryKey: ["dbt", ws, project?.id, "health", env?.id ?? "default", day ?? "today"],
    enabled: !!project && !envLoading,
    retry: false,
    refetchInterval: 60_000,
    queryFn: async (): Promise<DbtProjectHealth> => {
      const r = await dbtProjectHealth(ws, project!.id, { ...(env ? { env: env.id } : {}), ...(day ? { day } : {}) });
      if (r.status !== 200) throw new ApiError(r.status, "Could not load health.");
      return r.data;
    },
  });
  const h = health.data;

  useEffect(() => {
    if (!section || !h) return;
    document.getElementById(`health-${section}`)?.scrollIntoView({ block: "start" });
  }, [section, h]);

  const setDay = (d: string | null) =>
    setParams(
      (prev) => {
        const next = new URLSearchParams(prev);
        if (d) next.set("day", d);
        else next.delete("day");
        return next;
      },
      { replace: true },
    );

  if (projectsError && isForbidden(projectsErr)) return <Forbidden reason={refusalReason(projectsErr, "You need the dbt:read permission to see health.")} />;
  if (summary.isError && isForbidden(summary.error) && health.isError && isForbidden(health.error)) {
    return <Forbidden reason={refusalReason(health.error, "You need the dbt:read and dbt:run:read permissions to see health.")} />;
  }

  const shownDay = h?.day ?? day;
  const past = !!day && !!h && day !== h.day ? false : !!day;
  const notImplemented = (e: unknown) => dbtErrorKind(e) === "not_implemented";

  return (
    <ListPageShell
      title="Health"
      description="What broke today, whether the data is fresh, which partitions are missing, and which models got slow."
      toolbar={
        <div className="flex flex-wrap items-center gap-3">
          <ProjectPicker projects={projects} value={project?.id} onChange={setProject} />
          <EnvPicker environments={environments} value={env?.id} onChange={setEnv} />
          <div className="flex items-center gap-1" role="group" aria-label="Day">
            <Button size="icon" variant="outline" aria-label="Previous day" disabled={!shownDay} onClick={() => shownDay && setDay(shiftDay(shownDay, -1))}>
              <ChevronLeft aria-hidden />
            </Button>
            <span className="min-w-24 text-center text-sm tabular-nums" data-testid="health-day">
              {shownDay ?? "Today"}
            </span>
            <Button size="icon" variant="outline" aria-label="Next day" disabled={!day} onClick={() => day && setDay(shiftDay(day, 1))}>
              <ChevronRight aria-hidden />
            </Button>
          </div>
        </div>
      }
    >
      {past ? (
        <div className="mb-4 flex items-center justify-between rounded-lg border bg-muted/40 px-4 py-2 text-sm" data-testid="past-banner">
          <span>Viewing {day}</span>
          <Button size="sm" variant="outline" onClick={() => setDay(null)}>
            Today
          </Button>
        </div>
      ) : null}

      <div className="mb-4">
        <HealthCards
          summary={summary.data}
          isLoading={summary.isLoading}
          isError={summary.isError}
          onRetry={() => void summary.refetch()}
          errorText={notImplemented(summary.error) ? "The health summary is not available on this server yet." : isForbidden(summary.error) ? "You need the dbt:run:read permission to see the summary." : summary.error instanceof ApiError && summary.error.code === "day_invalid" ? "That day is not valid." : isNetworkError(summary.error) ? NETWORK_ERROR_TEXT : "Could not load the health summary."}
        />
        {summary.data && summary.data.projects.length > 1 ? (
          <ul className="mt-3 flex flex-wrap gap-2" aria-label="Projects" data-testid="project-health">
            {summary.data.projects.map((p) => {
              const v = PROJECT_HEALTH_VIEW[p.health];
              return (
                <li key={p.project_id}>
                  <button
                    type="button"
                    onClick={() => setProject(p.project_id)}
                    className="flex items-center gap-2 rounded-md border px-3 py-1.5 text-sm focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                  >
                    {p.name}
                    <StatusBadge tone={v.tone}>{v.label}</StatusBadge>
                  </button>
                </li>
              );
            })}
          </ul>
        ) : null}
      </div>

      {projectsLoading || envLoading || health.isLoading ? (
        <RegionSkeleton />
      ) : projectsError || !project ? (
        projectsError ? (
          <Alert variant="destructive">
            <AlertDescription>{(projectsErr as unknown as Error | null)?.message || "Could not load projects."}</AlertDescription>
          </Alert>
        ) : (
          <EmptyState icon={HeartPulse} variant="dashed" title="No dbt project yet" description="Health shows what runs in a project's environments." action={<Button asChild><Link to={`/explore/${ws}/dbt/new`}>Create a project</Link></Button>} />
        )
      ) : health.isError ? (
        <Alert variant="destructive" data-testid="health-error">
          <AlertDescription className="flex items-center justify-between gap-3">
            <span>
              {isForbidden(health.error) ? "You need the dbt:read and dbt:run:read permissions to see this project's health." : notImplemented(health.error) ? "Health is not available on this server yet." : (health.error as unknown as Error).message || "Could not load health."}
            </span>
            <Button size="sm" variant="outline" onClick={() => void health.refetch()}>
              Retry
            </Button>
          </AlertDescription>
        </Alert>
      ) : h && !h.release_id ? (
        <EmptyState
          icon={HeartPulse}
          variant="dashed"
          title={`No release in ${h.env.name} yet`}
          description="Health appears after a release runs in an environment."
          action={
            <Button asChild>
              <Link to={`/explore/${ws}/dbt/deploy`}>Open Deploy</Link>
            </Button>
          }
        />
      ) : h ? (
        <div className="space-y-4">
          {h.truncated_by_retention ? (
            <Alert>
              <AlertDescription>This day is older than the history kept, so the lists are empty.</AlertDescription>
            </Alert>
          ) : null}
          <Region id="failures" title="What broke" hint={`${h.totals.runs} runs · ${h.totals.failed_runs} failed · times in ${h.timezone}`} open={!section || section === "failures"}>
            <FailuresRegion ws={ws} projectId={project.id} envId={env?.id} day={h.day} health={h} />
          </Region>
          <Region id="freshness" title="Is data fresh" hint="Policies are written in code and read here." open={!section || section === "freshness"}>
            <FreshnessRegion ws={ws} projectId={project.id} envId={env?.id} health={h} canCheck={can("dbt:job:run")} />
          </Region>
          <Region id="partitions" title="Partitions and runs" hint="Last 7 days." open={!section || section === "partitions"}>
            <PartitionsRegion rows={h.partitions} />
          </Region>
          <Region id="slowest" title="Slowest models" hint="Build time today against the 14-day median." open={!section || section === "slowest"}>
            <SlowestRegion rows={h.slowest} />
          </Region>
        </div>
      ) : null}
    </ListPageShell>
  );
}
