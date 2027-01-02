import { useState } from "react";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { useDbtDbtGetDagCheck } from "@/api/generated/dbt/dbt";
import type { DbtDagCheckDag, DbtDagCheckError, DbtDagCheckWarning } from "@/api/generated/model";
import { dbtErrorKind, dbtErrorMessage, isFinalReadError } from "@/components/dbt/dbtErrors";
import { CHECK_REASON } from "@/components/dbt/studio/try/tryTexts";
import { isCheckOver } from "@/components/dbt/studio/try/useTry";

const FIRST_BLOCKS = 20;

const tasksText = (dag: DbtDagCheckDag) => {
  const dbt = dag.tasks.filter((t) => t.kind === "dbt").length;
  return dbt > 0 ? `${dag.tasks.length}, of them ${dbt} from dbt` : String(dag.tasks.length);
};

function Problems({ items, label, tone }: { items: (DbtDagCheckError | DbtDagCheckWarning)[]; label: string; tone: string }) {
  if (items.length === 0) return null;
  return (
    <ul aria-label={label} className="space-y-2">
      {items.map((p, i) => (
        <li key={i} className={`rounded-md border p-2 ${tone}`}>
          <p className="break-all font-mono text-xs">
            {p.file}
            {p.line != null ? `, line ${p.line}` : ""}
          </p>
          <p className="whitespace-pre-wrap break-words">{p.message}</p>
        </li>
      ))}
    </ul>
  );
}

/** What the check of the DAG files found: problems first, then one block per DAG. Everything from a file is plain text. */
export function DagCheckPanel({ ws, projectId, checkId }: { ws: string; projectId: string; checkId: string }) {
  const [all, setAll] = useState(false);
  const read = useDbtDbtGetDagCheck(ws, projectId, checkId, {
    query: {
      retry: false,
      refetchInterval: (q) => {
        if (isFinalReadError(q.state.error)) return false;
        if (q.state.data?.status === 200) return isCheckOver(q.state.data.data.state) ? false : 2_000;
        return q.state.status === "error" ? 5_000 : false;
      },
    },
  });
  const note = (text: string) => <p className="text-sm text-muted-foreground">{text}</p>;
  if (read.isLoading && read.errorUpdateCount === 0) return note("Loading the check…");
  if (read.data?.status !== 200 || isFinalReadError(read.error)) {
    return note(dbtErrorKind(read.error) === "not_found" ? "The details of this check are no longer kept." : dbtErrorMessage(read.error, "Could not load the check."));
  }
  const check = read.data.data;
  return (
    <div className="space-y-3 text-sm">
      {check.state === "errored" ? (
        <Alert variant="destructive">
          <AlertDescription>
            {check.reason ? CHECK_REASON[check.reason] : "The check could not run."}
            {check.log_tail ? <pre className="mt-2 whitespace-pre-wrap break-all text-xs">{check.log_tail}</pre> : null}
          </AlertDescription>
        </Alert>
      ) : null}
      <Problems items={check.errors} label="Errors" tone="border-destructive/50" />
      <Problems items={check.warnings} label="Warnings" tone="border-highlight/50" />
      {check.truncated ? note("The check found more than is shown here.") : null}
      {(all ? check.dags : check.dags.slice(0, FIRST_BLOCKS)).map((dag) => (
        <div key={dag.dag_id} role="group" aria-label={dag.dag_id} className="rounded-md border p-3">
          <dl className="grid grid-cols-[6rem_minmax(0,1fr)] gap-x-3 gap-y-1">
            {[
              ["File", dag.file],
              ["DAG", dag.dag_id],
              ["Tasks", tasksText(dag)],
              ["Schedule", dag.schedule ?? "None"],
              ["Owner", dag.owner ?? "Not set"],
            ].map(([term, value]) => (
              <div key={term} className="contents">
                <dt className="text-muted-foreground">{term}</dt>
                <dd className="break-all">{value}</dd>
              </div>
            ))}
          </dl>
        </div>
      ))}
      {!all && check.dags.length > FIRST_BLOCKS ? (
        <Button type="button" variant="outline" size="sm" onClick={() => setAll(true)}>
          Show all
        </Button>
      ) : null}
    </div>
  );
}
