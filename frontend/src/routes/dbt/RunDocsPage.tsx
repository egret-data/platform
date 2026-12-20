import { useMemo, useState } from "react";
import { useLocation, useParams } from "react-router-dom";
import { useQuery } from "@tanstack/react-query";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Input } from "@/components/ui/input";
import { DetailHeader } from "@/components/layout/DetailHeader";
import { PageContainer } from "@/components/layout/PageContainer";
import { ListSkeleton } from "@/components/explore/ListSkeleton";
import { EmptyState } from "@/components/explore/EmptyState";
import { BookOpen } from "lucide-react";
import { dbtListRuns, getDbtRunArtifactUrl, useDbtGetRun } from "@/api/generated/dbt/dbt";
import { buildDocs, DOC_KINDS, type DocNode } from "@/components/dbt/artifactModels";
import { Forbidden, isForbidden, refusalReason } from "@/routes/Forbidden";
import { useRunArtifact } from "@/routes/dbt/useRunArtifact";

/**
 * dbt docs of a run (`dbt:run:read`): models, seeds, snapshots and sources with their columns,
 * built from the run's `manifest.json` and `catalog.json`. Without `:runId` it shows the newest
 * successful run that generated docs. It draws the data itself as plain text, so no markup from
 * the artifact is ever run or embedded. When the run also has `index.html`, a second view shows it in a
 * sandboxed frame.
 */
export default function RunDocsPage() {
  const { workspace: ws = "", projectId = "", runId: runParam } = useParams();
  const back = { to: useLocation().pathname.replace(/\/docs$/, ""), label: runParam ? "Run" : "Project" };

  const latest = useQuery({
    queryKey: ["dbt", ws, "docs-run", projectId],
    enabled: !runParam,
    retry: false,
    queryFn: async () => {
      const res = await dbtListRuns(ws, projectId, { status: ["success"], limit: 50 });
      if (res.status !== 200) throw new Error("Could not load runs.");
      return res.data.items.find((r) => r.artifacts.some((a) => a.name === "catalog.json")) ?? null;
    },
  });
  const runId = runParam ?? latest.data?.id;
  const manifest = useRunArtifact(ws, projectId, runId, "manifest.json");
  const catalog = useRunArtifact(ws, projectId, runId, "catalog.json");

  const run = useDbtGetRun(ws, projectId, runId ?? "", { query: { enabled: !!runId, retry: false } });
  const siteUrl =
    runId && run.data?.status === 200 && run.data.data.artifacts.some((a) => a.name === "index.html")
      ? getDbtRunArtifactUrl(ws, projectId, runId, "index.html")
      : null;

  const loading = latest.isLoading || (!!runId && (manifest.isLoading || catalog.isLoading));
  const failed = latest.isError || manifest.isError || catalog.isError;
  // KI-431: a refused read is a 403 panel, not "this run has no docs".
  const refused = [latest.error, manifest.error, catalog.error, run.error].find(isForbidden);
  const nodes = useMemo(() => (manifest.data ? buildDocs(manifest.data, catalog.data) : []), [manifest.data, catalog.data]);

  return (
    <PageContainer>
      <DetailHeader
        back={back}
        title="Project docs"
        description={runId ? <span className="font-mono text-xs">From run {runId.slice(0, 8)}</span> : undefined}
      />
      {refused ? (
        <Forbidden
          reason={refusalReason(refused, "You need the dbt:run:read permission to see this run's docs.")}
        />
      ) : loading ? (
        <ListSkeleton rows={6} cols={2} />
      ) : failed ? (
        <Alert variant="destructive">
          <AlertDescription>
            {runParam ? "This run has no docs to show (it needs manifest.json and catalog.json)." : "Could not load the docs."}
          </AlertDescription>
        </Alert>
      ) : !runId ? (
        <EmptyState
          icon={BookOpen}
          title="No docs yet"
          description="Turn on Generate docs after the run on a job. The docs of its newest successful run appear here."
        />
      ) : (
        <DocsBrowser nodes={nodes} siteUrl={siteUrl} />
      )}
    </PageContainer>
  );
}

function DocsBrowser({ nodes, siteUrl }: { nodes: DocNode[]; siteUrl: string | null }) {
  const [view, setView] = useState<"browse" | "site">("browse");
  if (siteUrl && view === "site") {
    return (
      <div className="space-y-2">
        <ViewSwitch view={view} onChange={setView} />
        <DocsSite url={siteUrl} />
      </div>
    );
  }
  return (
    <div className="space-y-2">
      {siteUrl ? <ViewSwitch view={view} onChange={setView} /> : null}
      <DocsList nodes={nodes} />
    </div>
  );
}

function ViewSwitch({ view, onChange }: { view: "browse" | "site"; onChange: (v: "browse" | "site") => void }) {
  return (
    <div className="flex gap-1" role="group" aria-label="Docs view">
      {(["browse", "site"] as const).map((v) => (
        <button
          key={v}
          type="button"
          aria-pressed={view === v}
          onClick={() => onChange(v)}
          className={`rounded-md border px-2 py-0.5 text-xs ${view === v ? "bg-accent font-medium" : "text-muted-foreground"}`}
        >
          {v === "browse" ? "Browse" : "dbt docs site"}
        </button>
      ))}
    </div>
  );
}

/**
 * The run's own `index.html` (the page `dbt docs generate` writes). It runs scripts, so it lives in a
 * sandboxed frame with no `allow-same-origin`: it gets an opaque origin and cannot reach the app's
 * session. The server adds the same limit as a CSP (`sandbox allow-scripts; default-src 'none'`).
 */
