import type { ProjectTabId } from "@/routes/dbt/projectTabs";
import { EnvironmentsTab } from "@/routes/dbt/deploy/EnvironmentsTab";
import { JobsTab } from "@/routes/dbt/deploy/JobsTab";
import { GitConnectionTab } from "@/routes/dbt/deploy/GitConnectionTab";
import { PolicyPanel } from "@/components/dbt/review/PolicyPanel";
import { CiSettingsPanel } from "@/components/dbt/ci/CiSettingsPanel";
import { RunsTab } from "@/routes/dbt/deploy/RunsTab";
import { ExternalAssetsTab } from "@/routes/dbt/assets/ExternalAssetsTab";

/**
 * The deploy sections of the project page: Assets, Environments, Jobs, Runs and Git connection.
 */
export function DeployTabPanel({ id, ws, projectId }: { id: Exclude<ProjectTabId, "overview">; ws: string; projectId: string }) {
  if (id === "assets") return <ExternalAssetsTab ws={ws} projectId={projectId} />;
  if (id === "environments") return <EnvironmentsTab ws={ws} projectId={projectId} />;
  if (id === "jobs") return <JobsTab ws={ws} projectId={projectId} />;
  if (id === "policy") return <PolicyPanel ws={ws} projectId={projectId} />;
  if (id === "ci") return <CiSettingsPanel ws={ws} projectId={projectId} />;
  if (id === "git") return <GitConnectionTab ws={ws} projectId={projectId} />;
  return <RunsTab ws={ws} projectId={projectId} />;
}
