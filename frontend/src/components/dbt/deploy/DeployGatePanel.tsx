import { useEffect } from "react";
import { AlertTriangle, CheckCircle2 } from "lucide-react";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";
import { useDbtGetDeployGate } from "@/api/generated/dbt/dbt";
import type { DbtDeployGate, DbtDeployGateKind } from "@/api/generated/model";
import { dbtErrorKind, dbtErrorMessage } from "@/components/dbt/dbtErrors";
import { GateRequirementRow } from "@/components/dbt/review/GateRequirementRow";
import { Forbidden } from "@/routes/Forbidden";

/** More than this many partitions in production always needs one approval (server rule `BACKFILL_APPROVAL_ABOVE`). */
export const BACKFILL_APPROVAL_ABOVE = 1;

/**
 * What would happen if this release were deployed to this environment now: the same rule list as the merge
 * gate, read from `GET …/releases/{release}/deploy-gate`. `onGate` hands the result up so the dialog can
 * switch its button; the server applies the same rules again when the deployment is requested.
 */
export function DeployGatePanel({
  ws,
  projectId,
  releaseId,
  envId,
  kind,
  partitions,
  onGate,
}: {
  ws: string;
  projectId: string;
  releaseId: string;
  envId: string;
  kind: DbtDeployGateKind;
  partitions?: number | null;
  onGate?: (g: DbtDeployGate | undefined) => void;
}) {
  const q = useDbtGetDeployGate(ws, projectId, releaseId, { environment: envId, kind, ...(partitions != null && partitions > 0 ? { partitions } : {}) }, { query: { retry: false } });
  const gate = q.data?.status === 200 ? q.data.data : undefined;
  useEffect(() => {
    onGate?.(gate);
  }, [gate, onGate]);

  if (q.isLoading) {
    return (
      <div aria-busy="true" className="space-y-2 rounded-lg border p-4" data-testid="deploy-gate-loading">
        <Skeleton className="h-4 w-2/3" />
        <Skeleton className="h-4 w-full" />
      </div>
    );
  }
  if (q.isError || !gate) {
    if (dbtErrorKind(q.error) === "forbidden") {
      return <Forbidden level="section" reason="You need the dbt:release:read permission to see what a deployment needs." />;
    }
    return (
      <Alert variant="destructive" data-testid="deploy-gate-error">
        <AlertDescription className="flex flex-wrap items-center justify-between gap-2">
          <span>{dbtErrorMessage(q.error, "Could not check the deploy rules.")}</span>
          <Button type="button" size="sm" variant="outline" onClick={() => void q.refetch()}>
            Try again
          </Button>
        </AlertDescription>
      </Alert>
    );
  }
  const ok = gate.can_deploy;
  return (
    <section aria-label="Deploy rules" className="rounded-lg border" data-testid="deploy-gate">
      <p className="flex items-start gap-2 border-b p-3 text-sm font-medium" data-testid="deploy-gate-headline">
        {ok ? <CheckCircle2 className="mt-0.5 h-4 w-4 shrink-0 text-success" aria-hidden /> : <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0 text-highlight" aria-hidden />}
        <span className="min-w-0 break-words">{ok ? (kind === "rollback" ? "Ready to roll back" : "Ready to deploy") : (gate.viewer.why_not ?? gate.next_step?.text ?? "Not ready to deploy")}</span>
      </p>
      <ul className="max-h-64 divide-y overflow-y-auto" aria-label="Deploy rules">
        {gate.requirements
          .filter((r) => r.status !== "skipped")
          .map((r) => (
            <GateRequirementRow key={r.id} r={r} hideFixText />
          ))}
      </ul>
    </section>
  );
}
