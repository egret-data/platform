import { Link } from "react-router-dom";
import { Settings } from "lucide-react";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { ciSettingsPath } from "@/components/dbt/ci/ciSettingsModel";

/**
 * Shown when the server answers `409 ci_not_configured`: the project has no CI environment, so no check can run.
 * Says why in plain words and leads to the CI settings; a reader who cannot change them is told who can.
 */
export function CiNotConfigured({ ws, projectId }: { ws: string; projectId: string }) {
  const can = useWorkspacePermission();
  const canEdit = can("dbt:policy:manage");
  return (
    <Alert role="alert" data-testid="ci-not-configured">
      <AlertDescription className="flex flex-wrap items-center justify-between gap-3">
        <span className="min-w-0">
          <span className="block font-medium">CI is not set up for this project yet.</span>
          <span className="block text-sm text-muted-foreground">
            CI builds a change in its own schema, and it needs an environment to run in. {canEdit ? "Choose one in the CI settings, then run the checks again." : "Ask someone who can manage the project policy (dbt:policy:manage) to choose one."}
          </span>
        </span>
        <Button asChild size="sm" variant="outline">
          <Link to={ciSettingsPath(ws, projectId)} data-testid="open-ci-settings">
            <Settings className="mr-1 h-4 w-4" aria-hidden /> {canEdit ? "Open CI settings" : "View CI settings"}
          </Link>
        </Button>
      </AlertDescription>
    </Alert>
  );
}
