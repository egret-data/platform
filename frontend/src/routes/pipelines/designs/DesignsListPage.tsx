import { useMemo, useState } from "react";
import { Link, useNavigate, useParams } from "react-router-dom";
import { PencilRuler, Search } from "lucide-react";
import { toast } from "sonner";
import { ListPageShell } from "@/components/explore/ListPageShell";
import { ListStates } from "@/components/explore/ListStates";
import { EmptyState } from "@/components/explore/EmptyState";
import { ScrollX } from "@/components/ui/scroll-cue";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Forbidden } from "@/routes/Forbidden";
import { NotFound } from "@/routes/NotFound";
import { useWorkspacePermission } from "@/hooks/useWorkspaceFeatures";
import { useDbtListProjects } from "@/api/generated/dbt/dbt";
import { isApiStatus, useCreateDesign, useDesigns, useDesignsAvailable } from "@/api/designs";
import type { DbtDesignState } from "@/api/designs.contract";
import { errorText } from "@/lib/errorText";
import { personName } from "@/routes/dbt/deploy/deployStatus";
import { DESIGN_STATE_LABEL, DesignStateBadge, NAME_RE, designErrorText, designPath } from "./designUi";

const STATES: DbtDesignState[] = ["draft", "in_review", "approved", "rejected"];

/**
 * Workspace-wide Designs list (PR 22). Filters live in the toolbar; the state chips double as the counts.
 * Hidden — Not found — until the server answers the Designs API (`useDesignsAvailable`).
 */
