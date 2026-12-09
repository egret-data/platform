import { useState } from "react";
import { Link, useNavigate } from "react-router-dom";
import { GitPullRequest } from "lucide-react";
import { useDbtListChangeRequests } from "@/api/generated/dbt/dbt";
import type { DbtProjectDto } from "@/api/generated/model";
import { StatusBadge } from "@/components/ui/status-badge";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { CreateChangeRequestDialog } from "@/components/dbt/changes/CreateChangeRequestDialog";
import { CI_STATE_LABEL, CI_STATE_TONE, CR_STATUS_LABEL, crPath, crSummary } from "@/routes/dbt/changes/crStatus";

/**
 * The status bar's answer to "is this branch up for review?": the open change request of the
 * branch with its CI state, or, for a branch of your own with none, the way to create one. It says
 * nothing when the project has no Git host, or the user may not read change requests.
 */
export function StudioChangeRequest({ ws, projectId, project, branch }: { ws: string; projectId: string; project: DbtProjectDto | null; branch: string }) {
  const can = useWorkspacePermission();
  const nav = useNavigate();
  const [creating, setCreating] = useState(false);
  const canRead = can("dbt:cr:read");
  const query = useDbtListChangeRequests(
    ws,
    projectId,
    { branch, status: "open", limit: 1 },
    { query: { retry: false, enabled: canRead && branch !== "", refetchInterval: 15000 } },
  );
  if (!canRead || branch === "" || query.isError || query.isLoading) return null;
  const cr = query.data?.status === 200 ? query.data.data.items[0] : undefined;

  if (cr) {
    return (
      <Link
        to={crPath(ws, projectId, cr.number)}
        data-testid="dbt-status-cr"
        title={crSummary(cr)}
        className="flex items-center gap-1.5 rounded px-1 text-foreground hover:bg-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
      >
        <GitPullRequest className="h-3 w-3" aria-hidden />
        Change request #{cr.number}
        <StatusBadge tone={CI_STATE_TONE[cr.ci.state]} className="px-1.5 py-0 text-xs">
          {CI_STATE_LABEL[cr.ci.state]}
        </StatusBadge>
        <span className="sr-only">{CR_STATUS_LABEL[cr.status]}</span>
      </Link>
    );
  }
  const isDefault = branch === (project?.default_branch ?? "main");
  if (isDefault || !can("dbt:cr:create")) return null;
  return (
    <>
      <button
        type="button"
        data-testid="dbt-status-create-cr"
        onClick={() => setCreating(true)}
        className="flex items-center gap-1.5 rounded px-1 text-foreground hover:bg-accent focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
      >
        <GitPullRequest className="h-3 w-3" aria-hidden />
        Create change request
      </button>
      {creating ? (
        <CreateChangeRequestDialog
          ws={ws}
          projectId={projectId}
          branch={branch}
          defaultBase={project?.default_branch ?? "main"}
          open
          canPush
          onOpenChange={setCreating}
          onCreated={(c) => {
            setCreating(false);
            nav(crPath(ws, projectId, c.number));
          }}
        />
      ) : null}
    </>
  );
}
