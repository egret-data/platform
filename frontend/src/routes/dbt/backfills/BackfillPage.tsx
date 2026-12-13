import { fullTimestamp, timeAgo } from "@/lib/relativeTime";
import { useMemo, useState } from "react";
import { Link, useParams, useSearchParams } from "react-router-dom";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription, AlertDialogFooter, AlertDialogHeader, AlertDialogTitle } from "@/components/ui/alert-dialog";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Label } from "@/components/ui/label";
import { Textarea } from "@/components/ui/textarea";
import { useMe } from "@/api/hooks";
import { Progress } from "@/components/ui/progress";
import { Skeleton } from "@/components/ui/skeleton";
import { StatusBadge } from "@/components/ui/status-badge";
import { DetailHeader } from "@/components/layout/DetailHeader";
import { PageContainer } from "@/components/layout/PageContainer";
import { RelativeTime } from "@/components/explore/RelativeTime";
import {
  dbtApproveBackfill, dbtCancelBackfill, dbtGetBackfill, dbtPauseBackfill, dbtRerunBackfillFailed, dbtRejectBackfill, dbtRerunBackfillPartition, dbtResumeBackfill,
} from "@/api/generated/dbt/dbt";
import { ApiError } from "@/api/client";
import { useDbtListReleases } from "@/api/generated/dbt/dbt";
import { releaseLabel } from "../deploy/deployStatus";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { Forbidden, isForbidden, refusalReason } from "@/routes/Forbidden";
import { PartitionGrid, type GridCell } from "../pipelines/PartitionGrid";
import {
  BACKFILL_LABEL, BACKFILL_PART_CLASS, BACKFILL_PART_LABEL, BACKFILL_PART_MARK, BACKFILL_TONE, canCancel, canPause, isLiveBackfill,
  pipelineErrorText, partitionReasonText, progressPercent, progressText,
} from "../pipelines/pipelineModel";

const POLL_MS = 3000;

/**
 * Backfill detail (UX §2.2 screen 6). The server has no stream in the MVP, so the page asks again every
 * 3 s while the backfill is live; a failed poll keeps the last data and says updates stopped.
 */
