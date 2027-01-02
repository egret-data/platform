import { useId, useMemo, useState, type FormEvent } from "react";
import { Link } from "react-router-dom";
import { useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";
import { CheckCircle2, Circle, XCircle } from "lucide-react";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Label } from "@/components/ui/label";
import { StatusBadge } from "@/components/ui/status-badge";
import { Textarea } from "@/components/ui/textarea";
import { ConfirmActionDialog } from "@/components/explore/ConfirmActionDialog";
import { RelativeTime } from "@/components/explore/RelativeTime";
import { StepList } from "@/components/dbt/deploy/StepList";
import {
  getDbtGetDeploymentQueryKey,
  getDbtListDeploymentsQueryKey,
  getDbtListEnvironmentsQueryKey,
  getDbtDbtGetRolloutQueryKey,
  useDbtApproveDeployment,
  useDbtCancelDeployment,
  useDbtDbtGetTry,
  useDbtDbtStopTry,
  useDbtListRuns,
  useDbtRejectDeployment,
} from "@/api/generated/dbt/dbt";
import type { DbtDeploymentDetailDto, DbtEnvironmentDto, DbtReleaseDto, DbtRolloutEnvironment, DbtTryRef } from "@/api/generated/model";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { dbtErrorMessage, deploymentFailureText } from "@/components/dbt/dbtErrors";
import DeploymentIssues from "@/routes/dbt/deploy/DeploymentIssues";
import PhaseStepper from "@/routes/dbt/deploy/PhaseStepper";
import {
  DEPLOYMENT_STATUS_LABEL,
  DEPLOYMENT_STATUS_TONE,
  activatesText,
  approvalsMissing,
  commitUrl,
  personName,
  policyLines,
  releaseLabel,
  shortUser,
} from "@/routes/dbt/deploy/deployStatus";
import { confirmLimit, deploymentLines, failureBanner, timelineSteps } from "./rolloutSteps";
import { CODE_TEXT, T } from "./rolloutTexts";

type Props = {
  ws: string;
  projectId: string;
  releaseId: string;
  target: DbtRolloutEnvironment;
  /** The deployment shown here: this release's newest for the environment, or the older one the address names. */
  deployment: DbtDeploymentDetailDto | null;
  envs: DbtEnvironmentDto[];
  releases: DbtReleaseDto[];
  repoUrl: string | null | undefined;
  now: number;
  /** Where the newest deployment of this environment is, when the shown one is older. */
  newestHref?: string;
  onDeploy: () => void;
};

const CARD = "min-w-0 rounded-lg border p-4 sm:p-6";

/** One environment of a release: what it runs, and the whole of its deployment with what may be done to it. */
export default function DeploymentCard(props: Props) {
  const { target, deployment, envs, onDeploy } = props;
  const uid = useId();
  const can = useWorkspacePermission();
  const env = envs.find((x) => x.id === target.environment_id);
  const mayDeploy = can("dbt:deploy") && env?.viewer_can?.request !== false;
  return (
    <section aria-labelledby={`${uid}-env`} data-testid={`card-${target.environment_id}`} className={`${CARD} ${deployment?.status === "deploying" ? "border-primary/50 bg-primary/5" : ""}`}>
      {deployment ? (
        <Deployed {...props} dep={deployment} uid={uid} />
      ) : (
        <div className="space-y-3">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <h2 id={`${uid}-env`} className="min-w-0 break-words text-lg font-semibold">
              {target.environment_name}
            </h2>
            <StatusBadge tone="neutral">{T.notDeployed}</StatusBadge>
          </div>
          <p className="text-sm text-muted-foreground">{target.release_now ? T.runsNow(target.release_now.label) : T.runsNothing}</p>
          {target.try ? <TryWait {...props} tryRef={target.try} /> : null}
          {target.confirmed === false && target.release_now ? <p className="text-sm">{T.unconfirmed(target.release_now.label)}</p> : null}
          {mayDeploy ? (
            <Button size="sm" variant="outline" onClick={onDeploy}>
              {T.deploy}
            </Button>
          ) : null}
        </div>
      )}
    </section>
  );
}

