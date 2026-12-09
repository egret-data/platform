import { Check, Minus } from "lucide-react";
import { useQuery } from "@tanstack/react-query";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { ScrollX } from "@/components/ui/scroll-cue";
import { ListSkeleton } from "@/components/explore/ListSkeleton";
import { apiJson } from "@/api/client";
import { dbtErrorKind, dbtErrorMessage } from "@/components/dbt/dbtErrors";
import { Forbidden } from "@/routes/Forbidden";

/**
 * `GET /environments/{env}/access` is not in openapi.json yet (contract §7), so its shape lives here
 * until the backend lands and `npm run gen:api` produces it. Replace this type then.
 */
export interface EnvAccessItem {
  principal_kind: "user" | "role" | "group";
  principal_id: string;
  principal_name: string;
  can_request: boolean;
  can_approve: boolean;
  can_rollback: boolean;
}
export interface EnvAccess {
  environment_id: string;
  /** False when the list is empty and everyone with the deploy permission may deploy. */
  restricted: boolean;
  items: EnvAccessItem[];
}

const yes = (v: boolean, what: string) => (v ? <Check className="h-4 w-4 text-success" aria-label={`Can ${what}`} /> : <Minus className="h-4 w-4 text-muted-foreground" aria-label={`Cannot ${what}`} />);

/** Who may request, approve and roll back deployments in one environment. Read-only here; the list is set through the API. */
export function EnvironmentAccessDialog({ ws, projectId, envId, envName, onClose }: { ws: string; projectId: string; envId: string; envName: string; onClose: () => void }) {
  const q = useQuery({
    queryKey: ["dbt", "env-access", ws, projectId, envId],
    queryFn: () => apiJson<EnvAccess>(`/ws/${encodeURIComponent(ws)}/dbt/projects/${encodeURIComponent(projectId)}/environments/${encodeURIComponent(envId)}/access`),
    retry: false,
  });
  return (
    <Dialog open onOpenChange={(o) => (!o ? onClose() : undefined)}>
      <DialogContent className="max-w-2xl">
        <DialogHeader>
          <DialogTitle>Deploy access: {envName}</DialogTitle>
          <DialogDescription>Who may deploy to this environment, on top of the dbt:deploy permission.</DialogDescription>
        </DialogHeader>
        {q.isLoading ? (
          <ListSkeleton rows={3} cols={4} />
        ) : q.isError ? (
          dbtErrorKind(q.error) === "forbidden" ? (
            <Forbidden level="section" reason="You need the dbt:environment:read permission to see who can deploy here." />
          ) : (
            <Alert variant="destructive">
              <AlertDescription className="flex flex-wrap items-center justify-between gap-2">
                <span>{dbtErrorKind(q.error) === "not_implemented" ? "Deploy access is not available on this server yet." : dbtErrorMessage(q.error, "Could not load deploy access.")}</span>
                <Button size="sm" variant="outline" onClick={() => void q.refetch()}>
                  Try again
                </Button>
              </AlertDescription>
            </Alert>
          )
        ) : !q.data || q.data.items.length === 0 ? (
          <p className="text-sm text-muted-foreground" data-testid="access-empty">
            No one is listed, so everyone with the dbt:deploy permission can deploy to {envName}. Add people or groups to restrict it.
          </p>
        ) : (
          <ScrollX>
            <Table data-testid="access-table">
              <TableHeader>
                <TableRow>
                  <TableHead>Who</TableHead>
                  <TableHead>Request</TableHead>
                  <TableHead>Approve</TableHead>
                  <TableHead>Roll back</TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {q.data.items.map((i) => (
                  <TableRow key={`${i.principal_kind}:${i.principal_id}`}>
                    <TableCell>
                      <span className="font-medium">{i.principal_name}</span> <span className="text-xs text-muted-foreground">{i.principal_kind}</span>
                    </TableCell>
                    <TableCell>{yes(i.can_request, "request")}</TableCell>
                    <TableCell>{yes(i.can_approve, "approve")}</TableCell>
                    <TableCell>{yes(i.can_rollback, "roll back")}</TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          </ScrollX>
        )}
      </DialogContent>
    </Dialog>
  );
}
