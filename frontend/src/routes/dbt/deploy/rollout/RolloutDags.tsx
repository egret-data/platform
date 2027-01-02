import { CheckCircle2, Circle, CircleHelp, Loader2, XCircle, type LucideIcon } from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import type { DbtRollout } from "@/api/generated/model";
import { cn } from "@/lib/utils";
import { CHANGE_TEXT, DAG_STATE_TEXT, T } from "./rolloutTexts";


const ICON: Record<string, { icon: LucideIcon; className: string }> = {
  loaded: { icon: CheckCircle2, className: "text-success" },
  waiting: { icon: Loader2, className: "animate-spin text-primary motion-reduce:animate-none" },
  failed: { icon: XCircle, className: "text-destructive" },
  not_deployed: { icon: Circle, className: "text-muted-foreground" },
  unknown: { icon: CircleHelp, className: "text-muted-foreground" },
};

const word = (texts: Record<string, string>, key: string) => (Object.hasOwn(texts, key) ? texts[key]! : T.unknown);

/** On a phone the heads are short and the environment columns hold icons; screen readers keep the full words. */
function Head({ full, short }: { full: string; short: string }) {
  return (
    <>
      <span aria-hidden="true" className="sm:hidden">
        {short}
      </span>
      <span className="sr-only sm:not-sr-only">{full}</span>
    </>
  );
}

const shortName = (name: string) => (name.length > 5 ? `${name.slice(0, 4)}.` : name);

/** What every DAG of the release is doing in every environment that has Airflow. */
export default function RolloutDags({ rollout }: { rollout: DbtRollout }) {
  const envs = rollout.environments.filter((e) => e.airflow);
  if (envs.length === 0) return null;
  const previous = rollout.previous_release;
  const message = rollout.dag_check == null ? T.neverChecked : rollout.dags.length === 0 ? T.noDags : null;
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
                {previous ? (
                  <TableHead>
                    <Head full={T.changeFrom(previous.label)} short={T.change} />
                  </TableHead>
                ) : null}
                {envs.map((e) => (
                  <TableHead key={e.environment_id}>
                    <Head full={e.environment_name} short={shortName(e.environment_name)} />
                  </TableHead>
                ))}
              </TableRow>
            </TableHeader>
            <TableBody>
              {rollout.dags.map((d) => (
                <TableRow key={d.dag_id}>
                  <TableCell className="min-w-28 max-w-sm sm:min-w-40 whitespace-normal break-all font-medium">{d.dag_id}</TableCell>
                  {previous ? (
                    <TableCell>
                      {d.change == null ? "—" : d.change === "none" ? <span className="text-muted-foreground">{CHANGE_TEXT.none}</span> : <Badge variant="secondary">{word(CHANGE_TEXT, d.change)}</Badge>}
                    </TableCell>
                  ) : null}
                  {envs.map((e) => {
                    const state = d.environments.find((x) => x.environment_id === e.environment_id)?.state ?? "unknown";
                    const { icon: Icon, className } = ICON[state] ?? ICON.unknown!;
                    return (
                      <TableCell key={e.environment_id}>
                        <span className="inline-flex items-center gap-1.5">
                          <Icon aria-hidden="true" className={cn("h-4 w-4 shrink-0", className)} />
                          <span className="sr-only sm:not-sr-only">{word(DAG_STATE_TEXT, state)}</span>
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
