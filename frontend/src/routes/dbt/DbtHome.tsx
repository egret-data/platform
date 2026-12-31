import { useMemo } from "react";
import { Link, useParams, useSearchParams } from "react-router-dom";
import { Inbox } from "lucide-react";
import { ListPageShell } from "@/components/explore/ListPageShell";
import { ListStates } from "@/components/explore/ListStates";
import { EmptyState } from "@/components/explore/EmptyState";
import { RelativeTime } from "@/components/explore/RelativeTime";
import { ScrollX } from "@/components/ui/scroll-cue";
import { Badge } from "@/components/ui/badge";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { useDbtInbox } from "@/api/generated/dbt/dbt";
import type { DbtInboxItem, DbtInboxKind } from "@/api/generated/model";
import { Forbidden, isForbidden, refusalReason } from "@/routes/Forbidden";
import { dbtErrorKind } from "@/components/dbt/dbtErrors";
import { FlowStepper } from "@/routes/dbt/FlowStepper";
import { HomeHealth } from "@/routes/dbt/HomeHealth";
import { HealthCards, useHealthSummary } from "@/routes/dbt/observability/HealthCards";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { INBOX_KIND_LABEL, statusLabel } from "@/routes/dbt/deploy/deployStatus";

const ALL = "all";
const KINDS = Object.keys(INBOX_KIND_LABEL) as DbtInboxKind[];

/** A link the server sends is a path inside the app; anything else is shown as text, not followed. */
function ItemLink({ item }: { item: DbtInboxItem }) {
  if (!item.href.startsWith("/")) return <span className="font-medium">{item.title}</span>;
  return (
    <Link to={item.href} className="rounded-sm font-medium underline-offset-2 hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring">
      {item.title}
    </Link>
  );
}

/** Home of the dbt area: "My work", what is waiting for this user, from `/dbt/inbox`. */
export default function DbtHome() {
  const ws = useParams().workspace!;
  const [params, setParams] = useSearchParams();
  const kindParam = params.get("kind");
  const kind = KINDS.find((k) => k === kindParam) ?? ALL;
  const { data: envelope, isLoading, isError, error } = useDbtInbox(ws, { query: { retry: false } });
  const items = useMemo(() => (envelope?.status === 200 ? envelope.data.items : []), [envelope]);
  const can = useWorkspacePermission();
  const showHealth = can("dbt:run:read");
  const healthSummary = useHealthSummary(ws);
  const shown = kind === ALL ? items : items.filter((i) => i.kind === kind);

  if (isError && isForbidden(error)) {
    return <Forbidden reason={refusalReason(error, "You need the dbt:read permission to see your work.")} />;
  }

  const setKind = (v: string) =>
    setParams(
      (prev) => {
        const next = new URLSearchParams(prev);
        if (v === ALL) next.delete("kind");
        else next.set("kind", v);
        return next;
      },
      { replace: true },
    );

  return (
    <ListPageShell
      title="My work"
      description="Deployments and backfills waiting for you, runs that failed, pull requests you are part of, and your mentions and assignments."
      toolbar={
        items.length > 0 ? (
          <div className="flex items-center gap-2">
            <Label htmlFor="inbox-kind" className="text-sm text-muted-foreground">
              Type
            </Label>
            <Select value={kind} onValueChange={(v) => v && setKind(v)}>
              <SelectTrigger id="inbox-kind" className="w-52">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value={ALL}>All types</SelectItem>
                {KINDS.map((k) => (
                  <SelectItem key={k} value={k}>
                    {INBOX_KIND_LABEL[k]}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </div>
        ) : undefined
      }
    >
      <FlowStepper />
      <HomeHealth />
      {showHealth ? (
        <div className="mb-4" data-testid="home-health-strip">
          <HealthCards
            hide={["pipelines"]}
            summary={healthSummary.data}
            isLoading={healthSummary.isLoading}
            isError={healthSummary.isError}
            errorText={dbtErrorKind(healthSummary.error) === "not_implemented" ? "Health is not available on this server yet." : "Health could not be loaded."}
          />
        </div>
      ) : null}
      <ListStates
        isLoading={isLoading}
        isError={isError}
        error={dbtErrorKind(error) === "not_implemented" ? new Error("My work is not available on this server yet.") : error}
        errorText="Could not load your work."
        hasData={shown.length > 0}
        skeletonCols={5}
        empty={
          <EmptyState
            icon={Inbox}
            title={items.length > 0 ? "Nothing of this type" : "Nothing waiting for you"}
            description={
              items.length > 0
                ? "Choose another type to see the rest."
                : "Deployments to approve, failed runs and open pull requests show up here."
            }
          />
        }
      >
        <ScrollX>
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead>Item</TableHead>
                <TableHead>Type</TableHead>
                <TableHead>Status</TableHead>
                <TableHead>Waiting on</TableHead>
                <TableHead>Updated</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {shown.map((i) => (
                <TableRow key={`${i.kind}:${i.href}`}>
                  <TableCell>
                    <ItemLink item={i} />
                  </TableCell>
                  <TableCell>
                    <Badge variant="outline">{INBOX_KIND_LABEL[i.kind]}</Badge>
                  </TableCell>
                  <TableCell className="text-sm">{statusLabel(i.status, i.kind)}</TableCell>
                  <TableCell className="text-sm">{i.waiting_on ?? "—"}</TableCell>
                  <TableCell className="text-sm">
                    <RelativeTime iso={i.updated_at} />
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        </ScrollX>
      </ListStates>
    </ListPageShell>
  );
}
