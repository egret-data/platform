import { useState } from "react";
import { useParams } from "react-router-dom";
import { useQueryClient } from "@tanstack/react-query";
import { CalendarClock } from "lucide-react";
import { toast } from "sonner";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Skeleton } from "@/components/ui/skeleton";
import { StatusBadge, type StatusTone } from "@/components/ui/status-badge";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { ConfigTable, ConfigTableRow } from "@/components/config/ConfigTable";
import { EmptyState } from "@/components/explore/EmptyState";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { Forbidden, isForbidden } from "@/routes/Forbidden";
import {
  getSheetsGetSettingsQueryKey,
  getSheetsListSchedulesQueryKey,
  sheetsPutRefresh,
  sheetsPutSettings,
  useSheetsGetSettings,
  useSheetsListSchedules,
} from "@/api/generated/sheets/sheets";
import type { CoeditSetting, RefreshSchedulesMode, RefreshState, SheetSchedule } from "@/api/generated/model";
import { errorText } from "@/lib/errorText";
import { useUnsavedChangesWarning } from "@/lib/useUnsavedChangesWarning";
import { EXPORT_MAX_ROWS, IMPORT_MAX_MB, boundError, scheduleText } from "./SheetsSettingsText";
import { COEDIT_AVAILABLE } from "./coeditFlag";

const STATE_LABEL: Record<RefreshState, { text: string; tone: StatusTone }> = {
  ok: { text: "Succeeded", tone: "success" },
  failed: { text: "Failed", tone: "destructive" },
  running: { text: "Running", tone: "primary" },
  skipped: { text: "Skipped", tone: "neutral" },
};

function nextRunText(item: SheetSchedule): string | null {
  if (!item.next_run_at) return null;
  return new Intl.DateTimeFormat("en-GB", {
    timeZone: item.schedule.timezone, day: "numeric", month: "short", year: "numeric", hour: "2-digit", minute: "2-digit",
    hour12: false, timeZoneName: "short",
  }).format(new Date(item.next_run_at));
}

function LimitsSection({ ws }: { ws: string }) {
  const settings = useSheetsGetSettings(ws, { query: { retry: false } });
  const server = settings.data?.status === 200 ? settings.data.data : undefined;
  if (settings.isLoading) return <Skeleton className="h-40 w-full" />;
  if (settings.isError || !server) {
    return (
      <Alert variant="destructive">
        <AlertDescription>{errorText(settings.error, "The limits could not be loaded. Try again.")}</AlertDescription>
      </Alert>
    );
  }
  const saved = {
    importMb: String(server.import_max_mb),
    exportRows: String(server.export_max_rows),
    mode: server.refresh_schedules,
    coedit: server.coedit ?? "off",
  };
  // Keyed on the saved values: after a save the refetch remounts the form with the new baseline.
  return <LimitsForm key={JSON.stringify(saved)} ws={ws} saved={saved} />;
}

