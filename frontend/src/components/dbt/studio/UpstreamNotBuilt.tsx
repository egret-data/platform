import { Loader2 } from "lucide-react";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import type { StudioRuns } from "./useStudioRuns";

const ACTIVE = new Set(["queued", "running"]);

/**
 * Shown in place of the rows when Preview is refused with `upstream_not_built`: the models it reads from
 * are not in the user's personal schema yet. Offers the build, follows it, and previews again by itself.
 */
export function UpstreamNotBuilt({ runs, missing, buildSelect }: { runs: StudioRuns; missing: string[]; buildSelect: string }) {
  const can = useWorkspacePermission();
  const canBuild = can("dbt:develop");
  const row = runs.upstreamRow;
  const building = runs.buildingUpstream || (runs.upstream !== null && (row === null || ACTIVE.has(row.status)));
  const failed = row !== null && !ACTIVE.has(row.status) && row.status !== "success";
  const models = runs.upstream?.models ?? missing;
  const rerun = () => void runs.buildUpstream(missing);

  return (
    <div className="space-y-3 p-4 text-sm" data-testid="upstream-not-built">
      <p>
        This query reads from {missing.length === 1 ? "a model" : "models"} that {missing.length === 1 ? "is" : "are"} not built in your personal schema yet, so there is nothing to select from.
      </p>
      <ul className="list-disc pl-5 font-mono text-xs" aria-label="Models to build">
        {missing.map((m) => (
          <li key={m}>{m}</li>
        ))}
      </ul>
      <p className="text-muted-foreground">
        Build upstream runs <span className="font-mono">dbt build --select {buildSelect}</span> in your schema: these models and everything above them.
      </p>
      {building ? (
        <p className="flex items-center gap-2" role="status" data-testid="upstream-progress">
          <Loader2 className="h-4 w-4 animate-spin" aria-hidden />
          {row?.status === "queued" ? "Waiting to build" : "Building"} {models.length} {models.length === 1 ? "model" : "models"} and what they depend on… Preview runs again when it is done.
        </p>
      ) : null}
      {failed ? (
        <Alert variant="destructive" role="alert" data-testid="upstream-failed">
          <AlertDescription>
            {row.error ? `The build failed: ${row.error.replace(/\.$/, "")}.` : "The build failed."} Open the Commands tab for the log, fix the model, then try again.
          </AlertDescription>
        </Alert>
      ) : null}
      <div className="flex flex-wrap items-center gap-2">
        <Button size="sm" disabled={!canBuild || building} onClick={rerun} aria-describedby={canBuild ? undefined : "upstream-forbidden"}>
          {failed ? "Build upstream again" : "Build upstream"}
        </Button>
        {failed ? (
          <span className="text-xs text-muted-foreground">Or run the Preview again after fixing the model.</span>
        ) : null}
        {!canBuild ? (
          <span id="upstream-forbidden" className="text-xs text-muted-foreground" data-testid="upstream-forbidden">
            You need the dbt:develop permission to build in your schema.
          </span>
        ) : null}
      </div>
    </div>
  );
}
