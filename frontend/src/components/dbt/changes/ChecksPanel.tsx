import { useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";
import { Ban, ChevronDown, ChevronRight, RotateCw } from "lucide-react";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { StatusBadge } from "@/components/ui/status-badge";
import { RelativeTime } from "@/components/explore/RelativeTime";
import {
  getDbtGetChangeRequestQueryKey,
  getDbtGetCiRunQueryKey,
  useDbtCancelCiRun,
  useDbtCiCheckLog,
  useDbtCreateCiRun,
} from "@/api/generated/dbt/dbt";
import { rawText } from "@/api/mutator";
import type { DbtChangeRequestDto, DbtCiRunDto } from "@/api/generated/model";
import { CiNotConfigured } from "@/components/dbt/ci/CiNotConfigured";
import { DagCheckPanel } from "@/components/dbt/changes/DagCheckPanel";
import { LastTry } from "@/components/dbt/changes/LastTry";
import { DataDiffPanel } from "@/components/dbt/changes/DataDiffPanel";
import { dbtErrorKind, dbtErrorMessage } from "@/components/dbt/dbtErrors";
import { CHECK_STATUS_LABEL, CHECK_STATUS_TONE, CHECK_TITLE, crActions, isCiActive, orderedChecks } from "@/routes/dbt/changes/crStatus";

function CheckLog({ ws, projectId, n, run, check }: { ws: string; projectId: string; n: number; run: string; check: string }) {
  const q = useDbtCiCheckLog(ws, projectId, n, run, check, { query: { retry: false }, request: { rawText: true } });
  if (q.isLoading) return <p className="text-sm text-muted-foreground">Loading the log…</p>;
  if (q.isError || q.data?.status !== 200) {
    return <p className="text-sm text-muted-foreground">{dbtErrorKind(q.error) === "not_found" ? "This check has no log yet." : dbtErrorMessage(q.error, "Could not load the log.")}</p>;
  }
  const text = rawText(q.data);
  return (
    <textarea
      readOnly
      rows={Math.min(14, Math.max(4, text.split("\n").length))}
      aria-label={`${CHECK_TITLE[check] ?? check} log`}
      value={text.trim() === "" ? "The log is empty." : text}
      className="w-full resize-y rounded-md border bg-muted/40 p-3 font-mono text-xs leading-relaxed focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
    />
  );
}

/** The five checks of the latest CI run, each with its log; Re-run and Cancel for who may run CI. */
export function ChecksPanel({ ws, projectId, cr, run, onPreviewRows }: { ws: string; projectId: string; cr: DbtChangeRequestDto; run: DbtCiRunDto | undefined; onPreviewRows?: (model: string) => void }) {
  const qc = useQueryClient();
  const rerun = useDbtCreateCiRun();
  const cancel = useDbtCancelCiRun();
  const [openCheck, setOpenCheck] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [notConfigured, setNotConfigured] = useState(false);
  const can = crActions(cr);

  async function act(fn: () => Promise<unknown>, done: string, fallback: string) {
    setError(null);
    setNotConfigured(false);
    try {
      await fn();
      await Promise.all([
        qc.invalidateQueries({ queryKey: getDbtGetChangeRequestQueryKey(ws, projectId, cr.number) }),
        run ? qc.invalidateQueries({ queryKey: getDbtGetCiRunQueryKey(ws, projectId, cr.number, run.id) }) : Promise.resolve(),
        qc.invalidateQueries({ queryKey: getDbtGetCiRunQueryKey(ws, projectId, cr.number, cr.ci.run_id ?? "") }),
      ]);
      toast.success(done);
    } catch (e) {
      if (dbtErrorKind(e) === "ci_not_configured") setNotConfigured(true);
      else setError(dbtErrorMessage(e, fallback));
    }
  }

  const active = isCiActive(run?.status);
  return (
    <section aria-labelledby="cr-checks" className="space-y-3">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <h2 id="cr-checks" className="text-base font-semibold">
          Checks
        </h2>
        <div className="flex gap-2">
          {can.rerun && active && run ? (
            <Button variant="ghost" size="sm" disabled={cancel.isPending} onClick={() => void act(() => cancel.mutateAsync({ workspace: ws, id: projectId, n: cr.number, run: run.id }), "CI cancelled", "Could not cancel CI.")}>
              <Ban className="mr-1 h-4 w-4" /> Cancel run
            </Button>
          ) : null}
          {can.rerun ? (
            <Button variant="outline" size="sm" disabled={rerun.isPending || active} title={active ? "CI is already running." : undefined} onClick={() => void act(() => rerun.mutateAsync({ workspace: ws, id: projectId, n: cr.number }), "CI queued", "Could not start CI.")}>
              <RotateCw className="mr-1 h-4 w-4" /> Re-run checks
            </Button>
          ) : null}
        </div>
      </div>
      {notConfigured ? <CiNotConfigured ws={ws} projectId={projectId} /> : null}
      {error ? (
        <Alert variant="destructive" role="alert">
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      ) : null}
      {!run ? (
        <>
          <p className="text-sm text-muted-foreground">CI has not run on this pull request yet.{can.rerun ? " Re-run the checks to start it." : ""}</p>
          <LastTry ws={ws} projectId={projectId} commit={cr.head_sha} />
        </>
      ) : (
        <>
          {run.error ? (
            <Alert variant="destructive">
              <AlertDescription>{run.error}</AlertDescription>
            </Alert>
          ) : null}
          <ul className="divide-y rounded-md border" data-testid="ci-checks">
            {orderedChecks(run).map((c) => {
              const expanded = openCheck === c.name;
              const hasLog = c.status !== "queued" && c.status !== "skipped";
              return (
                <li key={c.name} data-testid={`ci-check-${c.name}`}>
                  <div className="flex flex-wrap items-center gap-3 px-3 py-2">
                    <button
                      type="button"
                      aria-expanded={expanded}
                      aria-controls={`log-${c.name}`}
                      disabled={!hasLog}
                      onClick={() => setOpenCheck(expanded ? null : c.name)}
                      className="flex min-w-32 items-center gap-1 rounded-sm text-sm font-medium focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:cursor-default"
                    >
                      {expanded ? <ChevronDown aria-hidden className="h-4 w-4" /> : <ChevronRight aria-hidden className="h-4 w-4" />}
                      {CHECK_TITLE[c.name] ?? c.name}
                    </button>
                    <StatusBadge tone={CHECK_STATUS_TONE[c.status]}>{CHECK_STATUS_LABEL[c.status]}</StatusBadge>
                    <span className="min-w-0 flex-1 text-sm text-muted-foreground">{c.summary}</span>
                    {c.finished_at ? <RelativeTime iso={c.finished_at} /> : null}
                  </div>
                  {expanded ? (
                    <div id={`log-${c.name}`} className="px-3 pb-3">
                      {c.name === "dags-load" && "dag_check_id" in c && c.dag_check_id ? (
                        <DagCheckPanel ws={ws} projectId={projectId} checkId={c.dag_check_id} />
                      ) : (
                        <CheckLog ws={ws} projectId={projectId} n={cr.number} run={run.id} check={c.name} />
                      )}
                    </div>
                  ) : null}
                </li>
              );
            })}
          </ul>
          <LastTry ws={ws} projectId={projectId} commit={cr.head_sha} />
          {!active ? <DataDiffPanel ws={ws} projectId={projectId} n={cr.number} run={run} onPreviewRows={onPreviewRows} /> : null}
        </>
      )}
    </section>
  );
}
