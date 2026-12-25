import { useCallback, useMemo, useState } from "react";
import { Search, Sheet, Trash2 } from "lucide-react";
import { useNavigate, useParams, useSearchParams } from "react-router-dom";
import { toast } from "sonner";

import { isSheetsNotEnabled, useWorkbookMutations, useWorkbooks } from "@/api/sheets";
import type { WorkbookSummary } from "@/api/generated/model";
import { ConfirmTrashDialog } from "@/components/explore/ConfirmActionDialog";
import { EmptyState } from "@/components/explore/EmptyState";
import { useAuth } from "@/auth/useAuth";
import { canManageWorkbook } from "@/lib/sheetPermissions";
import { ListPageShell } from "@/components/explore/ListPageShell";
import { ListStates } from "@/components/explore/ListStates";
import { ListToolbarButton } from "@/components/explore/ListToolbarButton";
import { RelativeTime } from "@/components/explore/RelativeTime";
import { RowActionsMenu } from "@/components/explore/RowActionsMenu";
import { SortableHeader, type SortState } from "@/components/explore/SortableHeader";
import { SummaryStrip } from "@/components/explore/SummaryStrip";
import { OpenSourceDialog, type OpenSourceInitial, type SourceType } from "@/components/sheets/dialogs/OpenSourceDialog";
import { Button } from "@/components/ui/button";
import { ConfirmDeleteDialog } from "@/components/ui/confirm-delete-dialog";
import { DropdownMenuItem, DropdownMenuSeparator } from "@/components/ui/dropdown-menu";
import { EntityLink } from "@/components/ui/entity-link";
import { Input } from "@/components/ui/input";
import { ScrollX } from "@/components/ui/scroll-cue";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { copyOrRestoreErrorText } from "@/components/sheets/sheetErrors";
import { MentionsMenu } from "@/components/sheets/collab/MentionsMenu";

type SortKey = "name" | "updated_at";
const NOUN = { singular: "workbook", plural: "workbooks" };
const SOURCE_TYPES: readonly string[] = ["table", "dataset", "saved_query", "sql"] satisfies SourceType[];

/** The dialog's starting point from a link (`?new=table&catalog=…`, used by the catalog page), or none. */
function initialFromParams(p: URLSearchParams): OpenSourceInitial | null {
  const t = p.get("new");
  if (!t || !SOURCE_TYPES.includes(t)) return null;
  return {
    type: t as SourceType,
    catalog: p.get("catalog") ?? undefined,
    schema: p.get("schema") ?? undefined,
    table: p.get("table") ?? undefined,
  };
}

