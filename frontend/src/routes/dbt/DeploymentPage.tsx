import { useMemo, useState, type FormEvent } from "react";
import { useParams } from "react-router-dom";
import { useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";
import { AlertTriangle, CheckCircle2, Circle, Clock, Play, XCircle, type LucideIcon } from "lucide-react";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Label } from "@/components/ui/label";
import { StatusBadge } from "@/components/ui/status-badge";
import { Textarea } from "@/components/ui/textarea";
import { PageContainer } from "@/components/layout/PageContainer";
import { DetailHeader } from "@/components/layout/DetailHeader";
import { ConfirmActionDialog } from "@/components/explore/ConfirmActionDialog";
import { ListSkeleton } from "@/components/explore/ListSkeleton";
import { RelativeTime } from "@/components/explore/RelativeTime";
import {
  getDbtGetDeploymentQueryKey,
  getDbtListDeploymentsQueryKey,
  getDbtListEnvironmentsQueryKey,
  useDbtApproveDeployment,
  useDbtCancelDeployment,
  useDbtGetDeployment,
  useDbtListEnvironments,
  useDbtListReleases,
  useDbtRejectDeployment,
} from "@/api/generated/dbt/dbt";
import type { DbtDeploymentDetailDto } from "@/api/generated/model";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { Forbidden, isForbidden, refusalReason } from "@/routes/Forbidden";
import { dbtErrorKind, dbtErrorMessage } from "@/components/dbt/dbtErrors";
import {
  DEPLOYMENT_STATUS_LABEL,
  DEPLOYMENT_STATUS_TONE,
  canCancel,
  canDecide,
  isOpenDeployment,
  releaseLabel,
} from "@/routes/dbt/deploy/deployStatus";

type Step = { icon: LucideIcon; title: string; detail?: string; at?: string };

/** The deployment's story, oldest first: requested, each decision, started, then how it ended. */
export function timelineSteps(d: DbtDeploymentDetailDto): Step[] {
  const t = d.timeline;
  const steps: Step[] = [
    { icon: Clock, title: t.requested_by ? `Requested by ${t.requested_by.slice(0, 8)}` : "Requested", detail: d.note ?? undefined, at: t.requested_at },
  ];
  for (const a of t.approvals) {
    steps.push({
      icon: a.decision === "approve" ? CheckCircle2 : XCircle,
      title: `${a.decision === "approve" ? "Approved" : "Rejected"} by ${a.user.slice(0, 8)}`,
      detail: a.reason ?? undefined,
      at: a.at,
    });
  }
  if (d.status === "pending_approval") {
    const missing = Math.max(0, d.required_approvals - t.approvals.filter((a) => a.decision === "approve").length);
    steps.push({ icon: Circle, title: `Waiting for ${missing} more ${missing === 1 ? "approval" : "approvals"}` });
  }
  if (t.started_at) steps.push({ icon: Play, title: "Deploy started", at: t.started_at });
  if (t.finished_at) {
    steps.push({
      icon: d.status === "failed" ? AlertTriangle : CheckCircle2,
      title: d.status === "failed" ? "Deploy failed" : d.status === "cancelled" ? "Cancelled" : "Finished",
      detail: t.error ?? undefined,
      at: t.finished_at,
    });
  }
  return steps;
}