function DocsSite({ url }: { url: string }) {
  return (
    <iframe
      title="dbt docs site"
      src={url}
      sandbox="allow-scripts"
      referrerPolicy="no-referrer"
      className="h-[75vh] w-full rounded-md border bg-background"
    />
  );
}

function DocsList({ nodes }: { nodes: DocNode[] }) {
  const [q, setQ] = useState("");
  const [kind, setKind] = useState<string>("all");
  const [openId, setOpenId] = useState<string | null>(null);
  const shown = nodes.filter(
    (n) => (kind === "all" || n.kind === kind) && (!q.trim() || n.label.toLowerCase().includes(q.trim().toLowerCase())),
  );
  const open = nodes.find((n) => n.id === openId) ?? shown[0];
  const byId = new Map(nodes.map((n) => [n.id, n]));
  return (
    <div className="grid gap-4 md:grid-cols-[18rem_1fr]">
      <aside className="space-y-2" aria-label="Docs index">
        <Input aria-label="Search docs" placeholder="Search models and sources" value={q} onChange={(e) => setQ(e.target.value)} />
        <div className="flex flex-wrap gap-1">
          {["all", ...DOC_KINDS].map((k) => (
            <button
              key={k}
              type="button"
              aria-pressed={kind === k}
              onClick={() => setKind(k)}
              className={`rounded-md border px-2 py-0.5 text-xs ${kind === k ? "bg-accent font-medium" : "text-muted-foreground"}`}
            >
              {k === "all" ? "All" : `${k[0]!.toUpperCase()}${k.slice(1)}s`}
            </button>
          ))}
        </div>
        <ul className="max-h-[60vh] overflow-y-auto rounded-md border">
          {shown.length === 0 ? <li className="p-3 text-sm text-muted-foreground">Nothing matches.</li> : null}
          {shown.map((n) => (
            <li key={n.id}>
              <button
                type="button"
                aria-current={open?.id === n.id}
                onClick={() => setOpenId(n.id)}
                className={`flex w-full items-center justify-between gap-2 px-3 py-1.5 text-left text-sm ${open?.id === n.id ? "bg-accent" : "hover:bg-accent/50"}`}
              >
                <span className="min-w-0 truncate" title={n.label}>
                  {n.label}
                </span>
                <span className="text-xs text-muted-foreground">{n.kind}</span>
              </button>
            </li>
          ))}
        </ul>
      </aside>
      <section aria-label="Details" className="min-w-0 space-y-4">
        {open ? (
          <>
            <div>
              <h2 className="break-all text-lg font-semibold">{open.label}</h2>
              <p className="text-sm text-muted-foreground">{open.description || "No description."}</p>
            </div>
            <dl className="grid grid-cols-[auto_1fr] gap-x-4 gap-y-1 text-sm">
              <dt className="text-muted-foreground">Type</dt>
              <dd>{open.kind}{open.materialized ? ` · ${open.materialized}` : ""}</dd>
              {open.schema ? (
                <>
                  <dt className="text-muted-foreground">Schema</dt>
                  <dd className="font-mono text-xs">{open.schema}</dd>
                </>
              ) : null}
              {open.path ? (
                <>
                  <dt className="text-muted-foreground">File</dt>
                  <dd className="break-all font-mono text-xs">{open.path}</dd>
                </>
              ) : null}
              {open.tags.length ? (
                <>
                  <dt className="text-muted-foreground">Tags</dt>
                  <dd className="flex flex-wrap gap-1">{open.tags.map((t) => <Badge key={t} variant="outline">{t}</Badge>)}</dd>
                </>
              ) : null}
              {open.dependsOn.length ? (
                <>
                  <dt className="text-muted-foreground">Depends on</dt>
                  <dd className="flex flex-wrap gap-1">
                    {open.dependsOn.map((d) => {
                      const target = byId.get(d);
                      return target ? (
                        <button key={d} type="button" className="font-mono text-xs underline underline-offset-2" onClick={() => setOpenId(d)}>
                          {target.label}
                        </button>
                      ) : (
                        <span key={d} className="font-mono text-xs text-muted-foreground">{d.split(".").slice(-1)[0]}</span>
                      );
                    })}
                  </dd>
                </>
              ) : null}
            </dl>
            <div>
              <h3 className="mb-1 text-sm font-semibold">Columns ({open.columns.length})</h3>
              {open.columns.length === 0 ? (
                <p className="text-sm text-muted-foreground">No column information.</p>
              ) : (
                <div className="overflow-x-auto rounded-md border">
                  <table className="w-full text-sm">
                    <thead className="text-left text-xs text-muted-foreground">
                      <tr>
                        <th className="px-3 py-1.5 font-medium">Name</th>
                        <th className="px-3 py-1.5 font-medium">Type</th>
                        <th className="px-3 py-1.5 font-medium">Description</th>
                      </tr>
                    </thead>
                    <tbody>
                      {open.columns.map((c) => (
                        <tr key={c.name} className="border-t">
                          <td className="whitespace-nowrap px-3 py-1.5 font-mono text-xs">{c.name}</td>
                          <td className="whitespace-nowrap px-3 py-1.5 font-mono text-xs">{c.type || "—"}</td>
                          <td className="px-3 py-1.5">{c.description || <span className="text-muted-foreground">—</span>}</td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              )}
            </div>
          </>
        ) : null}
      </section>
    </div>
  );
}
