import { useMemo, useState, type FormEvent } from "react";
import { Link, useParams } from "react-router-dom";
import { useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";
import { AlertTriangle, Ban, CheckCircle2, Circle, Clock, Layers, Play, XCircle, type LucideIcon } from "lucide-react";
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
  useDbtGetProject,
  useDbtListRuns,
  useDbtListEnvironments,
  useDbtListReleases,
  useDbtRejectDeployment,
} from "@/api/generated/dbt/dbt";
import type { DbtDeploymentDetailDto } from "@/api/generated/model";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { Forbidden, isForbidden, refusalReason } from "@/routes/Forbidden";
import { errorText } from "@/lib/errorText";
import { dbtErrorKind, dbtErrorMessage, deploymentFailureText } from "@/components/dbt/dbtErrors";
import DeploymentIssues from "@/routes/dbt/deploy/DeploymentIssues";
import PhaseStepper from "@/routes/dbt/deploy/PhaseStepper";
import {
  DEPLOYMENT_STATUS_LABEL,
  DEPLOYMENT_STATUS_TONE,
  activatesText,
  approvalsMissing,
  commitUrl,
  isOpenDeployment,
  personName,
  policyLines,
  releaseLabel,
  shortUser,
} from "@/routes/dbt/deploy/deployStatus";

type Step = { icon: LucideIcon; title: string; detail?: string; at?: string };

/** The deployment's story, oldest first: requested, each decision, started, then how it ended. */
export function timelineSteps(d: DbtDeploymentDetailDto): Step[] {
  const t = d.timeline;
  const requester = d.requested_by ? personName(d.requested_by) : t.requested_by ? shortUser(t.requested_by) : null;
  const steps: Step[] = [{ icon: Clock, title: requester ? `Requested by ${requester}` : "Requested", detail: d.note ?? undefined, at: t.requested_at }];
  // A rejection also arrives as its own event with the actor and reason; show it once.
  for (const a of t.approvals) {
    if (a.decision === "reject" && t.rejected) continue;
    steps.push({
      icon: a.decision === "approve" ? CheckCircle2 : XCircle,
      title: `${a.decision === "approve" ? "Approved" : "Rejected"} by ${personName({ display_name: a.display_name }, a.user)}`,
      detail: a.reason ?? undefined,
      at: a.at,
    });
  }
  if (d.status === "pending_approval") {
    const missing = approvalsMissing(d.required_approvals, t.approvals);
    steps.push({ icon: Circle, title: `Waiting for ${missing} more ${missing === 1 ? "approval" : "approvals"}` });
  }
  if (d.status === "approved" && d.activates_at) steps.push({ icon: Clock, title: activatesText(d.activates_at) });
  if (t.started_at) steps.push({ icon: Play, title: "Deploy started", at: t.started_at });
  if (t.rejected) {
    steps.push({ icon: XCircle, title: t.rejected.actor ? `Rejected by ${personName(t.rejected.actor)}` : "Rejected", detail: t.rejected.reason ?? undefined, at: t.rejected.at });
  }
  if (t.cancelled) {
    steps.push({ icon: Ban, title: t.cancelled.actor ? `Cancelled by ${personName(t.cancelled.actor)}` : "Cancelled", detail: t.cancelled.reason ?? undefined, at: t.cancelled.at });
  }
  if (t.superseded_at) steps.push({ icon: Layers, title: "Superseded by a newer deployment", at: t.superseded_at });
  // `finished_at` tells the same story for these three, so only a deployment without the event falls back to it.
  const told = (d.status === "cancelled" && t.cancelled) || (d.status === "rejected" && t.rejected) || (d.status === "superseded" && t.superseded_at);
  if (t.finished_at && !told) {
    steps.push({
      icon: d.status === "failed" ? AlertTriangle : CheckCircle2,
      title: d.status === "failed" ? "Deploy failed" : d.status === "cancelled" ? "Cancelled" : d.status === "rejected" ? "Rejected" : d.status === "superseded" ? "Superseded" : "Finished",
      detail: failureBanner(d) ? undefined : (t.error ?? undefined),
      at: t.finished_at,
    });
  }
  return steps;
}

/** The red banner says why a deployment failed; the timeline then leaves the message out so it shows once. A bare phase code is left to the step row. */
function failureBanner(d: DbtDeploymentDetailDto): boolean {
  const e = d.timeline.error;
  return d.status === "failed" && !!e && !(d.failed_phase && /^[a-z_]+$/.test(e));
}

