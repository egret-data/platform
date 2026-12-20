import { useMemo } from "react";
import { useLocation, useParams } from "react-router-dom";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { StatusBadge, type StatusTone } from "@/components/ui/status-badge";
import { DetailHeader } from "@/components/layout/DetailHeader";
import { PageContainer } from "@/components/layout/PageContainer";
import { ListSkeleton } from "@/components/explore/ListSkeleton";
import { buildResults, isBadStatus } from "@/components/dbt/artifactModels";
import { Forbidden, isForbidden, refusalReason } from "@/routes/Forbidden";
import { useRunArtifact } from "@/routes/dbt/useRunArtifact";

const tone = (s: string): StatusTone => (isBadStatus(s) ? (s.toLowerCase() === "warn" ? "highlight" : "destructive") : s.toLowerCase() === "skipped" ? "neutral" : "success");

/** `run_results.json` of a run as a table: one row per model, test or seed, failures first. */
export default function RunResultsPage() {
  const { workspace: ws = "", projectId = "", runId = "" } = useParams();
  const q = useRunArtifact(ws, projectId, runId, "run_results.json");
  const { rows, seconds } = useMemo(() => buildResults(q.data), [q.data]);
  const counts = useMemo(() => {
    const m = new Map<string, number>();
    for (const r of rows) m.set(r.status, (m.get(r.status) ?? 0) + 1);
    return [...m.entries()];
  }, [rows]);
  return (
    <PageContainer>
      <DetailHeader
        back={{ to: useLocation().pathname.replace(/\/results$/, ""), label: "Run" }}
        title="Run results"
        description={<span className="font-mono text-xs">Run {runId.slice(0, 8)}{seconds !== null ? ` · ${seconds.toFixed(1)}s` : ""}</span>}
      />
      {q.isError && isForbidden(q.error) ? (
        <Forbidden
          reason={refusalReason(q.error, "You need the dbt:run:read permission to see this run's results.")}
        />
      ) : q.isLoading ? (
        <ListSkeleton rows={6} cols={4} />
      ) : q.isError ? (
        <Alert variant="destructive">
          <AlertDescription>This run has no run_results.json to show.</AlertDescription>
        </Alert>
      ) : (
        <>
          <p className="mb-3 flex flex-wrap gap-3 text-sm text-muted-foreground">
            {counts.map(([s, n]) => (
              <span key={s}>
                {n} {s}
              </span>
            ))}
          </p>
          <div className="overflow-x-auto rounded-md border">
            <table className="w-full text-sm">
              <thead className="text-left text-xs text-muted-foreground">
                <tr>
                  <th className="px-3 py-1.5 font-medium">Node</th>
                  <th className="px-3 py-1.5 font-medium">Status</th>
                  <th className="px-3 py-1.5 text-right font-medium">Time</th>
                  <th className="px-3 py-1.5 text-right font-medium">Rows</th>
                  <th className="px-3 py-1.5 font-medium">Message</th>
                </tr>
              </thead>
              <tbody>
                {rows.map((r) => (
                  <tr key={r.id} className="border-t align-top">
                    <td className="break-all px-3 py-1.5 font-mono text-xs" title={r.id}>{r.id.split(".").slice(2).join(".") || r.id}</td>
                    <td className="px-3 py-1.5"><StatusBadge tone={tone(r.status)}>{r.status}</StatusBadge></td>
                    <td className="whitespace-nowrap px-3 py-1.5 text-right">{r.seconds === null ? "—" : `${r.seconds.toFixed(2)}s`}</td>
                    <td className="px-3 py-1.5 text-right">{r.rows === null ? "—" : r.rows}</td>
                    <td className="px-3 py-1.5">{r.message || <span className="text-muted-foreground">—</span>}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </>
      )}
    </PageContainer>
  );
}
