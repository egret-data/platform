import { useQueryClient } from "@tanstack/react-query";
import { Loader2 } from "lucide-react";
import { useState, type ReactNode } from "react";

import { ApiError } from "@/api/client";
import type { Cadence, RefreshMode, RefreshPolicy, RefreshState, Weekday } from "@/api/generated/model";
import { getSheetsGetRefreshQueryKey, useSheetsGetRefresh, useSheetsPutRefresh, useSheetsRunRefresh, type sheetsGetRefreshResponse } from "@/api/generated/sheets/sheets";
import { TimezoneSelect } from "@/components/schedule/SchedulePicker";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Label } from "@/components/ui/label";
import { RadioGroup, RadioGroupItem } from "@/components/ui/radio-group";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Skeleton } from "@/components/ui/skeleton";
import { Switch } from "@/components/ui/switch";
import { errorText } from "@/lib/errorText";
import { formatUtc } from "../chrome/StatusBar";
import { formFromPolicy, isDirty, losesWrite, refusedField, updateFromForm, type RefreshField, type RefreshForm } from "./refreshForm";

const MODES: { mode: RefreshMode; label: string; hint: string }[] = [
  { mode: "on_open", label: "Every time a tab opens", hint: "Each tab reads the latest data when it opens." },
  { mode: "manual", label: "Manually", hint: "Everyone sees the same data until an editor refreshes it." },
  { mode: "scheduled", label: "On a schedule", hint: "Everyone sees the same data, refreshed as the owner at the times you set." },
];

const STATE_TEXT: Record<RefreshState, string> = { ok: "Succeeded", failed: "Failed", running: "Running", skipped: "Skipped" };

export const REFRESH_RUNNING_TEXT = "A refresh is already running. Try again when it has finished.";
export const OWNER_ONLY_TEXT = "Only the owner of this workbook can change its schedule.";

const two = (n: number) => String(n).padStart(2, "0");
const numbers = (count: number) =>
  Array.from({ length: count }, (_, n) => (
    <SelectItem key={n} value={String(n)}>
      {two(n)}
    </SelectItem>
  ));
// Built once: a Select renders its items on every render, even closed.
const HOURS = numbers(24);
const MINUTES = numbers(60);
const DAYS: [Weekday, string][] = [["mon", "Monday"], ["tue", "Tuesday"], ["wed", "Wednesday"], ["thu", "Thursday"], ["fri", "Friday"], ["sat", "Saturday"], ["sun", "Sunday"]];

export interface RefreshSettingsDialogProps {
  ws: string;
  id: string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  /** The person may change the workbook; without it the dialog is read-only. */
  canWrite: boolean;
  /** Names for the tabs a failed run lists by key. */
  tabs: readonly { key: string; name: string }[];
  /** The open tab is a sheet tab: its formulas take the new data when it is opened again, and the dialog says so. */
  onSheetTab: boolean;
  /** The refresh point moved: open what is on screen again. Called even when the dialog was closed during the run. */
  onRefreshed: () => void;
  /** Puts the focus back on the workbook: the grid, or the menu bar where there is none. True when it did. */
  onCloseFocus: () => boolean;
}

/** Data > Refresh settings…: when the workbook's data tabs get new data, and Refresh now. Viewers get it read-only. */
export function RefreshSettingsDialog({ open, onOpenChange, onCloseFocus, ...body }: RefreshSettingsDialogProps) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent
        className="sm:max-w-lg"
        onCloseAutoFocus={event => {
          if (onCloseFocus()) event.preventDefault();
        }}
      >
        <DialogHeader>
          <DialogTitle>Refresh settings</DialogTitle>
          <DialogDescription>When the data tabs of this workbook get new data. This applies to everyone who opens it.</DialogDescription>
        </DialogHeader>
        <Body {...body} onClose={() => onOpenChange(false)} />
      </DialogContent>
    </Dialog>
  );
}