/** One deployment: status, the release move, the timeline, and Approve, Reject or Cancel for who may. */
export default function DeploymentPage() {
  const { workspace: ws = "", projectId = "", depId = "" } = useParams();
  const can = useWorkspacePermission();
  const qc = useQueryClient();
  const query = useDbtGetDeployment(ws, projectId, depId, { query: { retry: false, refetchInterval: (q) => (q.state.data?.status === 200 && isOpenDeployment(q.state.data.data.status) ? 5000 : false) } });
  const envQuery = useDbtListEnvironments(ws, projectId, { query: { retry: false, enabled: can("dbt:environment:read") } });
  const relQuery = useDbtListReleases(ws, projectId, { limit: 50 }, { query: { retry: false } });
  const projectQuery = useDbtGetProject(ws, projectId, { query: { retry: false } });
  const approve = useDbtApproveDeployment();
  const reject = useDbtRejectDeployment();
  const cancel = useDbtCancelDeployment();
  const [rejecting, setRejecting] = useState(false);
  const [cancelling, setCancelling] = useState(false);
  const [reason, setReason] = useState("");
  const [error, setError] = useState<string | null>(null);

  const dep = query.data?.status === 200 ? query.data.data : undefined;
  // The first run on this release, once it is live: runs of the environment since the deploy started.
  const runsQuery = useDbtListRuns(
    ws,
    projectId,
    { environment: dep?.environment_id, since: dep?.timeline.started_at ?? undefined, limit: 50 },
    { query: { retry: false, enabled: dep?.status === "active" && can("dbt:run:read") } },
  );
  const repoUrl = projectQuery.data?.status === 200 ? projectQuery.data.data.repo_url : null;
  const firstRun = useMemo(() => {
    const items = runsQuery.data?.status === 200 ? runsQuery.data.data.items : [];
    return items.filter((r) => r.release_id === dep?.release_id).at(-1);
  }, [runsQuery.data, dep?.release_id]);
  const envs = useMemo(() => (envQuery.data?.status === 200 ? envQuery.data.data : []), [envQuery.data]);
  const releases = useMemo(() => (relQuery.data?.status === 200 ? relQuery.data.data.items : []), [relQuery.data]);
  const back = { to: `/pipelines/${ws}/deploy?project=${projectId}`, label: "Deploy" };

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
          <AlertDescription>{gone ? "This deployment does not exist." : errorText(query.error, "Could not load the deployment.")}</AlertDescription>
        </Alert>
      </PageContainer>
    );
  }

  const env = envs.find((x) => x.id === dep.environment_id);
  const envName = env?.name ?? shortUser(dep.environment_id);
  const toRel = releases.find((r) => r.id === dep.release_id);
  const fromRel = releases.find((r) => r.id === dep.from_release_id);
  const move = `${dep.from_release_id ? `${releaseLabel(releases, dep.from_release_id)} → ` : ""}${releaseLabel(releases, dep.release_id)}`;
  const steps = timelineSteps(dep);
  const approvals = dep.timeline.approvals;
  const missing = approvalsMissing(dep.required_approvals, approvals);
  const rejection = dep.timeline.rejected ?? null;
  const rejectionApproval = approvals.find((a) => a.decision === "reject");
  const rejector = rejection?.actor ? personName(rejection.actor) : rejectionApproval ? personName({ display_name: rejectionApproval.display_name }, rejectionApproval.user) : null;
  const rejectionReason = rejection?.reason ?? rejectionApproval?.reason ?? null;
  const cancelledBy = dep.timeline.cancelled;
  const requesterName = dep.requested_by ? personName(dep.requested_by) : dep.timeline.requested_by ? shortUser(dep.timeline.requested_by) : null;
  const cantDecide = dep.status === "pending_approval" && !dep.viewer_can.approve && !dep.viewer_can.reject;
  const commit = (r: typeof toRel) => {
    if (!r) return null;
    const url = commitUrl(repoUrl, r.sha);
    const short = r.sha.slice(0, 7);
    return url ? (
      <a href={url} target="_blank" rel="noreferrer" className="font-mono text-xs underline-offset-2 hover:underline">
        {short}
        <span className="sr-only"> (opens the Git host)</span>
      </a>
    ) : (
      <span className="font-mono text-xs">{short}</span>
    );
  };

  return (
    <PageContainer width="narrow">
      <DetailHeader
        back={back}
        title={`${dep.kind === "rollback" ? "Rollback" : dep.kind === "redeploy" ? "Rerun" : "Deployment"} to ${envName}`}
        status={<StatusBadge tone={DEPLOYMENT_STATUS_TONE[dep.status]}>{DEPLOYMENT_STATUS_LABEL[dep.status]}</StatusBadge>}
        description={<span className="font-mono text-xs">{move}</span>}
        actions={
          dep.viewer_can.approve || dep.viewer_can.reject || dep.viewer_can.cancel ? (
            <>
              {dep.viewer_can.cancel ? (
                <Button variant="ghost" size="sm" onClick={() => setCancelling(true)}>
                  Cancel deployment
                </Button>
              ) : null}
              {dep.viewer_can.reject ? (
                <Button variant="outline" size="sm" onClick={() => setRejecting(true)}>
                  Reject
                </Button>
              ) : null}
              {dep.viewer_can.approve ? (
                <Button
                  size="sm"
                  disabled={approve.isPending || env?.viewer_can?.approve === false}
                  title={env?.viewer_can?.approve === false ? `You are not on the access list of ${envName} for approving.` : undefined}
                  onClick={() => void run(() => approve.mutateAsync({ workspace: ws, id: projectId, dep: depId }), "Deployment approved", "Could not approve the deployment.")}
                >
                  Approve
                </Button>
              ) : null}
            </>
          ) : null
        }
      />
      {dep.status === "pending_approval" && dep.viewer_can.approve && env?.viewer_can?.approve === false ? (
        <Alert className="mb-4" role="note" data-testid="approve-no-access">
          <AlertDescription>You cannot approve this: {envName} has an access list and you are not on it for approving. Ask someone who manages its access.</AlertDescription>
        </Alert>
      ) : null}
      {error && !rejecting ? (
        <Alert variant="destructive" role="alert" className="mb-4">
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      ) : null}
      {dep.status === "rejected" ? (
        <Alert variant="destructive" className="mb-4">
          <AlertDescription>
            Rejected{rejector ? ` by ${rejector}` : ""}
            {rejectionReason ? `: ${rejectionReason}` : "."}
          </AlertDescription>
        </Alert>
      ) : null}
      {dep.status === "cancelled" ? (
        <Alert className="mb-4">
          <AlertDescription>
            This deployment was cancelled{cancelledBy?.actor ? ` by ${personName(cancelledBy.actor)}` : ""}
            {cancelledBy?.reason ? ` (${cancelledBy.reason})` : ""} before it started. The environment still runs{" "}
            {envs.length ? releaseLabel(releases, env?.release_id) : "its previous release"}.
          </AlertDescription>
        </Alert>
      ) : null}
      {dep.status === "approved" && dep.activates_at ? (
        <Alert className="mb-4">
          <AlertDescription>
            {activatesText(dep.activates_at)}. {dep.viewer_can.cancel ? "Cancel the deployment to stop it." : "Only its requester or a policy manager can stop it."}
          </AlertDescription>
        </Alert>
      ) : null}
      {cantDecide ? (
        <p className="mb-4 text-sm text-muted-foreground">
          You cannot approve or reject this deployment. Approvers must have the dbt:deploy permission and cannot be its requester or have written commits in the release.
        </p>
      ) : null}
      {failureBanner(dep) ? (
        <Alert variant="destructive" className="mb-4">
          <AlertDescription>Failed: {deploymentFailureText(dep.timeline.error ?? "")}</AlertDescription>
        </Alert>
      ) : null}

      <div className="space-y-8">
        <section aria-labelledby="dep-release" className="space-y-3">
          <h2 id="dep-release" className="text-base font-semibold">
            Release
          </h2>
          <dl className="grid grid-cols-[8rem_1fr] gap-x-4 gap-y-2 text-sm">
            <dt className="text-muted-foreground">Moves</dt>
            <dd>
              {dep.from_release_id ? (
                <>
                  <span className="font-mono text-xs">{releaseLabel(releases, dep.from_release_id)}</span> {commit(fromRel)} →{" "}
                </>
              ) : (
                <span className="text-muted-foreground">First deployment → </span>
              )}
              <span className="font-mono text-xs">{releaseLabel(releases, dep.release_id)}</span> {commit(toRel)}
            </dd>
            <dt className="text-muted-foreground">Environment</dt>
            <dd>{envName}</dd>
            {requesterName ? (
              <>
                <dt className="text-muted-foreground">Requested by</dt>
                <dd>{requesterName}</dd>
              </>
            ) : null}
            {dep.status === "approved" && dep.activates_at ? (
              <>
                <dt className="text-muted-foreground">Goes live</dt>
                <dd>{activatesText(dep.activates_at)}</dd>
              </>
            ) : null}
            {dep.note ? (
              <>
                <dt className="text-muted-foreground">Note</dt>
                <dd className="break-words">{dep.note}</dd>
              </>
            ) : null}
            {env ? (
              <>
                <dt className="text-muted-foreground">Policy</dt>
                <dd>
                  <ul>
                    {policyLines(env.promotion_policy, envs).map((l) => (
                      <li key={l}>{l}</li>
                    ))}
                  </ul>
                </dd>
              </>
            ) : null}
            {dep.status === "active" ? (
              <>
                <dt className="text-muted-foreground">First run</dt>
                <dd>
                  {firstRun ? (
                    <Link to={`/pipelines/${ws}/runs/${projectId}/${firstRun.id}`} className="underline-offset-2 hover:underline">
                      Run {firstRun.id.slice(0, 8)}
                    </Link>
                  ) : (
                    <span className="text-muted-foreground">No run has used this release yet.</span>
                  )}
                </dd>
              </>
            ) : null}
          </dl>
        </section>

        <DeploymentIssues key={depId} ws={ws} projectId={projectId} depId={depId} status={dep.status} />

        <section aria-labelledby="dep-approvals" className="space-y-3">
          <h2 id="dep-approvals" className="text-base font-semibold">
            Approvals
          </h2>
          {approvals.length === 0 && dep.required_approvals === 0 ? (
            <p className="text-sm text-muted-foreground">{dep.kind === "rollback" ? "A rollback needs no approval." : "This environment needs no approval."}</p>
          ) : (
            <ul className="space-y-2 text-sm">
              {approvals.map((a) => (
                <li key={`${a.user}-${a.at}`} className="flex gap-3">
                  {a.decision === "approve" ? (
                    <CheckCircle2 aria-hidden="true" className="mt-0.5 h-4 w-4 shrink-0 text-muted-foreground" />
                  ) : (
                    <XCircle aria-hidden="true" className="mt-0.5 h-4 w-4 shrink-0 text-muted-foreground" />
                  )}
                  <div className="min-w-0">
                    <p className="font-medium">
                      {a.decision === "approve" ? "Approved" : "Rejected"} by {personName({ display_name: a.display_name }, a.user)}
                      <span className="ml-2 font-normal text-muted-foreground">
                        <RelativeTime iso={a.at} />
                      </span>
                    </p>
                    {a.reason ? <p className="break-words text-muted-foreground">{a.reason}</p> : null}
                  </div>
                </li>
              ))}
              {dep.status === "pending_approval" ? (
                <li className="flex gap-3 text-muted-foreground">
                  <Circle aria-hidden="true" className="mt-0.5 h-4 w-4 shrink-0" />
                  <span>
                    Needs {missing} more {missing === 1 ? "approval" : "approvals"} ({dep.required_approvals} required)
                  </span>
                </li>
              ) : null}
            </ul>
          )}
        </section>

        <PhaseStepper dep={dep} />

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
      </div>

      <Dialog open={rejecting} onOpenChange={(o) => (!o ? setRejecting(false) : undefined)}>
        <DialogContent className="max-w-md">
          <DialogHeader>
            <DialogTitle>Reject deployment</DialogTitle>
            <DialogDescription>The requester sees your reason. The release stays where it is.</DialogDescription>
          </DialogHeader>
          <form onSubmit={onReject} className="space-y-4" noValidate>
            <div className="space-y-1.5">
              <Label htmlFor="reject-reason">Reason</Label>
              <Textarea id="reject-reason" value={reason} onChange={(e) => setReason(e.target.value)} maxLength={500} required aria-describedby="reject-reason-help" />
              <p id="reject-reason-help" className="text-xs text-muted-foreground">
                Required. Say why, so the requester knows what to change.
              </p>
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
