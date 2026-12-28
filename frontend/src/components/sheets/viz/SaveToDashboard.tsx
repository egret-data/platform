import { useId, useMemo, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link, useParams } from "react-router-dom";
import { CheckCircle2, LayoutDashboard } from "lucide-react";
import { useDashboards } from "@/api/dashboards";
import { dashboardsDbAddSheetChartCard, getDashboardsDbGetQueryKey } from "@/api/generated/dashboards/dashboards";
import { getSheetsListWorkbookDashboardsQueryKey, sheetsListWorkbookDashboards } from "@/api/generated/sheets/sheets";
import type { WorkbookDashboards } from "@/api/generated/model";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { Button } from "@/components/ui/button";
import {
  Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle,
} from "@/components/ui/dialog";
import { Label } from "@/components/ui/label";
import { RadioGroup, RadioGroupItem } from "@/components/ui/radio-group";
import { errorText } from "@/lib/errorText";

export const NO_MANAGE_REASON = "You need permission to edit dashboards to add this chart to one.";
export const PICK_FIRST_REASON = "Pick a dashboard first.";
export const NONE_EDITABLE_TEXT = "You cannot edit any dashboard. Create one, or ask a dashboard owner for edit access.";

interface Props {
  workbookId: string;
  /** The chart tab to add; the server checks it is a chart tab (port `check`). */
  tabKey: string;
  tabName: string;
}

/**
 * "Save to dashboard" for a chart tab (spec §6.6, O4): picks one of the dashboards the user may manage and posts
 * `cards/sheet-chart`, then links to the dashboard. The tile it creates runs as each dashboard viewer.
 *
 * `can_manage` on the list is workspace-scoped (a false negative is possible for someone who holds manage only
 * through a per-object share); that is the same trade the Dashboards list makes, and the server still decides.
 */
export function SaveToDashboard({ workbookId, tabKey, tabName }: Props) {
  const ws = useParams().workspace ?? "";
  const canManage = useWorkspacePermission()("dashboard:manage");
  const [open, setOpen] = useState(false);
  const reasonId = useId();
  return (
    <>
      <Button
        type="button"
        size="sm"
        variant="outline"
        className="gap-1.5"
        disabled={!canManage}
        title={canManage ? undefined : NO_MANAGE_REASON}
        aria-describedby={canManage ? undefined : reasonId}
        onClick={() => setOpen(true)}
      >
        <LayoutDashboard aria-hidden className="h-4 w-4" />
        Save to dashboard
      </Button>
      {!canManage && <span id={reasonId} className="sr-only">{NO_MANAGE_REASON}</span>}
      {canManage && open && (
        <SaveDialog ws={ws} workbookId={workbookId} tabKey={tabKey} tabName={tabName} onClose={() => setOpen(false)} />
      )}
    </>
  );
}

