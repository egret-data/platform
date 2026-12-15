import { useParams } from "react-router-dom";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { StatusBadge } from "@/components/ui/status-badge";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { ScrollX } from "@/components/ui/scroll-cue";
import { useDbtChangeRequestPlan, useDbtGetDataDiff, useDbtGetProject } from "@/api/generated/dbt/dbt";
import { dataDiffPlanLine } from "@/routes/dbt/changes/dataDiff";
import type { DbtPlanDto } from "@/api/generated/model";
import { dbtErrorKind, dbtErrorMessage } from "@/components/dbt/dbtErrors";
import { supportsDataDiff } from "@/components/dbt/engineSupport";
import type { DbtCiState } from "@/api/generated/model";
import { Button } from "@/components/ui/button";

const Stat = ({ label, value, testId }: { label: string; value: number; testId: string }) => (
  <div className="rounded-md border px-3 py-2">
    <dd className="text-xl font-semibold tabular-nums" data-testid={testId}>
      {value}
    </dd>
    <dt className="text-xs text-muted-foreground">{label}</dt>
  </div>
);

/** What the change does to the warehouse: models added, changed or removed, what breaks, and who is downstream. */
/** One line from the data diff, only when data diff ran (the plan carries a summary). */
function PlanDataDiff({ plan }: { plan: DbtPlanDto }) {
  const sum = plan.data_diff_summary;
  const { workspace: ws = "", projectId = "", n = "" } = useParams();
  const projectQ = useDbtGetProject(ws, projectId, { query: { retry: false } });
  const project = projectQ.data?.status === 200 ? projectQ.data.data : undefined;
  const supported = supportsDataDiff(project?.capabilities);
  // The summary has no per-model warnings, so the "removed rows" part comes from the diff itself.
  const q = useDbtGetDataDiff(ws, projectId, Number(n), { run: sum?.ci_run_id }, { query: { enabled: supported && !!sum && sum.changed > 0, retry: false } });
  if (!sum || !supported) return null;
  const d = q.data?.status === 200 ? q.data.data : null;
  const text = d ? dataDiffPlanLine(d) : `Data diff: ${sum.changed} ${sum.changed === 1 ? "model" : "models"} changed`;
  return (
    <p className="text-sm" data-testid="plan-data-diff">
      {text}
    </p>
  );
}

