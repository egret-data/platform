import { useState } from "react";
import { Link, useParams } from "react-router-dom";
import { useQueryClient } from "@tanstack/react-query";
import { Gauge, Pencil, Plus, Trash2 } from "lucide-react";
import { ListPageShell } from "@/components/explore/ListPageShell";
import { ListStates } from "@/components/explore/ListStates";
import { EmptyState } from "@/components/explore/EmptyState";
import { RelativeTime } from "@/components/explore/RelativeTime";
import { ScrollX } from "@/components/ui/scroll-cue";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { useDbtDeletePool, useDbtListPools } from "@/api/generated/dbt/dbt";
import type { DbtPoolDto } from "@/api/generated/model";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { Forbidden, isForbidden, refusalReason } from "@/routes/Forbidden";
import { DBT_NOT_CONFIGURED_MESSAGE, dbtErrorKind, isDbtNotConfigured } from "@/components/dbt/dbtErrors";
import { errBody, errCode } from "@/routes/dbt/pipelines/pipelineModel";
import { errorText } from "@/lib/errorText";
import { PoolDialog } from "./PoolDialog";
import { AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription, AlertDialogFooter, AlertDialogHeader, AlertDialogTitle } from "@/components/ui/alert-dialog";

const MANAGE = "dbt:manage";
const slotText = (used: number, total: number) => `${used}/${total}`;

/**
 * Concurrency pools (UX §2.2 screen 9): the limit pipelines of a workspace share, per environment kind.
 * Writes need `dbt:manage`; the button is disabled with the reason, never hidden. Lowering slots below
 * what is in use is allowed and applies as runs finish.
 */