function LimitsForm({ ws, saved }: { ws: string; saved: { importMb: string; exportRows: string; mode: RefreshSchedulesMode; coedit: CoeditSetting } }) {
  const qc = useQueryClient();
  const [importMb, setImportMb] = useState(saved.importMb);
  const [exportRows, setExportRows] = useState(saved.exportRows);
  const [mode, setMode] = useState<RefreshSchedulesMode>(saved.mode);
  const [coedit, setCoedit] = useState<CoeditSetting>(saved.coedit);
  const [saving, setSaving] = useState(false);
  const [saveError, setSaveError] = useState<string | null>(null);
  // `PUT …/sheets/settings` asks for `workspace:manage_members`, not `sheet:manage` (the page's gate).
  const mayChange = useWorkspacePermission()(SETTINGS_WRITE);

  const importError = boundError(importMb, IMPORT_MAX_MB);
  const exportError = boundError(exportRows, EXPORT_MAX_ROWS);
  const dirty = importMb !== saved.importMb || exportRows !== saved.exportRows || mode !== saved.mode || coedit !== saved.coedit;
  const invalid = importError !== null || exportError !== null;
  const whyDisabled = !mayChange
    ? "Only a workspace admin can change these limits."
    : invalid ? "Fix the highlighted fields first." : !dirty ? "Nothing changed." : null;

  async function save() {
    setSaving(true);
    setSaveError(null);
    try {
      await sheetsPutSettings(ws, {
        import_max_mb: Number(importMb),
        export_max_rows: Number(exportRows),
        refresh_schedules: mode,
        ...(coedit !== saved.coedit ? { coedit } : {}),
      });
      await qc.invalidateQueries({ queryKey: getSheetsGetSettingsQueryKey(ws) });
      toast.success("Limits saved");
    } catch (e) {
      // Keep what was typed (FE-ACTION-3); say what the server said.
      setSaveError(errorText(e));
    } finally {
      setSaving(false);
    }
  }

  return (
    <section aria-labelledby="sheets-limits-h" className="space-y-3">
      <h3 id="sheets-limits-h" className="text-base font-semibold">Import, export and schedules</h3>
      <ConfigTable>
        <ConfigTableRow
          label="Largest import (MB)"
          htmlFor="sheets-import-max-mb"
          details="1 to 100 MB. Can only be lowered from the default of 100."
          more="The biggest .xlsx, .csv or .tsv file a person may upload to a workbook. A larger file is refused before it is read."
        >
          <Input
            id="sheets-import-max-mb"
            type="number"
            inputMode="numeric"
            min={IMPORT_MAX_MB.min}
            max={IMPORT_MAX_MB.max}
            value={importMb}
            aria-invalid={importError !== null}
            aria-describedby={importError ? "sheets-import-max-mb-err" : undefined}
            onChange={(e) => setImportMb(e.target.value)}
          />
          {importError ? <p id="sheets-import-max-mb-err" role="alert" className="mt-1 text-xs text-destructive">{importError}</p> : null}
        </ConfigTableRow>
        <ConfigTableRow
          label="Most rows in one export"
          htmlFor="sheets-export-max-rows"
          details="1 to 1,000,000 rows. Can only be lowered from the default of 1,000,000."
          more="An export stops at this many rows and says it was cut. Row filters and masks still apply to every row written."
        >
          <Input
            id="sheets-export-max-rows"
            type="number"
            inputMode="numeric"
            min={EXPORT_MAX_ROWS.min}
            max={EXPORT_MAX_ROWS.max}
            value={exportRows}
            aria-invalid={exportError !== null}
            aria-describedby={exportError ? "sheets-export-max-rows-err" : undefined}
            onChange={(e) => setExportRows(e.target.value)}
          />
          {exportError ? <p id="sheets-export-max-rows-err" role="alert" className="mt-1 text-xs text-destructive">{exportError}</p> : null}
        </ConfigTableRow>
        <ConfigTableRow
          label="Refresh schedules"
          htmlFor="sheets-refresh-schedules"
          details="Blocked refuses new schedules. Existing ones keep running."
          more="Owners can still pause or delete a schedule while this is blocked. Pause one from the list below to stop it."
        >
          <Select value={mode} onValueChange={(v) => setMode(v as RefreshSchedulesMode)}>
            <SelectTrigger id="sheets-refresh-schedules" aria-label="Refresh schedules">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="allow">Allowed</SelectItem>
              <SelectItem value="block">Blocked</SelectItem>
            </SelectContent>
          </Select>
        </ConfigTableRow>
        {COEDIT_AVAILABLE && (
          <ConfigTableRow
            label="Edit together"
            htmlFor="sheets-coedit"
            details="Off: one person edits a workbook at a time. On: up to 20 people edit together, and every change is sent as it is typed."
            more="Every workbook keeps its own active sheet. When 20 people are already editing, someone else can read along until a place opens."
          >
            <Select value={coedit} onValueChange={(v) => setCoedit(v as CoeditSetting)}>
              <SelectTrigger id="sheets-coedit" aria-label="Edit together">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="off">Off</SelectItem>
                <SelectItem value="on">On</SelectItem>
              </SelectContent>
            </Select>
          </ConfigTableRow>
        )}
      </ConfigTable>
      {saveError ? (
        <Alert variant="destructive"><AlertDescription>{saveError}</AlertDescription></Alert>
      ) : null}
      <div className="flex items-center gap-3">
        <Button type="button" onClick={() => void save()} disabled={saving || whyDisabled !== null}>
          Save limits
        </Button>
        {whyDisabled ? <span className="text-xs text-muted-foreground">{whyDisabled}</span> : null}
      </div>
      <UnsavedGuard when={mayChange && dirty && !saving} />
    </section>
  );
}

function UnsavedGuard({ when }: { when: boolean }) {
  useUnsavedChangesWarning(when);
  return null;
}

