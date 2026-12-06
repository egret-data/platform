import type { ProjectTabId } from "@/routes/dbt/projectTabs";
import { EnvironmentsTab } from "@/routes/dbt/deploy/EnvironmentsTab";
import { JobsTab } from "@/routes/dbt/deploy/JobsTab";

/**
 * The deploy sections of the project page. Environments and Jobs are real;
 * Runs is still an empty frame until the runner lands (P3 PR 6).
 */
export function DeployTabPanel({ id, ws, projectId }: { id: Exclude<ProjectTabId, "overview">; ws: string; projectId: string }) {
  if (id === "environments") return <EnvironmentsTab ws={ws} projectId={projectId} />;
  if (id === "jobs") return <JobsTab ws={ws} projectId={projectId} />;
  return <p className="mt-4 text-sm text-muted-foreground">No runs yet.</p>;
}