/** The dialog by itself, for a chart whose menu opens it. */
export function SaveDialog({ ws, workbookId, tabKey, tabName, onClose, onCloseFocus }: Props & { ws: string; onClose: () => void; /** Where the focus goes when what opened this is gone by then. */ onCloseFocus?: () => void }) {
  const queryClient = useQueryClient();
  const dashboards = useDashboards(ws);
  const manageable = useMemo(() => (dashboards.data ?? []).filter(d => d.can_manage === true), [dashboards.data]);
  // Which dashboards already show this tab. A lookup only: a failure (or a backend without the route yet) hides
  // the mark and never blocks saving.
  const onBoards = useQuery({
    queryKey: getSheetsListWorkbookDashboardsQueryKey(ws, workbookId),
    queryFn: ({ signal }) => sheetsListWorkbookDashboards(ws, workbookId, { signal }).then(r => r.data as WorkbookDashboards),
    retry: false,
    enabled: ws !== "" && workbookId !== "",
  });
  const already = useMemo(
    () => new Set((onBoards.data?.items ?? []).filter(d => d.tab_keys.includes(tabKey)).map(d => d.dashboard_id)),
    [onBoards.data, tabKey],
  );
  const [picked, setPicked] = useState<string>("");
  const [added, setAdded] = useState<{ id: string; name: string } | null>(null);
  const add = useMutation({
    mutationFn: async (dashboardId: string) => {
      await dashboardsDbAddSheetChartCard(ws, dashboardId, { workbook_id: workbookId, tab_key: tabKey, dashboard_tab_id: null });
      return dashboardId;
    },
    onSuccess: (dashboardId) => {
      const name = manageable.find(d => d.id === dashboardId)?.name ?? "the dashboard";
      setAdded({ id: dashboardId, name });
      void queryClient.invalidateQueries({ queryKey: getDashboardsDbGetQueryKey(ws, dashboardId) });
      void queryClient.invalidateQueries({ queryKey: getSheetsListWorkbookDashboardsQueryKey(ws, workbookId) });
    },
  });
  const reasonId = useId();
  const addReason = picked === "" ? PICK_FIRST_REASON : null;

  let body: React.ReactNode;
  if (dashboards.error) {
    body = <p role="alert" className="text-sm text-destructive">{errorText(dashboards.error, "The dashboards could not be loaded. Try again.")}</p>;
  } else if (dashboards.isLoading) {
    body = <p className="text-sm text-muted-foreground">Loading dashboards…</p>;
  } else if (manageable.length === 0) {
    body = <p className="text-sm text-muted-foreground">{NONE_EDITABLE_TEXT}</p>;
  } else {
    body = (
      <RadioGroup value={picked} onValueChange={setPicked} aria-label="Dashboard" className="max-h-72 gap-1 overflow-y-auto">
        {manageable.map(d => {
          const id = `save-dash-${d.id}`;
          return (
            <div key={d.id} className="flex items-center gap-2 rounded-md px-2 py-1.5 hover:bg-muted/60">
              <RadioGroupItem id={id} value={d.id} disabled={add.isPending} />
              <Label htmlFor={id} className="flex min-w-0 flex-1 cursor-pointer items-center justify-between gap-2 font-normal">
                <span className="truncate">{d.name}</span>
                {already.has(d.id) && <span className="shrink-0 text-xs text-muted-foreground">Already has this chart</span>}
              </Label>
            </div>
          );
        })}
      </RadioGroup>
    );
  }

  return (
    <Dialog open onOpenChange={o => { if (!o) onClose(); }}>
      <DialogContent
        onCloseAutoFocus={event => {
          if (onCloseFocus === undefined) return;
          event.preventDefault();
          onCloseFocus();
        }}
      >
        <DialogHeader>
          <DialogTitle>Save to dashboard</DialogTitle>
          <DialogDescription>
            Adds {tabName} as a tile. It stays linked to this workbook, and each viewer sees their own numbers.
          </DialogDescription>
        </DialogHeader>
        {added !== null ? (
          <p role="status" className="flex items-center gap-2 text-sm">
            <CheckCircle2 aria-hidden className="h-4 w-4 shrink-0 text-success" />
            <span>
              Added to {added.name} —{" "}
              <Link className="font-medium text-primary underline-offset-2 hover:underline" to={`/explore/${ws}/dashboards/${added.id}`}>Open</Link>
            </span>
          </p>
        ) : (
          <>
            {body}
            {add.error && (
              <p role="alert" className="text-sm text-destructive">{errorText(add.error, "The chart could not be added. Try again.")}</p>
            )}
          </>
        )}
        <DialogFooter>
          {added !== null ? (
            <Button type="button" onClick={onClose}>Done</Button>
          ) : (
            <>
              <Button type="button" variant="outline" onClick={onClose}>Cancel</Button>
              <Button
                type="button"
                disabled={addReason !== null}
                title={addReason ?? undefined}
                aria-describedby={addReason !== null ? reasonId : undefined}
                aria-disabled={add.isPending ? true : undefined}
                aria-busy={add.isPending ? true : undefined}
                onClick={() => { if (!add.isPending && picked !== "") add.mutate(picked); }}
              >
                {add.isPending ? "Adding…" : "Add to dashboard"}
              </Button>
              {addReason !== null && <span id={reasonId} className="sr-only">{addReason}</span>}
            </>
          )}
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
