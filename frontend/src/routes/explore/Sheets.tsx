import { useCallback, useMemo, useState } from "react";
import { Search, Sheet, Star, Trash2, ListChecks } from "lucide-react";
import { useNavigate, useParams, useSearchParams } from "react-router-dom";
import { toast } from "sonner";

import { isSheetsNotEnabled, useWorkbookMutations, useWorkbooks } from "@/api/sheets";
import type { WorkbookSummary } from "@/api/generated/model";
import { useFolders, useFolderMutations, useSetFolder } from "@/api/folders";
import { BulkMoveToFolderMenu, moveEach } from "@/components/explore/BulkMoveToFolderMenu";
import { ConfirmFolderDeleteDialog, ConfirmTrashDialog } from "@/components/explore/ConfirmActionDialog";
import { EmptyState } from "@/components/explore/EmptyState";
import { FolderHeaderRow } from "@/components/explore/FolderHeaderRow";
import { FolderNameDialog } from "@/components/explore/FolderNameDialog";
import { FolderToolbar } from "@/components/explore/FolderToolbar";
import { MoveToFolderItems } from "@/components/explore/MoveToFolderSub";
import { folderCollapseKey, groupByFolder, showFolderSections, useCollapsed, UNCATEGORIZED_KEY } from "@/components/explore/folders";
import { useAuth } from "@/auth/useAuth";
import { canManageWorkbook } from "@/lib/sheetPermissions";
import { useBulkSelect } from "@/hooks/useBulkSelect";
import { ListPageShell } from "@/components/explore/ListPageShell";
import { ListStates } from "@/components/explore/ListStates";
import { ListToolbarButton } from "@/components/explore/ListToolbarButton";
import { RelativeTime } from "@/components/explore/RelativeTime";
import { RowActionsMenu } from "@/components/explore/RowActionsMenu";
import { SortableHeader, type SortState } from "@/components/explore/SortableHeader";
import { SummaryStrip } from "@/components/explore/SummaryStrip";
import { OpenSourceDialog, type OpenSourceInitial, type SourceType } from "@/components/sheets/dialogs/OpenSourceDialog";
import { ShareDialog } from "@/components/sharing/ShareDialog";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { ConfirmDeleteDialog } from "@/components/ui/confirm-delete-dialog";
import { DropdownMenuItem, DropdownMenuSeparator } from "@/components/ui/dropdown-menu";
import { EntityLink } from "@/components/ui/entity-link";
import { Input } from "@/components/ui/input";
import { ScrollX } from "@/components/ui/scroll-cue";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { copyOrRestoreErrorText } from "@/components/sheets/sheetErrors";
import { MentionsMenu } from "@/components/sheets/collab/MentionsMenu";
import { errorText } from "@/lib/errorText";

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
  // Moving also needs sheet:write on the workbook.
  const { me } = useAuth();
  const canManageItem = useCallback((w: { created_by: string }) => canManageWorkbook(w, me, canManage), [me, canManage]);
  const canMoveItem = useCallback((w: { created_by: string }) => canWrite && canManageItem(w), [canWrite, canManageItem]);
  const [searchParams, setSearchParams] = useSearchParams();
  const linked = useMemo(() => initialFromParams(searchParams), [searchParams]);
  // A File → New workbook link from a workbook in a folder names it here.
  const newFolder = searchParams.get("folder");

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
  const { duplicate, trash, restore, remove, addBookmark, removeBookmark } = useWorkbookMutations(ws);
  const { data: folders = [] } = useFolders(ws, "sheets");
  const setFolder = useSetFolder(ws, "sheets");
  const { create: createFolder, rename: renameFolder, remove: removeFolder } = useFolderMutations(ws, "sheets");
  const collapse = useCollapsed(folderCollapseKey(ws, "sheets"));

  // `?new=1` is the workbook screen's File > New workbook: the list opens with its create dialog.
  const asksNew = searchParams.get("new") === "1";
  const [dialogOpen, setDialogOpen] = useState(linked !== null || asksNew);
  const [onlyBookmarked, setOnlyBookmarked] = useState(false);
  const [query, setQuery] = useState("");
  const [sort, setSort] = useState<SortState<SortKey>>({ key: "updated_at", dir: "desc" });
  const [pendingTrash, setPendingTrash] = useState<WorkbookSummary | "bulk" | null>(null);
  const [pendingDelete, setPendingDelete] = useState<WorkbookSummary | null>(null);
  const [pendingFolderDelete, setPendingFolderDelete] = useState<{ id: string; name: string } | null>(null);
  const [folderShare, setFolderShare] = useState<{ id: string; name: string } | null>(null);
  const [folderDialog, setFolderDialog] = useState<{ mode: "new" | "rename" | "move" | "bulkmove"; workbook?: WorkbookSummary; folder?: { id: string; name: string } } | null>(null);

  // The server already filters the Trash to what the caller may restore (their own, or all with sheet:manage);
  // filtering again here would hide rows the server allowed whenever the two rules drift apart.
  const visible = useMemo(() => data ?? [], [data]);
  const rows = useMemo(() => {
    const q = query.trim().toLowerCase();
    const r = visible.filter((w) => {
      if (onlyBookmarked && !w.bookmarked) return false;
      if (!q) return true;
      return w.name.toLowerCase().includes(q);
    });
    return r.sort((a, b) => {
      const cmp = sort.key === "name" ? a.name.localeCompare(b.name) : a.updated_at.localeCompare(b.updated_at);
      return sort.dir === "asc" ? cmp : -cmp;
    });
  }, [visible, onlyBookmarked, query, sort]);

  const filtering = query.trim() !== "" || onlyBookmarked;
  const groups = useMemo(() => groupByFolder(rows, folders, filtering), [rows, folders, filtering]);
  // Same gate for the render loop and `visibleRows` — see `showFolderSections`.
  const showFolderHeaders = showFolderSections(folders, showTrash);
  const visibleRows = useMemo(
    () =>
      showFolderHeaders
        ? groups.flatMap((g) => (collapse.isCollapsed(g.folder?.id ?? UNCATEGORIZED_KEY) ? [] : g.rows))
        : rows,
    [showFolderHeaders, rows, groups, collapse],
  );
  // Rows the caller may move or trash: the checkbox, Select all and the bulk actions reach only these.
  const selectableRows = useMemo(() => visibleRows.filter(canManageItem), [visibleRows, canManageItem]);
  const bulk = useBulkSelect(selectableRows);

  const notEnabled = isSheetsNotEnabled(error);
  const hasData = visible.length > 0;
  const guard = (p: Promise<unknown>) => p.catch((e) => toast.error(copyOrRestoreErrorText(e, "The change could not be saved.")));
  const guardMove = (p: Promise<unknown>) => p.catch((e) => toast.error(errorText(e)));
  const onSort = (key: SortKey) => setSort((s) => (s.key === key ? { key, dir: s.dir === "asc" ? "desc" : "asc" } : { key, dir: "asc" }));
  const closeDialog = (open: boolean) => {
    setDialogOpen(open);
    if (!open && (linked || asksNew)) setSearchParams({}, { replace: true });
  };
  const open = (id: string) => nav(`/explore/${ws}/sheets/${id}`);

  async function doBulkTrash() {
    for (const id of bulk.selectedIds) { try { await trash.mutateAsync(id); } catch (e) { toast.error(errorText(e)); } }
    toast.success("Moved to Trash"); bulk.clear();
  }
  async function doBulkMoveTo(folderId: string | null) {
    const moved = await moveEach(
      bulk.selectedIds,
      (id) => setFolder.mutateAsync({ id, folder_id: folderId }),
      (e) => toast.error(errorText(e)),
    );
    if (moved > 0) toast.success(`Moved ${moved} ${moved === 1 ? "workbook" : "workbooks"}`);
    bulk.clear();
  }
  /** "New folder…" from the bulk menu: make the folder, then move into it. A name that already
   *  exists (case-insensitively) is that folder, not a duplicate of it. */
  async function doBulkMoveToNew(name: string) {
    const trimmed = name.trim();
    let folderId: string;
    try {
      const existing = folders.find((f) => f.name.toLowerCase() === trimmed.toLowerCase());
      folderId = existing ? existing.id : (await createFolder.mutateAsync(trimmed)).id;
    } catch (e) { toast.error(errorText(e)); return; }
    await doBulkMoveTo(folderId);
  }

  const renderRow = (w: WorkbookSummary) => {
    const draggable = !showTrash && canMoveItem(w);
    return (
      <tr key={w.id} className="border-t hover:bg-accent"
        draggable={draggable} onDragStart={draggable ? (e) => e.dataTransfer.setData("text/plain", w.id) : undefined}>
        {bulk.bulkMode && !showTrash && (
          <td className="py-1">
            {canManageItem(w) && <Checkbox checked={bulk.selected.has(w.id)} onCheckedChange={() => bulk.toggle(w.id)} aria-label={`Select ${w.name}`} />}
          </td>
        )}
        <td className="py-1 pl-6">
          <span className="inline-flex items-center gap-1">
            {!showTrash && (
              <Button size="sm" variant="ghost" className="h-7 w-7 p-0" aria-label={`${w.bookmarked ? "unbookmark" : "bookmark"} ${w.name}`}
                onClick={() => guard((w.bookmarked ? removeBookmark : addBookmark).mutateAsync(w.id))}>
                <Star className={`h-4 w-4 ${w.bookmarked ? "fill-highlight text-highlight" : "text-muted-foreground"}`} />
              </Button>
            )}
            <span className="inline-flex items-center gap-2">
              <Sheet aria-hidden className="h-4 w-4 shrink-0 text-primary" />
              {showTrash ? <span>{w.name}</span> : <EntityLink to={`/explore/${ws}/sheets/${w.id}`}>{w.name}</EntityLink>}
            </span>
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
                {canMoveItem(w) && (
                  <MoveToFolderItems
                    folders={folders}
                    currentFolderId={w.folder_id ?? null}
                    onMove={(fid) => guardMove(setFolder.mutateAsync({ id: w.id, folder_id: fid }))}
                    onNewFolder={canWrite ? () => setFolderDialog({ mode: "move", workbook: w }) : undefined}
                  />
                )}
                {canManageItem(w) && (
                  <>
                    <DropdownMenuSeparator />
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
  };

  return (
    <ListPageShell
      title={showTrash ? "Trash" : "Sheets"}
      toolbar={
        notEnabled ? null : (
          <>
            {!showTrash && <MentionsMenu ws={ws} />}
            {!showTrash && (
              <ListToolbarButton
                icon={Star}
                label="Bookmarks"
                active={onlyBookmarked}
                filled
                onClick={() => setOnlyBookmarked((v) => !v)}
              />
            )}
            {/* Offered when a row on screen can be selected at all; `|| bulk.bulkMode` keeps the way out. */}
            {!showTrash && (selectableRows.length > 0 || bulk.bulkMode) && (
              <ListToolbarButton
                icon={ListChecks}
                label="Bulk select"
                active={bulk.bulkMode}
                onClick={() => bulk.setBulkMode(!bulk.bulkMode)}
              />
            )}
            {canSeeTrash && (
              <ListToolbarButton
                icon={Trash2}
                label="Trash"
                active={showTrash}
                filled
                showLabel
                onClick={() => {
                  const next = !showTrash;
                  setShowTrash(next);
                  setQuery("");
                  if (next) { setOnlyBookmarked(false); bulk.setBulkMode(false); }
                }}
              />
            )}
            {!showTrash && canWrite && <FolderToolbar onNewFolder={() => setFolderDialog({ mode: "new" })} />}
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
            {bulk.bulkMode && bulk.someSelected && !showTrash && (
              <>
                {canWrite && (
                  <BulkMoveToFolderMenu
                    count={bulk.selectedIds.length}
                    folders={folders}
                    onMove={doBulkMoveTo}
                    onNewFolder={() => setFolderDialog({ mode: "bulkmove" })}
                  />
                )}
                <Button variant="destructive" size="sm" onClick={() => setPendingTrash("bulk")}>
                  Move {bulk.selectedIds.length} to Trash
                </Button>
              </>
            )}
          </div>
          <div className="mb-3">
            <SummaryStrip
              items={[
                { label: "workbooks", singular: "workbook", value: rows.length },
                // The Trash is a flat list with no folders on show, so it counts none (KI-055).
                ...(folders.length && !showTrash ? [{ label: "folders", singular: "folder", value: folders.length }] : []),
              ]}
            />
          </div>
          {rows.length > 0 ? (
            <ScrollX>
              <table className="w-full text-sm">
                <thead className="text-left text-muted-foreground">
                  <tr>
                    {bulk.bulkMode && !showTrash && <th className="w-8 py-1"><Checkbox checked={bulk.allSelected} onCheckedChange={bulk.toggleAll} aria-label="Select all" /></th>}
                    <SortableHeader sortKey="name" label="Name" current={sort} onSort={onSort} />
                    <th scope="col" className="font-medium">Owner</th>
                    <SortableHeader sortKey="updated_at" label="Updated" current={sort} onSort={onSort} />
                    <th className="w-8" />
                  </tr>
                </thead>
                {/* Flat wherever there is nothing to head — the Trash always, and a workspace with no folders. */}
                {!showFolderHeaders ? (
                  <tbody>{rows.map(renderRow)}</tbody>
                ) : (
                  groups.map((group) => {
                    const key = group.folder?.id ?? UNCATEGORIZED_KEY;
                    const isCollapsed = collapse.isCollapsed(key);
                    return (
                      <tbody key={key}>
                        <FolderHeaderRow
                          name={group.folder?.name ?? "Uncategorized"}
                          count={group.rows.length}
                          colSpan={bulk.bulkMode ? 5 : 4}
                          collapsed={isCollapsed}
                          onToggle={() => collapse.toggle(key)}
                          // A folder share needs sheet:manage; rename and delete need sheet:write.
                          onShare={group.folder && canManage ? () => setFolderShare({ id: group.folder!.id, name: group.folder!.name }) : undefined}
                          onRename={group.folder && canWrite ? () => setFolderDialog({ mode: "rename", folder: group.folder! }) : undefined}
                          onDelete={group.folder && canWrite ? () => setPendingFolderDelete(group.folder!) : undefined}
                          onDropItem={(id) => guardMove(setFolder.mutateAsync({ id, folder_id: group.folder?.id ?? null }))}
                        />
                        {!isCollapsed && group.rows.map(renderRow)}
                      </tbody>
                    );
                  })
                )}
              </table>
            </ScrollX>
          ) : (
            <p className="text-muted-foreground">{onlyBookmarked ? "No bookmarked workbooks." : "No workbooks match the current filters."}</p>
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
          folderId={newFolder}
        />
      )}

      <FolderNameDialog
        open={!!folderDialog}
        title={folderDialog?.mode === "rename" ? "Rename folder" : folderDialog?.mode === "move" ? "Move to new folder" : folderDialog?.mode === "bulkmove" ? "Move to new folder" : "New folder"}
        submitLabel={folderDialog?.mode === "rename" ? "Rename" : folderDialog?.mode === "move" || folderDialog?.mode === "bulkmove" ? "Move" : "Create"}
        initialValue={folderDialog?.mode === "rename" ? folderDialog.folder!.name : ""}
        onOpenChange={(o) => { if (!o) setFolderDialog(null); }}
        onSubmit={(name) => {
          const d = folderDialog!;
          if (d.mode === "rename") renameFolder.mutateAsync({ id: d.folder!.id, name }).catch((e) => toast.error(errorText(e)));
          else if (d.mode === "move") createFolder.mutateAsync(name).then((f) => setFolder.mutateAsync({ id: d.workbook!.id, folder_id: f.id })).then(() => toast.success("Moved")).catch((e) => toast.error(errorText(e)));
          else if (d.mode === "bulkmove") doBulkMoveToNew(name);
          else createFolder.mutateAsync(name).then(() => toast.success("Folder created")).catch((e) => toast.error(errorText(e)));
        }}
      />

      <ConfirmTrashDialog
        pending={pendingTrash === "bulk" ? { count: bulk.selectedIds.length } : pendingTrash}
        noun={NOUN}
        onCancel={() => setPendingTrash(null)}
        onConfirm={() => {
          const target = pendingTrash;
          setPendingTrash(null);
          if (target === "bulk") void doBulkTrash();
          else if (target) void guard(trash.mutateAsync(target.id).then(() => toast.success("Moved to Trash")));
        }}
      />

      <ConfirmFolderDeleteDialog
        folder={pendingFolderDelete}
        itemCount={visible.filter((w) => w.folder_id === pendingFolderDelete?.id).length}
        noun={NOUN}
        onCancel={() => setPendingFolderDelete(null)}
        onConfirm={() => {
          const target = pendingFolderDelete;
          setPendingFolderDelete(null);
          if (target) removeFolder.mutateAsync(target.id).then(() => toast.success("Folder deleted")).catch((e) => toast.error(errorText(e)));
        }}
      />

      <ConfirmDeleteDialog
        open={pendingDelete !== null}
        onOpenChange={(o) => { if (!o) setPendingDelete(null); }}
        title="Delete permanently"
        description={`Permanently delete "${pendingDelete?.name ?? ""}"? This cannot be undone.`}
        onConfirm={async () => { if (!pendingDelete) return; await guard(remove.mutateAsync(pendingDelete.id)); setPendingDelete(null); }}
      />

      {folderShare && (
        <ShareDialog
          ws={ws}
          kind="folder"
          id={folderShare.id}
          name={folderShare.name}
          open={folderShare !== null}
          onOpenChange={(o) => { if (!o) setFolderShare(null); }}
        />
      )}
    </ListPageShell>
  );
}