function SchedulesSection({ ws }: { ws: string }) {
  const qc = useQueryClient();
  const list = useSheetsListSchedules(ws, { query: { retry: false } });
  const [pausing, setPausing] = useState<string | null>(null);
  const items = list.data?.status === 200 ? list.data.data.items : undefined;

  async function pause(item: SheetSchedule) {
    setPausing(item.workbook_id);
    try {
      // A workspace admin may only pause: the schedule goes back exactly as it is, with `enabled: false`.
      await sheetsPutRefresh(ws, item.workbook_id, { mode: "scheduled", schedule: item.schedule, enabled: false });
      await qc.invalidateQueries({ queryKey: getSheetsListSchedulesQueryKey(ws) });
      toast.success(`Paused the schedule of ${item.workbook_name}`);
    } catch (e) {
      toast.error(errorText(e));
    } finally {
      setPausing(null);
    }
  }

  return (
    <section aria-labelledby="sheets-schedules-h" className="space-y-3">
      <h3 id="sheets-schedules-h" className="text-base font-semibold">Schedules</h3>
      {list.isLoading ? (
        <Skeleton className="h-24 w-full" />
      ) : isForbidden(list.error) ? (
        <Forbidden level="section" reason="Only a workspace admin can see the schedules." />
      ) : list.isError || !items ? (
        <Alert variant="destructive">
          <AlertDescription>{errorText(list.error, "The schedules could not be loaded. Try again.")}</AlertDescription>
        </Alert>
      ) : items.length === 0 ? (
        <EmptyState
          variant="dashed"
          icon={CalendarClock}
          title="No schedules yet"
          description="An owner can schedule a refresh from the workbook's refresh settings."
        />
      ) : (
        <Table>
          <TableHeader>
            <TableRow>
              <TableHead>Workbook</TableHead>
              <TableHead>Owner</TableHead>
              <TableHead>Schedule</TableHead>
              <TableHead>Next run</TableHead>
              <TableHead>Last run</TableHead>
              {/* `relative`: the sr-only label is absolute; without a positioned cell it escapes the table's sideways
                  scroller and widens the page at 375px. */}
              <TableHead className="relative w-28"><span className="sr-only">Actions</span></TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            {items.map((item) => {
              const next = nextRunText(item);
              const state = item.status ? STATE_LABEL[item.status.state] : null;
              return (
                <TableRow key={item.workbook_id}>
                  <TableCell className="font-medium">{item.workbook_name}</TableCell>
                  <TableCell>{item.owner_name}</TableCell>
                  <TableCell>
                    <span>{scheduleText(item.schedule)}</span>
                    <span className="ml-1 text-xs text-muted-foreground">{item.schedule.timezone}</span>
                  </TableCell>
                  <TableCell className="tabular-nums">
                    {next && item.next_run_at ? <time dateTime={item.next_run_at}>{next}</time> : <span className="text-muted-foreground">—</span>}
                  </TableCell>
                  <TableCell>
                    {state ? <StatusBadge tone={state.tone}>{state.text}</StatusBadge> : <span className="text-muted-foreground">Not run yet</span>}
                  </TableCell>
                  <TableCell>
                    {item.enabled ? (
                      <Button
                        type="button"
                        size="sm"
                        variant="outline"
                        aria-label={`Pause ${item.workbook_name}`}
                        disabled={pausing === item.workbook_id}
                        onClick={() => void pause(item)}
                      >
                        Pause
                      </Button>
                    ) : (
                      <StatusBadge tone="inactive">Paused</StatusBadge>
                    )}
                  </TableCell>
                </TableRow>
              );
            })}
          </TableBody>
        </Table>
      )}
    </section>
  );
}

/** The permission the server's admin list and settings routes require. */
export const SHEETS_MANAGE = "sheet:manage";

/** The permission `PUT …/sheets/settings` requires (the server's workspace-admin check). */
export const SETTINGS_WRITE = "workspace:manage_members";

/**
 * Workspace settings → Egret Sheets: the limits added in S4 and the list of workbook schedules (pause only).
 * Renders inside the Workspace settings shell, which owns the page title; a reader without `sheet:manage`
 * gets the section refusal instead of two failing reads.
 */
export default function SheetsSettings() {
  const ws = useParams().workspace!;
  const can = useWorkspacePermission();
  if (!can(SHEETS_MANAGE)) {
    return <Forbidden level="section" reason="Only a workspace admin can change the Egret Sheets settings." />;
  }
  return (
    <div className="space-y-8">
      <header>
        <h2 className="text-lg font-semibold">Egret Sheets</h2>
        <p className="text-sm text-muted-foreground">
          Limits for imports, exports and scheduled refreshes in <span className="font-medium">{ws}</span>.
        </p>
      </header>
      <LimitsSection ws={ws} />
      <SchedulesSection ws={ws} />
    </div>
  );
}