export default function BackfillPage() {
  const { workspace: ws = "", projectId = "", id = "" } = useParams();
  const can = useWorkspacePermission();
  const qc = useQueryClient();
  const [params, setParams] = useSearchParams();
  const me = useMe().data?.user_id;
  const [confirmCancel, setConfirmCancel] = useState(false);
  const [includeRunning, setIncludeRunning] = useState(false);
  const [rejecting, setRejecting] = useState(false);
  const [reason, setReason] = useState("");
  const key = ["dbt", ws, "backfills", projectId, id];
  const q = useQuery({
    queryKey: key,
    retry: false,
    refetchInterval: (query) => (query.state.data && !isLiveBackfill(query.state.data.status) ? false : POLL_MS),
    queryFn: async () => {
      const r = await dbtGetBackfill(ws, projectId, id);
      if (r.status !== 200) throw new ApiError(r.status, "Could not load the backfill.");
      return r.data;
    },
  });
  const canReleases = useWorkspacePermission()("dbt:release:read");
  const relQuery = useDbtListReleases(ws, projectId, { limit: 50 }, { query: { retry: false, enabled: canReleases } });
  const releases = useMemo(() => (relQuery.data?.status === 200 ? relQuery.data.data.items : []), [relQuery.data]);
  const act = useMutation({
    mutationFn: async (a: { kind: "pause" | "resume" | "cancel" | "rerun-failed" | "rerun" | "approve" | "reject"; key?: string; includeRunning?: boolean; reason?: string }) => {
      const r =
        a.kind === "pause" ? await dbtPauseBackfill(ws, projectId, id)
        : a.kind === "resume" ? await dbtResumeBackfill(ws, projectId, id)
        : a.kind === "cancel" ? await dbtCancelBackfill(ws, projectId, id, { include_running: !!a.includeRunning })
        : a.kind === "approve" ? await dbtApproveBackfill(ws, projectId, id)
        : a.kind === "reject" ? await dbtRejectBackfill(ws, projectId, id, { reason: a.reason ?? "" })
        : a.kind === "rerun-failed" ? await dbtRerunBackfillFailed(ws, projectId, id)
        : await dbtRerunBackfillPartition(ws, projectId, id, a.key!);
      if (r.status !== 200) throw new ApiError(r.status, "That did not work.");
    },
    onSuccess: (_d, a) => { if (a.kind === "reject") { setRejecting(false); setReason(""); } },
    onSettled: () => void qc.invalidateQueries({ queryKey: key }),
  });

  if (q.isError && !q.data && isForbidden(q.error)) return <Forbidden reason={refusalReason(q.error, "You need the dbt:run:read permission to see backfills.")} />;
  if (q.isLoading) return <PageContainer><Skeleton className="mb-4 h-10 w-64" /><Skeleton className="mb-4 h-6 w-full" /><Skeleton className="h-32 w-full" /></PageContainer>;
  const b = q.data;
  if (!b) {
    const gone = q.error instanceof ApiError && q.error.status === 404;
    return (
      <PageContainer>
        <Alert variant="destructive"><AlertDescription data-testid="backfill-error">
          {gone ? "Backfill not found." : pipelineErrorText(q.error, "Could not load the backfill.")}{" "}
          {gone ? <Link className="underline underline-offset-2" to={`/explore/${ws}/dbt/runs`}>Back to runs</Link> : <Button variant="link" className="h-auto p-0" onClick={() => void q.refetch()}>Retry</Button>}
        </AlertDescription></Alert>
      </PageContainer>
    );
  }

  const parts = b.partitions ?? [];
  const cells: GridCell[] = parts.map((p) => ({
    key: p.key, label: BACKFILL_PART_LABEL[p.status], mark: BACKFILL_PART_MARK[p.status], className: BACKFILL_PART_CLASS[p.status],
    detail: p.error_short ?? partitionReasonText(p) ?? undefined,
  }));
  const selected = params.get("day");
  const part = parts.find((p) => p.key === selected);
  const perm = can("pipeline:backfill");
  const why = perm ? undefined : "You need the pipeline:backfill permission.";
  const live = isLiveBackfill(b.status);
  const waitingApproval = b.status === "awaiting_approval";
  const queuedOnly = b.progress.queued === b.progress.total && b.status === "queued";
  const busy = act.isPending;
  const pipelineLink = `/explore/${ws}/dbt/${projectId}/pipelines/${encodeURIComponent(b.pipeline)}`;
  const failed = b.progress.failed;
  // The server counts no cancelled days: what is left of the range when a cancelled backfill stopped.
  const p0 = b.progress;
  const cancelledDays = b.status === "cancelled" ? Math.max(0, p0.total - p0.done - p0.failed - p0.skipped - p0.blocked - p0.running - p0.queued) : 0;
  const canDecide = can("dbt:deploy");
  const mine = !!me && b.created_by.id === me;
  const decideWhy = !canDecide ? "You need the dbt:deploy permission." : mine ? "You requested this backfill, so someone else has to approve or reject it." : undefined;
  const reasonOk = reason.trim().length >= 1 && reason.trim().length <= 1000;

  return (
    <PageContainer>
      <DetailHeader
        back={{ to: `/explore/${ws}/dbt/runs`, label: "Runs" }}
        title={`Backfill ${b.pipeline}`}
        status={<StatusBadge tone={BACKFILL_TONE[b.status]}>{BACKFILL_LABEL[b.status]}</StatusBadge>}
        description={<span className="font-mono text-xs">Backfill {b.id}</span>}
        meta={
          <>
            <span><span className="text-muted-foreground">Range</span> {b.range.from} to {b.range.to}</span>
            <span><span className="text-muted-foreground">Environment</span> {b.env.name}</span>
            <span><span className="text-muted-foreground">Release</span> <span title={b.release_id}>{releaseLabel(releases, b.release_id)}</span></span>
            <span><span className="text-muted-foreground">Started by</span> {b.created_by.display_name}</span>
            <span><span className="text-muted-foreground">Created</span> <RelativeTime iso={b.created_at} /></span>
            <span><span className="text-muted-foreground">Mode</span> {b.mode === "missing" ? "Only missing and failed" : "All in range"}{b.full_refresh ? ", full refresh" : ""}, {b.max_parallel} at a time</span>
          </>
        }
        actions={
          <>
            <Button asChild variant="outline" size="sm"><Link to={pipelineLink}>Open pipeline</Link></Button>
            {b.status === "paused" ? (
              <span title={why}><Button size="sm" disabled={!perm || busy} onClick={() => act.mutate({ kind: "resume" })} data-testid="bf-resume">Resume</Button></span>
            ) : canPause(b.status) ? (
              <span title={why}><Button variant="outline" size="sm" disabled={!perm || busy} onClick={() => act.mutate({ kind: "pause" })} data-testid="bf-pause">Pause</Button></span>
            ) : null}
            {waitingApproval ? (
              <>
                <span title={decideWhy}><Button size="sm" disabled={!!decideWhy || busy} onClick={() => act.mutate({ kind: "approve" })} data-testid="bf-approve">Approve</Button></span>
                <span title={decideWhy}><Button variant="outline" size="sm" disabled={!!decideWhy || busy} onClick={() => setRejecting(true)} data-testid="bf-reject">Reject</Button></span>
              </>
            ) : null}
            {canCancel(b.status) ? (
              <span title={why}><Button variant="outline" size="sm" disabled={!perm || busy} onClick={() => setConfirmCancel(true)} data-testid="bf-cancel">Cancel remaining</Button></span>
            ) : null}
            {failed > 0 ? (
              <span title={why}><Button variant="outline" size="sm" disabled={!perm || busy || waitingApproval} onClick={() => act.mutate({ kind: "rerun-failed" })} data-testid="bf-rerun-failed">Rerun all failed</Button></span>
            ) : null}
          </>
        }
      />

      {q.isError ? (
        <Alert className="mb-4"><AlertDescription data-testid="live-paused">Live updates paused. <Button variant="link" className="h-auto p-0" onClick={() => void q.refetch()}>Reconnect</Button></AlertDescription></Alert>
      ) : null}
      {act.isError ? <Alert variant="destructive" className="mb-4"><AlertDescription data-testid="action-error">{pipelineErrorText(act.error, "That did not work.")}</AlertDescription></Alert> : null}
      {waitingApproval ? (
        <Alert className="mb-4"><AlertDescription data-testid="approval-note">
          Waiting for {b.approval?.needed ?? 1} approval{(b.approval?.needed ?? 1) > 1 ? "s" : ""} ({b.approval?.approved ?? 0} so far). No day runs until then. Someone who can deploy to {b.env.name} approves it from the inbox.
        </AlertDescription></Alert>
      ) : null}
      {b.status === "rejected" && b.approval?.rejected_by ? <Alert variant="destructive" className="mb-4"><AlertDescription data-testid="rejected-note">Rejected by {b.approval.rejected_by.display_name}{b.approval.rejected_at ? <> <span title={fullTimestamp(b.approval.rejected_at)}>{timeAgo(b.approval.rejected_at)}</span></> : null}.{b.approval.reject_reason ? <> Reason: <span className="whitespace-pre-wrap break-words" data-testid="rejected-reason">{b.approval.reject_reason}</span></> : null}</AlertDescription></Alert> : null}

      <section aria-labelledby="prog-h" className="mb-6 space-y-2">
        <h2 id="prog-h" className="sr-only">Progress</h2>
        <div className="flex flex-wrap items-baseline gap-x-4 text-sm">
          <span className="font-medium tabular-nums" data-testid="progress-text">{progressText(b)}</span>
          <span className="text-muted-foreground">{b.progress.running} running, {b.progress.queued} queued, {b.progress.failed} failed{b.progress.blocked ? `, ${b.progress.blocked} blocked` : ""}{b.progress.skipped ? `, ${b.progress.skipped} skipped` : ""}{cancelledDays > 0 ? `, ${cancelledDays} cancelled` : ""}</span>
        </div>
        <Progress value={progressPercent(b)} aria-label="Backfill progress" />
        {queuedOnly && b.pool ? <p className="text-sm text-muted-foreground" data-testid="queued-note">Queued. Waiting for pool {b.pool.name}.</p> : null}
      </section>

      <section aria-labelledby="grid-h" className="space-y-3">
        <h2 id="grid-h" className="text-base font-semibold">Days</h2>
        {parts.length === 0 ? <p className="text-sm text-muted-foreground">No days in this backfill.</p> : (
          <PartitionGrid cells={cells} selected={selected} testId="backfill-grid" label="Days of the backfill" onPick={(k) => { const n = new URLSearchParams(params); n.set("day", k); setParams(n, { replace: true }); }} />
        )}
        <ul className="flex flex-wrap gap-x-4 gap-y-1 text-xs text-muted-foreground" aria-label="Legend">
          {(Object.keys(BACKFILL_PART_LABEL) as (keyof typeof BACKFILL_PART_LABEL)[]).map((k) => <li key={k}>{BACKFILL_PART_MARK[k]} {BACKFILL_PART_LABEL[k]}</li>)}
        </ul>
        {part ? (
          <div className="rounded-md border p-3 text-sm" data-testid="bf-cell-detail">
            <p className="font-medium">{part.key}: {BACKFILL_PART_LABEL[part.status]}</p>
            {part.error_short ? <p className="text-destructive">{part.error_short}</p> : null}
            {partitionReasonText(part) ? <p className="text-muted-foreground" data-testid="bf-part-reason">{partitionReasonText(part)}</p> : null}
            {part.finished_at ? <p className="text-muted-foreground">Finished <RelativeTime iso={part.finished_at} />{part.duration_s ? `, ${Math.round(part.duration_s / 60)} min` : ""}</p> : null}
            <div className="mt-2 flex gap-2">
              {part.run_id ? <Button asChild variant="outline" size="sm"><Link to={`/explore/${ws}/dbt/runs/${projectId}/${part.run_id}`}>Open run</Link></Button> : null}
              {part.status === "error" || part.status === "success" || part.status === "cancelled" ? (
                <span title={why}><Button variant="outline" size="sm" disabled={!perm || busy || waitingApproval} onClick={() => act.mutate({ kind: "rerun", key: part.key })} data-testid="bf-rerun-one">Rerun this day</Button></span>
              ) : null}
            </div>
          </div>
        ) : null}
        {!live && b.status !== "awaiting_approval" ? <p className="text-xs text-muted-foreground">This backfill has finished.</p> : null}
      </section>

      <AlertDialog open={confirmCancel} onOpenChange={setConfirmCancel}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>Cancel the remaining days?</AlertDialogTitle>
            <AlertDialogDescription>{b.progress.queued} queued days will not run. {includeRunning ? "Days that are running now are stopped too." : "Days that are running now finish."}</AlertDialogDescription>
          </AlertDialogHeader>
          {b.progress.running > 0 ? (
            <div className="flex items-center gap-2">
              <Checkbox id="bf-include-running" checked={includeRunning} onCheckedChange={(v) => setIncludeRunning(v === true)} data-testid="bf-include-running" />
              <Label htmlFor="bf-include-running">Also stop the {b.progress.running} running {b.progress.running === 1 ? "day" : "days"}</Label>
            </div>
          ) : null}
          <AlertDialogFooter>
            <AlertDialogCancel>Keep running</AlertDialogCancel>
            <AlertDialogAction onClick={() => act.mutate({ kind: "cancel", includeRunning: includeRunning && b.progress.running > 0 })} data-testid="bf-cancel-confirm">Cancel remaining</AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>

      <AlertDialog open={rejecting} onOpenChange={(o) => { if (!busy) setRejecting(o); }}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>Reject this backfill?</AlertDialogTitle>
            <AlertDialogDescription>No day will run. The reason is saved with your decision.</AlertDialogDescription>
          </AlertDialogHeader>
          <div className="space-y-1">
            <Label htmlFor="bf-reject-reason">Reason</Label>
            <Textarea id="bf-reject-reason" value={reason} maxLength={1000} onChange={(e) => setReason(e.target.value)} data-testid="bf-reject-reason" />
          </div>
          {act.isError && rejecting ? <p className="text-sm text-destructive" data-testid="reject-error">{pipelineErrorText(act.error, "That did not work.")}</p> : null}
          <AlertDialogFooter>
            <AlertDialogCancel>Keep waiting</AlertDialogCancel>
            <AlertDialogAction disabled={!reasonOk || busy} onClick={(e) => { e.preventDefault(); act.mutate({ kind: "reject", reason: reason.trim() }); }} data-testid="bf-reject-confirm">Reject backfill</AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </PageContainer>
  );
}
