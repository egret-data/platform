import { useEffect, useId, useState } from "react";
import { Link } from "react-router-dom";
import { useDbtGetDeploymentIssues } from "@/api/generated/dbt/dbt";
import type { DbtDeploymentStatus, DbtPlanningIssueRef } from "@/api/generated/model";
import { ApiError } from "@/api/client";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { errorText } from "@/lib/errorText";
import { StateIcon } from "@/routes/pipelines/planning/IssueBadges";
import { issuePath } from "@/routes/pipelines/planning/planUi";

const POLL_MS = 15_000;
const SLOW_AFTER_MS = 10 * 60_000;
// A repository that cannot be reached is retried for hours: the page keeps asking, slowly.
const SLOW_POLL_MS = 60_000;

const LIVE = ["Delivered", "Taken back"] as const;
const OPEN = ["Will deliver", "Will take back"] as const;
const NEVER = ["Would have delivered", "Would have taken back"] as const;
/** The headings of the two lists: what happened, what will happen, or what would have. */
const HEADINGS: Record<DbtDeploymentStatus, readonly [string, string]> = {
  pending_approval: OPEN,
  approved: OPEN,
  deploying: OPEN,
  active: LIVE,
  superseded: LIVE,
  failed: NEVER,
  rejected: NEVER,
  cancelled: NEVER,
};

// The feature is off, or the caller may not read it: the page has no such section.
const ABSENT = new Set([403, 404, 501]);
const isAbsent = (error: unknown) => error instanceof ApiError && ABSENT.has(error.status);

function IssueList({ ws, heading, issues }: { ws: string; heading: string; issues: DbtPlanningIssueRef[] }) {
  const id = useId();
  if (issues.length === 0) return null;
  return (
    <div className="space-y-2">
      <h3 id={id} className="text-sm font-medium text-muted-foreground">
        {heading}
      </h3>
      <ul aria-labelledby={id} className="space-y-2 text-sm">
        {issues.map((issue) => (
          <li key={issue.number} className="flex items-start gap-2">
            <span className="mt-0.5 inline-flex shrink-0">
              <StateIcon issue={issue} size={16} />
            </span>
            <Link
              to={issuePath(ws, issue.number)}
              className="min-w-0 break-words hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset"
            >
              <span className="font-medium">{issue.title.trim() || "Deleted issue"}</span>{" "}
              <span className="text-muted-foreground">{issue.key}</span>
            </Link>
          </li>
        ))}
      </ul>
    </div>
  );
}

/** The issues whose change a deployment brings or takes back (A10 T9.2). */
export default function DeploymentIssues({
  ws,
  projectId,
  depId,
  status,
}: {
  ws: string;
  projectId: string;
  depId: string;
  status: DbtDeploymentStatus;
}) {
  const can = useWorkspacePermission();
  const [slow, setSlow] = useState(false);
  const q = useDbtGetDeploymentIssues(ws, projectId, depId, {
    query: {
      retry: false,
      enabled: can("dbt:plan:read"),
      // TanStack Query does not run the interval while the page is hidden.
      refetchInterval: (query) => {
        // The data of the last good answer stays beside the error.
        if (isAbsent(query.state.error)) return false;
        if (query.state.data?.status !== 200 || query.state.data.data.state !== "pending") return false;
        return slow ? SLOW_POLL_MS : POLL_MS;
      },
    },
  });
  const data = q.data?.status === 200 ? q.data.data : undefined;
  const pending = data?.state === "pending";
  useEffect(() => {
    if (!pending) return;
    const timer = setTimeout(() => setSlow(true), SLOW_AFTER_MS);
    return () => clearTimeout(timer);
  }, [pending]);

  if (!can("dbt:plan:read")) return null;
  if (isAbsent(q.error)) return null;
  // Nothing until the first answer, so that a section that will not exist never flashes.
  if (!data && !q.isError) return null;

  const [brings, takesBack] = HEADINGS[status];
  const note = (text: string) => <p className="text-sm text-muted-foreground">{text}</p>;

  return (
    <section aria-labelledby="dep-issues" className="space-y-3">
      <h2 id="dep-issues" className="text-base font-semibold">
        Issues in this deployment
      </h2>
      {q.isError || !data ? (
        <div className="grid gap-2">
          <Alert variant="destructive">
            <AlertDescription>{errorText(q.error, "Could not load the issues of this deployment.")}</AlertDescription>
          </Alert>
          <Button type="button" variant="outline" size="sm" className="justify-self-start" onClick={() => void q.refetch()}>
            Retry
          </Button>
        </div>
      ) : data.state === "pending" ? (
        <p role="status" className="text-sm text-muted-foreground">
          {slow ? "Still reading. Egret looks again every minute." : "Egret is reading what these releases contain."}
        </p>
      ) : data.state === "unavailable" ? (
        note("Egret could not read what these releases contain.")
      ) : data.same_release ? (
        note("This deployment runs the same release again, so it delivers no new change.")
      ) : data.brings.length === 0 && data.takes_back.length === 0 ? (
        note("This deployment neither delivers nor takes back an issue.")
      ) : (
        <>
          <IssueList ws={ws} heading={brings} issues={data.brings} />
          <IssueList ws={ws} heading={takesBack} issues={data.takes_back} />
          {data.truncated ? note("Only the first 100 are shown.") : null}
        </>
      )}
    </section>
  );
}
