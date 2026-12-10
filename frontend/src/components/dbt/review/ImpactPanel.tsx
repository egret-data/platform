import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { StatusBadge } from "@/components/ui/status-badge";
import type { StatusTone } from "@/components/ui/status-badge";
import { ListSkeleton } from "@/components/explore/ListSkeleton";
import { useDbtGetManifestDiff } from "@/api/generated/dbt/dbt";
import type { DbtManifestModelDiff, DbtPlanChange, DbtValueChange } from "@/api/generated/model";
import { dbtErrorKind, dbtErrorMessage } from "@/components/dbt/dbtErrors";
import { Forbidden } from "@/routes/Forbidden";

const CHANGE_LABEL: Record<DbtPlanChange, string> = { added: "Added", modified: "Modified", removed: "Removed" };
const CHANGE_TONE: Record<DbtPlanChange, StatusTone> = { added: "success", modified: "primary", removed: "destructive" };

const valueLine = (label: string, v: DbtValueChange | null | undefined) => (v ? `${label}: ${v.before ?? "none"} → ${v.after ?? "none"}` : null);

/** What changed in one model, in short lines; nothing is listed that did not change. */
export function modelFacts(m: DbtManifestModelDiff): string[] {
  const out: (string | null)[] = [
    m.columns_added.length ? `Columns added: ${m.columns_added.join(", ")}` : null,
    m.columns_removed.length ? `Columns removed: ${m.columns_removed.join(", ")}` : null,
    m.columns_changed.length ? `Columns changed: ${m.columns_changed.join(", ")}` : null,
    valueLine("Materialization", m.materialization),
    valueLine("Grain", m.grain),
    valueLine("Unique key", m.unique_key),
    valueLine("Access", m.access),
    m.contract_changed ? "Contract changed" : null,
    m.checksum_changed && m.change === "modified" ? "Code changed" : null,
  ];
  return out.filter((x): x is string => x !== null);
}

/** The dbt-level difference between this branch and the baseline release, from the manifest. */
export function ImpactPanel({ ws, projectId, n }: { ws: string; projectId: string; n: number }) {
  const q = useDbtGetManifestDiff(ws, projectId, n, { query: { retry: false } });
  if (q.isLoading) return <ListSkeleton rows={4} cols={2} />;
  const d = q.data?.status === 200 ? q.data.data : undefined;
  if (q.isError || !d) {
    const kind = dbtErrorKind(q.error);
    if (kind === "forbidden") return <Forbidden level="section" reason="You need the dbt:cr:read permission to see the impact of a change request." />;
    if (kind === "plan_not_ready") {
      return (
        <p className="text-sm text-muted-foreground" data-testid="impact-not-ready">
          The impact is not ready. CI has not parsed this commit yet; it appears when the checks finish.
        </p>
      );
    }
    return (
      <Alert variant="destructive">
        <AlertDescription className="flex flex-wrap items-center justify-between gap-2">
          <span>{dbtErrorMessage(q.error, "Could not load the impact.")}</span>
          <Button size="sm" variant="outline" onClick={() => void q.refetch()}>
            Try again
          </Button>
        </AlertDescription>
      </Alert>
    );
  }
  if (d.models.length === 0 && d.sources_added.length === 0 && d.sources_removed.length === 0) {
    return <p className="text-sm text-muted-foreground" data-testid="impact-empty">No models or sources changed compared with {d.baseline ? `release ${d.baseline.release_label}` : "the base branch"}.</p>;
  }
  return (
    <div className="space-y-4" data-testid="impact-panel">
      <p className="text-sm text-muted-foreground">Compared with {d.baseline ? <>release <span className="font-mono text-xs">{d.baseline.release_label}</span></> : "the base branch"}.</p>
      <ul className="divide-y rounded-md border" aria-label="Changed models">
        {d.models.map((m) => {
          const facts = modelFacts(m);
          return (
            <li key={m.unique_id} className="space-y-1 p-3" data-testid={`impact-${m.name}`}>
              <p className="flex flex-wrap items-center gap-2 text-sm font-medium">
                <span className="break-all font-mono text-xs">{m.name}</span>
                <StatusBadge tone={CHANGE_TONE[m.change]}>{CHANGE_LABEL[m.change]}</StatusBadge>
              </p>
              {facts.length > 0 ? (
                <ul className="space-y-0.5 text-sm text-muted-foreground">
                  {facts.map((f) => (
                    <li key={f} className="break-words">
                      {f}
                    </li>
                  ))}
                </ul>
              ) : null}
            </li>
          );
        })}
      </ul>
      {d.sources_added.length > 0 ? <p className="text-sm">Sources added: <span className="font-mono text-xs">{d.sources_added.join(", ")}</span></p> : null}
      {d.sources_removed.length > 0 ? <p className="text-sm">Sources removed: <span className="font-mono text-xs">{d.sources_removed.join(", ")}</span></p> : null}
    </div>
  );
}
