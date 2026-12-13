import { Link, useParams } from "react-router-dom";
import { useQueries } from "@tanstack/react-query";
import { Skeleton } from "@/components/ui/skeleton";
import { dbtListEnvironments, dbtListPipelines, useDbtListProjects } from "@/api/generated/dbt/dbt";
import type { DbtPipelineSummary } from "@/api/generated/model";
import { ApiError } from "@/api/client";
import { envOfKind } from "./pipelines/pipelineModel";

type Card = { id: string; label: string; hint: string; to: string; pick: (s: DbtPipelineSummary) => number };

const CARDS: Card[] = [
  { id: "failing", label: "Pipelines failing", hint: "Last run in production failed", to: "pipelines", pick: (s) => s.failing },
  { id: "missing", label: "Partitions missing", hint: "Last 7 days, production", to: "pipelines", pick: (s) => s.missing_partitions_7d },
  { id: "backfills", label: "Backfills running", hint: "Production", to: "runs", pick: (s) => s.backfills_running },
];

/**
 * The pipeline cards on Home (UX §2.2 screen 10): from the `summary` of each project's pipeline list.
 * Without a pipeline endpoint on the server (501) or without access, the cards say so and Home goes on.
 */
export function HomeHealth() {
  const ws = useParams().workspace!;
  const projectsQ = useDbtListProjects(ws, { query: { retry: false } });
  const projects = projectsQ.data?.status === 200 ? projectsQ.data.data : [];
  const lists = useQueries({
    queries: projects.map((p) => ({
      queryKey: ["dbt", ws, "pipelines", p.id, "summary"],
      retry: false,
      queryFn: async () => {
        // `env` is an environment id. A reader who cannot list environments gets none: the server then answers for production.
        const e = await dbtListEnvironments(ws, p.id).catch(() => null);
        const prod = e?.status === 200 ? envOfKind(e.data, "production") : undefined;
        const r = await dbtListPipelines(ws, p.id, { ...(prod ? { env: prod.id } : {}), limit: 1 });
        if (r.status !== 200) throw new ApiError(r.status, "Could not load pipelines.");
        return r.data.summary;
      },
    })),
  });
  const loading = projectsQ.isLoading || lists.some((l) => l.isLoading);
  const ok = lists.flatMap((l) => (l.data ? [l.data] : []));
  const failedCount = lists.filter((l) => l.isError).length;
  const unavailable = !loading && (projectsQ.isError || (projects.length > 0 && ok.length === 0));
  if (!loading && !projectsQ.isError && projects.length === 0) return null;

  return (
    <section aria-label="Pipelines" className="mb-4" data-testid="home-health">
      <ul className="grid gap-3 sm:grid-cols-3">
        {CARDS.map((c) => {
          const value = ok.reduce((n, s) => n + c.pick(s), 0);
          return (
            <li key={c.id} className="rounded-lg border bg-card p-4" data-testid={`card-${c.id}`}>
              <Link to={`/explore/${ws}/dbt/${c.to}`} className="text-sm font-medium underline-offset-2 hover:underline">
                {c.label}
              </Link>
              {loading ? (
                <Skeleton className="mt-2 h-8 w-12" />
              ) : unavailable ? (
                <p className="mt-2 text-sm text-muted-foreground" data-testid={`card-${c.id}-unavailable`}>Not available</p>
              ) : (
                <p className="mt-1 text-2xl font-semibold tabular-nums" data-testid={`card-${c.id}-value`}>
                  {value}
                </p>
              )}
              <p className="text-xs text-muted-foreground">{c.hint}</p>
            </li>
          );
        })}
      </ul>
      {failedCount > 0 && !unavailable ? (
        <p className="mt-1 text-xs text-muted-foreground" data-testid="health-partial">
          {failedCount} project{failedCount > 1 ? "s" : ""} could not be counted.
        </p>
      ) : null}
    </section>
  );
}
