import { Link, useSearchParams } from "react-router-dom";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { ListSkeleton } from "@/components/explore/ListSkeleton";
import { ListStates } from "@/components/explore/ListStates";
import { EmptyState } from "@/components/explore/EmptyState";
import { RelativeTime } from "@/components/explore/RelativeTime";
import { History, Layers } from "lucide-react";
import { useDbtAssetPartitions, useDbtListEnvironments, useDbtListExternalAssets } from "@/api/generated/dbt/dbt";
import type { DbtAssetPartitionDto } from "@/api/generated/model";
import { errorText } from "@/lib/errorText";
import { useWorkspaceMembers } from "@/api/members";
import { Forbidden, isForbidden, refusalReason } from "@/routes/Forbidden";

/**
 * The external assets of a project and the publish history of the selected asset in the selected
 * environment (`dbt:read` lists; history also needs `dbt:run:read`). Read-only in R1.5: assets are
 * declared and published through the API, never from this screen.
 */
export function ExternalAssetsTab({ ws, projectId }: { ws: string; projectId: string }) {
  const [params, setParams] = useSearchParams();
  const assetsQ = useDbtListExternalAssets(ws, projectId, { query: { retry: false } });
  const envsQ = useDbtListEnvironments(ws, projectId, { query: { retry: false } });
  const membersQ = useWorkspaceMembers(ws);
  const memberNames = new Map(
    (membersQ.data ?? [])
      .filter((m) => m.principal_type === "user" && m.principal_name)
      .map((m) => [m.principal_id, m.principal_name as string]),
  );
  const assets = assetsQ.data?.status === 200 ? assetsQ.data.data.items : [];
  const environments = envsQ.data?.status === 200 ? envsQ.data.data : [];

  const setParam = (key: string, value: string) =>
    setParams(
      (prev) => {
        const next = new URLSearchParams(prev);
        next.set(key, value);
        return next;
      },
      { replace: true },
    );
  const wantedAsset = params.get("asset");
  const selectedAsset = assets.find((a) => a.name === wantedAsset) ?? assets[0];
  const wantedEnv = params.get("env");
  const selectedEnv = environments.find((e) => e.id === wantedEnv) ?? environments.find((e) => e.deployment_type === "production") ?? environments[0];

  const historyQ = useDbtAssetPartitions(
    ws,
    projectId,
    selectedEnv?.id ?? "",
    selectedAsset?.name ?? "",
    { limit: 100 },
    { query: { retry: false, enabled: !!selectedEnv && !!selectedAsset } },
  );
  const history = historyQ.data?.status === 200 ? historyQ.data.data.items : [];

  return (
    <section className="mt-4 space-y-4" aria-label="External assets">
      <div className="flex flex-wrap items-end justify-between gap-3">
        <p className="max-w-2xl text-sm text-muted-foreground">
          Assets that systems outside Egret publish. A pipeline can wait for one, or start when a condition over several is ready.
        </p>
        {environments.length > 0 ? (
          <div className="flex items-center gap-2">
            <Label htmlFor="assets-env" className="text-sm text-muted-foreground">
              Environment
            </Label>
            <Select value={selectedEnv?.id ?? ""} onValueChange={(v) => { if (v) setParam("env", v); }}>
              <SelectTrigger id="assets-env" className="w-40">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                {environments.map((e) => (
                  <SelectItem key={e.id} value={e.id}>
                    {e.name}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </div>
        ) : null}
      </div>

      {assetsQ.isError && isForbidden(assetsQ.error) ? (
        <Forbidden level="section" reason={refusalReason(assetsQ.error, "You need the dbt:read permission to list external assets.")} />
      ) : (
        <ListStates
          isLoading={assetsQ.isLoading}
          isError={assetsQ.isError}
          error={assetsQ.error}
          errorText="Could not load external assets."
          hasData={assets.length > 0}
          skeletonCols={4}
          empty={
            <EmptyState
              icon={Layers}
              title="No external assets yet"
              description="Declare an external asset through the API; pipelines can then wait for it or trigger when it is published."
            />
          }
        >
          <Table data-testid="external-assets-table">
            <TableHeader>
              <TableRow>
                <TableHead>Name</TableHead>
                <TableHead>Description</TableHead>
                <TableHead>Created</TableHead>
                <TableHead>Last published</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {assets.map((a) => {
                const active = a.name === selectedAsset?.name;
                return (
                  <TableRow key={a.name} data-state={active ? "selected" : undefined} data-testid={`external-asset-${a.name}`}>
                    <TableCell className="whitespace-normal">
                      <button
                        type="button"
                        aria-pressed={active}
                        title={a.name}
                        onClick={() => setParam("asset", a.name)}
                        className="block max-w-72 truncate text-left font-mono text-xs font-medium hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                      >
                        {a.name}
                      </button>
                    </TableCell>
                    <TableCell className="whitespace-normal text-sm">{a.description || "—"}</TableCell>
                    <TableCell className="text-sm">
                      <RelativeTime iso={a.created_at} />
                    </TableCell>
                    <TableCell className="text-sm">
                      {a.last_published_at ? <RelativeTime iso={a.last_published_at} /> : <span className="text-muted-foreground">Never published</span>}
                    </TableCell>
                  </TableRow>
                );
              })}
            </TableBody>
          </Table>
        </ListStates>
      )}

      {selectedAsset ? (
        <section aria-labelledby="asset-history-h" className="rounded-lg border bg-card">
          <div className="border-b px-4 py-3">
            <h2 id="asset-history-h" className="text-sm font-semibold">
              Publish history
            </h2>
            <p className="text-xs text-muted-foreground" data-testid="asset-history-scope">
              <span className="font-mono">{selectedAsset.name}</span>
              {selectedEnv ? ` · ${selectedEnv.name}` : ""}
            </p>
          </div>
          <div className="p-4">
            {envsQ.isError && isForbidden(envsQ.error) ? (
              <Forbidden level="section" reason={refusalReason(envsQ.error, "You need the dbt:environment:read permission to choose an environment and see publish history.")} />
            ) : envsQ.isError ? (
              <Alert variant="destructive">
                <AlertDescription>{errorText(envsQ.error, "Could not load environments.")}</AlertDescription>
              </Alert>
            ) : envsQ.isLoading ? (
              <ListSkeleton rows={4} cols={4} />
            ) : !selectedEnv ? (
              <EmptyState icon={Layers} title="No environment yet" description="Create a deployment environment to see the publish history of its assets." />
            ) : historyQ.isError && isForbidden(historyQ.error) ? (
              <Forbidden level="section" reason={refusalReason(historyQ.error, "You need the dbt:run:read permission to see this asset's publish history.")} />
            ) : historyQ.isError ? (
              <Alert variant="destructive" data-testid="asset-history-error">
                <AlertDescription className="flex flex-wrap items-center justify-between gap-2">
                  <span>{errorText(historyQ.error, "Could not load the publish history.")}</span>
                  <Button variant="outline" size="sm" onClick={() => void historyQ.refetch()}>
                    Retry
                  </Button>
                </AlertDescription>
              </Alert>
            ) : historyQ.isLoading ? (
              <ListSkeleton rows={4} cols={4} />
            ) : history.length === 0 ? (
              <EmptyState
                icon={History}
                title="No publications yet"
                description={`Nothing has published ${selectedAsset.name} in ${selectedEnv.name} yet.`}
              />
            ) : (
              <HistoryTable ws={ws} projectId={projectId} items={history} memberNames={memberNames} />
            )}
          </div>
        </section>
      ) : null}
    </section>
  );
}

function HistoryTable({ ws, projectId, items, memberNames }: { ws: string; projectId: string; items: DbtAssetPartitionDto[]; memberNames: Map<string, string> }) {
  return (
    <Table data-testid="asset-history-table">
      <TableHeader>
        <TableRow>
          <TableHead>Partition</TableHead>
          <TableHead>Published</TableHead>
          <TableHead>Publisher</TableHead>
          <TableHead>Run</TableHead>
        </TableRow>
      </TableHeader>
      <TableBody>
        {items.map((p) => (
          <TableRow key={`${p.partition_key}-${p.published_at}`}>
            <TableCell className="font-mono text-xs">{p.partition_key || <span className="font-sans text-muted-foreground">No partition</span>}</TableCell>
            <TableCell className="text-sm">
              <RelativeTime iso={p.published_at} />
            </TableCell>
            <TableCell className="text-sm">
              {p.published_by ? (
                <span className="break-all font-mono text-xs" title={p.published_by}>
                  {memberNames.get(p.published_by) ?? p.published_by}
                </span>
              ) : (
                <span className="text-muted-foreground">—</span>
              )}
            </TableCell>
            <TableCell className="text-sm">
              {p.run_id ? (
                <Link to={`/pipelines/${ws}/runs/${projectId}/${p.run_id}`} className="underline underline-offset-2">
                  Pipeline run
                </Link>
              ) : (
                <span className="text-muted-foreground">External publish</span>
              )}
            </TableCell>
          </TableRow>
        ))}
      </TableBody>
    </Table>
  );
}
