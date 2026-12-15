import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { StatusBadge, type StatusTone } from "@/components/ui/status-badge";
import { useDbtGetDataDiff, useDbtGetProject } from "@/api/generated/dbt/dbt";
import type { DbtCiRunDto, DbtDataDiffModel } from "@/api/generated/model";
import { dbtErrorMessage } from "@/components/dbt/dbtErrors";
import { supportsDataDiff } from "@/components/dbt/engineSupport";

const OFF_MARK = "checks.data_diff.enabled";
const fmt = (n: number) => n.toLocaleString("en-US");

const RESULT: Record<DbtDataDiffModel["result"], { label: string; tone: StatusTone }> = {
  changed: { label: "Changed", tone: "highlight" },
  unchanged: { label: "Unchanged", tone: "success" },
  skipped: { label: "Skipped", tone: "inactive" },
};

const SKIP_REASON: Record<string, string> = {
  no_baseline_table: "The baseline release has no table for this model.",
  view: "This model is a view: there is no table to count.",
  new_model: "This model is new, so there is nothing to compare with.",
  too_large: "The table is above checks.data_diff.max_rows (or past max_models), so it was skipped.",
  timed_out: "The check ran out of time (checks.data_diff.timeout_s) before this model.",
  error: "The engine could not count this model.",
  masked: "Values are masked for you, so they can't be compared.",
};

const WARNING: Record<string, string> = {
  rows_removed: "Rows were removed.",
  column_removed: "A column was removed.",
  type_changed: "A column changed type.",
  duplicate_keys: "The key is not unique after the change.",
};

/** `+12 / −3` as signed numbers; the sign is part of the text, never the colour alone. */
function Delta({ before, after }: { before: number; after: number }) {
  const d = after - before;
  return <span>{d === 0 ? "no change" : `${d > 0 ? "+" : "−"}${fmt(Math.abs(d))} rows`}</span>;
}

function ModelDiff({ m, onPreviewRows }: { m: DbtDataDiffModel; onPreviewRows?: (model: string) => void }) {
  const rowFilter = m.rows.before != null && m.columns.length > 0 && m.columns.every((c) => c.masked) && m.keys == null && m.warnings.includes("filtered");
  const noRead = m.rows.before == null && m.rows.after == null && m.result !== "skipped" && m.warnings.includes("filtered");
  const r = RESULT[m.result];
  const warnings = m.warnings.filter((w) => w !== "filtered");
  return (
    <li className="space-y-2 px-3 py-3" data-testid={`data-diff-model-${m.name}`}>
      <div className="flex flex-wrap items-center gap-3">
        <span className="font-mono text-sm font-medium">{m.name}</span>
        <StatusBadge tone={r.tone}>{r.label}</StatusBadge>
        {m.rows.before != null && m.rows.after != null ? (
          <span className="text-sm text-muted-foreground" data-testid="data-diff-rows">
            {fmt(m.rows.before)} → {fmt(m.rows.after)} rows (<Delta before={m.rows.before} after={m.rows.after} />)
          </span>
        ) : null}
        {onPreviewRows && m.result !== "skipped" ? (
          <Button variant="ghost" size="sm" className="ml-auto" onClick={() => onPreviewRows(m.name)}>
            Preview rows
          </Button>
        ) : null}
      </div>
      {m.skip_reason ? <p className="text-sm text-muted-foreground">{SKIP_REASON[m.skip_reason] ?? "Skipped."}</p> : null}
      {noRead ? (
        <p className="text-sm text-muted-foreground" data-testid="data-diff-no-read">
          You cannot read this table, so no counts are shown.
        </p>
      ) : null}
      {rowFilter ? (
        <p className="text-sm text-muted-foreground" data-testid="data-diff-row-filter">
          A row filter applies to this model for you, so only the row counts are shown. Key and column counts would reveal rows you cannot see.
        </p>
      ) : null}
      {m.keys ? (
        <p className="text-sm" data-testid="data-diff-keys">
          Keys{m.primary_key?.length ? ` (${m.primary_key.join(", ")})` : ""}: <b>{fmt(m.keys.added)}</b> added, <b>{fmt(m.keys.removed)}</b> removed, <b>{fmt(m.keys.changed)}</b> changed, {fmt(m.keys.unchanged)} unchanged
          {m.keys.duplicate_after > 0 ? `, ${fmt(m.keys.duplicate_after)} duplicated after` : ""}.
        </p>
      ) : null}
      {m.columns_added.length > 0 ? <p className="text-sm">Columns added: {m.columns_added.join(", ")}</p> : null}
      {m.columns_removed.length > 0 ? <p className="text-sm">Columns removed: {m.columns_removed.join(", ")}</p> : null}
      {m.type_changes.map((t) => (
        <p key={t.column} className="text-sm">
          <span className="font-mono">{t.column}</span>: {t.before} → {t.after}
        </p>
      ))}
      {warnings.length > 0 ? <p className="text-sm text-muted-foreground">{warnings.map((w) => WARNING[w] ?? w).join(" ")}</p> : null}
      {!rowFilter && m.columns.length > 0 ? (
        <table className="w-full text-sm" aria-label={`${m.name} columns`}>
          <thead>
            <tr className="text-left text-muted-foreground">
              <th className="py-1 pr-3 font-medium">Column</th>
              <th className="py-1 pr-3 font-medium">Rows changed</th>
              <th className="py-1 font-medium">Share</th>
            </tr>
          </thead>
          <tbody>
            {m.columns.map((c) => (
              <tr key={c.name} className="border-t">
                <td className="py-1 pr-3 font-mono">{c.name}</td>
                {c.masked ? (
                  <td className="py-1 text-muted-foreground" colSpan={2}>
                    masked
                  </td>
                ) : c.changed_rows == null ? (
                  <td className="py-1 text-muted-foreground" colSpan={2}>
                    not compared
                  </td>
                ) : (
                  <>
                    <td className="py-1 pr-3">{fmt(c.changed_rows)}</td>
                    <td className="py-1">{c.changed_pct == null ? "–" : `${c.changed_pct.toFixed(1)}%`}</td>
                  </>
                )}
              </tr>
            ))}
          </tbody>
        </table>
      ) : null}
    </li>
  );
}

