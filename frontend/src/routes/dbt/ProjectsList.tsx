import { useMemo } from "react";
import { Link, useParams } from "react-router-dom";
import { Plus, TerminalSquare } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { EntityLink } from "@/components/ui/entity-link";
import { ListPageShell } from "@/components/explore/ListPageShell";
import { ListStates } from "@/components/explore/ListStates";
import { EmptyState } from "@/components/explore/EmptyState";
import { RelativeTime } from "@/components/explore/RelativeTime";
import { ScrollX } from "@/components/ui/scroll-cue";
import { useDbtListProjects } from "@/api/generated/dbt/dbt";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { Forbidden, isForbidden, refusalReason } from "@/routes/Forbidden";
import { dbtErrorKind } from "@/components/dbt/dbtErrors";

/** The project list: `dbt:read` sees it, `dbt:manage` also creates and edits. */
export default function ProjectsList() {
  const ws = useParams().workspace!;
  const can = useWorkspacePermission();
  const canManage = can("dbt:manage");
  const { data: envelope, isLoading, isError, error, refetch } = useDbtListProjects(ws, { query: { retry: false } });
  const projects = useMemo(() => (envelope?.status === 200 ? envelope.data : []), [envelope]);

  if (isError && isForbidden(error)) {
    return <Forbidden reason={refusalReason(error, "You need the dbt:read permission to see dbt projects.")} />;
  }

  return (
    <ListPageShell
      title="dbt Studio"
      description="dbt projects in this workspace. Open one to develop models in the browser."
      action={
        canManage ? (
          <Button asChild size="sm">
            <Link to="new">
              <Plus className="mr-1 h-4 w-4" /> Project
            </Link>
          </Button>
        ) : null
      }
    >
      <ListStates
        isLoading={isLoading}
        isError={isError}
        error={dbtErrorKind(error) === "not_implemented" ? new Error("The dbt service is not available yet on this server.") : error}
        errorText="Could not load dbt projects."
        onRetry={() => void refetch()}
        hasData={projects.length > 0}
        skeletonCols={5}
        empty={
          <EmptyState
            icon={TerminalSquare}
            title="No dbt projects yet"
            description={
              canManage
                ? "Connect a Git repository that holds a dbt project to start developing."
                : "Ask a workspace admin with dbt:manage to connect a repository."
            }
            action={
              canManage ? (
                <Button asChild size="sm">
                  <Link to="new">New project</Link>
                </Button>
              ) : undefined
            }
          />
        }
      >
        <ScrollX>
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead>Name</TableHead>
                <TableHead>Repository</TableHead>
                <TableHead>Branch</TableHead>
                <TableHead>Dev catalog</TableHead>
                <TableHead>Updated</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {projects.map((p) => (
                <TableRow key={p.id}>
                  <TableCell>
                    <EntityLink to={p.id}>{p.name}</EntityLink>
                  </TableCell>
                  <TableCell className="max-w-[24rem] truncate font-mono text-xs" title={p.repo_url}>
                    {p.repo_url}
                    {p.subdirectory ? <span className="text-muted-foreground"> / {p.subdirectory}</span> : null}
                  </TableCell>
                  <TableCell className="font-mono text-xs">{p.default_branch}</TableCell>
                  <TableCell className="font-mono text-xs">{p.dev_catalog}</TableCell>
                  <TableCell>
                    <RelativeTime iso={p.updated_at} />
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        </ScrollX>
      </ListStates>
    </ListPageShell>
  );
}