/** One deployment: status, the release move, the timeline, and Approve, Reject or Cancel for who may. */
export default function DeploymentPage() {
  const { workspace: ws = "", projectId = "", depId = "" } = useParams();
  const can = useWorkspacePermission();
  const canAct = can("dbt:deploy");
  const qc = useQueryClient();
  const query = useDbtGetDeployment(ws, projectId, depId, { query: { retry: false, refetchInterval: (q) => (q.state.data?.status === 200 && isOpenDeployment(q.state.data.data.status) ? 5000 : false) } });
  const envQuery = useDbtListEnvironments(ws, projectId, { query: { retry: false, enabled: can("dbt:environment:read") } });
  const relQuery = useDbtListReleases(ws, projectId, { limit: 50 }, { query: { retry: false } });
  const approve = useDbtApproveDeployment();
  const reject = useDbtRejectDeployment();
  const cancel = useDbtCancelDeployment();
  const [rejecting, setRejecting] = useState(false);
  const [cancelling, setCancelling] = useState(false);
  const [reason, setReason] = useState("");
  const [error, setError] = useState<string | null>(null);

  const dep = query.data?.status === 200 ? query.data.data : undefined;
  const envs = useMemo(() => (envQuery.data?.status === 200 ? envQuery.data.data : []), [envQuery.data]);
  const releases = useMemo(() => (relQuery.data?.status === 200 ? relQuery.data.data.items : []), [relQuery.data]);
  const back = { to: `/explore/${ws}/dbt/deploy?project=${projectId}`, label: "Deploy" };

  async function refresh() {
    await Promise.all([
      qc.invalidateQueries({ queryKey: getDbtGetDeploymentQueryKey(ws, projectId, depId) }),
      qc.invalidateQueries({ queryKey: getDbtListDeploymentsQueryKey(ws, projectId) }),
      qc.invalidateQueries({ queryKey: getDbtListEnvironmentsQueryKey(ws, projectId) }),
    ]);
  }

  async function run(action: () => Promise<unknown>, done: string, fallback: string) {
    setError(null);
    try {
      await action();
      await refresh();
      toast.success(done);
      return true;
    } catch (err) {
      setError(dbtErrorMessage(err, fallback));
      return false;
    }
  }

  const onReject = async (e: FormEvent) => {
    e.preventDefault();
    const ok = await run(() => reject.mutateAsync({ workspace: ws, id: projectId, dep: depId, data: { reason: reason.trim() } }), "Deployment rejected", "Could not reject the deployment.");
    if (ok) {
      setRejecting(false);
      setReason("");
    }
  };

  if (query.isError && isForbidden(query.error)) {
    return <Forbidden reason={refusalReason(query.error, "You need the dbt:release:read permission to see deployments.")} />;
  }
  if (query.isLoading) {
    return (
      <PageContainer>
        <ListSkeleton cols={3} />
      </PageContainer>
    );
  }
  if (query.isError || !dep) {
    const gone = dbtErrorKind(query.error) === "not_found";
    return (
      <PageContainer>
        <DetailHeader back={back} title="Deployment" />
        <Alert variant="destructive">
          <AlertDescription>{gone ? "This deployment does not exist." : (query.error as Error | null)?.message || "Could not load the deployment."}</AlertDescription>
        </Alert>
      </PageContainer>
    );
  }

  const envName = envs.find((x) => x.id === dep.environment_id)?.name ?? dep.environment_id.slice(0, 8);
  const move = `${dep.from_release_id ? `${releaseLabel(releases, dep.from_release_id)} → ` : ""}${releaseLabel(releases, dep.release_id)}`;
  const steps = timelineSteps(dep);

  return (
    <PageContainer width="narrow">
      <DetailHeader
        back={back}
        title={`${dep.kind === "rollback" ? "Rollback" : "Deployment"} to ${envName}`}
        status={<StatusBadge tone={DEPLOYMENT_STATUS_TONE[dep.status]}>{DEPLOYMENT_STATUS_LABEL[dep.status]}</StatusBadge>}
        description={<span className="font-mono text-xs">{move}</span>}
        actions={
          canAct ? (
            <>
              {canCancel(dep.status) ? (
                <Button variant="ghost" size="sm" onClick={() => setCancelling(true)}>
                  Cancel deployment
                </Button>
              ) : null}
              {canDecide(dep.status) ? (
                <>
                  <Button variant="outline" size="sm" onClick={() => setRejecting(true)}>
                    Reject
                  </Button>
                  <Button
                    size="sm"
                    disabled={approve.isPending}
                    onClick={() => void run(() => approve.mutateAsync({ workspace: ws, id: projectId, dep: depId }), "Deployment approved", "Could not approve the deployment.")}
                  >
                    Approve
                  </Button>
                </>
              ) : null}
            </>
          ) : null
        }
      />
      {error && !rejecting ? (
        <Alert variant="destructive" role="alert" className="mb-4">
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      ) : null}
      <section aria-labelledby="dep-timeline" className="space-y-3">
        <h2 id="dep-timeline" className="text-base font-semibold">
          Timeline
        </h2>
        <ol className="space-y-3">
          {steps.map((s, i) => (
            <li key={i} className="flex gap-3">
              <s.icon aria-hidden="true" className="mt-0.5 h-4 w-4 shrink-0 text-muted-foreground" />
              <div className="min-w-0 text-sm">
                <p className="font-medium">
                  {s.title}
                  {s.at ? <span className="ml-2 font-normal text-muted-foreground"><RelativeTime iso={s.at} /></span> : null}
                </p>
                {s.detail ? <p className="break-words text-muted-foreground">{s.detail}</p> : null}
              </div>
            </li>
          ))}
        </ol>
      </section>

      <Dialog open={rejecting} onOpenChange={(o) => (!o ? setRejecting(false) : undefined)}>
        <DialogContent className="max-w-md">
          <DialogHeader>
            <DialogTitle>Reject deployment</DialogTitle>
            <DialogDescription>The requester sees your reason. The release stays where it is.</DialogDescription>
          </DialogHeader>
          <form onSubmit={onReject} className="space-y-4" noValidate>
            <div className="space-y-1.5">
              <Label htmlFor="reject-reason">Reason</Label>
              <Textarea id="reject-reason" value={reason} onChange={(e) => setReason(e.target.value)} maxLength={500} />
            </div>
            {error ? (
              <Alert variant="destructive" role="alert">
                <AlertDescription>{error}</AlertDescription>
              </Alert>
            ) : null}
            <DialogFooter>
              <Button type="button" variant="ghost" onClick={() => setRejecting(false)}>
                Cancel
              </Button>
              <Button type="submit" variant="destructive" disabled={reason.trim() === "" || reject.isPending}>
                Reject
              </Button>
            </DialogFooter>
          </form>
        </DialogContent>
      </Dialog>

      <ConfirmActionDialog
        open={cancelling}
        onOpenChange={setCancelling}
        title="Cancel this deployment?"
        description="The release is not deployed. You can request it again later."
        confirmLabel="Cancel deployment"
        onConfirm={() => void run(() => cancel.mutateAsync({ workspace: ws, id: projectId, dep: depId }), "Deployment cancelled", "Could not cancel the deployment.")}
      />
    </PageContainer>
  );
}