export default function DesignsListPage() {
  const ws = useParams().workspace!;
  const available = useDesignsAvailable(ws);
  const can = useWorkspacePermission();
  const [states, setStates] = useState<DbtDesignState[]>([]);
  const [project, setProject] = useState("");
  const [mine, setMine] = useState(false);
  const [decide, setDecide] = useState(false);
  const [q, setQ] = useState("");
  const [creating, setCreating] = useState(false);
  const params = useMemo(
    () => ({ state: states.join(",") || undefined, project: project || undefined, mine, needs_my_decision: decide, q: q.trim() || undefined, limit: 50 }),
    [states, project, mine, decide, q],
  );
  const list = useDesigns(ws, params);
  const canRead = can("dbt:design:read");
  const canWrite = can("dbt:design:write");

  if (!canRead) return <Forbidden reason="You need permission to read designs in this workspace." />;
  if (!available && !list.isSuccess) return list.isLoading ? null : <NotFound />;
  if (list.isError && isApiStatus(list.error, 403)) return <Forbidden reason="You need permission to read designs in this workspace." />;

  const counts = list.data?.counts;
  const items = list.data?.items ?? [];
  const filtered = states.length > 0 || project !== "" || mine || decide || q.trim() !== "";
  const toggle = (s: DbtDesignState) => setStates((cur) => (cur.includes(s) ? cur.filter((x) => x !== s) : [...cur, s]));

  return (
    <ListPageShell
      title="Designs"
      description="Plan a pipeline before building it. A reviewer approves the design, then change requests link to it."
      action={
        canWrite ? (
          <Button onClick={() => setCreating(true)}>New design</Button>
        ) : (
          <Button disabled title="You need the design write permission to create a design.">New design</Button>
        )
      }
      toolbar={
        <div className="flex flex-wrap items-center gap-2">
          <div className="relative">
            <Search aria-hidden="true" className="pointer-events-none absolute left-2 top-2.5 size-4 text-muted-foreground" />
            <Input aria-label="Search designs" placeholder="Search designs" className="w-56 pl-8" value={q} onChange={(e) => setQ(e.target.value)} />
          </div>
          <ProjectSelect ws={ws} value={project} onChange={setProject} label="Project" allLabel="All projects" />
          <Button variant={mine ? "secondary" : "outline"} aria-pressed={mine} onClick={() => setMine((v) => !v)}>Mine</Button>
        </div>
      }
    >
      <div className="mb-3 flex flex-wrap items-center gap-2" role="group" aria-label="Filter by state">
        {STATES.map((s) => (
          <Button key={s} size="sm" variant={states.includes(s) ? "secondary" : "outline"} aria-pressed={states.includes(s)} onClick={() => toggle(s)}>
            {DESIGN_STATE_LABEL[s]}
            <span className="ml-1 tabular-nums text-muted-foreground">{counts?.[s] ?? 0}</span>
          </Button>
        ))}
      </div>
      {counts && counts.needs_my_decision > 0 ? (
        <div role="status" className="mb-3 flex flex-wrap items-center justify-between gap-2 rounded-md border border-primary/40 bg-primary/10 px-3 py-2 text-sm">
          <span>{counts.needs_my_decision} {counts.needs_my_decision === 1 ? "design needs" : "designs need"} your decision.</span>
          <Button size="sm" variant="outline" aria-pressed={decide} onClick={() => setDecide((v) => !v)}>{decide ? "Show all" : "Show them"}</Button>
        </div>
      ) : null}
      <ListStates
        isLoading={list.isLoading}
        isError={list.isError}
        error={list.error}
        errorText="Could not load designs."
        onRetry={() => void list.refetch()}
        hasData={items.length > 0}
        skeletonCols={5}
        empty={
          filtered ? (
            <EmptyState icon={Search} title="No designs match" description="Change or clear the filters to see more." />
          ) : (
            <EmptyState
              variant="dashed"
              icon={PencilRuler}
              title="No designs yet"
              description="Write down the goal, sources and target models before you build, then ask for review."
              action={canWrite ? <Button onClick={() => setCreating(true)}>New design</Button> : undefined}
            />
          )
        }
      >
        <ScrollX>
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead>Design</TableHead>
                <TableHead>State</TableHead>
                <TableHead>Project</TableHead>
                <TableHead>Owners</TableHead>
                <TableHead>Deadline</TableHead>
                <TableHead>Change requests</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {items.map((d) => (
                <TableRow key={`${d.project_id}/${d.name}`}>
                  <TableCell className="font-medium">
                    <Link className="hover:underline" to={designPath(ws, d.project_id, d.name)}>{d.title}</Link>
                    <div className="font-mono text-xs font-normal text-muted-foreground">{d.name}</div>
                  </TableCell>
                  <TableCell>
                    <div className="flex flex-wrap items-center gap-1">
                      <DesignStateBadge state={d.state} />
                      {d.needs_my_decision ? <Badge variant="outline">Needs your decision</Badge> : null}
                    </div>
                  </TableCell>
                  <TableCell>{d.project_name}</TableCell>
                  <TableCell>{d.owners.length ? d.owners.map((o) => personName(o)).join(", ") : "—"}</TableCell>
                  <TableCell className="tabular-nums">{d.deadline ?? "—"}</TableCell>
                  <TableCell className="tabular-nums">{d.change_request_count}</TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        </ScrollX>
      </ListStates>
      {creating ? <NewDesignDialog ws={ws} onClose={() => setCreating(false)} /> : null}
    </ListPageShell>
  );
}

function useProjectList(ws: string) {
  const projects = useDbtListProjects(ws, { query: { retry: false } });
  return projects.data?.status === 200 ? projects.data.data : [];
}

const ALL = "__all__";

function ProjectSelect({ ws, value, onChange, label, allLabel, id }: { ws: string; value: string; onChange: (v: string) => void; label: string; allLabel?: string; id?: string }) {
  const items = useProjectList(ws);
  return (
    <Select value={value === "" && allLabel ? ALL : value} onValueChange={(v) => onChange(v === ALL ? "" : v)}>
      <SelectTrigger id={id} aria-label={id ? undefined : label} className={allLabel ? "w-44" : "w-full"}>
        <SelectValue placeholder="Choose a project" />
      </SelectTrigger>
      <SelectContent>
        {allLabel ? <SelectItem value={ALL}>{allLabel}</SelectItem> : null}
        {items.map((p) => <SelectItem key={p.id} value={p.id}>{p.name}</SelectItem>)}
      </SelectContent>
    </Select>
  );
}

function NewDesignDialog({ ws, onClose }: { ws: string; onClose: () => void }) {
  const navigate = useNavigate();
  const [project, setProject] = useState("");
  const [title, setTitle] = useState("");
  const [name, setName] = useState("");
  const [touched, setTouched] = useState(false);
  const [template, setTemplate] = useState<"pipeline" | "blank">("pipeline");
  const create = useCreateDesign(ws, project);
  const slug = (t: string) => t.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-+|-+$/g, "").slice(0, 63);
  const effName = touched ? name : slug(title);
  const nameErr = effName !== "" && !NAME_RE.test(effName) ? "Use lowercase letters, digits, - and _, starting with a letter or digit." : null;
  const ready = project !== "" && title.trim() !== "" && effName !== "" && !nameErr;

  const submit = (e: React.FormEvent) => {
    e.preventDefault();
    if (!ready) return;
    create.mutate(
      { name: effName, title: title.trim(), template },
      {
        onSuccess: () => navigate(designPath(ws, project, effName)),
        onError: (err) => toast.error(designErrorText(err, errorText(err, "Could not create the design."))),
      },
    );
  };

  return (
    <Dialog open onOpenChange={(o) => (o ? undefined : onClose())}>
      <DialogContent>
        <form onSubmit={submit} className="space-y-4">
          <DialogHeader>
            <DialogTitle>New design</DialogTitle>
            <DialogDescription>It starts as a draft. Only people with write access see it until you submit it.</DialogDescription>
          </DialogHeader>
          <div className="space-y-1.5">
            <Label htmlFor="design-project">Project</Label>
            <ProjectSelect ws={ws} id="design-project" value={project} onChange={setProject} label="Project" />
          </div>
          <div className="space-y-1.5">
            <Label htmlFor="design-title">Title</Label>
            <Input id="design-title" value={title} onChange={(e) => setTitle(e.target.value)} maxLength={120} />
          </div>
          <div className="space-y-1.5">
            <Label htmlFor="design-name">Name</Label>
            <Input id="design-name" className="font-mono" value={effName} aria-invalid={nameErr ? true : undefined} aria-describedby={nameErr ? "design-name-err" : undefined}
              onChange={(e) => { setTouched(true); setName(e.target.value); }} />
            {nameErr ? <p id="design-name-err" className="text-sm text-destructive">{nameErr}</p> : <p className="text-xs text-muted-foreground">Becomes docs/designs/{effName || "name"}.md in the project.</p>}
          </div>
          <div className="space-y-1.5">
            <Label htmlFor="design-template">Start from</Label>
            <Select value={template} onValueChange={(v) => setTemplate(v as "pipeline" | "blank")}>
              <SelectTrigger id="design-template" className="w-full"><SelectValue /></SelectTrigger>
              <SelectContent>
                <SelectItem value="pipeline">Pipeline template (six sections)</SelectItem>
                <SelectItem value="blank">Blank</SelectItem>
              </SelectContent>
            </Select>
          </div>
          <DialogFooter>
            <Button type="button" variant="outline" onClick={onClose}>Cancel</Button>
            <Button type="submit" disabled={!ready || create.isPending} title={!ready ? "Choose a project and give the design a title." : undefined}>
              {create.isPending ? "Creating…" : "Create design"}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}
