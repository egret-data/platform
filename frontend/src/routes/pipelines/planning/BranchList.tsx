import { useState } from "react";
import { Link, useNavigate } from "react-router-dom";
import { useQueryClient } from "@tanstack/react-query";
import { Copy, GitBranch, X } from "lucide-react";
import { toast } from "sonner";
import type { DbtPlanningBranch, DbtProjectDto } from "@/api/generated/model";
import { planningKeys } from "@/api/planning";
import { CreateChangeRequestDialog } from "@/components/dbt/changes/CreateChangeRequestDialog";
import { IconButton } from "@/components/ui/icon-button";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { crPath } from "@/routes/dbt/changes/crStatus";

const ACTION =
  "rounded-sm text-primary hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring";

/** The issue's branches that no pull request has been opened from yet. */
export function BranchList({
  ws,
  issueKey,
  branches,
  projects,
  showProject,
  onRemove,
  removing = false,
}: {
  ws: string;
  issueKey: string;
  branches: DbtPlanningBranch[];
  projects: DbtProjectDto[];
  showProject: boolean;
  /** Left out when this person may not take a branch off the issue. */
  onRemove?: (branch: DbtPlanningBranch) => void;
  removing?: boolean;
}) {
  const can = useWorkspacePermission();
  const nav = useNavigate();
  const qc = useQueryClient();
  const [opening, setOpening] = useState<DbtPlanningBranch | null>(null);
  const [uncopied, setUncopied] = useState<DbtPlanningBranch | null>(null);
  const openingBase = projects.find((p) => p.id === opening?.project.id)?.default_branch;

  async function copy(branch: DbtPlanningBranch) {
    setUncopied(null);
    try {
      await navigator.clipboard.writeText(branch.git_command);
      toast.success("Git command copied");
    } catch {
      setUncopied(branch);
    }
  }

  return (
    <>
      <ul className="grid gap-2">
        {branches.map((branch) => {
          const canOpen = can("dbt:cr:create") && projects.some((p) => p.id === branch.project.id);
          return (
            <li key={`${branch.project.id}-${branch.name}`} className="flex items-start gap-2">
              <GitBranch aria-hidden="true" className="mt-1 size-3.5 shrink-0 text-muted-foreground" />
              <div className="min-w-0 flex-1">
                <div className="flex items-start gap-1">
                  <span className="min-w-0 flex-1 break-all font-mono text-xs leading-6">{branch.name}</span>
                  <IconButton
                    data-branch-copy=""
                    aria-label={`Copy git command for ${branch.name}`}
                    title="Copy git command"
                    onClick={() => void copy(branch)}
                  >
                    <Copy aria-hidden="true" className="size-3.5" />
                  </IconButton>
                  {onRemove ? (
                    <IconButton
                      aria-label={`Remove ${branch.name} from this issue`}
                      title="Remove from this issue"
                      disabled={removing}
                      onClick={() => onRemove(branch)}
                    >
                      <X aria-hidden="true" className="size-3.5" />
                    </IconButton>
                  ) : null}
                </div>
                {showProject ? <span className="block text-xs text-muted-foreground">{branch.project.name}</span> : null}
                <div className="flex flex-wrap gap-x-3">
                  {canOpen ? (
                    <button type="button" className={ACTION} onClick={() => setOpening(branch)}>
                      Create pull request
                    </button>
                  ) : null}
                  {branch.studio_href ? (
                    <Link to={branch.studio_href} className={ACTION}>
                      Open in Studio
                    </Link>
                  ) : null}
                </div>
                {uncopied?.name === branch.name && uncopied.project.id === branch.project.id ? (
                  <div className="mt-1 text-xs">
                    <p role="alert" className="text-destructive">
                      Could not copy. Select the command instead.
                    </p>
                    <code className="block select-all break-all font-mono">{branch.git_command}</code>
                  </div>
                ) : null}
              </div>
            </li>
          );
        })}
      </ul>
      {onRemove ? (
        <p className="text-xs text-muted-foreground">Removing a branch from this issue keeps it on GitHub.</p>
      ) : null}
      {opening && openingBase !== undefined ? (
        <CreateChangeRequestDialog
          ws={ws}
          projectId={opening.project.id}
          branch={opening.name}
          defaultBase={openingBase}
          initialDescription={`Closes ${issueKey}`}
          open
          canPush={false}
          onOpenChange={(open) => (open ? undefined : setOpening(null))}
          onCreated={(cr) => {
            setOpening(null);
            void qc.invalidateQueries({ queryKey: planningKeys.all(ws) });
            nav(crPath(ws, opening.project.id, cr.number));
          }}
        />
      ) : null}
    </>
  );
}
