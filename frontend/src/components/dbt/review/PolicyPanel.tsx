import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { ListSkeleton } from "@/components/explore/ListSkeleton";
import { RelativeTime } from "@/components/explore/RelativeTime";
import { useDbtGetPolicy } from "@/api/generated/dbt/dbt";
import type { DbtOwnerRule } from "@/api/generated/model";
import { dbtErrorKind, dbtErrorMessage } from "@/components/dbt/dbtErrors";
import { ownerLabel, shortSha } from "@/components/dbt/review/reviewStatus";
import { Forbidden } from "@/routes/Forbidden";

const owner = ownerLabel;

function Row({ k, children }: { k: string; children: React.ReactNode }) {
  return (
    <div className="grid gap-1 py-2 sm:grid-cols-[14rem_1fr] sm:gap-4">
      <dt className="text-sm text-muted-foreground">{k}</dt>
      <dd className="min-w-0 break-words text-sm">{children}</dd>
    </div>
  );
}

function Owners({ rules }: { rules: DbtOwnerRule[] }) {
  if (rules.length === 0) return <>No path owners.</>;
  return (
    <ul className="space-y-1">
      {rules.map((r) => (
        <li key={r.paths.join(",")}>
          <span className="font-mono text-xs">{r.paths.join(", ")}</span>
          <span className="text-muted-foreground"> needs {r.approvals} from {r.owners.map(owner).join(" or ")}</span>
        </li>
      ))}
    </ul>
  );
}

/** The rules the merge gate uses, read from `egret.yml` on the base branch. Read-only: edits are commits to that file. */
export function PolicyPanel({ ws, projectId }: { ws: string; projectId: string }) {
  const q = useDbtGetPolicy(ws, projectId, { query: { retry: false } });
  if (q.isLoading) return <div className="mt-4"><ListSkeleton rows={6} cols={2} /></div>;
  const p = q.data?.status === 200 ? q.data.data : undefined;
  if (q.isError || !p) {
    if (dbtErrorKind(q.error) === "forbidden") return <div className="mt-4"><Forbidden level="section" reason="You need the dbt:cr:read permission to see the project policy." /></div>;
    return (
      <Alert variant="destructive" className="mt-4">
        <AlertDescription className="flex flex-wrap items-center justify-between gap-2">
          <span>{dbtErrorMessage(q.error, "Could not load the policy.")}</span>
          <Button size="sm" variant="outline" onClick={() => void q.refetch()}>
            Try again
          </Button>
        </AlertDescription>
      </Alert>
    );
  }
  const e = p.effective;
  return (
    <section className="mt-4 space-y-4" aria-label="Policy" data-testid="policy-panel">
      <p className="text-sm text-muted-foreground" data-testid="policy-source">
        {p.source === "egret_yml" ? (
          <>
            Read from <span className="font-mono text-xs">egret.yml</span> on the base branch at <span className="font-mono text-xs">{shortSha(p.source_sha)}</span>
            {p.loaded_at ? <>, loaded <RelativeTime iso={p.loaded_at} /></> : null}. To change it, commit to that file; the change needs a project owner.
          </>
        ) : (
          "This project has no egret.yml, so the default rules apply. Add one to the base branch to change them."
        )}
      </p>
      {p.errors.length > 0 ? (
        <Alert variant="destructive" role="alert" data-testid="policy-errors">
          <AlertDescription className="space-y-1">
            <p className="font-medium">egret.yml has errors. The last valid rules stay in force.</p>
            <ul className="list-disc pl-4">
              {p.errors.map((er) => (
                <li key={`${er.line}:${er.column}:${er.message}`}>
                  {er.line != null ? `Line ${er.line}${er.column != null ? `, column ${er.column}` : ""}: ` : ""}
                  {er.message}
                </li>
              ))}
            </ul>
          </AlertDescription>
        </Alert>
      ) : null}
      {p.overridden_by_floor.length > 0 ? (
        <Alert data-testid="policy-floor">
          <AlertDescription>The workspace floor raised: {p.overridden_by_floor.join(", ")}.</AlertDescription>
        </Alert>
      ) : null}
      <dl className="divide-y rounded-md border px-4">
        <Row k="Approvals needed">{e.review.required_approvals}{e.review.model_extending ? ` (${e.review.model_extending.required_approvals} when public models are added or the change cannot be classified)` : ""}</Row>
        <Row k="Old approvals">{e.review.dismiss_stale ? "Go out of date when new commits are pushed" : "Stay valid after new commits"}</Row>
        <Row k="Author may approve">{e.review.allow_self_approval ? "Yes" : "No"}</Row>
        <Row k="Merge methods">{e.merge.methods.join(", ")}{e.merge.require_mergeable ? ", no conflicts allowed" : ""}</Row>
        <Row k="Required checks">{e.checks.required.length ? <span className="font-mono text-xs">{e.checks.required.join(", ")}</span> : "None"}</Row>
        <Row k="Path owners"><Owners rules={e.owners} /></Row>
        <Row k="Project owners">{e.project_owners.length ? e.project_owners.map(owner).join(", ") : "None"}</Row>
        <Row k="Protected paths">{e.protected_paths.length ? <span className="font-mono text-xs">{e.protected_paths.join(", ")}</span> : "None"}</Row>
        <Row k="Design record">
          {e.design_gate.enabled ? (
            (e.design_gate.require as string) === "approved"
              ? "A design linked to the change must be approved"
              : <>Required in <span className="font-mono text-xs">{e.design_gate.path}</span> with status {e.design_gate.status}</>
          ) : "Not required"}
        </Row>
        <Row k="Workspace floor">
          At least {p.floor.min_approvals} approval{p.floor.min_approvals === 1 ? "" : "s"}
          {p.floor.forbid_self_approval ? ", no self-approval" : ""}
          {p.floor.required_checks.length ? `, checks ${p.floor.required_checks.join(", ")}` : ""}. Override {p.floor.allow_override ? "is allowed for platform admins" : "is off"}.
        </Row>
      </dl>
    </section>
  );
}