export default function PoolsPage() {
  const ws = useParams().workspace!;
  const can = useWorkspacePermission();
  const qc = useQueryClient();
  const q = useDbtListPools(ws, { query: { retry: false } });
  const pools = q.data?.status === 200 ? q.data.data.items : [];
  const [dialog, setDialog] = useState<{ pool?: DbtPoolDto } | null>(null);
  const [drop, setDrop] = useState<DbtPoolDto | null>(null);
  const [dropError, setDropError] = useState<{ text: string; pipelines: { project_id: string; name: string }[] } | null>(null);
  const del = useDbtDeletePool();
  const manage = can(MANAGE);
  const reason = manage ? undefined : `You need the ${MANAGE} permission to change pools.`;

  const notEnabled = q.isError && dbtErrorKind(q.error) === "not_implemented";

  if (q.isError && isForbidden(q.error)) return <Forbidden reason={refusalReason(q.error, "You need the dbt:read permission to see pools.")} />;

  const confirmDelete = async () => {
    if (!drop) return;
    setDropError(null);
    try {
      await del.mutateAsync({ workspace: ws, name: drop.name });
      await qc.invalidateQueries({ queryKey: ["/api/ws", ws] });
      await q.refetch();
      setDrop(null);
    } catch (e) {
      const code = errCode(e);
      const list = errBody(e).pipelines;
      setDropError({
        text: code === "pool_in_use" ? "Pipelines still use this pool. Move them to another pool first:" : code === "pool_not_found" ? "This pool is already gone." : errorText(e, "Could not delete the pool."),
        pipelines: Array.isArray(list) ? (list as { project_id: string; name: string }[]) : drop.pipelines,
      });
      if (code === "pool_not_found") await q.refetch();
    }
  };

  if (isDbtNotConfigured(q.error)) {
    return (
      <ListPageShell title="Concurrency pools" description="A pool caps how many runs of the pipelines that use it go at once.">
        <div data-testid="pools-not-configured">
          <EmptyState icon={Gauge} title="dbt is not switched on for this server" description={DBT_NOT_CONFIGURED_MESSAGE} />
        </div>
      </ListPageShell>
    );
  }

  if (notEnabled) {
    return (
      <ListPageShell title="Concurrency pools" description="A pool caps how many runs of the pipelines that use it go at once.">
        <div data-testid="pools-not-enabled">
          <EmptyState
            icon={Gauge}
            title="Pools are not turned on in this version"
            description="Concurrency pools are planned for a later release. Until then pipelines run without a shared limit, and there is nothing to create or edit here."
          />
        </div>
      </ListPageShell>
    );
  }

  return (
    <ListPageShell
      title="Concurrency pools"
      description="A pool caps how many runs of the pipelines that use it go at once. Production and staging have their own slots."
      action={
        <Button data-testid="new-pool" aria-disabled={!manage} title={reason} onClick={() => manage && setDialog({})}>
          <Plus className="mr-1 h-4 w-4" aria-hidden="true" />
          New pool
        </Button>
      }
    >
      <ListStates
        isLoading={q.isLoading}
        isError={q.isError}
        error={q.error}
        errorText="Could not load pools."
        hasData={pools.length > 0}
        skeletonCols={6}
        empty={
          <EmptyState
            icon={Gauge}
            title="No pools"
            description="Pipelines without a pool run without a shared limit."
            action={
              <Button variant="outline" aria-disabled={!manage} title={reason} onClick={() => manage && setDialog({})}>
                New pool
              </Button>
            }
          />
        }
      >
        <ScrollX>
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead>Name</TableHead>
                <TableHead>Production</TableHead>
                <TableHead>Staging</TableHead>
                <TableHead>Waiting</TableHead>
                <TableHead>Pipelines</TableHead>
                <TableHead>Updated</TableHead>
                <TableHead className="w-24">
                  <span className="sr-only">Actions</span>
                </TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {pools.map((p) => {
                const over = p.used.production > p.slots.production || p.used.staging > p.slots.staging;
                return (
                  <TableRow key={p.name} data-testid={`pool-${p.name}`}>
                    <TableCell>
                      <Link to={`${p.name}`} className="font-medium underline-offset-2 hover:underline" data-testid={`pool-link-${p.name}`}>{p.name}</Link>
                      {p.description ? <div className="text-xs text-muted-foreground">{p.description}</div> : null}
                    </TableCell>
                    <TableCell className="text-sm tabular-nums" data-testid={`used-prod-${p.name}`}>
                      {slotText(p.used.production, p.slots.production)}
                    </TableCell>
                    <TableCell className="text-sm tabular-nums">{slotText(p.used.staging, p.slots.staging)}</TableCell>
                    <TableCell className="text-sm tabular-nums">{p.waiting.production + p.waiting.staging}</TableCell>
                    <TableCell className="text-sm">
                      {p.pipelines.length === 0 ? (
                        "—"
                      ) : (
                        <ul className="flex flex-wrap gap-x-2">
                          {p.pipelines.map((r) => (
                            <li key={`${r.project_id}/${r.name}`}>
                              <Link to={`/pipelines/${ws}/${r.project_id}/${r.name}`} className="underline-offset-2 hover:underline">
                                {r.name}
                              </Link>
                            </li>
                          ))}
                        </ul>
                      )}
                      {over ? <div className="text-xs text-muted-foreground">Applies as runs finish.</div> : null}
                    </TableCell>
                    <TableCell className="text-sm">
                      <RelativeTime iso={p.updated_at} />
                    </TableCell>
                    <TableCell>
                      <div className="flex gap-1">
                        <Button size="icon" variant="ghost" aria-label={`Edit ${p.name}`} aria-disabled={!manage} title={reason ?? `Edit ${p.name}`} onClick={() => manage && setDialog({ pool: p })}>
                          <Pencil className="h-4 w-4" aria-hidden="true" />
                        </Button>
                        <Button size="icon" variant="ghost" aria-label={`Delete ${p.name}`} aria-disabled={!manage} title={reason ?? `Delete ${p.name}`} onClick={() => manage && (setDropError(null), setDrop(p))}>
                          <Trash2 className="h-4 w-4" aria-hidden="true" />
                        </Button>
                      </div>
                    </TableCell>
                  </TableRow>
                );
              })}
            </TableBody>
          </Table>
        </ScrollX>
      </ListStates>

      {dialog ? <PoolDialog ws={ws} pool={dialog.pool} onClose={() => setDialog(null)} onSaved={() => q.refetch()} /> : null}

      <AlertDialog open={!!drop} onOpenChange={(o) => !o && setDrop(null)}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>Delete pool {drop?.name}?</AlertDialogTitle>
            <AlertDialogDescription>A pool nothing uses can be deleted. This cannot be undone.</AlertDialogDescription>
          </AlertDialogHeader>
          {dropError ? (
            <Alert variant="destructive" data-testid="delete-error">
              <AlertDescription>
                {dropError.text}
                {dropError.pipelines.length > 0 ? (
                  <ul className="mt-1 list-disc pl-5">
                    {dropError.pipelines.map((r) => (
                      <li key={`${r.project_id}/${r.name}`}>{r.name}</li>
                    ))}
                  </ul>
                ) : null}
              </AlertDescription>
            </Alert>
          ) : null}
          <AlertDialogFooter>
            <AlertDialogCancel>Cancel</AlertDialogCancel>
            <AlertDialogAction
              data-testid="delete-pool-confirm"
              onClick={(e) => {
                e.preventDefault();
                void confirmDelete();
              }}
            >
              Delete
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </ListPageShell>
  );
}
