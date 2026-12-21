import { ChevronUp, GitBranch, Lock } from "lucide-react";
import {
  DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuSeparator, DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import type { DbtProjectDto, DbtSessionDto } from "@/api/generated/model";
import { StudioChangeRequest } from "@/components/dbt/changes/StudioChangeRequest";

const DOT: Record<string, string> = {
  ready: "bg-success",
  starting: "bg-highlight",
  provisioning: "bg-highlight",
  stopping: "bg-highlight",
  stopped: "bg-muted-foreground",
  failed: "bg-destructive",
};

export function StatusBar({
  ws,
  projectId,
  session,
  project,
  engineName,
  onRestart,
  onDeps,
  onClean,
  busy,
}: {
  ws: string;
  projectId: string;
  session: DbtSessionDto;
  project: DbtProjectDto | null;
  engineName: string | null;
  onRestart: () => void;
  onDeps: () => void;
  onClean: () => void;
  busy: boolean;
}) {
  const branch = session.branch ?? session.git?.branch ?? "";
  return (
    // One line at every width: at 390px wrapping produced three rows and ate the editor
    // (KI-439); the row scrolls sideways instead.
    <div role="status" aria-label="Session status" className="flex shrink-0 items-center gap-x-4 overflow-x-auto border-t bg-muted/40 px-3 py-1 text-xs whitespace-nowrap text-muted-foreground" data-testid="dbt-status-bar">
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <button type="button" className="flex items-center gap-1.5 rounded px-1 text-foreground hover:bg-accent" aria-label="Session menu">
            <span className={`h-2 w-2 rounded-full ${DOT[session.state] ?? "bg-muted-foreground"}`} aria-hidden />
            Session {session.state}
            <ChevronUp className="h-3 w-3" />
          </button>
        </DropdownMenuTrigger>
        <DropdownMenuContent align="start" side="top">
          <DropdownMenuItem disabled={busy} onSelect={onRestart}>
            Restart session
          </DropdownMenuItem>
          <DropdownMenuSeparator />
          <DropdownMenuItem disabled={busy} onSelect={onDeps}>
            Run dbt deps
          </DropdownMenuItem>
          <DropdownMenuItem disabled={busy} onSelect={onClean}>
            Run dbt clean
          </DropdownMenuItem>
        </DropdownMenuContent>
      </DropdownMenu>
      <span title="Current git branch" className="flex items-center gap-1" data-testid="dbt-status-branch">
        <GitBranch className="h-3 w-3" aria-hidden />
        <span className="font-mono text-foreground">{branch || "—"}</span>
        {session.git?.protected_branch ? (
          <span className="flex items-center gap-0.5" title="Protected branch: commits go on a branch of your own">
            <Lock className="h-3 w-3" aria-hidden />
            protected
          </span>
        ) : null}
      </span>
      <StudioChangeRequest ws={ws} projectId={projectId} project={project} branch={branch} />
      <span title="Engine of this project">Engine: <span className="text-foreground">{engineName ?? project?.engine_database_id ?? "—"}</span></span>
      <span title="The dbt-core version the session server is running" data-testid="dbt-status-version">
        dbt {session.dbt_version ?? "—"}
      </span>
      <span title="Where your models are built while you develop">
        Schema:{" "}
        <span className="font-mono text-foreground">
          {session.personal_schema ? `${project?.dev_catalog ?? ""}${project ? "." : ""}${session.personal_schema}` : "—"}
        </span>
      </span>
    </div>
  );
}
