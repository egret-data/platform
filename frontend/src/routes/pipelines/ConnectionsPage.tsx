import { Link, useParams } from "react-router-dom";
import { Database } from "lucide-react";
import { ListPageShell } from "@/components/explore/ListPageShell";
import { ListStates } from "@/components/explore/ListStates";
import { EmptyState } from "@/components/explore/EmptyState";
import { ScrollX } from "@/components/ui/scroll-cue";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { StatusBadge, type StatusTone } from "@/components/ui/status-badge";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { isFullConnection, useDatabases } from "@/api/databases";
import { Forbidden } from "@/routes/Forbidden";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { CONNECTIONS_PERMS } from "@/lib/pipelinesRoutes";
import { ApiError } from "@/api/client";

function tone(status: string): StatusTone {
  if (status === "ok") return "success";
  if (status === "error") return "destructive";
  return "neutral";
}

function label(status: string): string {
  if (status === "ok") return "Healthy";
  return status.charAt(0).toUpperCase() + status.slice(1);
}

/**
 * Read-only list of the connections a pipeline step may use (menu spec §3.3). Create, edit and test stay in
 * Workspace settings, so there is one place to change a connection: this page links there.
 * The server lists databases by workspace; its engine list needs a control-plane id, so engines are not shown
 * here, and "Used by" waits for the server to report it (spec §6 C1).
 */
export default function ConnectionsPage() {
  const ws = useParams().workspace!;
  const can = useWorkspacePermission();
  // No request without the permission the list needs: it would only answer 403.
  const allowed = can(CONNECTIONS_PERMS);
  const dbs = useDatabases(ws, { enabled: allowed });
  const canManage = can("workspace:manage_members");
  const settings = `/explore/${ws}/settings/engines`;

  if (!allowed || (dbs.isError && (dbs.error as ApiError | null)?.status === 403)) {
    return <Forbidden reason="You need permission to read connections in this workspace." />;
  }

  const rows = dbs.data ?? [];
  return (
    <ListPageShell
      title="Connections"
      description="Where pipeline steps can read and write. A sql step uses a connection by name."
      action={
        canManage ? (
          <Button variant="outline" asChild>
            <Link to={settings}>Manage connections</Link>
          </Button>
        ) : (
          <Button variant="outline" disabled title="Only a workspace admin can manage connections.">
            Manage connections
          </Button>
        )
      }
    >
      <ListStates
        isLoading={dbs.isLoading}
        isError={dbs.isError}
        error={dbs.error}
        errorText="Could not load connections."
        onRetry={() => void dbs.refetch()}
        hasData={rows.length > 0}
        skeletonCols={4}
        empty={
          <EmptyState
            icon={Database}
            title="No connections yet"
            description="Add a database in Workspace settings, then use it from a pipeline step."
          />
        }
      >
        <ScrollX>
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead>Name</TableHead>
                <TableHead>Type</TableHead>
                <TableHead>Host</TableHead>
                <TableHead>Status</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {rows.map((d) => (
                <TableRow key={d.id}>
                  <TableCell className="font-medium">{d.name}</TableCell>
                  <TableCell>
                    <Badge variant="secondary">{d.engine}</Badge>
                  </TableCell>
                  <TableCell className="font-mono text-muted-foreground">
                    {isFullConnection(d) ? `${d.host}:${d.port}` : "—"}
                  </TableCell>
                  <TableCell>
                    {isFullConnection(d) ? <StatusBadge tone={tone(d.status)}>{label(d.status)}</StatusBadge> : "—"}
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