/** Mounted while the dialog is open, so each opening starts from the server's values. */
function Body({ ws, id, onClose, ...rest }: Omit<RefreshSettingsDialogProps, "open" | "onOpenChange" | "onCloseFocus"> & { onClose: () => void }) {
  const query = useSheetsGetRefresh(ws, id, { query: { retry: false, refetchOnWindowFocus: false, refetchOnMount: "always" } });
  // With values on screen a failed reload is said inside the form: replacing it would drop a draft and the last run's result.
  if (query.isError && query.data === undefined) {
    return (
      <>
        <p role="alert" className="text-sm text-destructive">
          {errorText(query.error, "The refresh settings could not be loaded. Try again.")}
        </p>
        <DialogFooter>
          <Button type="button" variant="outline" onClick={onClose}>
            Close
          </Button>
        </DialogFooter>
      </>
    );
  }
  if (query.data?.status !== 200) return <Skeleton className="h-48 w-full" data-name="refresh-settings-loading" />;
  return <SettingsForm ws={ws} id={id} policy={query.data.data} loadError={query.error} onClose={onClose} {...rest} />;
}

/** Ties a control to the error `Field` shows under it. */
const errorProps = (id: string, error: string | null) => (error === null ? {} : { "aria-invalid": true, "aria-describedby": `${id}-error` });

function Field({ id, label, error, children }: { id: string; label: string; error: string | null; children: ReactNode }) {
  return (
    <div className="grid content-start gap-1.5">
      <Label htmlFor={id}>{label}</Label>
      {children}
      {error !== null && (
        <p id={`${id}-error`} role="alert" className="text-sm text-destructive">
          {error}
        </p>
      )}
    </div>
  );
}