/**
 * What the data diff check found: row and key counts per rebuilt model, never values.
 * "Preview rows" (given by the page for who may preview) opens the Preview tab on that model.
 * Off (or not reported): one hint on how to turn it on; it never blocks a merge from here.
 */
export function DataDiffPanel({ ws, projectId, n, run, onPreviewRows }: { ws: string; projectId: string; n: number; run: DbtCiRunDto; onPreviewRows?: (model: string) => void }) {
  const projectQ = useDbtGetProject(ws, projectId, { query: { retry: false } });
  const project = projectQ.data?.status === 200 ? projectQ.data.data : undefined;
  const supported = supportsDataDiff(project?.capabilities);
  const check = run.checks.find((c) => c.name === "data-diff");
  const off = !check || (check.status === "skipped" && (check.summary ?? "").includes(OFF_MARK));
  const active = check?.status === "queued" || check?.status === "running";
  const q = useDbtGetDataDiff(ws, projectId, n, { run: run.id }, { query: { enabled: supported && !off && !active, retry: false } });
  const data = q.data?.status === 200 ? q.data.data : undefined;
  if (!supported) return null;

  return (
    <section aria-labelledby="cr-data-diff" className="space-y-3" data-testid="data-diff">
      <h3 id="cr-data-diff" className="text-base font-semibold">
        Data diff
      </h3>
      {off ? (
        <p className="text-sm text-muted-foreground" data-testid="data-diff-off">
          Data diff is off. To compare row and key counts with the baseline in every CI run, set <code className="font-mono">checks.data_diff.enabled: true</code> in <code className="font-mono">egret.yml</code>. By default it does not block a merge, unless an admin lists <code className="font-mono">data-diff</code> in <code className="font-mono">required_checks</code>.
        </p>
      ) : active ? (
        <p className="text-sm text-muted-foreground">The data diff is still running.</p>
      ) : q.isLoading ? (
        <p className="text-sm text-muted-foreground">Loading the data diff…</p>
      ) : q.isError || !data ? (
        <Alert variant="destructive">
          <AlertDescription>{dbtErrorMessage(q.error, "Could not load the data diff.")}</AlertDescription>
        </Alert>
      ) : data.models.length === 0 ? (
        <p className="text-sm text-muted-foreground" data-testid="data-diff-empty">
          {check?.summary || "No counts for this run."}
        </p>
      ) : (
        <>
          <p className="text-sm text-muted-foreground" data-testid="data-diff-summary">
            {data.compared} compared, {data.changed} changed, {data.skipped} skipped
            {data.baseline ? ` against ${data.baseline.release_label}` : ""}. Counts only: row values are never stored.
          </p>
          <ul className="divide-y rounded-md border">
            {data.models.map((m) => (
              <ModelDiff key={m.unique_id} m={m} onPreviewRows={onPreviewRows} />
            ))}
          </ul>
        </>
      )}
    </section>
  );
}
