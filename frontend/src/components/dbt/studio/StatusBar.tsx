import { ChevronUp } from "lucide-react";
import {
  DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuSeparator, DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import type { DbtProjectDto, DbtSessionDto } from "@/api/generated/model";

const DOT: Record<string, string> = {
  ready: "bg-success",
  starting: "bg-highlight",
  provisioning: "bg-highlight",
  stopping: "bg-highlight",
  stopped: "bg-muted-foreground",
  failed: "bg-destructive",
};

export function StatusBar({
  session,
  project,
  engineName,
  onRestart,
  onDeps,
  onClean,
  busy,
}: {
  session: DbtSessionDto;
  project: DbtProjectDto | null;
  engineName: string | null;
  onRestart: () => void;
  onDeps: () => void;
  onClean: () => void;
  busy: boolean;
}) {
  return (
    <div role="status" aria-label="Session status" className="flex shrink-0 flex-wrap items-center gap-x-4 gap-y-0.5 border-t bg-muted/40 px-3 py-1 text-xs text-muted-foreground" data-testid="dbt-status-bar">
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
      <span title="Engine of this project">Engine: <span className="text-foreground">{engineName ?? project?.engine_database_id ?? "—"}</span></span>
      <span title="The dbt version the project is configured for">dbt {project?.dbt_version ?? "—"}</span>
      <span title="Where your models are built while you develop">
        Schema:{" "}
        <span className="font-mono text-foreground">
          {session.personal_schema ? `${project?.dev_catalog ?? ""}${project ? "." : ""}${session.personal_schema}` : "—"}
        </span>
      </span>
    </div>
  );
}