export default function Sheets() {
  const ws = useParams().workspace!;
  const nav = useNavigate();
  const can = useWorkspacePermission();
  const canWrite = can("sheet:write");
  const canManage = can("sheet:manage");
  // Same rule as the workbook top bar and F3: owner or sheet:manage may trash, restore and delete.
  const { me } = useAuth();
  const canManageItem = useCallback((w: { created_by: string }) => canManageWorkbook(w, me, canManage), [me, canManage]);
  const [searchParams, setSearchParams] = useSearchParams();
  const linked = useMemo(() => initialFromParams(searchParams), [searchParams]);

  const [showTrash, setShowTrash] = useState(false);
  const live = useWorkbooks(ws, { trashed: false });
  const trashed = useWorkbooks(ws, { trashed: true });
  const { data, isLoading, isError, error } = showTrash ? trashed : live;
  // The Trash opens only where it holds something the person can act on. The server lists only trashed workbooks
  // the caller created or has sheet:manage on, so a non-empty list is enough; otherwise the button would lead to an empty page.
  const canSeeTrash = canManage || showTrash || (trashed.data ?? []).length > 0;
  // The list carries the creator's display name, so no /members call (403 without workspace:manage_members).
  const ownerName = useCallback(
    (w: WorkbookSummary): string => (me?.user_id === w.created_by ? "You" : (w.created_by_name ?? "—")),
    [me],
  );
  const { duplicate, trash, restore, remove } = useWorkbookMutations(ws);
  // `?new=1` is the workbook screen's File > New workbook: the list opens with its create dialog.
  const asksNew = searchParams.get("new") === "1";
  const [dialogOpen, setDialogOpen] = useState(linked !== null || asksNew);
  const [query, setQuery] = useState("");
  const [sort, setSort] = useState<SortState<SortKey>>({ key: "updated_at", dir: "desc" });
  const [pendingTrash, setPendingTrash] = useState<WorkbookSummary | null>(null);
  const [pendingDelete, setPendingDelete] = useState<WorkbookSummary | null>(null);

  // The server already filters the Trash to what the caller may restore (their own, or all with sheet:manage);
  // filtering again here would hide rows the server allowed whenever the two rules drift apart.
  const visible = useMemo(() => data ?? [], [data]);
  const rows = useMemo(() => {
    const q = query.trim().toLowerCase();
    const r = visible.filter((w) => !q || w.name.toLowerCase().includes(q));
    return r.sort((a, b) => {
      const cmp = sort.key === "name" ? a.name.localeCompare(b.name) : a.updated_at.localeCompare(b.updated_at);
      return sort.dir === "asc" ? cmp : -cmp;
    });
  }, [visible, query, sort]);

  const notEnabled = isSheetsNotEnabled(error);
  const hasData = visible.length > 0;
  const guard = (p: Promise<unknown>) => p.catch((e) => toast.error(copyOrRestoreErrorText(e, "The change could not be saved.")));
  const onSort = (key: SortKey) => setSort((s) => (s.key === key ? { key, dir: s.dir === "asc" ? "desc" : "asc" } : { key, dir: "asc" }));
  const closeDialog = (open: boolean) => {
    setDialogOpen(open);
    if (!open && (linked || asksNew)) setSearchParams({}, { replace: true });
  };
  const open = (id: string) => nav(`/explore/${ws}/sheets/${id}`);

  const renderRow = (w: WorkbookSummary) => (
    <tr key={w.id} className="border-t hover:bg-accent">
      <td className="py-2 pl-6">
        <span className="inline-flex items-center gap-2">
          <Sheet aria-hidden className="h-4 w-4 shrink-0 text-primary" />
          {showTrash ? <span>{w.name}</span> : <EntityLink to={`/explore/${ws}/sheets/${w.id}`}>{w.name}</EntityLink>}
        </span>
      </td>
      <td className="text-muted-foreground">{ownerName(w)}</td>
      <td className="text-muted-foreground"><RelativeTime iso={w.updated_at} /></td>
      <td>
        <RowActionsMenu label={`Actions for ${w.name}`}>
          {showTrash ? (
            <>
              <DropdownMenuItem onClick={() => guard(restore.mutateAsync(w.id))}>Restore</DropdownMenuItem>
              <DropdownMenuSeparator />
              <DropdownMenuItem className="text-destructive focus:text-destructive" onClick={() => setPendingDelete(w)}>
                Delete permanently
              </DropdownMenuItem>
            </>
          ) : (
            <>
              <DropdownMenuItem onClick={() => open(w.id)}>Open</DropdownMenuItem>
              {canWrite && (
                <DropdownMenuItem
                  onClick={() => guard(duplicate.mutateAsync({ id: w.id, name: `Copy of ${w.name}` }).then((c) => open(c.id)))}
                >
                  Duplicate
                </DropdownMenuItem>
              )}
              {canManageItem(w) && (
                <>
                  {canWrite && <DropdownMenuSeparator />}
                  <DropdownMenuItem className="text-destructive focus:text-destructive" onClick={() => setPendingTrash(w)}>
                    Move to Trash
                  </DropdownMenuItem>
                </>
              )}
            </>
          )}
        </RowActionsMenu>
      </td>
    </tr>
  );

  return (
    <ListPageShell
      title={showTrash ? "Trash" : "Sheets"}
      toolbar={
        notEnabled ? null : (
          <>
            {!showTrash && <MentionsMenu ws={ws} />}
            {canSeeTrash && (
              <ListToolbarButton
                icon={Trash2}
                label="Trash"
                active={showTrash}
                filled
                showLabel
                onClick={() => { setShowTrash((v) => !v); setQuery(""); }}
              />
            )}
          </>
        )
      }
      action={canWrite && !showTrash && !notEnabled ? <Button onClick={() => setDialogOpen(true)}>+ Workbook</Button> : null}
    >
      {notEnabled ? (
        <EmptyState
          variant="dashed"
          title="Egret Sheets is not turned on for this workspace."
          description="A workspace admin can switch it on in the workspace settings."
        />
      ) : (
        <ListStates
          isLoading={isLoading}
          isError={isError}
          error={error}
          errorText="Failed to load workbooks."
          hasData={hasData}
          skeletonCols={4}
          empty={
            showTrash ? (
              <p className="text-muted-foreground">Trash is empty.</p>
            ) : (
              <EmptyState
                variant="dashed"
                title="No workbooks yet."
                description="Open a table, dataset, saved query or SQL statement as a spreadsheet."
                action={canWrite ? <Button onClick={() => setDialogOpen(true)}>Create your first workbook</Button> : undefined}
              />
            )
          }
        >
          <div className="mb-3 flex flex-wrap items-center gap-2">
            <div className="relative max-w-xs flex-1">
              <Search className="pointer-events-none absolute left-2.5 top-1/2 h-4 w-4 -translate-y-1/2 text-muted-foreground" />
              <Input className="pl-8" placeholder="Search workbooks…" value={query} onChange={(e) => setQuery(e.target.value)} />
            </div>
          </div>
          <div className="mb-3">
            <SummaryStrip items={[{ label: "workbooks", singular: "workbook", value: rows.length }]} />
          </div>
          {rows.length > 0 ? (
            <ScrollX>
              <table className="w-full text-sm">
                <thead className="text-left text-muted-foreground">
                  <tr>
                    <SortableHeader sortKey="name" label="Name" current={sort} onSort={onSort} />
                    <th scope="col" className="font-medium">Owner</th>
                    <SortableHeader sortKey="updated_at" label="Updated" current={sort} onSort={onSort} />
                    <th className="w-8" />
                  </tr>
                </thead>
                <tbody>{rows.map(renderRow)}</tbody>
              </table>
            </ScrollX>
          ) : (
            <p className="text-muted-foreground">No workbooks match the current filters.</p>
          )}
        </ListStates>
      )}

      {canWrite && (
        <OpenSourceDialog
          // A new key per link makes the dialog start from that link's table, not from stale state.
          key={linked ? `${linked.type}:${linked.catalog}.${linked.schema}.${linked.table}` : "new"}
          ws={ws}
          open={dialogOpen}
          onOpenChange={closeDialog}
          onCreated={open}
          initial={linked ?? undefined}
        />
      )}

      <ConfirmTrashDialog
        pending={pendingTrash}
        noun={NOUN}
        onCancel={() => setPendingTrash(null)}
        onConfirm={() => {
          const target = pendingTrash;
          setPendingTrash(null);
          if (target) void guard(trash.mutateAsync(target.id).then(() => toast.success("Moved to Trash")));
        }}
      />
      <ConfirmDeleteDialog
        open={pendingDelete !== null}
        onOpenChange={(o) => { if (!o) setPendingDelete(null); }}
        title="Delete permanently"
        description={`Permanently delete "${pendingDelete?.name ?? ""}"? This cannot be undone.`}
        onConfirm={async () => { if (!pendingDelete) return; await guard(remove.mutateAsync(pendingDelete.id)); setPendingDelete(null); }}
      />
    </ListPageShell>
  );
}