function SettingsForm({ ws, id, policy, loadError, canWrite, tabs, onSheetTab, onRefreshed, onClose }: Omit<RefreshSettingsDialogProps, "open" | "onOpenChange" | "onCloseFocus"> & { policy: RefreshPolicy; loadError: unknown; onClose: () => void }) {
  const queryClient = useQueryClient();
  const queryKey = getSheetsGetRefreshQueryKey(ws, id);
  // Null follows the server's values; the first change makes a draft.
  const [draft, setDraft] = useState<RefreshForm | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  // The callbacks are the hooks' own, not `mutate`'s: they must run when the dialog was closed during a slow request.
  const save = useSheetsPutRefresh<unknown>({
    mutation: {
      onSuccess: reply => {
        queryClient.setQueryData(queryKey, reply);
        setDraft(null);
        setNotice("Saved. A tab uses this setting the next time it opens.");
      },
    },
  });
  const run = useSheetsRunRefresh<unknown>({
    mutation: {
      onSuccess: reply => {
        if (reply.status !== 200) return;
        const status = reply.data;
        queryClient.setQueryData<sheetsGetRefreshResponse>(queryKey, old => (old?.status === 200 ? { ...old, data: { ...old.data, status } } : old));
        // A failed run answers 200 and leaves the point where it was: nothing new to open.
        if (status.state === "ok") {
          setNotice(onSheetTab ? "Data refreshed. Formulas on this sheet tab use it when you open the tab again." : "Data refreshed.");
          onRefreshed();
        }
      },
      onSettled: () => void queryClient.invalidateQueries({ queryKey }),
    },
  });

  const form = draft ?? formFromPolicy(policy);
  const busy = save.isPending || run.isPending;
  const editable = canWrite && !losesWrite(save.error) && !losesWrite(run.error);
  const scheduleLocked = !policy.can_edit_schedule;
  // A schedule is the owner's: anyone else may neither set one nor leave one.
  const locked = !editable || (scheduleLocked && policy.mode === "scheduled");
  // Said to every control itself: a disabled <fieldset> does not stop a Radix select, which opens on pointerdown.
  const off = locked || busy;
  const dirty = isDirty(form, policy);

  const change = (next: Partial<RefreshForm>) => {
    setDraft({ ...form, ...next });
    setNotice(null);
    save.reset();
  };
  const changeSchedule = (next: Partial<RefreshForm["schedule"]>) => change({ schedule: { ...form.schedule, ...next } });

  const submit = () => {
    setNotice(null);
    run.reset();
    save.mutate({ ws, id, data: updateFromForm(form) });
  };
  const refreshNow = () => {
    setNotice(null);
    save.reset();
    run.mutate({ ws, id });
  };

  // The server words a 400 as "invalid input: <reason>"; beside the field the reason is enough.
  const saveError = save.isError ? errorText(save.error, "The settings were not saved. Try again.").replace(/^invalid input: /, "") : null;
  const field = refusedField(save.error);
  const errorAt = (at: RefreshField) => (field === at ? saveError : null);
  const runError = !run.isError ? null : run.error instanceof ApiError && run.error.status === 409 ? REFRESH_RUNNING_TEXT : errorText(run.error, "The data was not refreshed. Try again.");
  const { schedule } = form;
  const { status } = policy;

  return (
    // Not a <form>: inside one, Radix's radios and switch also send a plain `click` Event from a hidden input, and the grid's
    // document listener throws on a click that is not a MouseEvent.
    <div className="grid gap-4">
      <RadioGroup aria-label="Refresh data" value={form.mode} disabled={off} onValueChange={mode => change({ mode: mode as RefreshMode })} className="gap-3">
        {MODES.map(({ mode, label, hint }) => (
          <div key={mode} className="flex items-start gap-2">
            <RadioGroupItem id={`refresh-mode-${mode}`} value={mode} aria-describedby={`refresh-mode-${mode}-hint`} disabled={off || (mode === "scheduled" && scheduleLocked)} className="mt-0.5" />
            <div className="grid gap-1">
              <Label htmlFor={`refresh-mode-${mode}`}>{label}</Label>
              <p id={`refresh-mode-${mode}-hint`} className="text-xs text-muted-foreground">
                {hint}
              </p>
            </div>
          </div>
        ))}
      </RadioGroup>
      {editable && scheduleLocked && <p className="text-xs text-muted-foreground">{OWNER_ONLY_TEXT}</p>}

      {form.mode === "scheduled" && (
        <fieldset disabled={off} className="grid gap-3 rounded-md border p-3">
          <legend className="px-1 text-sm font-medium">Schedule</legend>
          <div className="flex flex-wrap gap-3">
            <Field id="refresh-cadence" label="Repeat" error={errorAt("cadence")}>
              <Select value={schedule.cadence} disabled={off} onValueChange={v => changeSchedule({ cadence: v as Cadence })}>
                <SelectTrigger id="refresh-cadence" {...errorProps("refresh-cadence", errorAt("cadence"))} className="w-32">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="hourly">Hourly</SelectItem>
                  <SelectItem value="daily">Daily</SelectItem>
                  <SelectItem value="weekly">Weekly</SelectItem>
                </SelectContent>
              </Select>
            </Field>
            {schedule.cadence === "weekly" && (
              <Field id="refresh-weekday" label="Day" error={errorAt("weekday")}>
                <Select value={schedule.weekday} disabled={off} onValueChange={v => changeSchedule({ weekday: v as Weekday })}>
                  <SelectTrigger id="refresh-weekday" {...errorProps("refresh-weekday", errorAt("weekday"))} className="w-36">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {DAYS.map(([day, name]) => (
                      <SelectItem key={day} value={day}>
                        {name}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </Field>
            )}
            {schedule.cadence !== "hourly" && (
              <Field id="refresh-hour" label="Hour" error={errorAt("hour")}>
                <Select value={String(schedule.hour)} disabled={off} onValueChange={v => changeSchedule({ hour: Number(v) })}>
                  <SelectTrigger id="refresh-hour" {...errorProps("refresh-hour", errorAt("hour"))} className="w-20">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>{HOURS}</SelectContent>
                </Select>
              </Field>
            )}
            <Field id="refresh-minute" label="Minute" error={errorAt("minute")}>
              <Select value={String(schedule.minute)} disabled={off} onValueChange={v => changeSchedule({ minute: Number(v) })}>
                <SelectTrigger id="refresh-minute" {...errorProps("refresh-minute", errorAt("minute"))} className="w-20">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>{MINUTES}</SelectContent>
              </Select>
            </Field>
          </div>
          <Field id="refresh-timezone" label="Time zone" error={errorAt("timezone")}>
            <TimezoneSelect id="refresh-timezone" value={schedule.timezone} disabled={off} {...errorProps("refresh-timezone", errorAt("timezone"))} onChange={timezone => changeSchedule({ timezone })} />
          </Field>
          <div className="flex items-center gap-2">
            <Switch id="refresh-enabled" checked={form.enabled} disabled={off} onCheckedChange={enabled => change({ enabled })} />
            <Label htmlFor="refresh-enabled">Run this schedule</Label>
            {!form.enabled && <span className="text-xs text-muted-foreground">Paused</span>}
          </div>
        </fieldset>
      )}

      {policy.mode !== "on_open" && (
        <dl className="grid grid-cols-[auto_1fr] gap-x-4 gap-y-1 text-sm">
          <dt className="text-muted-foreground">Data as of</dt>
          <dd>{policy.point_at === null ? "No refresh yet" : formatUtc(policy.point_at)}</dd>
          {policy.next_run_at !== null && (
            <>
              <dt className="text-muted-foreground">Next run</dt>
              <dd>{formatUtc(policy.next_run_at)}</dd>
            </>
          )}
          {status !== null && (
            <>
              <dt className="text-muted-foreground">Last run</dt>
              <dd>
                {STATE_TEXT[status.state]}, {formatUtc(status.at)}
                {status.state === "failed" && (
                  <ul className="mt-1 list-disc pl-4 text-destructive">
                    {status.tabs.map(t => (
                      <li key={t.key}>
                        {tabs.find(tab => tab.key === t.key)?.name ?? t.key}
                        {/* The server leaves the reason out for a viewer. */}
                        {t.message === "" ? " could not be refreshed" : `: ${t.message}`}
                      </li>
                    ))}
                  </ul>
                )}
              </dd>
            </>
          )}
        </dl>
      )}

      {saveError !== null && field === null && (
        <p role="alert" className="text-sm text-destructive">
          {saveError}
        </p>
      )}
      {runError !== null && (
        <p role="alert" className="text-sm text-destructive">
          {runError}
        </p>
      )}
      {run.data?.status === 200 && run.data.data.state !== "ok" && (
        <p role="alert" className="text-sm text-destructive">
          {run.data.data.state === "failed" ? "The refresh failed. The workbook keeps the data it had." : "Nothing was refreshed: this workbook now reads the latest data each time a tab opens."}
        </p>
      )}
      {loadError !== null && (
        <p role="alert" className="text-sm text-destructive">
          The settings shown may be out of date. {errorText(loadError, "They could not be loaded again.")}
        </p>
      )}
      <p role="status" className="text-sm text-muted-foreground empty:hidden">
        {run.isPending ? "Refreshing the data of every data tab…" : notice}
      </p>

      <DialogFooter>
        {editable && policy.mode !== "on_open" && (
          <Button type="button" variant="outline" className="sm:mr-auto" disabled={busy} onClick={refreshNow}>
            {run.isPending && <Loader2 aria-hidden className="animate-spin" />}
            {run.isPending ? "Refreshing…" : "Refresh now"}
          </Button>
        )}
        <Button type="button" variant="outline" onClick={onClose}>
          {dirty && !locked ? "Cancel" : "Close"}
        </Button>
        {!locked && (
          <Button type="button" disabled={busy || !dirty} onClick={submit}>
            {save.isPending && <Loader2 aria-hidden className="animate-spin" />}
            {save.isPending ? "Saving…" : "Save"}
          </Button>
        )}
      </DialogFooter>
    </div>
  );
}
