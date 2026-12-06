import type { ProjectTabId } from "@/routes/dbt/projectTabs";

/**
 * Empty bodies of the deploy sections. 5a (Environments), 5b (Jobs) and 6
 * (Runs) replace each one once the P3 openapi is fixed; this frame depends on
 * no DTO.
 */
const COPY: Record<Exclude<ProjectTabId, "overview">, string> = {
  environments: "No environments yet.",
  jobs: "No jobs yet.",
  runs: "No runs yet.",
};

export function DeployTabPanel({ id }: { id: Exclude<ProjectTabId, "overview"> }) {
  return <p className="text-sm text-muted-foreground">{COPY[id]}</p>;
}
