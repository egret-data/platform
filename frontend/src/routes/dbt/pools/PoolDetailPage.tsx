import { Link, useParams } from "react-router-dom";
import { ArrowLeft, Gauge } from "lucide-react";
import { ListPageShell } from "@/components/explore/ListPageShell";
import { EmptyState } from "@/components/explore/EmptyState";
import { RelativeTime } from "@/components/explore/RelativeTime";
import { ScrollX } from "@/components/ui/scroll-cue";
import { Skeleton } from "@/components/ui/skeleton";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { useDbtGetPool } from "@/api/generated/dbt/dbt";
import type { DbtDeploymentType, DbtPoolQueueItem } from "@/api/generated/model";
import { Forbidden, isForbidden, refusalReason } from "@/routes/Forbidden";
import { DBT_NOT_CONFIGURED_MESSAGE, dbtErrorKind, isDbtNotConfigured } from "@/components/dbt/dbtErrors";
import { errCode } from "@/routes/dbt/pipelines/pipelineModel";

const ENV_LABEL: Record<DbtDeploymentType, string> = { production: "Production", staging: "Staging" };

/** The runs of one pool: who holds a slot now, and who waits, in queue order. Each run links to its page. */
function RunsTable({ ws, kind, items }: { ws: string; kind: "holders" | "queue"; items: DbtPoolQueueItem[] }) {
  return (
    <ScrollX>
      <Table data-testid={`pool-${kind}`}>
        <TableHeader>
          <TableRow>
            <TableHead>Run</TableHead>
            <TableHead>Pipeline</TableHead>
            <TableHead>Environment</TableHead>
            <TableHead className="text-right">{kind === "holders" ? "Slot" : "Place"}</TableHead>
            <TableHead>{kind === "holders" ? "Holding since" : "Waiting since"}</TableHead>
          </TableRow>
        </TableHeader>
        <TableBody>
          {items.map((r) => (
            <TableRow key={r.run_id} data-testid={`${kind}-${r.run_id}`}>
              <TableCell className="font-mono text-xs">
                <Link to={`/pipelines/${ws}/runs/${r.project_id}/${r.run_id}`} className="underline-offset-2 hover:underline">
                  {r.run_id}
                </Link>
              </TableCell>
              <TableCell className="text-sm">{r.pipeline}</TableCell>
              <TableCell className="text-sm">{ENV_LABEL[r.deployment_type]}</TableCell>
              <TableCell className="text-right text-sm tabular-nums">{r.position}</TableCell>
              <TableCell className="text-sm">
                <RelativeTime iso={r.since} />
              </TableCell>
            </TableRow>
          ))}
        </TableBody>
      </Table>
    </ScrollX>
  );
}

/** Settings → Concurrency pools → one pool: its slots, the runs holding them and the queue behind. Read with `dbt:read`. */
export default function PoolDetailPage() {
  const { workspace: ws = "", name = "" } = useParams();
  const q = useDbtGetPool(ws, name, { query: { retry: false } });
  const back = (
    <Link to=".." relative="path" className="mb-1 inline-flex items-center gap-1 text-sm text-muted-foreground hover:underline">
      <ArrowLeft className="h-3.5 w-3.5" aria-hidden="true" />
      Concurrency pools
    </Link>
  );

  if (q.isError && isForbidden(q.error)) return <Forbidden reason={refusalReason(q.error, "You need the dbt:read permission to see pools.")} />;
  const pool = q.data?.status === 200 ? q.data.data : null;
  const gone = q.isError && errCode(q.error) === "pool_not_found";
  const notConfigured = q.isError && isDbtNotConfigured(q.error);
  const notEnabled = q.isError && dbtErrorKind(q.error) === "not_implemented";

  if (!pool) {
    return (
      <ListPageShell title={name} back={back}>
        {q.isLoading ? (
          <Skeleton className="h-24 w-full" />
        ) : (
          <div data-testid="pool-missing">
            <EmptyState
              icon={Gauge}
              title={gone ? "This pool does not exist" : notConfigured ? "dbt is not switched on for this server" : notEnabled ? "Pools are not turned on in this version" : "Could not load this pool"}
              description={gone ? "It may have been deleted. Go back to the list of pools." : notConfigured ? DBT_NOT_CONFIGURED_MESSAGE : notEnabled ? "Concurrency pools are planned for a later release." : "Try again in a moment."}
            />
          </div>
        )}
      </ListPageShell>
    );
  }

  const types: DbtDeploymentType[] = ["production", "staging"];
  return (
    <ListPageShell title={pool.name} description={pool.description ?? "A pool caps how many runs of the pipelines that use it go at once."} back={back}>
      <dl className="mb-6 grid max-w-xl grid-cols-[auto_1fr_1fr_1fr] gap-x-6 gap-y-1 text-sm" data-testid="pool-slots">
        <dt />
        <dd className="text-xs font-medium text-muted-foreground">Slots</dd>
        <dd className="text-xs font-medium text-muted-foreground">In use</dd>
        <dd className="text-xs font-medium text-muted-foreground">Waiting</dd>
        {types.map((t) => (
          <div key={t} className="contents" data-testid={`slots-${t}`}>
            <dt className="text-muted-foreground">{ENV_LABEL[t]}</dt>
            <dd className="tabular-nums">{pool.slots[t]}</dd>
            <dd className="tabular-nums">{pool.used[t]}</dd>
            <dd className="tabular-nums">{pool.waiting[t]}</dd>
          </div>
        ))}
      </dl>

      {pool.holders == null || pool.queue == null ? (
        <p className="mb-8 text-sm text-muted-foreground" data-testid="runs-need-run-read">
          Which runs hold a slot and which wait is shown to people who can read runs (<code>dbt:run:read</code>). The counts above are for everyone who can read dbt.
        </p>
      ) : (
        <>
          <section className="mb-8" aria-labelledby="holders-h">
            <h2 id="holders-h" className="mb-2 text-base font-semibold">Holding a slot</h2>
            {pool.holders.length === 0 ? <p className="text-sm text-muted-foreground" data-testid="no-holders">No run holds a slot now.</p> : <RunsTable ws={ws} kind="holders" items={pool.holders} />}
          </section>

          <section aria-labelledby="queue-h">
            <h2 id="queue-h" className="mb-2 text-base font-semibold">Queue</h2>
            {pool.queue.length === 0 ? <p className="text-sm text-muted-foreground" data-testid="no-queue">Nothing is waiting for this pool.</p> : <RunsTable ws={ws} kind="queue" items={pool.queue} />}
          </section>
        </>
      )}

      <p className="mt-6 text-sm text-muted-foreground">
        Used by{" "}
        {pool.pipelines.length === 0
          ? "no pipeline"
          : pool.pipelines.map((r, i) => (
              <span key={`${r.project_id}/${r.name}`}>
                {i > 0 ? ", " : ""}
                <Link to={`/pipelines/${ws}/${r.project_id}/${r.name}`} className="underline-offset-2 hover:underline">{r.name}</Link>
              </span>
            ))}
        .
      </p>
    </ListPageShell>
  );
}
