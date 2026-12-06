import type { ProjectTabId } from "@/routes/dbt/projectTabs";
import { EnvironmentsTab } from "@/routes/dbt/deploy/EnvironmentsTab";
import { JobsTab } from "@/routes/dbt/deploy/JobsTab";
import { RunsTab } from "@/routes/dbt/deploy/RunsTab";

/**
 * The deploy sections of the project page: Environments, Jobs and Runs.
 */
export function DeployTabPanel({ id, ws, projectId }: { id: Exclude<ProjectTabId, "overview">; ws: string; projectId: string }) {
  if (id === "environments") return <EnvironmentsTab ws={ws} projectId={projectId} />;
  if (id === "jobs") return <JobsTab ws={ws} projectId={projectId} />;
  return <RunsTab ws={ws} projectId={projectId} />;
}
