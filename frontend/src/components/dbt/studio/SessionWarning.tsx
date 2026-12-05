import { TriangleAlert } from "lucide-react";
import { Button } from "@/components/ui/button";
import { sessionWarning } from "../dbtErrors";

/**
 * A `ready` session can carry a `warning`. It never blocks the Studio: the user can still work and
 * commit or discard from Git changes. Nothing is shown when there is none.
 */
export function SessionWarning({ warning, onRestart, busy }: { warning: string | null | undefined; onRestart: () => void; busy: boolean }) {
  const w = sessionWarning(warning);
  if (!w) return null;
  const pending = w.code === "default_branch_pending";
  return (
    <div role="status" aria-label="Session warning" data-testid="dbt-session-warning" className="flex shrink-0 flex-wrap items-start gap-x-3 gap-y-2 border-b border-warning/40 bg-warning/10 px-3 py-2 text-sm text-foreground">
      <TriangleAlert className="mt-0.5 h-4 w-4 shrink-0 text-warning" aria-hidden />
      <div className="min-w-0 flex-1 space-y-1">
        {pending ? (
          <>
            <p className="font-medium">The default branch changed, but this session is still on the old branch.</p>
            <p>
              Uncommitted or untracked files stop the switch, so they were left untouched. Commit or discard them in Git changes, then restart the session.
            </p>
          </>
        ) : null}
        {w.detail ? <p className="break-words font-mono text-xs text-muted-foreground" data-testid="dbt-session-warning-detail">{w.detail}</p> : null}
      </div>
      <Button size="sm" variant="outline" onClick={onRestart} disabled={busy}>
        Restart session
      </Button>
    </div>
  );
}
