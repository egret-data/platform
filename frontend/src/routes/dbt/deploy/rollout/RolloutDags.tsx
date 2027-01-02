import { CheckCircle2, Circle, CircleHelp, Loader2, XCircle, type LucideIcon } from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { cn } from "@/lib/utils";
import { CHANGE_TEXT, DAG_STATE_TEXT, T } from "./rolloutTexts";
import type { DbtRollout } from "./rolloutTypes";

const ICON: Record<string, { icon: LucideIcon; className: string }> = {
  loaded: { icon: CheckCircle2, className: "text-success" },
  waiting: { icon: Loader2, className: "animate-spin text-primary motion-reduce:animate-none" },
  failed: { icon: XCircle, className: "text-destructive" },
  not_deployed: { icon: Circle, className: "text-muted-foreground" },
  unknown: { icon: CircleHelp, className: "text-muted-foreground" },
};

const word = (texts: Record<string, string>, key: string) => (Object.hasOwn(texts, key) ? texts[key]! : T.unknown);

/** What every DAG of the release is doing in every environment that has Airflow. */
export default function RolloutDags({ rollout }: { rollout: DbtRollout }) {
  const envs = rollout.environments.filter((e) => e.airflow);
  if (envs.length === 0) return null;
  const previous = rollout.previous_release;
  const message = rollout.dag_check === null ? T.neverChecked : rollout.dags.length === 0 ? T.noDags : null;
  return (
    <section aria-labelledby="rollout-dags" className="mt-8 space-y-3">
      <h2 id="rollout-dags" className="text-base font-semibold">
        {T.dagsHeading}
      </h2>
      {message ? (
        <p className="text-sm text-muted-foreground">{message}</p>
      ) : (
        <div className="rounded-lg border">
          <Table aria-labelledby="rollout-dags" scrollLabel={T.dagsHeading}>
            <TableHeader>
              <TableRow>
                <TableHead>{T.dag}</TableHead>
                {previous ? <TableHead>{T.changeFrom(previous.label)}</TableHead> : null}
                {envs.map((e) => (
                  <TableHead key={e.environment_id}>{e.environment_name}</TableHead>
                ))}
              </TableRow>
            </TableHeader>
            <TableBody>
              {rollout.dags.map((d) => (
                <TableRow key={d.dag_id}>
                  <TableCell className="min-w-40 max-w-sm whitespace-normal break-all font-medium">{d.dag_id}</TableCell>
                  {previous ? (
                    <TableCell>
                      {d.change === null ? "—" : d.change === "none" ? <span className="text-muted-foreground">{CHANGE_TEXT.none}</span> : <Badge variant="secondary">{word(CHANGE_TEXT, d.change)}</Badge>}
                    </TableCell>
                  ) : null}
                  {envs.map((e) => {
                    const state = d.environments.find((x) => x.environment_id === e.environment_id)?.state ?? "unknown";
                    const { icon: Icon, className } = ICON[state] ?? ICON.unknown!;
                    return (
                      <TableCell key={e.environment_id}>
                        <span className="inline-flex items-center gap-1.5">
                          <Icon aria-hidden="true" className={cn("h-4 w-4 shrink-0", className)} />
                          {word(DAG_STATE_TEXT, state)}
                        </span>
                      </TableCell>
                    );
                  })}
                </TableRow>
              ))}
            </TableBody>
          </Table>
        </div>
      )}
    </section>
  );
}