export function PlanView({ plan }: { plan: DbtPlanDto }) {
  const s = plan.summary;
  // The cost estimate is not produced yet (always null); the section appears only once it has content.
  const cost = plan.cost_estimate;
  const hasCost = cost !== null && cost !== undefined;
  return (
    <div className="space-y-6">
      <dl className="grid grid-cols-2 gap-3 sm:grid-cols-4">
        <Stat label="Added" value={s.added} testId="plan-added" />
        <Stat label="Modified" value={s.modified} testId="plan-modified" />
        <Stat label="Removed" value={s.removed} testId="plan-removed" />
        <Stat label="Models to rebuild" value={s.rebuild_total} testId="plan-rebuild" />
        <Stat label="Breaking changes" value={s.breaking} testId="plan-breaking" />
        <Stat label="Could not tell if breaking" value={s.unknown_breaking} testId="plan-unknown" />
        <Stat label="Downstream models" value={s.downstream_total} testId="plan-downstream" />
        <Stat label="Exposures affected" value={s.exposures_affected} testId="plan-exposures" />
      </dl>
      {plan.baseline ? (
        <p className="text-sm text-muted-foreground">Compared with release {plan.baseline.release_label}.</p>
      ) : (
        <p className="text-sm text-muted-foreground">There is no release to compare with, so every model counts as new.</p>
      )}

      <PlanDataDiff plan={plan} />

      <section aria-labelledby="plan-models" className="space-y-2">
        <h3 id="plan-models" className="text-sm font-semibold">
          Models
        </h3>
        {plan.models.length === 0 ? (
          <p className="text-sm text-muted-foreground">No model changes.</p>
        ) : (
          <ScrollX>
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead>Model</TableHead>
                  <TableHead>Change</TableHead>
                  <TableHead>Breaking</TableHead>
                  <TableHead>Why</TableHead>
                  <TableHead className="text-right">Downstream</TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {plan.models.map((m) => (
                  <TableRow key={m.unique_id}>
                    <TableCell className="font-mono text-xs">{m.name}</TableCell>
                    <TableCell className="capitalize">{m.change}</TableCell>
                    <TableCell>
                      {m.breaking === "yes" ? <StatusBadge tone="destructive">Breaking</StatusBadge> : m.breaking === "unknown" ? <StatusBadge tone="highlight">Unknown</StatusBadge> : <span className="text-muted-foreground">No</span>}
                    </TableCell>
                    <TableCell className="whitespace-normal text-sm text-muted-foreground">{m.reasons.join("; ") || "—"}</TableCell>
                    <TableCell className="text-right tabular-nums">{m.downstream_count}</TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          </ScrollX>
        )}
      </section>

      {plan.downstream.length > 0 ? (
        <section aria-labelledby="plan-down" className="space-y-2">
          <h3 id="plan-down" className="text-sm font-semibold">
            Downstream models
          </h3>
          <ul className="flex flex-wrap gap-2">
            {plan.downstream.map((d) => (
              <li key={d.unique_id}>
                <Badge variant="outline" title={`via ${d.via}`} className="font-mono">
                  {d.name}
                </Badge>
              </li>
            ))}
          </ul>
        </section>
      ) : null}

      {plan.exposures.length > 0 ? (
        <section aria-labelledby="plan-exp" className="space-y-2">
          <h3 id="plan-exp" className="text-sm font-semibold">
            Exposures
          </h3>
          <ul className="space-y-1 text-sm">
            {plan.exposures.map((x) => (
              <li key={x.name}>
                <span className="font-medium">{x.name}</span> <span className="text-muted-foreground">({x.type}{x.owner ? `, owned by ${x.owner}` : ""}) via {x.via}</span>
              </li>
            ))}
          </ul>
        </section>
      ) : null}

      {hasCost ? (
        <section aria-labelledby="plan-cost" className="space-y-2" data-testid="plan-cost">
          <h3 id="plan-cost" className="text-sm font-semibold">
            Cost estimate
          </h3>
          <pre className="rounded-md border bg-muted/40 p-3 font-mono text-xs">{JSON.stringify(cost, null, 2)}</pre>
        </section>
      ) : null}
    </div>
  );
}

/** CI ended without producing a plan: it failed, could not run or was cancelled. */
const CI_ENDED_WITHOUT_PLAN: DbtCiState[] = ["failed", "errored", "cancelled"];

export function PlanPanel({ ws, projectId, n, ciState, onOpenChecks }: { ws: string; projectId: string; n: number; ciState?: DbtCiState; onOpenChecks?: () => void }) {
  const q = useDbtChangeRequestPlan(ws, projectId, n, { query: { retry: false } });
  if (q.isLoading) return <p className="text-sm text-muted-foreground">Loading the plan…</p>;
  if (q.isError || q.data?.status !== 200) {
    if (dbtErrorKind(q.error) === "plan_not_ready" && ciState && CI_ENDED_WITHOUT_PLAN.includes(ciState)) {
      const text = ciState === "failed" ? "CI failed, so there is no plan yet. Fix the errors, then re-run the checks." : ciState === "errored" ? "CI could not run, so there is no plan yet. Open the checks to see why, then re-run them." : "CI was cancelled, so there is no plan yet. Re-run the checks.";
      return (
        <Alert role="status" data-testid="plan-ci-ended">
          <AlertDescription className="flex flex-wrap items-center justify-between gap-2">
            <span>{text}</span>
            {onOpenChecks ? (
              <Button variant="outline" size="sm" onClick={onOpenChecks}>
                Open checks
              </Button>
            ) : null}
          </AlertDescription>
        </Alert>
      );
    }
    return (
      <Alert role="status">
        <AlertDescription>{dbtErrorMessage(q.error, "Could not load the plan.")}</AlertDescription>
      </Alert>
    );
  }
  return <PlanView plan={q.data.data} />;
}
