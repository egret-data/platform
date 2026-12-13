import { Navigate, useParams } from "react-router-dom";
import { Settings } from "lucide-react";
import { ListPageShell } from "@/components/explore/ListPageShell";
import { ListStates } from "@/components/explore/ListStates";
import { EmptyState } from "@/components/explore/EmptyState";
import { EntityLink } from "@/components/ui/entity-link";
import { ScrollX } from "@/components/ui/scroll-cue";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { dbtErrorKind } from "@/components/dbt/dbtErrors";
import { useProjectScope } from "@/routes/dbt/deploy/useProjectScope";

/**
 * "Project settings" in the sidebar. Settings belong to one project: with one project in the
 * workspace this opens its Environments tab (environments, jobs and the promotion policy);
 * with several it asks which.
 */
export default function ProjectSettingsEntry() {
  const ws = useParams().workspace!;
  const scope = useProjectScope(ws);
  if (scope.projects.length === 1) {
    return <Navigate to={`/pipelines/${ws}/projects/${scope.projects[0].id}?tab=environments`} replace />;
  }
  return (
    <ListPageShell title="Project settings" description="Choose a project to edit its environments, jobs and promotion policy.">
      <ListStates
        isLoading={scope.isLoading}
        isError={scope.isError}
        error={dbtErrorKind(scope.error) === "not_implemented" ? new Error("The dbt service is not available yet on this server.") : scope.error}
        errorText="Could not load dbt projects."
        hasData={scope.projects.length > 0}
        skeletonCols={2}
        empty={<EmptyState icon={Settings} title="No dbt projects yet" description="Connect a Git repository in Develop first." />}
      >
        <ScrollX>
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead>Project</TableHead>
                <TableHead>Branch</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {scope.projects.map((p) => (
                <TableRow key={p.id}>
                  <TableCell>
                    <EntityLink to={`/pipelines/${ws}/projects/${p.id}?tab=environments`}>{p.name}</EntityLink>
                  </TableCell>
                  <TableCell className="font-mono text-xs">{p.default_branch}</TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        </ScrollX>
      </ListStates>
    </ListPageShell>
  );
}
