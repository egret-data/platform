import { useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";
import { AlertTriangle, CheckCircle2, ExternalLink, RotateCw } from "lucide-react";
import { Link } from "react-router-dom";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";
import { getDbtGetChangeRequestQueryKey, getDbtGetGateQueryKey, useDbtCreateCiRun, useDbtGetGate } from "@/api/generated/dbt/dbt";
import type { DbtChangeRequestDto, DbtGateFix, DbtGateRequirement } from "@/api/generated/model";
import { CiNotConfigured } from "@/components/dbt/ci/CiNotConfigured";
import { dbtErrorKind, dbtErrorMessage } from "@/components/dbt/dbtErrors";
import { Forbidden } from "@/routes/Forbidden";
import { MergeControl } from "@/components/dbt/review/MergeControl";
import { gateProgress, shortSha } from "@/components/dbt/review/reviewStatus";
import { GateRequirementRow } from "@/components/dbt/review/GateRequirementRow";
import { projectTabPath } from "@/components/dbt/review/reviewStatus";
import type { DbtDesignRefDto, DbtGateDesignActionKind } from "@/api/designs.contract";
import { designPath } from "@/routes/pipelines/designs/designUi";

/** Where a fix action sends the user inside the change request page. */
export type CrTab = "overview" | "files" | "impact" | "reviews" | "checks" | "plan" | "preview";

function FixButton({ fix, requirement, hostUrl, onTab, ws, projectId, design, onLinkDesign }: {
  fix: DbtGateFix;
  requirement: DbtGateRequirement;
  hostUrl: string | null;
  onTab: (t: CrTab) => void;
  ws: string;
  projectId: string;
  design?: DbtDesignRefDto | null;
  onLinkDesign?: () => void;
}) {
  const { kind: rawKind, label } = fix.action;
  const kind: string = rawKind;
  if (kind === "none") return null;
  // One "Re-run checks" button for the whole bar, not one per unmet rule (F-05): see GateBar. A failed
  // check (open_check) also gets it there, since its fix text says "push a fix, or rerun CI" (S3 audit).
  if (kind === "rerun_ci") return null;
  if (kind === "open_check") return <Button size="sm" variant="outline" onClick={() => onTab("checks")}>{label}</Button>;
  if (kind === "request_review" || kind === "approve") return <Button size="sm" variant="outline" onClick={() => onTab("reviews")}>{label}</Button>;
  // Designs API (PR 22): not in the generated kind list yet, so compared as strings.
  if ((kind as DbtGateDesignActionKind) === "link_design") {
    return <Button size="sm" variant="outline" onClick={() => (onLinkDesign ? onLinkDesign() : onTab("overview"))}>{label}</Button>;
  }
  if ((kind as DbtGateDesignActionKind) === "open_design") {
    return design ? (
      <Button size="sm" variant="outline" asChild>
        <Link to={designPath(ws, design.project_id, design.name)}>{label}</Link>
      </Button>
    ) : (
      <Button size="sm" variant="outline" onClick={() => onTab("overview")}>{label}</Button>
    );
  }
  if (kind === "open_design_record") return <Button size="sm" variant="outline" onClick={() => onTab("files")}>{label}</Button>;
  if (kind === "open_policy") {
    return (
      <Button size="sm" variant="outline" asChild>
        <Link to={projectTabPath(ws, projectId, "policy")}>{label}</Link>
      </Button>
    );
  }
  // undraft and open_conflicts happen on the Git host; the link text says which host.
  return hostUrl ? (
    <Button size="sm" variant="outline" asChild>
      <a href={hostUrl} target="_blank" rel="noreferrer">
        {label} <ExternalLink className="ml-1 h-3.5 w-3.5" aria-hidden />
      </a>
    </Button>
  ) : (
    <span className="text-xs text-muted-foreground" data-requirement={requirement.id}>{fix.text}</span>
  );
}

/**
 * The merge status of one change request: the next thing worth doing, every rule with its state and the
 * way to fix it, and the Merge control. It reads `GET …/gate` only; Merge sends its own request.
 */
export function GateBar({ ws, projectId, cr, hostUrl, onTab, design, onLinkDesign }: {
  ws: string; projectId: string; cr: DbtChangeRequestDto; hostUrl: string | null; onTab: (t: CrTab) => void;
  /** The design this change links, if any, for the `open_design` fix. */
  design?: DbtDesignRefDto | null;
  /** Opens the Link a design picker (`link_design`). */
  onLinkDesign?: () => void;
}) {
  const qc = useQueryClient();
  const q = useDbtGetGate(ws, projectId, cr.number, { query: { retry: false, refetchInterval: cr.ci.state === "queued" || cr.ci.state === "running" ? 4000 : false } });
  const rerun = useDbtCreateCiRun();
  const [notConfigured, setNotConfigured] = useState(false);
  const gate = q.data?.status === 200 ? q.data.data : undefined;

  if (q.isLoading) {
    return (
      <section aria-label="Merge status" aria-busy="true" className="mb-6 space-y-3 rounded-lg border p-4" data-testid="gate-loading">
        <Skeleton className="h-5 w-2/3" />
        <Skeleton className="h-4 w-full" />
        <Skeleton className="h-4 w-5/6" />
      </section>
    );
  }
  if (q.isError || !gate) {
    if (dbtErrorKind(q.error) === "forbidden") {
      return <Forbidden level="section" reason="You need the dbt:cr:read permission to see the merge status." />;
    }
    return (
      <Alert variant="destructive" className="mb-6" data-testid="gate-error">
        <AlertDescription className="flex flex-wrap items-center justify-between gap-2">
          <span>{dbtErrorMessage(q.error, "Could not load the merge status.")}</span>
          <Button size="sm" variant="outline" onClick={() => void q.refetch()}>
            Try again
          </Button>
        </AlertDescription>
      </Alert>
    );
  }

  const { met, total } = gateProgress(gate);
  const merged = cr.status === "merged";
  const closed = cr.status === "closed";
  const headline = merged ? "Merged" : closed ? "Closed, not merged" : gate.can_merge ? "Ready to merge" : gate.next_step?.text ?? "Not ready to merge";
  const done = merged || gate.can_merge;
  const refresh = () => Promise.all([qc.invalidateQueries({ queryKey: getDbtGetGateQueryKey(ws, projectId, cr.number) }), qc.invalidateQueries({ queryKey: getDbtGetChangeRequestQueryKey(ws, projectId, cr.number) })]);

  async function doRerun() {
    setNotConfigured(false);
    try {
      await rerun.mutateAsync({ workspace: ws, id: projectId, n: cr.number });
      toast.success("CI queued");
      await refresh();
    } catch (e) {
      if (dbtErrorKind(e) === "ci_not_configured") setNotConfigured(true);
      else toast.error(dbtErrorMessage(e, "Could not start CI."));
    }
  }

  // A merged or closed change has no next step: its rules are a record, kept behind the fold with no fix buttons.
  const settled = merged || closed;
  const openReqs = settled ? [] : gate.requirements.filter((r) => r.status !== "met");
  const metReqs = settled ? gate.requirements : gate.requirements.filter((r) => r.status === "met");
  // Every unmet rule that is fixed by running CI again shares this one button.
  const needsRerun = !settled && cr.viewer_can.rerun_ci && openReqs.some((r) => r.fix?.action.kind === "rerun_ci" || r.fix?.action.kind === "open_check");
  const renderReq = (r: DbtGateRequirement) => (
    <GateRequirementRow
      key={r.id}
      r={r}
      hideFixText={settled || r.fix?.text === gate.next_step?.text}
      action={
        r.fix && r.status !== "met" && !settled ? (
          <FixButton fix={r.fix} requirement={r} hostUrl={hostUrl} onTab={onTab} ws={ws} projectId={projectId} design={design} onLinkDesign={onLinkDesign} />
        ) : null
      }
    />
  );

  return (
    <section aria-label="Merge status" className="mb-6 rounded-lg border" data-testid="gate-bar">
      <div className="flex flex-wrap items-start justify-between gap-3 border-b p-4">
        <div className="min-w-0 space-y-1">
          {!done ? <p className="text-xs font-medium uppercase tracking-wide text-muted-foreground">Next step</p> : null}
          <p className="flex items-start gap-2 text-base font-medium" data-testid="gate-headline">
            {done ? <CheckCircle2 className="mt-0.5 h-5 w-5 shrink-0 text-success" aria-hidden /> : <AlertTriangle className="mt-0.5 h-5 w-5 shrink-0 text-highlight" aria-hidden />}
            <span className="min-w-0 break-words">{headline}</span>
          </p>
          {!merged && !closed ? (
            <p className="text-sm text-muted-foreground">
              {met} of {total} rules met on commit <span className="font-mono text-xs">{shortSha(gate.head_sha)}</span>
              {(gate.classification.overridden_to ?? gate.classification.class) === "model_extending" ? " · This change adds public models, so it needs more review." : (gate.classification.overridden_to ?? gate.classification.class) === "unknown" ? " · Egret could not tell what this change does, so it needs more review." : ""}
            </p>
          ) : null}
        </div>
        <div className="flex flex-wrap items-center gap-2">
          {needsRerun ? (
            <Button size="sm" variant="outline" disabled={rerun.isPending} onClick={() => void doRerun()} data-testid="gate-rerun">
              <RotateCw className="mr-1 h-4 w-4" aria-hidden /> Re-run checks
            </Button>
          ) : null}
          {cr.status === "open" ? <MergeControl ws={ws} projectId={projectId} cr={cr} gate={gate} /> : null}
        </div>
      </div>

      {notConfigured ? <div className="border-b p-4"><CiNotConfigured ws={ws} projectId={projectId} /></div> : null}
      <ul className="divide-y" aria-label="Merge rules">
        {openReqs.map((r) => renderReq(r))}
      </ul>
      {metReqs.length > 0 ? (
        <details className="group border-t" open={openReqs.length === 0 && !settled} data-testid="met-rules">
          <summary className="cursor-pointer px-4 py-3 text-sm text-muted-foreground hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset">
            {settled ? `Rules when the change was ${merged ? "merged" : "closed"}: ${met} of ${total} met` : `${metReqs.length} rule${metReqs.length === 1 ? "" : "s"} met`}
          </summary>
          <ul className="divide-y border-t" aria-label="Met rules">
            {metReqs.map((r) => renderReq(r))}
          </ul>
        </details>
      ) : null}

      <div className="flex flex-wrap items-center justify-between gap-2 border-t px-4 py-2 text-xs text-muted-foreground">
        <span>
          {gate.policy.source === "egret_yml" ? (
            <>Rules from egret.yml{gate.policy.source_sha ? <> at <span className="font-mono">{shortSha(gate.policy.source_sha)}</span></> : null}{gate.policy.floor_applied ? ". The workspace floor raised some of them." : "."}</>
          ) : (
            "No egret.yml found. Default rules apply."
          )}
        </span>
        <Link className="text-primary hover:underline" to={projectTabPath(ws, projectId, "policy")}>
          View policy
        </Link>
      </div>
      {gate.policy.errors.length > 0 ? (
        <Alert className="m-4 mt-0" data-testid="gate-policy-errors">
          <AlertDescription>egret.yml has errors, so the last valid rules apply: {gate.policy.errors.join(" ")}</AlertDescription>
        </Alert>
      ) : null}
    </section>
  );
}