/** "Waits for Linh Tran's try of daily_sales", with the button for who may stop it. */
function TryWait({ ws, projectId, releaseId, tryRef }: Props & { tryRef: DbtTryRef }) {
  const qc = useQueryClient();
  const query = useDbtDbtGetTry(ws, projectId, tryRef.id, { query: { retry: false } });
  const stop = useDbtDbtStopTry();
  const who = tryRef.started_by ? personName(tryRef.started_by) : "someone";
  return (
    <div className="flex flex-wrap items-center gap-2 text-sm">
      <p className="min-w-0 break-words">{T.waitsForTry(who, tryRef.dag_id)}</p>
      {query.data?.status === 200 && query.data.data.viewer_can.stop ? (
        <Button
          size="sm"
          variant="outline"
          disabled={stop.isPending}
          onClick={() =>
            stop.mutate({ workspace: ws, id: projectId, _try: tryRef.id }, {
              onSuccess: () => void qc.invalidateQueries({ queryKey: getDbtDbtGetRolloutQueryKey(ws, projectId, releaseId) }),
              onError: (err) => toast.error(dbtErrorMessage(err, "Could not stop the try.")),
            })
          }
        >
          {T.stopTry}
        </Button>
      ) : null}
    </div>
  );
}

function Deployed(props: Props & { dep: DbtDeploymentDetailDto; uid: string }) {
  const { ws, projectId, releaseId, target, dep, uid, envs, releases, repoUrl, now, newestHref } = props;
  const can = useWorkspacePermission();
  const qc = useQueryClient();
  const approve = useDbtApproveDeployment();
  const reject = useDbtRejectDeployment();
  const cancel = useDbtCancelDeployment();
  const [rejecting, setRejecting] = useState(false);
  const [cancelling, setCancelling] = useState(false);
  const [reason, setReason] = useState("");
  const [error, setError] = useState<string | null>(null);
  // The first run on this release, once it is live: runs of the environment since the deploy started.
  const runsQuery = useDbtListRuns(
    ws,
    projectId,
    { environment: dep.environment_id, since: dep.timeline.started_at ?? undefined, limit: 50 },
    { query: { retry: false, enabled: dep.status === "active" && can("dbt:run:read") } },
  );
  const firstRun = useMemo(() => {
    const items = runsQuery.data?.status === 200 ? runsQuery.data.data.items : [];
    return items.filter((r) => r.release_id === dep.release_id).at(-1);
  }, [runsQuery.data, dep.release_id]);

  async function refresh() {
    await Promise.all([
      qc.invalidateQueries({ queryKey: getDbtDbtGetRolloutQueryKey(ws, projectId, releaseId) }),
      qc.invalidateQueries({ queryKey: getDbtGetDeploymentQueryKey(ws, projectId, dep.id) }),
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
    const ok = await run(() => reject.mutateAsync({ workspace: ws, id: projectId, dep: dep.id, data: { reason: reason.trim() } }), "Deployment rejected", "Could not reject the deployment.");
    if (ok) {
      setRejecting(false);
      setReason("");
    }
  };

  const env = envs.find((x) => x.id === dep.environment_id);
  const envName = env?.name ?? target.environment_name;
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

  const airflow = target.airflow;
  const before = dep.from_release_id ? releaseLabel(releases, dep.from_release_id) : null;
  const release = releaseLabel(releases, dep.release_id);
  const title = dep.kind === "rollback" ? "Rollback" : dep.kind === "redeploy" ? "Rerun" : null;
  const sections = (
    <>
        <section aria-labelledby={`${uid}-dep-release`} className="space-y-3">
          <h2 id={`${uid}-dep-release`} className="text-base font-semibold">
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

        <DeploymentIssues key={dep.id} ws={ws} projectId={projectId} depId={dep.id} status={dep.status} />

        <section aria-labelledby={`${uid}-dep-approvals`} className="space-y-3">
          <h2 id={`${uid}-dep-approvals`} className="text-base font-semibold">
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

    </>
  );
  return (
    <>
      <div className="mb-3 space-y-1">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <h2 id={`${uid}-env`} className="min-w-0 break-words text-lg font-semibold">
            {envName}
          </h2>
          <StatusBadge tone={DEPLOYMENT_STATUS_TONE[dep.status]}>{DEPLOYMENT_STATUS_LABEL[dep.status]}</StatusBadge>
        </div>
        <p className="text-sm text-muted-foreground">
          {title ? <span>{title} · </span> : null}
          <span>{move}</span> · <RelativeTime iso={dep.timeline.started_at ?? dep.timeline.requested_at} />
        </p>
        {/* A failed deployment may leave another release running: say which, as a card without a deployment does. */}
        {dep.status === "failed" && target.release_now?.id !== releaseId ? (
          <p className="text-sm text-muted-foreground">{target.release_now ? T.runsNow(target.release_now.label) : T.runsNothing}</p>
        ) : null}
        {newestHref ? (
          <p className="text-sm">
            {T.olderDeployment(release, envName)}.{" "}
            <Link to={newestHref} className="font-medium underline underline-offset-2">
              {T.newestLink}
            </Link>
          </p>
        ) : null}
      </div>
      {dep.viewer_can.approve || dep.viewer_can.reject || dep.viewer_can.cancel ? (
        <div className="mb-3 flex flex-wrap gap-2">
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
                  onClick={() => void run(() => approve.mutateAsync({ workspace: ws, id: projectId, dep: dep.id }), "Deployment approved", "Could not approve the deployment.")}
                >
                  Approve
                </Button>
              ) : null}
        </div>
      ) : null}
      {target.confirmed === false && target.release_now ? <p className="mb-4 text-sm">{T.unconfirmed(target.release_now.label)}</p> : null}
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

      {/* The failed step's line already says it; the alert is for a failure no line shows. */}
      {dep.failure && !(airflow && dep.steps?.some((s) => s.state === "failed" && s.code === dep.failure?.code)) ? (
        <Alert variant="destructive" className="mb-4">
          <AlertDescription>{CODE_TEXT[dep.failure.code] ?? T.unknown}</AlertDescription>
        </Alert>
      ) : null}
      {airflow ? (
        <div className="space-y-4">
          <StepList label={`Steps in ${envName}`} items={deploymentLines(dep, { airflow, release, before, now })} />
          {dep.waits_for_try ? <TryWait {...props} tryRef={dep.waits_for_try} /> : null}
          {dep.status === "deploying" && !(dep.steps ?? []).some((s) => s.step === "returning") ? (
            <p className="rounded-md border bg-background p-3 text-sm">{T.deadline(release, before, confirmLimit(dep))}</p>
          ) : null}
        </div>
      ) : null}
      {airflow ? (
        <details className="mt-4">
          <summary className="cursor-pointer text-sm font-medium">Details</summary>
          <div className="mt-4 space-y-8">{sections}</div>
        </details>
      ) : (
        <div className="space-y-8">
          {sections}
        <section aria-labelledby={`${uid}-dep-timeline`} className="space-y-3">
          <h2 id={`${uid}-dep-timeline`} className="text-base font-semibold">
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
      )}

      <Dialog open={rejecting} onOpenChange={(o) => (!o ? setRejecting(false) : undefined)}>
        <DialogContent className="max-w-md">
          <DialogHeader>
            <DialogTitle>Reject deployment</DialogTitle>
            <DialogDescription>The requester sees your reason. The release stays where it is.</DialogDescription>
          </DialogHeader>
          <form onSubmit={onReject} className="space-y-4" noValidate>
            <div className="space-y-1.5">
              <Label htmlFor={`${uid}-reason`}>Reason</Label>
              <Textarea id={`${uid}-reason`} value={reason} onChange={(e) => setReason(e.target.value)} maxLength={500} required aria-describedby={`${uid}-reason-help`} />
              <p id={`${uid}-reason-help`} className="text-xs text-muted-foreground">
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
        onConfirm={() => void run(() => cancel.mutateAsync({ workspace: ws, id: projectId, dep: dep.id }), "Deployment cancelled", "Could not cancel the deployment.")}
      />
    </>
  );
}
