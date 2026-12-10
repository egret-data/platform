import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { StatusBadge } from "@/components/ui/status-badge";
import { useDbtGetDataDiff } from "@/api/generated/dbt/dbt";
import type { DbtDataDiffModel } from "@/api/generated/model";
import { dbtErrorMessage } from "@/components/dbt/dbtErrors";
import { SKIP_REASON_LABEL, WARNING_LABEL, dataDiffSummaryLine, rowDelta } from "@/routes/dbt/changes/dataDiff";

const n = (v: number | null | undefined) => (v == null ? "—" : v.toLocaleString("en-US"));

function ModelRow({ m, onPreviewRows }: { m: DbtDataDiffModel; onPreviewRows?: (model: string) => void }) {
  const delta = rowDelta(m);
  const masked = m.columns.filter((c) => c.masked);
  return (
    <li className="space-y-2 px-3 py-3" data-testid={`data-diff-${m.name}`}>
      <div className="flex flex-wrap items-center gap-2">
        <span className="font-mono text-sm font-medium">{m.name}</span>
        <StatusBadge tone={m.result === "changed" ? "highlight" : "neutral"}>{m.result === "changed" ? "Changed" : m.result === "skipped" ? "Skipped" : "Unchanged"}</StatusBadge>
        {m.warnings.map((w) => (
          <StatusBadge key={w} tone="destructive">
            {WARNING_LABEL[w]}
          </StatusBadge>
        ))}
        {onPreviewRows && m.result !== "skipped" ? (
          <Button variant="ghost" size="sm" className="ml-auto" onClick={() => onPreviewRows(m.name)}>
            Preview rows
          </Button>
        ) : null}
      </div>
      {m.result === "skipped" ? (
        <p className="text-sm text-muted-foreground">{m.skip_reason ? SKIP_REASON_LABEL[m.skip_reason] : "Not compared."}</p>
      ) : (
        <dl className="grid gap-x-6 gap-y-1 text-sm sm:grid-cols-[auto_1fr]">
          <dt className="text-muted-foreground">Rows</dt>
          <dd className="tabular-nums">
            {n(m.rows.before)} → {n(m.rows.after)}
            {delta ? <span className="text-muted-foreground"> ({delta})</span> : null}
          </dd>
          {m.keys ? (
            <>
              <dt className="text-muted-foreground">Keys{m.primary_key?.length ? ` (${m.primary_key.join(", ")})` : ""}</dt>
              <dd className="tabular-nums">
                added {n(m.keys.added)} · removed {n(m.keys.removed)} · changed {n(m.keys.changed)} · unchanged {n(m.keys.unchanged)}
                {m.keys.duplicate_after > 0 ? ` · ${n(m.keys.duplicate_after)} duplicate` : ""}
              </dd>
            </>
          ) : null}
          {m.columns_added.length > 0 ? (
            <>
              <dt className="text-muted-foreground">Columns added</dt>
              <dd className="font-mono text-xs">{m.columns_added.join(", ")}</dd>
            </>
          ) : null}
          {m.columns_removed.length > 0 ? (
            <>
              <dt className="text-muted-foreground">Columns removed</dt>
              <dd className="font-mono text-xs">{m.columns_removed.join(", ")}</dd>
            </>
          ) : null}
          {m.type_changes.length > 0 ? (
            <>
              <dt className="text-muted-foreground">Type changes</dt>
              <dd className="font-mono text-xs">{m.type_changes.map((t) => `${t.column}: ${t.before} → ${t.after}`).join("; ")}</dd>
            </>
          ) : null}
          {m.columns
            .filter((c) => !c.masked && c.changed_rows != null)
            .map((c) => (
              <div key={c.name} className="contents">
                <dt className="font-mono text-xs text-muted-foreground">{c.name}</dt>
                <dd className="tabular-nums">
                  {n(c.changed_rows)} rows changed{c.changed_pct != null ? ` (${c.changed_pct}%)` : ""}
                </dd>
              </div>
            ))}
          {masked.map((c) => (
            <div key={c.name} className="contents">
              <dt className="font-mono text-xs text-muted-foreground">{c.name}</dt>
              <dd className="text-muted-foreground">Hidden: column is masked</dd>
            </div>
          ))}
        </dl>
      )}
    </li>
  );
}

/** Data diff of one CI run: counts only, no row values. It never blocks a merge. */
export function DataDiffCard({ ws, projectId, n: crNumber, run, onPreviewRows }: { ws: string; projectId: string; n: number; run: string; onPreviewRows?: (model: string) => void }) {
  const q = useDbtGetDataDiff(ws, projectId, crNumber, { run }, { query: { retry: false } });
  if (q.isLoading) return <p className="text-sm text-muted-foreground">Loading the data diff…</p>;
  if (q.isError || q.data?.status !== 200) {
    return (
      <Alert role="status">
        <AlertDescription>{dbtErrorMessage(q.error, "Could not load the data diff.")}</AlertDescription>
      </Alert>
    );
  }
  const d = q.data.data;
  return (
    <div className="space-y-2" data-testid="data-diff">
      <p className="text-sm font-medium" data-testid="data-diff-summary">
        {dataDiffSummaryLine(d)}
      </p>
      <p className="text-xs text-muted-foreground">Compared with release {d.baseline?.release_label ?? "production"}. Data diff shows counts only and does not block the merge.</p>
      {d.models.length === 0 ? (
        <p className="text-sm text-muted-foreground">No model was compared.</p>
      ) : (
        <ul className="divide-y rounded-md border">
          {d.models.map((m) => (
            <ModelRow key={m.unique_id} m={m} onPreviewRows={onPreviewRows} />
          ))}
        </ul>
      )}
    </div>
  );
}
